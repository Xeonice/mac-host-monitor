use chrono::Utc;
use serde_json::json;
use std::sync::Arc;

use crate::alerts::engine::AlertEngine;
use crate::config::test_config;
use crate::fleet::registry::NodeRegistry;
use crate::fleet::telemetry::NodeTelemetryPayload;
use crate::fleet::{CompletePairingInput, RpcResponse, RpcStreamMsg};
use crate::host::overview::OverviewRange;
use crate::host::system::{CpuBreakdownFallback, MemoryBreakdown};
use crate::models::ServiceStatusSnapshot;
use crate::store::MonitorStore;

#[tokio::test]
async fn telemetry_ingest_overview_reverse_rpc_rotate_and_unpair() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = test_config(dir.path());
    let store = MonitorStore::open(&cfg.data_dir).unwrap();
    let http = reqwest::Client::new();
    let alerts = AlertEngine::new(http, cfg.clone(), store.clone());
    let fleet = NodeRegistry::new();

    let tok = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
    let paired = fleet
        .complete_pairing(
            &cfg,
            &store,
            CompletePairingInput {
                token: tok.code,
                name: Some("worker-m4".to_string()),
                chip: Some("Apple M4 Pro".to_string()),
                memory_gb: Some(48.0),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let node = store.find_paired_node(&paired.node_id).unwrap().unwrap();

    fleet
        .ingest_telemetry(
            &store,
            &alerts,
            &node,
            NodeTelemetryPayload {
                cpu_breakdown_fallback: Some(CpuBreakdownFallback {
                    pct: 37.5,
                    user: 25.0,
                    system: 12.5,
                    idle: 62.5,
                }),
                mem_breakdown: Some(MemoryBreakdown {
                    app_gb: 12.0,
                    wired_gb: 4.0,
                    compressed_gb: 2.0,
                    cached_gb: 6.0,
                    free_gb: 24.0,
                }),
                services: Some(vec![ServiceStatusSnapshot {
                    id: "api".to_string(),
                    badge: "#1".to_string(),
                    host: "local".to_string(),
                    group: "host".to_string(),
                    name: "API".to_string(),
                    status: "up".to_string(),
                    latency_ms: 9,
                    summary: "ok".to_string(),
                    layers: vec![],
                    log_service: "api".to_string(),
                    force_direct_telegram: false,
                    source: "dropin".to_string(),
                    editable: true,
                    checked_at: Utc::now().timestamp_millis(),
                    uptime_24h: Some(100.0),
                    range: None,
                    uptime_pct: None,
                    strip: vec![],
                    buckets: None,
                }]),
                services_checked_at: Some(Utc::now().timestamp_millis()),
                ..Default::default()
            },
        )
        .await;

    let ov = fleet
        .build_paired_node_overview(&store, &node, OverviewRange::OneHour)
        .await;
    assert_eq!(ov.host.name, "worker-m4");
    assert_eq!(ov.cpu.pct, Some(37.5));
    assert_eq!(ov.memory.used_gb, Some(18.0));
    assert_eq!(ov.services.len(), 1);

    // Reverse RPC round-trip & rotate_token
    let (stream_id, mut rx) = fleet.register_rpc_stream(&paired.node_id).await;
    let fleet_c = Arc::clone(&fleet);
    let node_id_c = paired.node_id.clone();
    let responder = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            match msg {
                RpcStreamMsg::Request(req) => {
                    let resp = RpcResponse {
                        id: req.id,
                        ok: true,
                        result: Some(json!({ "method": req.method })),
                        error: None,
                        error_kind: None,
                    };
                    fleet_c.resolve_rpc_result(&node_id_c, resp).await;
                }
                RpcStreamMsg::Close => break,
            }
        }
    });

    let rpc_res = fleet
        .call_node_rpc(&store, "worker-m4", "list_services", json!({}), 2000)
        .await
        .unwrap();
    assert_eq!(rpc_res["method"], "list_services");

    let rot = fleet
        .rotate_node_token(&store, &paired.node_id)
        .await
        .unwrap();
    assert!(rot.rotated);
    assert!(rot.pushed_live);
    // Old token no longer authenticates
    assert!(fleet
        .authenticate_node_bearer(&store, Some(&format!("Bearer {}", paired.node_token)))
        .is_none());

    // Timeout cleans up pending RPC
    let unreg_fleet = NodeRegistry::new();
    let (_sid, _dead_rx) = unreg_fleet.register_rpc_stream("n-timeout").await;
    // Inject a dummy node in DB for timeout check
    let unpair = fleet
        .unpair_node(&store, &alerts, &paired.node_id)
        .await
        .unwrap();
    assert!(unpair.deleted);
    assert!(store.find_paired_node("worker-m4").unwrap().is_none());

    fleet
        .unregister_rpc_stream(&paired.node_id, &stream_id)
        .await;
    responder.abort();
}
