use super::*;
use crate::alerts::engine::AlertEngine;
use crate::app::context::AppContext;
use crate::app::error::AppError;
use crate::config::{set_env_file_value, test_config};
use crate::fleet::registry::NodeRegistry;
use crate::services::definitions::AtomicCheckDef;
use crate::services::definitions::ServiceConfigIssueCode;
use crate::services::scheduler::ProbeScheduler;
use crate::store::MonitorStore;
use crate::test_support::{
    make_hub_ctx, pair_test_node, seed_beszel_systems, spawn_tcp_accept_stub,
};
use chrono::Utc;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

#[tokio::test]
async fn service_snapshots_host_filtering_covers_all_cases() {
    let (port, srv) = spawn_tcp_accept_stub().await;

    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    set_env_file_value(
        &cfg.config_dir.join("monitor.env"),
        "LOCAL_HOST_NAME",
        "Hub-Mac",
    )
    .unwrap();

    // Local scheduler monitors one local service and one NAS service
    std::fs::write(
        cfg.config_dir.join("services.yaml"),
        format!(
            r#"
interval_seconds: 30
services:
  - id: svc-local
    name: Local API
    host: local
    type: composite
    checks:
      - type: tcp
        host: 127.0.0.1
        port: {port}
  - id: svc-nas
    name: NAS SMB
    host: NAS-Box
    type: composite
    checks:
      - type: tcp
        host: 127.0.0.1
        port: {port}
"#
        ),
    )
    .unwrap();

    seed_beszel_systems(
        &cfg.beszel_db_path,
        &[("bz-nas", "NAS-Box", "192.168.1.99")],
    );

    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let http = reqwest::Client::new();
    let probes = ProbeScheduler::new();
    let fleet = NodeRegistry::new();
    let alerts = AlertEngine::new(http.clone(), cfg.clone(), store.clone());

    let paired = pair_test_node(&fleet, &cfg, &store, "Sub-Studio").await;
    let sub_row = store.find_paired_node(&paired.node_id).unwrap().unwrap();
    let now = Utc::now().timestamp_millis();
    fleet
        .update_node_services(
            &store,
            &alerts,
            &sub_row,
            crate::fleet::NodeServicesUpdate {
                services: vec![ServiceStatusSnapshot {
                    id: "svc-sub".into(),
                    badge: String::new(),
                    host: "local".into(),
                    group: "host".into(),
                    name: "Sub Worker".into(),
                    status: "up".into(),
                    latency_ms: 4,
                    summary: "ok".into(),
                    layers: vec![],
                    log_service: "all".into(),
                    force_direct_telegram: false,
                    source: "dropin".into(),
                    editable: true,
                    checked_at: now,
                    uptime_24h: Some(100.0),
                    range: None,
                    uptime_pct: None,
                    strip: vec![],
                    buckets: None,
                }],
                checked_at: Some(now),
                interval_seconds: Some(25),
                config_issues: Some(Vec::new()),
            },
        )
        .await;

    let ctx = make_hub_ctx(
        cfg.clone(),
        store.clone(),
        http.clone(),
        Arc::clone(&probes),
        Arc::clone(&fleet),
        Arc::clone(&alerts),
    );
    probes.refresh_now(&http, &cfg, &store).await;

    let ids = |res: ServiceSnapshotsResult| -> Vec<String> {
        let mut v: Vec<String> = res.services.into_iter().map(|s| s.id).collect();
        v.sort();
        v
    };

    // 1. Empty -> all local scheduler snapshots (includes NAS probed locally, not paired node)
    assert_eq!(
        ids(service_snapshots(&ctx, None, Some("24h")).await.unwrap()),
        vec!["svc-local", "svc-nas"]
    );
    assert_eq!(
        ids(service_snapshots(&ctx, Some(""), Some("24h"))
            .await
            .unwrap()),
        vec!["svc-local", "svc-nas"]
    );

    // 2. local / localhost / 127.0.0.1 / local host name -> local host ONLY
    for local_alias in ["local", "localhost", "127.0.0.1", "Hub-Mac", "hub-mac"] {
        assert_eq!(
            ids(service_snapshots(&ctx, Some(local_alias), Some("24h"))
                .await
                .unwrap()),
            vec!["svc-local"],
            "alias={local_alias} should filter strictly to local host"
        );
    }

    // 3. all -> all local scheduler snapshots + all paired nodes (intervalSeconds is None)
    let all_res = service_snapshots(&ctx, Some("all"), Some("24h"))
        .await
        .unwrap();
    assert_eq!(all_res.interval_seconds, None);
    assert_eq!(ids(all_res), vec!["svc-local", "svc-nas", "svc-sub"]);

    // 4. Paired sub-node (by name or id)
    let sub_res = service_snapshots(&ctx, Some("Sub-Studio"), Some("24h"))
        .await
        .unwrap();
    assert_eq!(sub_res.interval_seconds, Some(25));
    assert_eq!(ids(sub_res), vec!["svc-sub"]);
    assert_eq!(
        ids(service_snapshots(&ctx, Some(&paired.node_id), Some("24h"))
            .await
            .unwrap()),
        vec!["svc-sub"]
    );

    // 5. Other host (Beszel/NAS by name or id)
    assert_eq!(
        ids(service_snapshots(&ctx, Some("NAS-Box"), Some("24h"))
            .await
            .unwrap()),
        vec!["svc-nas"]
    );
    assert_eq!(
        ids(service_snapshots(&ctx, Some("bz-nas"), Some("24h"))
            .await
            .unwrap()),
        vec!["svc-nas"]
    );

    // 6. Unrecognized host with no tagged service -> UnknownHost error (must NOT fall back to local)
    assert!(matches!(
        service_snapshots(&ctx, Some("unknown-ghost"), Some("24h")).await,
        Err(AppError::UnknownHost { .. })
    ));

    // 7. Beszel/NAS operations: definitions filters to NAS, save defaults host to NAS,
    // discover/doctor/log-sources/updates return UnsupportedHostOp.
    let nas_defs = service_definitions(&ctx, Some("NAS-Box")).await.unwrap();
    assert_eq!(nas_defs.definitions.len(), 1);
    assert_eq!(nas_defs.definitions[0].id, "svc-nas");
    assert!(matches!(
        discover_services(&ctx, Some("NAS-Box"), DiscoverFilter::default()).await,
        Err(AppError::UnsupportedHostOp(_))
    ));
    let nas_saved = save_service(
        &ctx,
        Some("NAS-Box"),
        ServiceDef {
            id: "nas-default-host".into(),
            name: "NAS Default Host".into(),
            host: Some("local".into()),
            checks: Some(vec![AtomicCheckDef {
                check_type: "tcp".into(),
                host: Some("127.0.0.1".into()),
                port: Some(port),
                ..Default::default()
            }]),
            ..Default::default()
        },
        SaveVerifyMode::Skip,
        Some("24h"),
    )
    .await
    .unwrap();
    assert_eq!(
        nas_saved.service.as_ref().and_then(|s| s.host.as_deref()),
        Some("NAS-Box")
    );

    srv.abort();
}

#[tokio::test]
async fn save_during_in_flight_cycle_returns_new_service_and_coalesces_concurrent_requests() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let first_hit = Arc::new(Notify::new());
    let release_first = Arc::new(Notify::new());
    let hits = Arc::new(AtomicUsize::new(0));

    let srv_first_hit = Arc::clone(&first_hit);
    let srv_release = Arc::clone(&release_first);
    let srv_hits = Arc::clone(&hits);
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let n = srv_hits.fetch_add(1, Ordering::SeqCst);
            let fh = Arc::clone(&srv_first_hit);
            let rel = Arc::clone(&srv_release);
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                if n == 0 {
                    fh.notify_one();
                    rel.notified().await;
                }
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
                    )
                    .await;
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    std::fs::write(
        cfg.config_dir.join("services.yaml"),
        format!(
            r#"
interval_seconds: 30
services:
  - id: svc-slow
    name: Slow Service
    type: composite
    checks:
      - type: http
        url: http://127.0.0.1:{port}/health
"#
        ),
    )
    .unwrap();

    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let http = reqwest::Client::new();
    let probes = ProbeScheduler::new();
    let alerts = AlertEngine::new(http.clone(), cfg.clone(), store.clone());
    let ctx = make_hub_ctx(
        cfg.clone(),
        store.clone(),
        http.clone(),
        Arc::clone(&probes),
        NodeRegistry::new(),
        alerts,
    );

    // Kick off cycle #1 and wait until it is blocked inside the mock HTTP check
    let c1_probes = Arc::clone(&probes);
    let c1_http = http.clone();
    let c1_cfg = cfg.clone();
    let c1_store = store.clone();
    let c1 = tokio::spawn(async move {
        c1_probes
            .run_periodic_cycle(&c1_http, &c1_cfg, &c1_store)
            .await
    });
    first_hit.notified().await;

    // While cycle #1 is still in flight, save a new service AND fire 2 concurrent refreshes
    let new_def = ServiceDef {
        id: "svc-new".to_string(),
        name: "Newly Saved".to_string(),
        checks: Some(vec![AtomicCheckDef {
            check_type: "http".to_string(),
            url: Some(format!("http://127.0.0.1:{port}/new")),
            ..Default::default()
        }]),
        ..Default::default()
    };

    let ctx_a = ctx.clone();
    let ctx_b = ctx.clone();
    let ctx_c = ctx.clone();
    let t_save = tokio::spawn(async move {
        save_service(&ctx_a, None, new_def, SaveVerifyMode::Skip, Some("24h")).await
    });
    let t_ref1 = tokio::spawn(async move { refresh_services(&ctx_b, None, Some("24h")).await });
    let t_ref2 = tokio::spawn(async move { refresh_services(&ctx_c, None, Some("24h")).await });

    // Wait until the drop-in file is written and all 3 tasks are waiting on the coalesced cycle
    for _ in 0..40 {
        if cfg.services_d_dir.join("ui-svc-new.yaml").exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    // Release cycle #1 so the single coalesced follow-up cycle #2 executes
    release_first.notify_one();

    c1.await.unwrap();
    let save_res = t_save.await.unwrap().unwrap();
    let ref1_res = t_ref1.await.unwrap().unwrap();
    let ref2_res = t_ref2.await.unwrap().unwrap();

    assert!(save_res.saved);
    assert!(
        save_res.services.iter().any(|s| s.id == "svc-new"),
        "saved service must be present in returned list"
    );
    assert!(ref1_res.services.iter().any(|s| s.id == "svc-new"));
    assert!(ref2_res.services.iter().any(|s| s.id == "svc-new"));

    // 1 initial in-flight cycle + 1 coalesced follow-up cycle = exactly 2 cycles total
    assert_eq!(probes.completed_cycles(), 2);

    srv.abort();
}

#[tokio::test]
async fn local_test_and_save_ignore_def_host_when_host_arg_is_none() {
    let (port, srv) = spawn_tcp_accept_stub().await;

    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let fleet = NodeRegistry::new();

    // Pair an offline sub-node named "Sub-Mac"
    pair_test_node(&fleet, &cfg, &store, "Sub-Mac").await;

    let ctx = AppContext::standalone(cfg.clone(), store);
    let def = ServiceDef {
        id: "sub-tagged-local".to_string(),
        name: "Sub Tagged Local".to_string(),
        host: Some("Sub-Mac".to_string()),
        checks: Some(vec![AtomicCheckDef {
            check_type: "tcp".to_string(),
            host: Some("127.0.0.1".to_string()),
            port: Some(port),
            ..Default::default()
        }]),
        ..Default::default()
    };

    // host param is None -> test runs locally instead of RPCing offline Sub-Mac
    let probe = test_service(&ctx, None, def.clone()).await.unwrap();
    assert_eq!(probe.status, "up");

    // host param is None -> save writes local drop-in file and preserves def.host verbatim
    let saved = save_service(&ctx, None, def, SaveVerifyMode::Skip, None)
        .await
        .unwrap();
    assert!(saved.saved);
    assert_eq!(
        saved.service.as_ref().and_then(|s| s.host.as_deref()),
        Some("Sub-Mac")
    );
    let file = saved.file.expect("local drop-in file should be written");
    assert!(std::path::Path::new(&file).exists());

    srv.abort();
}

#[tokio::test]
async fn malformed_paired_node_definitions_and_discover_responses_return_error() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let http = reqwest::Client::new();
    let fleet = NodeRegistry::new();
    let alerts = AlertEngine::new(http.clone(), cfg.clone(), store.clone());

    let paired = pair_test_node(&fleet, &cfg, &store, "Bad-Node").await;

    let (stream_id, mut rx) = fleet.register_rpc_stream(&paired.node_id).await;
    let fleet_c = Arc::clone(&fleet);
    let node_id_c = paired.node_id.clone();
    let responder = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            match msg {
                crate::fleet::RpcStreamMsg::Request(req) => {
                    let bad_result = match req.method.as_str() {
                        "list_services" => json!({ "services": "not-an-array" }),
                        "discover_services" => {
                            json!({ "scannedAt": 123, "candidates": { "bad": true } })
                        }
                        _ => json!({}),
                    };
                    let resp = crate::fleet::RpcResponse {
                        id: req.id,
                        ok: true,
                        result: Some(bad_result),
                        error: None,
                        error_kind: None,
                    };
                    fleet_c.resolve_rpc_result(&node_id_c, resp).await;
                }
                crate::fleet::RpcStreamMsg::Close => break,
            }
        }
    });

    let ctx = make_hub_ctx(
        cfg,
        store,
        http,
        ProbeScheduler::new(),
        Arc::clone(&fleet),
        alerts,
    );

    assert!(service_definitions(&ctx, Some("Bad-Node")).await.is_err());
    assert!(
        discover_services(&ctx, Some("Bad-Node"), DiscoverFilter::default())
            .await
            .is_err()
    );

    fleet
        .unregister_rpc_stream(&paired.node_id, &stream_id)
        .await;
    responder.abort();
}

#[tokio::test]
async fn test_service_uses_checks_even_when_other_type_is_set() {
    let (port, srv) = spawn_tcp_accept_stub().await;

    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let ctx = AppContext::standalone(cfg, store);

    // Provide both a non-composite type ("http" without url) and valid TCP checks:
    // checks must take precedence over svc_type just like save_service.
    let def = ServiceDef {
        id: "mixed".to_string(),
        name: "Mixed".to_string(),
        svc_type: Some("http".to_string()),
        checks: Some(vec![AtomicCheckDef {
            check_type: "tcp".to_string(),
            host: Some("127.0.0.1".to_string()),
            port: Some(port),
            ..Default::default()
        }]),
        ..Default::default()
    };
    let (norm_def, outcome) = test_service_with_def(&ctx, None, def).await.unwrap();
    assert_eq!(outcome.status, "up");
    assert_eq!(norm_def.id, "mixed");
    assert_eq!(norm_def.host.as_deref(), Some("local"));
    assert_eq!(norm_def.group.as_deref(), Some("host"));
    assert_eq!(norm_def.svc_type.as_deref(), Some("composite"));
    assert_eq!(norm_def.log_service.as_deref(), Some("all"));

    // Unnormalized draft with empty id/host/group gets normalized on test_service_with_def
    // AND on failed SaveVerifyMode::RequireHealthy!
    let draft = ServiceDef {
        id: String::new(),
        name: "Demo Svc".to_string(),
        checks: Some(vec![AtomicCheckDef {
            check_type: "tcp".to_string(),
            host: Some("127.0.0.1".to_string()),
            port: Some(1),
            ..Default::default()
        }]),
        ..Default::default()
    };
    let (tested_def, tested_out) = test_service_with_def(&ctx, None, draft.clone())
        .await
        .unwrap();
    assert_eq!(tested_out.status, "down");
    assert_eq!(tested_def.id, "demo-svc");
    assert_eq!(tested_def.host.as_deref(), Some("local"));
    assert_eq!(tested_def.group.as_deref(), Some("host"));
    assert_eq!(tested_def.svc_type.as_deref(), Some("composite"));
    assert_eq!(tested_def.log_service.as_deref(), Some("all"));

    let unsaved = save_service(&ctx, None, draft, SaveVerifyMode::RequireHealthy, None)
        .await
        .unwrap();
    assert!(!unsaved.saved);
    let unsaved_def = unsaved
        .service
        .expect("failed --test save must return normalized def");
    assert_eq!(unsaved_def.id, "demo-svc");
    assert_eq!(unsaved_def.host.as_deref(), Some("local"));
    assert_eq!(unsaved_def.group.as_deref(), Some("host"));
    assert_eq!(unsaved_def.svc_type.as_deref(), Some("composite"));
    assert_eq!(unsaved_def.log_service.as_deref(), Some("all"));

    // When both checks and type are absent, return InvalidInput (shared by Web/MCP/RPC)
    let empty = ServiceDef {
        id: "empty".to_string(),
        name: "Empty".to_string(),
        ..Default::default()
    };
    assert!(matches!(
        test_service(&ctx, None, empty).await,
        Err(AppError::InvalidInput(_))
    ));

    srv.abort();
}

#[tokio::test]
async fn old_and_new_subnode_telemetry_and_rpc_preserve_nullable_interval_and_issues() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    set_env_file_value(
        &cfg.config_dir.join("monitor.env"),
        "LOCAL_HOST_NAME",
        "Hub-Mac",
    )
    .unwrap();
    std::fs::write(
        cfg.config_dir.join("services.yaml"),
        "interval_seconds: 5\nservices: []\n",
    )
    .unwrap();

    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let http = reqwest::Client::new();
    let probes = ProbeScheduler::new();
    let fleet = NodeRegistry::new();
    let alerts = AlertEngine::new(http.clone(), cfg.clone(), store.clone());

    let old_paired = pair_test_node(&fleet, &cfg, &store, "Old-Sub").await;
    let new_paired = pair_test_node(&fleet, &cfg, &store, "New-Sub").await;
    let old_row = store
        .find_paired_node(&old_paired.node_id)
        .unwrap()
        .unwrap();
    let new_row = store
        .find_paired_node(&new_paired.node_id)
        .unwrap()
        .unwrap();

    // 1. Old sub-node telemetry omits servicesIntervalSeconds & servicesConfigIssues
    let old_payload: crate::fleet::telemetry::NodeTelemetryPayload =
        serde_json::from_value(json!({
            "services": []
        }))
        .unwrap();
    fleet
        .ingest_telemetry(&store, &alerts, &old_row, old_payload)
        .await;

    // 2. New sub-node telemetry reports servicesIntervalSeconds=20 and a config issue
    let new_payload: crate::fleet::telemetry::NodeTelemetryPayload =
        serde_json::from_value(json!({
            "services": [],
            "servicesIntervalSeconds": 20,
            "servicesConfigIssues": [{
                "host": "New-Sub",
                "file": "services.d/bad.yaml",
                "code": "parse_failed",
                "serviceId": null,
                "detail": "line 1: bad yaml",
                "usingLastGood": true
            }]
        }))
        .unwrap();
    fleet
        .ingest_telemetry(&store, &alerts, &new_row, new_payload)
        .await;

    let ctx = make_hub_ctx(
        cfg.clone(),
        store.clone(),
        http.clone(),
        Arc::clone(&probes),
        Arc::clone(&fleet),
        alerts,
    );
    probes.refresh_now(&http, &cfg, &store).await;

    // Hub configured 5s -> floored to 15s
    let hub_snaps = service_snapshots(&ctx, None, Some("24h")).await.unwrap();
    assert_eq!(hub_snaps.interval_seconds, Some(15));

    // Old node -> interval_seconds is None (never fabricated 30), config_issues is empty
    let old_snaps = service_snapshots(&ctx, Some("Old-Sub"), Some("24h"))
        .await
        .unwrap();
    assert_eq!(old_snaps.interval_seconds, None);
    assert!(old_snaps.config_issues.is_empty());

    // New node -> interval_seconds is Some(20) and carries its config issue
    let new_snaps = service_snapshots(&ctx, Some("New-Sub"), Some("24h"))
        .await
        .unwrap();
    assert_eq!(new_snaps.interval_seconds, Some(20));
    assert_eq!(new_snaps.config_issues.len(), 1);
    assert_eq!(new_snaps.config_issues[0].host, "New-Sub");
    assert!(new_snaps.config_issues[0].using_last_good);

    // host=all -> interval_seconds is None and merges config issues from sub-nodes
    let all_snaps = service_snapshots(&ctx, Some("all"), Some("24h"))
        .await
        .unwrap();
    assert_eq!(all_snaps.interval_seconds, None);
    assert!(all_snaps
        .config_issues
        .iter()
        .any(|i| i.host == "New-Sub" && i.code == ServiceConfigIssueCode::ParseFailed));

    // Old sub-node list_services RPC omitting interval_seconds -> None (NOT 30)
    let (sid, mut rx) = fleet.register_rpc_stream(&old_paired.node_id).await;
    let f_c = Arc::clone(&fleet);
    let id_c = old_paired.node_id.clone();
    let responder = tokio::spawn(async move {
        if let Some(crate::fleet::RpcStreamMsg::Request(req)) = rx.recv().await {
            f_c.resolve_rpc_result(
                &id_c,
                crate::fleet::RpcResponse {
                    id: req.id,
                    ok: true,
                    result: Some(json!({ "services": [] })),
                    error: None,
                    error_kind: None,
                },
            )
            .await;
        }
    });
    let old_defs = service_definitions(&ctx, Some("Old-Sub")).await.unwrap();
    assert_eq!(old_defs.interval_seconds, None);
    assert!(old_defs.config_issues.is_empty());
    fleet.unregister_rpc_stream(&old_paired.node_id, &sid).await;
    responder.abort();
}

#[tokio::test]
async fn unknown_host_errors_across_all_entrypoints_without_touching_local() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    set_env_file_value(
        &cfg.config_dir.join("monitor.env"),
        "LOCAL_HOST_NAME",
        "Hub-Test",
    )
    .unwrap();
    // Custom host label "router" on a local service + a Beszel NAS host
    std::fs::write(
        cfg.config_dir.join("services.yaml"),
        r#"
interval_seconds: 30
services:
  - id: router-ping
    name: Router
    host: router
    checks:
      - type: tcp
        host: 127.0.0.1
        port: 1
"#,
    )
    .unwrap();
    seed_beszel_systems(&cfg.beszel_db_path, &[("bz-1", "NAS-Test", "192.168.1.99")]);

    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let ctx = AppContext::standalone(cfg.clone(), store);
    let ghost = Some("ghost-host");

    // Every host-scoped entry point must return UnknownHost with available host list
    let ov_err = crate::app::hosts::host_overview(
        &ctx,
        ghost,
        crate::host::overview::OverviewRange::OneHour,
    )
    .await
    .unwrap_err();
    assert!(matches!(ov_err, AppError::UnknownHost { .. }));
    assert!(ov_err.to_string().contains("未找到主机：ghost-host"));
    assert!(ov_err.to_string().contains("Hub-Test"));

    assert!(matches!(
        crate::app::hosts::get_host_metrics(&ctx, ghost, "1h", false).await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(matches!(
        crate::app::workloads::host_workloads(
            &ctx,
            ghost,
            crate::app::workloads::WorkloadFetchOpts {
                include_containers: true,
                include_processes: true,
                all_local_processes: false,
            }
        )
        .await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(matches!(
        crate::app::workloads::list_workloads(&ctx, ghost, "all", "cpu", None, 10).await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(matches!(
        service_snapshots(&ctx, ghost, Some("24h")).await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(matches!(
        service_definitions(&ctx, ghost).await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(matches!(
        discover_services(&ctx, ghost, DiscoverFilter::default()).await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(matches!(
        test_service(
            &ctx,
            ghost,
            ServiceDef {
                id: "x".into(),
                name: "X".into(),
                checks: Some(vec![AtomicCheckDef {
                    check_type: "tcp".into(),
                    host: Some("127.0.0.1".into()),
                    port: Some(80),
                    ..Default::default()
                }]),
                ..Default::default()
            },
        )
        .await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(matches!(
        save_service(
            &ctx,
            ghost,
            ServiceDef {
                id: "should-not-write".into(),
                name: "Should Not Write".into(),
                checks: Some(vec![AtomicCheckDef {
                    check_type: "tcp".into(),
                    host: Some("127.0.0.1".into()),
                    port: Some(80),
                    ..Default::default()
                }]),
                ..Default::default()
            },
            SaveVerifyMode::Skip,
            None,
        )
        .await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(
        !cfg.services_d_dir.join("ui-should-not-write.yaml").exists(),
        "save_service with unknown host must not write any local drop-in file"
    );
    assert!(matches!(
        remove_service(&ctx, ghost, "any", None).await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(matches!(
        refresh_services(&ctx, ghost, None).await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(matches!(
        crate::app::doctor::run_doctor_for_host(&ctx, ghost).await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(matches!(
        crate::app::log_sources::list_log_sources_for_host(&ctx, ghost).await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(matches!(
        crate::app::updates::check_updates(&ctx, ghost, false, false).await,
        Err(AppError::UnknownHost { .. })
    ));
    assert!(matches!(
        crate::app::triage::triage_incident(&ctx, ghost, None, "1h").await,
        Err(AppError::UnknownHost { .. })
    ));

    // Custom service host tag "router" works in service_snapshots, rejected in host_overview
    let router_snaps = service_snapshots(&ctx, Some("router"), Some("24h"))
        .await
        .unwrap();
    assert_eq!(router_snaps.services.len(), 1);
    assert_eq!(router_snaps.services[0].id, "router-ping");
    assert!(matches!(
        crate::app::hosts::host_overview(
            &ctx,
            Some("router"),
            crate::host::overview::OverviewRange::OneHour,
        )
        .await,
        Err(AppError::UnknownHost { .. })
    ));

    // host="all" rejected on single-host ops with InvalidInput
    assert!(matches!(
        crate::app::hosts::host_overview(
            &ctx,
            Some("all"),
            crate::host::overview::OverviewRange::OneHour,
        )
        .await,
        Err(AppError::InvalidInput(_))
    ));
    assert!(matches!(
        crate::app::doctor::run_doctor_for_host(&ctx, Some("all")).await,
        Err(AppError::InvalidInput(_))
    ));
    assert!(matches!(
        crate::app::log_sources::list_log_sources_for_host(&ctx, Some("all")).await,
        Err(AppError::InvalidInput(_))
    ));
    assert!(matches!(
        discover_services(&ctx, Some("all"), DiscoverFilter::default()).await,
        Err(AppError::InvalidInput(_))
    ));

    // Beszel/NAS unsupported ops return UnsupportedHostOp
    assert!(matches!(
        discover_services(&ctx, Some("NAS-Test"), DiscoverFilter::default()).await,
        Err(AppError::UnsupportedHostOp(_))
    ));
    assert!(matches!(
        crate::app::doctor::run_doctor_for_host(&ctx, Some("NAS-Test")).await,
        Err(AppError::UnsupportedHostOp(_))
    ));
    assert!(matches!(
        crate::app::log_sources::list_log_sources_for_host(&ctx, Some("NAS-Test")).await,
        Err(AppError::UnsupportedHostOp(_))
    ));
    assert!(matches!(
        crate::app::updates::check_updates(&ctx, Some("NAS-Test"), false, false).await,
        Err(AppError::UnsupportedHostOp(_))
    ));
}

#[tokio::test]
async fn service_id_allocation_prevents_collisions_and_reuses_same_host_name() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    std::fs::create_dir_all(&cfg.config_dir).unwrap();
    seed_beszel_systems(
        &cfg.beszel_db_path,
        &[
            ("bz-a", "NAS-A", "192.168.1.10"),
            ("bz-b", "NAS-B", "192.168.1.11"),
        ],
    );

    let store = MonitorStore::open(&cfg.data_dir.join("monitor.db")).unwrap();
    let ctx = AppContext::standalone(cfg.clone(), store);

    let tcp_check = |port: u16| {
        Some(vec![AtomicCheckDef {
            check_type: "tcp".into(),
            host: Some("127.0.0.1".into()),
            port: Some(port),
            ..Default::default()
        }])
    };

    // 1. "前端 API" and "后端 API" on local host do NOT overwrite each other
    let fe = save_service(
        &ctx,
        None,
        ServiceDef {
            id: String::new(),
            name: "前端 API".into(),
            checks: tcp_check(3001),
            ..Default::default()
        },
        SaveVerifyMode::Skip,
        None,
    )
    .await
    .unwrap();
    let be = save_service(
        &ctx,
        None,
        ServiceDef {
            id: "-".into(), // legacy UI punctuation-only ID counts as omitted
            name: "后端 API".into(),
            checks: tcp_check(3002),
            ..Default::default()
        },
        SaveVerifyMode::Skip,
        None,
    )
    .await
    .unwrap();
    let fe_id = fe.service.unwrap().id;
    let be_id = be.service.unwrap().id;
    assert_eq!(fe_id, "api");
    assert_ne!(fe_id, be_id);
    assert!(be_id.starts_with("api-"));

    // Updating "后端 API" (with local host name instead of "local") reuses the exact same ID!
    let local_name = cfg.local_host_name();
    let be_upd = save_service(
        &ctx,
        Some(&local_name),
        ServiceDef {
            id: String::new(),
            name: "后端 API".into(),
            checks: tcp_check(3003),
            ..Default::default()
        },
        SaveVerifyMode::Skip,
        None,
    )
    .await
    .unwrap();
    assert_eq!(be_upd.service.unwrap().id, be_id);

    // 2. Two NAS hosts each with "SSH" get distinct IDs; re-saving NAS-B "SSH" updates in place
    let ssh_a = save_service(
        &ctx,
        Some("NAS-A"),
        ServiceDef {
            id: String::new(),
            name: "SSH".into(),
            checks: tcp_check(22),
            ..Default::default()
        },
        SaveVerifyMode::Skip,
        None,
    )
    .await
    .unwrap();
    let ssh_b = save_service(
        &ctx,
        Some("NAS-B"),
        ServiceDef {
            id: String::new(),
            name: "SSH".into(),
            checks: tcp_check(22),
            ..Default::default()
        },
        SaveVerifyMode::Skip,
        None,
    )
    .await
    .unwrap();
    let ssh_a_id = ssh_a.service.unwrap().id;
    let ssh_b_id = ssh_b.service.unwrap().id;
    assert_eq!(ssh_a_id, "ssh");
    assert_ne!(ssh_a_id, ssh_b_id);
    assert!(ssh_b_id.starts_with("ssh-"));

    let ssh_b_upd = save_service(
        &ctx,
        Some("nas-b"),
        ServiceDef {
            id: String::new(),
            name: "SSH".into(),
            checks: tcp_check(2222),
            ..Default::default()
        },
        SaveVerifyMode::Skip,
        None,
    )
    .await
    .unwrap();
    assert_eq!(ssh_b_upd.service.unwrap().id, ssh_b_id);

    // 3. Pure Chinese name "商城" saved twice gets a deterministic hash ID and updates in place
    let shop1 = save_service(
        &ctx,
        None,
        ServiceDef {
            id: String::new(),
            name: "商城".into(),
            checks: tcp_check(4001),
            ..Default::default()
        },
        SaveVerifyMode::Skip,
        None,
    )
    .await
    .unwrap();
    let shop2 = save_service(
        &ctx,
        None,
        ServiceDef {
            id: String::new(),
            name: "商城".into(),
            checks: tcp_check(4002),
            ..Default::default()
        },
        SaveVerifyMode::Skip,
        None,
    )
    .await
    .unwrap();
    let shop1_id = shop1.service.unwrap().id;
    let shop2_id = shop2.service.unwrap().id;
    assert!(shop1_id.starts_with("svc-"));
    assert_eq!(shop1_id, shop2_id);

    // Total drop-in services must be exactly 5 (fe, be, ssh_a, ssh_b, shop)
    let defs = crate::services::definitions::load_services_config(&cfg);
    assert_eq!(defs.services.len(), 5);
}

#[tokio::test]
async fn services_overview_and_workloads_report_offline_hosts_and_config_issues() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    std::fs::create_dir_all(&cfg.config_dir).unwrap();
    std::fs::write(cfg.config_dir.join("services.yaml"), "services: [\n").unwrap();

    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let http = reqwest::Client::new();
    let fleet = NodeRegistry::new();
    let alerts = AlertEngine::new(http.clone(), cfg.clone(), store.clone());
    let probes = ProbeScheduler::new();

    let tok = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
    let paired = fleet
        .complete_pairing(
            &cfg,
            &store,
            crate::fleet::CompletePairingInput {
                token: tok.code,
                name: Some("sub-offline".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let node_row = store.find_paired_node(&paired.node_id).unwrap().unwrap();
    // Ingest a container with unknown CPU/memory (None) while online, then mark node offline
    fleet
        .ingest_telemetry(
            &store,
            &alerts,
            &node_row,
            crate::fleet::telemetry::NodeTelemetryPayload {
                containers: Some(vec![crate::fleet::telemetry::WireContainerRow::from(
                    crate::host::workloads::NativeContainerRow {
                        id: "c1".into(),
                        name: "worker-ctr".into(),
                        image: "alpine".into(),
                        status: "Up".into(),
                        health: 1,
                        cpu: None,
                        memory: None,
                        net: None,
                        updated: "2026-01-01T00:00:00Z".into(),
                    },
                )]),
                ..Default::default()
            },
        )
        .await;
    let old_ts = Utc::now().timestamp_millis() - 3 * 3_600_000;
    let _ = store.update_paired_node_telemetry(
        &paired.node_id,
        &crate::models::PairedNodeTelemetryDbPatch {
            machine: Default::default(),
            agent: Default::default(),
            last_seen_at: old_ts,
        },
    );
    let _ = store.mark_paired_node_offline(&paired.node_id);

    let ctx = make_hub_ctx(
        cfg.clone(),
        store.clone(),
        http.clone(),
        Arc::clone(&probes),
        fleet,
        alerts,
    );
    probes.refresh_now(&http, &cfg, &store).await;

    // Local overview: offlineHosts is empty, configIssues surfaces broken services.yaml
    let local_ov = get_services_overview(&ctx, None, "1h", false)
        .await
        .unwrap();
    assert_eq!(local_ov["offlineHosts"].as_array().unwrap().len(), 0);
    assert!(!local_ov["configIssues"].as_array().unwrap().is_empty());

    // Offline sub-node overview: offlineHosts includes sub-offline with timezone timestamp
    let sub_ov = get_services_overview(&ctx, Some("sub-offline"), "1h", false)
        .await
        .unwrap();
    let sub_off = sub_ov["offlineHosts"].as_array().unwrap();
    assert_eq!(sub_off.len(), 1);
    assert_eq!(sub_off[0]["name"], "sub-offline");
    let seen = sub_off[0]["lastSeenAt"].as_str().unwrap();
    assert!(
        chrono::DateTime::parse_from_rfc3339(seen).is_ok(),
        "lastSeenAt must be RFC3339 with timezone, got {seen}"
    );

    // --host all overview: lists offline paired node AND preserves local configIssues
    let all_ov = get_services_overview(&ctx, Some("all"), "1h", false)
        .await
        .unwrap();
    assert_eq!(all_ov["offlineHosts"].as_array().unwrap().len(), 1);
    assert_eq!(all_ov["offlineHosts"][0]["name"], "sub-offline");
    assert!(!all_ov["configIssues"].as_array().unwrap().is_empty());

    // list_workloads: local has empty offlineHosts; offline sub-node has offlineHosts + null container stats
    let local_wl = crate::app::workloads::list_workloads(&ctx, None, "containers", "cpu", None, 5)
        .await
        .unwrap();
    assert_eq!(local_wl["offlineHosts"].as_array().unwrap().len(), 0);

    let sub_wl = crate::app::workloads::list_workloads(
        &ctx,
        Some("sub-offline"),
        "containers",
        "cpu",
        None,
        5,
    )
    .await
    .unwrap();
    assert_eq!(sub_wl["offlineHosts"].as_array().unwrap().len(), 1);
    assert_eq!(sub_wl["offlineHosts"][0]["name"], "sub-offline");
    assert_eq!(sub_wl["containers"][0]["name"], "worker-ctr");
    assert!(sub_wl["containers"][0]["cpuPct"].is_null());
    assert!(sub_wl["containers"][0]["memoryMb"].is_null());
}
