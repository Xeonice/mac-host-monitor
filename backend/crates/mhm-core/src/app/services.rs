use anyhow::{anyhow, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::app::context::AppContext;
use crate::app::hosts::{try_resolve_host, HostTarget};
use crate::app::nodes::{call_node_rpc, paired_node_services, update_paired_node_services};
use crate::models::{PairedNodeRow, ServiceStatusSnapshot};
use crate::services::definitions::{
    delete_dropin_service, normalize_service_def, save_dropin_service, DeleteDropinResult,
    ServiceDef,
};
use crate::services::discovery::discover_local_services;
use crate::services::history::{
    enrich_snapshots_for_range, format_service_overview_item, normalize_service_range,
};
use crate::services::labels::load_effective_service_definitions;
use crate::services::probe::{test_service_definition, ProbeOutcome};
use crate::services::scheduler::{filter_snapshots_by_host, run_probe_pass};

const NODE_SERVICE_RPC_TIMEOUT_MS: u64 = 15_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceSnapshotsResult {
    pub checked_at: i64,
    pub range: String,
    pub services: Vec<ServiceStatusSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceDefinitionsResult {
    pub host: String,
    pub is_paired: bool,
    pub interval_seconds: u64,
    pub definitions: Vec<ServiceDef>,
}

#[derive(Debug, Clone, Default)]
pub struct DiscoverFilter {
    pub kind: Option<String>,
    pub unmonitored_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverCandidate {
    pub key: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub already_monitored: bool,
    pub draft: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverServicesResult {
    pub host: String,
    pub scanned_at: i64,
    pub candidates: Vec<DiscoverCandidate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveVerifyMode {
    /// Save without running a pre-save probe.
    Skip,
    /// Probe before saving; refuse to save if the probe returns `down`.
    RequireHealthy,
    /// Probe before saving, but save even if the probe returns `down`.
    ProbeAndAllowUnhealthy,
}

#[derive(Debug, Clone)]
pub struct SaveServiceResult {
    pub saved: bool,
    pub service: Option<ServiceDef>,
    pub file: Option<String>,
    pub probe_result: Option<ProbeOutcome>,
    pub range: String,
    pub services: Vec<ServiceStatusSnapshot>,
}

#[derive(Debug, Clone)]
pub struct RemoveServiceResult {
    pub deleted: bool,
    pub file: Option<String>,
    pub is_paired: bool,
    pub range: String,
    pub services: Vec<ServiceStatusSnapshot>,
}

impl RemoveServiceResult {
    pub fn to_delete_result(&self) -> DeleteDropinResult {
        DeleteDropinResult {
            deleted: self.deleted,
            file: self.file.clone(),
        }
    }
}

async fn get_local_raw_snapshots(ctx: &AppContext) -> (i64, Vec<ServiceStatusSnapshot>) {
    if let Some(local) = &ctx.local {
        local.probes.wait_ready().await;
        return local.probes.snapshots_with_checked_at().await;
    }
    let pass = run_probe_pass(&ctx.http, &ctx.config, &ctx.store, false, None).await;
    (pass.checked_at, pass.snapshots)
}

async fn sync_paired_node_services(
    ctx: &AppContext,
    node: &PairedNodeRow,
    rpc_res: &Value,
    range: &str,
    checked_at: i64,
) -> Vec<ServiceStatusSnapshot> {
    if let Some(svcs_val) = rpc_res.get("services") {
        if let Ok(svcs) = serde_json::from_value::<Vec<ServiceStatusSnapshot>>(svcs_val.clone()) {
            update_paired_node_services(ctx, node, svcs, Some(checked_at)).await;
        }
    }
    paired_node_services(ctx, node, range).await.1
}

async fn refresh_local_and_snapshot(
    ctx: &AppContext,
    host: Option<&str>,
    range: &str,
) -> ServiceSnapshotsResult {
    if let Some(local) = &ctx.local {
        local
            .probes
            .refresh_now(&ctx.http, &ctx.config, &ctx.store)
            .await;
    }
    service_snapshots(ctx, host, Some(range)).await
}

/// Returns service status snapshots enriched with history for the requested `range`,
/// filtered according to the unified host-selection rules:
/// - Empty: all snapshots from the local scheduler (including remote hosts probed locally)
/// - `local` / `localhost` / `127.0.0.1` / local host name: local host only
/// - `all`: all local scheduler snapshots + all paired sub-nodes
/// - Paired sub-node id or name: that sub-node
/// - Any other name (e.g. Beszel/NAS or unknown): filter local snapshots by `host`
///   case-insensitively without falling back to local.
pub async fn service_snapshots(
    ctx: &AppContext,
    host: Option<&str>,
    range: Option<&str>,
) -> ServiceSnapshotsResult {
    let norm_range = normalize_service_range(range);
    let raw = host.unwrap_or("").trim();

    if raw.eq_ignore_ascii_case("all") {
        let (mut checked_at, snaps) = get_local_raw_snapshots(ctx).await;
        let mut combined = enrich_snapshots_for_range(&ctx.store, snaps, norm_range);
        if let Ok(nodes) = ctx.store.list_paired_nodes() {
            for node in nodes {
                let (node_checked, mut node_svcs) =
                    paired_node_services(ctx, &node, norm_range).await;
                if node_checked > checked_at {
                    checked_at = node_checked;
                }
                combined.append(&mut node_svcs);
            }
        }
        return ServiceSnapshotsResult {
            checked_at,
            range: norm_range.to_string(),
            services: combined,
        };
    }

    let host_match = if raw.is_empty() {
        None
    } else {
        match try_resolve_host(ctx, Some(raw)) {
            Some(HostTarget::Paired(node)) => {
                let (checked_at, services) = paired_node_services(ctx, &node, norm_range).await;
                return ServiceSnapshotsResult {
                    checked_at,
                    range: norm_range.to_string(),
                    services,
                };
            }
            Some(HostTarget::Local) => Some(ctx.config.local_host_name()),
            Some(HostTarget::Beszel(b)) => Some(b.name),
            None => Some(raw.to_string()),
        }
    };

    let (checked_at, snaps) = get_local_raw_snapshots(ctx).await;
    let filtered = filter_snapshots_by_host(snaps, host_match.as_deref());
    let enriched = enrich_snapshots_for_range(&ctx.store, filtered, norm_range);
    ServiceSnapshotsResult {
        checked_at,
        range: norm_range.to_string(),
        services: enriched,
    }
}

/// Formatted multi-range SLA overview JSON used by CLI `status`, MCP `get_services_status`,
/// and `triage_incident`.
pub async fn get_services_overview(
    ctx: &AppContext,
    host: Option<&str>,
    range: &str,
    incidents_only: bool,
) -> Value {
    let norm_range = normalize_service_range(Some(range));
    let snaps = service_snapshots(ctx, host, Some(norm_range)).await;

    let detailed: Vec<Value> = snaps
        .services
        .iter()
        .map(|s| format_service_overview_item(s, norm_range))
        .collect();
    let total = detailed.len();
    let up = detailed
        .iter()
        .filter(|d| d["status"].as_str() == Some("up"))
        .count();
    let warn = detailed
        .iter()
        .filter(|d| d["status"].as_str() == Some("warn"))
        .count();
    let down = detailed
        .iter()
        .filter(|d| d["status"].as_str() == Some("down"))
        .count();
    let with_incidents = detailed
        .iter()
        .filter(|d| {
            d["incidents"]
                .as_array()
                .map(|a| !a.is_empty())
                .unwrap_or(false)
        })
        .count();

    let out_services: Vec<Value> = if incidents_only {
        detailed
            .into_iter()
            .filter(|d| {
                d["status"].as_str() != Some("up")
                    || d["incidents"]
                        .as_array()
                        .map(|a| !a.is_empty())
                        .unwrap_or(false)
            })
            .collect()
    } else {
        detailed
    };

    json!({
        "range": norm_range,
        "summary": {
            "total": total,
            "up": up,
            "warn": warn,
            "down": down,
            "withIncidentsInRange": with_incidents,
        },
        "services": out_services,
    })
}

/// Returns effective service definitions (config + drop-ins + container/Pod label-discovered)
/// stripped of `_sourceFile`.
pub async fn service_definitions(
    ctx: &AppContext,
    host: Option<&str>,
) -> Result<ServiceDefinitionsResult> {
    if let Some(HostTarget::Paired(node)) = try_resolve_host(ctx, host) {
        let res = call_node_rpc(
            ctx,
            &node.id,
            "list_services",
            json!({}),
            NODE_SERVICE_RPC_TIMEOUT_MS,
        )
        .await?;
        let defs_val = res
            .get("definitions")
            .or_else(|| res.get("services"))
            .ok_or_else(|| {
                anyhow!(
                    "Invalid list_services response from node \"{}\": missing definitions",
                    node.name
                )
            })?;
        let definitions: Vec<ServiceDef> =
            serde_json::from_value::<Vec<ServiceDef>>(defs_val.clone())
                .map_err(|e| {
                    anyhow!(
                        "Invalid list_services payload from node \"{}\": {e}",
                        node.name
                    )
                })?
                .into_iter()
                .map(|d| d.without_source_file())
                .collect();
        let interval_seconds = res
            .get("interval_seconds")
            .and_then(|v| v.as_u64())
            .unwrap_or(30);
        return Ok(ServiceDefinitionsResult {
            host: node.name,
            is_paired: true,
            interval_seconds,
            definitions,
        });
    }

    let (interval_seconds, definitions) = if let Some(local) = &ctx.local {
        local.probes.definitions_with_interval(&ctx.config).await
    } else {
        let (interval, defs) = load_effective_service_definitions(&ctx.config).await;
        (
            interval,
            defs.into_iter().map(|d| d.without_source_file()).collect(),
        )
    };

    Ok(ServiceDefinitionsResult {
        host: ctx.config.local_host_name(),
        is_paired: false,
        interval_seconds,
        definitions,
    })
}

pub async fn discover_services(
    ctx: &AppContext,
    host: Option<&str>,
    filter: DiscoverFilter,
) -> Result<DiscoverServicesResult> {
    let (host_name, raw) = if let Some(HostTarget::Paired(node)) = try_resolve_host(ctx, host) {
        let res = call_node_rpc(
            ctx,
            &node.id,
            "discover_services",
            json!({}),
            NODE_SERVICE_RPC_TIMEOUT_MS,
        )
        .await?;
        (node.name, res)
    } else {
        let defs = service_definitions(ctx, None).await?.definitions;
        let blob = serde_json::to_string(&defs).unwrap_or_default();
        (
            ctx.config.local_host_name(),
            discover_local_services(&blob).await,
        )
    };

    let scanned_at = raw
        .get("scannedAt")
        .and_then(|v| v.as_i64())
        .unwrap_or_else(|| Utc::now().timestamp_millis());
    let candidates_val = raw.get("candidates").ok_or_else(|| {
        anyhow!("Invalid discover_services response from host \"{host_name}\": missing candidates")
    })?;
    let mut candidates: Vec<DiscoverCandidate> = serde_json::from_value(candidates_val.clone())
        .map_err(|e| anyhow!("Invalid discover_services payload from host \"{host_name}\": {e}"))?;

    if let Some(kind) = filter
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        candidates.retain(|c| c.kind == kind);
    }
    if filter.unmonitored_only {
        candidates.retain(|c| !c.already_monitored);
    }

    Ok(DiscoverServicesResult {
        host: host_name,
        scanned_at,
        candidates,
    })
}

pub async fn test_service(
    ctx: &AppContext,
    host: Option<&str>,
    mut def: ServiceDef,
) -> Result<ProbeOutcome> {
    if let Some(HostTarget::Paired(node)) = try_resolve_host(ctx, host) {
        def.host = Some("local".to_string());
        let params = serde_json::to_value(&def)?;
        let res = call_node_rpc(
            ctx,
            &node.id,
            "test_service",
            params,
            NODE_SERVICE_RPC_TIMEOUT_MS,
        )
        .await?;
        let outcome: ProbeOutcome = serde_json::from_value(res)?;
        return Ok(outcome);
    }

    let has_checks = def
        .checks
        .as_ref()
        .is_some_and(|cs| cs.iter().any(|c| !c.check_type.trim().is_empty()));
    let has_type = !def.svc_type.as_deref().unwrap_or("").trim().is_empty();
    if has_checks || !has_type {
        def.svc_type = Some("composite".to_string());
    }
    Ok(test_service_definition(&ctx.http, &ctx.config, &def).await)
}

pub async fn save_service(
    ctx: &AppContext,
    host: Option<&str>,
    mut def: ServiceDef,
    verify: SaveVerifyMode,
    range: Option<&str>,
) -> Result<SaveServiceResult> {
    let norm_range = normalize_service_range(range);

    if let Some(HostTarget::Paired(node)) = try_resolve_host(ctx, host) {
        def.host = Some("local".to_string());
        let params = serde_json::to_value(&def)?;
        let res = call_node_rpc(
            ctx,
            &node.id,
            "upsert_service",
            params,
            NODE_SERVICE_RPC_TIMEOUT_MS,
        )
        .await?;
        let services =
            sync_paired_node_services(ctx, &node, &res, norm_range, Utc::now().timestamp_millis())
                .await;
        let saved_def = res
            .get("saved")
            .cloned()
            .and_then(|v| serde_json::from_value::<ServiceDef>(v).ok())
            .map(|d| d.without_source_file());
        return Ok(SaveServiceResult {
            saved: true,
            service: saved_def,
            file: None,
            probe_result: None,
            range: norm_range.to_string(),
            services,
        });
    }

    // Validate & normalize once before any pre-save probe or disk write.
    let clean = normalize_service_def(&def)?;
    let probe_result = if verify != SaveVerifyMode::Skip {
        let probe = test_service_definition(&ctx.http, &ctx.config, &clean).await;
        if probe.status == "down" && verify == SaveVerifyMode::RequireHealthy {
            return Ok(SaveServiceResult {
                saved: false,
                service: None,
                file: None,
                probe_result: Some(probe),
                range: norm_range.to_string(),
                services: Vec::new(),
            });
        }
        Some(probe)
    } else {
        None
    };

    let saved = save_dropin_service(&ctx.config, &clean)?;
    let file = saved.source_file.clone();
    let services = if ctx.local.is_some() {
        refresh_local_and_snapshot(ctx, host, norm_range)
            .await
            .services
    } else {
        Vec::new()
    };

    Ok(SaveServiceResult {
        saved: true,
        service: Some(saved.without_source_file()),
        file,
        probe_result,
        range: norm_range.to_string(),
        services,
    })
}

pub async fn remove_service(
    ctx: &AppContext,
    host: Option<&str>,
    id: &str,
    range: Option<&str>,
) -> Result<RemoveServiceResult> {
    let norm_range = normalize_service_range(range);

    if let Some(HostTarget::Paired(node)) = try_resolve_host(ctx, host) {
        let res = call_node_rpc(
            ctx,
            &node.id,
            "remove_service",
            json!({ "id": id }),
            NODE_SERVICE_RPC_TIMEOUT_MS,
        )
        .await?;
        if res.get("deleted").and_then(|v| v.as_bool()) != Some(true) {
            return Ok(RemoveServiceResult {
                deleted: false,
                file: None,
                is_paired: true,
                range: norm_range.to_string(),
                services: Vec::new(),
            });
        }
        let services =
            sync_paired_node_services(ctx, &node, &res, norm_range, Utc::now().timestamp_millis())
                .await;
        let file = res.get("file").and_then(|v| v.as_str()).map(String::from);
        return Ok(RemoveServiceResult {
            deleted: true,
            file,
            is_paired: true,
            range: norm_range.to_string(),
            services,
        });
    }

    let del = delete_dropin_service(&ctx.config, id);
    if !del.deleted {
        return Ok(RemoveServiceResult {
            deleted: false,
            file: del.file,
            is_paired: false,
            range: norm_range.to_string(),
            services: Vec::new(),
        });
    }

    let services = if ctx.local.is_some() {
        refresh_local_and_snapshot(ctx, host, norm_range)
            .await
            .services
    } else {
        Vec::new()
    };

    Ok(RemoveServiceResult {
        deleted: true,
        file: del.file,
        is_paired: false,
        range: norm_range.to_string(),
        services,
    })
}

pub async fn refresh_services(
    ctx: &AppContext,
    host: Option<&str>,
    range: Option<&str>,
) -> Result<ServiceSnapshotsResult> {
    let norm_range = normalize_service_range(range);

    if let Some(HostTarget::Paired(node)) = try_resolve_host(ctx, host) {
        let rpc_res = call_node_rpc(
            ctx,
            &node.id,
            "refresh_services",
            json!({}),
            NODE_SERVICE_RPC_TIMEOUT_MS,
        )
        .await?;
        let checked_at = rpc_res
            .get("checkedAt")
            .and_then(|v| v.as_i64())
            .unwrap_or_else(|| Utc::now().timestamp_millis());
        let services =
            sync_paired_node_services(ctx, &node, &rpc_res, norm_range, checked_at).await;
        return Ok(ServiceSnapshotsResult {
            checked_at,
            range: norm_range.to_string(),
            services,
        });
    }

    Ok(refresh_local_and_snapshot(ctx, host, norm_range).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerts::engine::AlertEngine;
    use crate::app::context::{HubRuntime, LocalRuntime};
    use crate::config::{set_env_file_value, test_config};
    use crate::fleet::registry::NodeRegistry;
    use crate::fleet::CompletePairingInput;
    use crate::host::collector::LocalCollector;
    use crate::services::definitions::AtomicCheckDef;
    use crate::services::scheduler::ProbeScheduler;
    use crate::store::MonitorStore;
    use rusqlite::Connection;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Notify;

    #[tokio::test]
    async fn service_snapshots_host_filtering_covers_all_cases() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((_s, _)) = listener.accept().await else {
                    break;
                };
            }
        });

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

        // Seed Beszel DB with NAS-Box
        std::fs::create_dir_all(cfg.beszel_db_path.parent().unwrap()).unwrap();
        let conn = Connection::open(&cfg.beszel_db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE systems (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                host TEXT NOT NULL,
                port TEXT NOT NULL,
                status TEXT,
                info TEXT,
                created TEXT NOT NULL DEFAULT ''
            );
            INSERT INTO systems (id, name, host, port, status, info, created) VALUES
                ('bz-nas', 'NAS-Box', '192.168.1.99', '45876', 'up', '{}', '2025-01-01 00:00:01Z');",
        )
        .unwrap();

        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let http = reqwest::Client::new();
        let probes = ProbeScheduler::new();
        let fleet = NodeRegistry::new();
        let alerts = AlertEngine::new(http.clone(), cfg.clone(), store.clone());

        // Pair sub-node Sub-Studio and register its service snapshot
        let tok = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
        let paired = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code,
                    name: Some("Sub-Studio".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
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
                        uptime_24h: 100.0,
                        range: None,
                        uptime_pct: None,
                        strip: vec![],
                        buckets: None,
                    }],
                    checked_at: Some(now),
                },
            )
            .await;

        let ctx = AppContext::hub(
            cfg.clone(),
            store.clone(),
            http.clone(),
            LocalRuntime {
                collector: LocalCollector::new(),
                probes: Arc::clone(&probes),
            },
            HubRuntime {
                fleet: Arc::clone(&fleet),
                alerts: Arc::clone(&alerts),
                boot_meta: crate::version::get_build_meta(&cfg.data_dir),
            },
        );
        probes.refresh_now(&http, &cfg, &store).await;

        let ids = |res: ServiceSnapshotsResult| -> Vec<String> {
            let mut v: Vec<String> = res.services.into_iter().map(|s| s.id).collect();
            v.sort();
            v
        };

        // 1. Empty -> all local scheduler snapshots (includes NAS probed locally, not paired node)
        assert_eq!(
            ids(service_snapshots(&ctx, None, Some("24h")).await),
            vec!["svc-local", "svc-nas"]
        );
        assert_eq!(
            ids(service_snapshots(&ctx, Some(""), Some("24h")).await),
            vec!["svc-local", "svc-nas"]
        );

        // 2. local / localhost / 127.0.0.1 / local host name -> local host ONLY
        for local_alias in ["local", "localhost", "127.0.0.1", "Hub-Mac", "hub-mac"] {
            assert_eq!(
                ids(service_snapshots(&ctx, Some(local_alias), Some("24h")).await),
                vec!["svc-local"],
                "alias={local_alias} should filter strictly to local host"
            );
        }

        // 3. all -> all local scheduler snapshots + all paired nodes
        assert_eq!(
            ids(service_snapshots(&ctx, Some("all"), Some("24h")).await),
            vec!["svc-local", "svc-nas", "svc-sub"]
        );

        // 4. Paired sub-node (by name or id)
        assert_eq!(
            ids(service_snapshots(&ctx, Some("Sub-Studio"), Some("24h")).await),
            vec!["svc-sub"]
        );
        assert_eq!(
            ids(service_snapshots(&ctx, Some(&paired.node_id), Some("24h")).await),
            vec!["svc-sub"]
        );

        // 5. Other host (Beszel/NAS by name or id)
        assert_eq!(
            ids(service_snapshots(&ctx, Some("NAS-Box"), Some("24h")).await),
            vec!["svc-nas"]
        );
        assert_eq!(
            ids(service_snapshots(&ctx, Some("bz-nas"), Some("24h")).await),
            vec!["svc-nas"]
        );

        // 6. Unrecognized host -> empty (must NOT fall back to local)
        assert!(service_snapshots(&ctx, Some("unknown-ghost"), Some("24h"))
            .await
            .services
            .is_empty());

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
        let ctx = AppContext::hub(
            cfg.clone(),
            store.clone(),
            http.clone(),
            LocalRuntime {
                collector: LocalCollector::new(),
                probes: Arc::clone(&probes),
            },
            HubRuntime {
                fleet: NodeRegistry::new(),
                alerts: AlertEngine::new(http.clone(), cfg.clone(), store.clone()),
                boot_meta: crate::version::get_build_meta(&cfg.data_dir),
            },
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
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((_s, _)) = listener.accept().await else {
                    break;
                };
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let fleet = NodeRegistry::new();

        // Pair an offline sub-node named "Sub-Mac"
        let tok = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
        fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code,
                    name: Some("Sub-Mac".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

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

        let tok = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
        let paired = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code,
                    name: Some("Bad-Node".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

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
                        };
                        fleet_c.resolve_rpc_result(&node_id_c, resp).await;
                    }
                    crate::fleet::RpcStreamMsg::Close => break,
                }
            }
        });

        let boot_meta = crate::version::get_build_meta(&cfg.data_dir);
        let ctx = AppContext::hub(
            cfg,
            store,
            http,
            LocalRuntime {
                collector: LocalCollector::new(),
                probes: ProbeScheduler::new(),
            },
            HubRuntime {
                fleet: Arc::clone(&fleet),
                alerts,
                boot_meta,
            },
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
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((_s, _)) = listener.accept().await else {
                    break;
                };
            }
        });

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
        let outcome = test_service(&ctx, None, def).await.unwrap();
        assert_eq!(outcome.status, "up");

        // When both checks and type are absent, treat as composite (not empty unknown type)
        let empty = ServiceDef {
            id: "empty".to_string(),
            name: "Empty".to_string(),
            ..Default::default()
        };
        let empty_outcome = test_service(&ctx, None, empty).await.unwrap();
        assert_eq!(empty_outcome.summary, "未知探针类型: composite");

        srv.abort();
    }
}
