use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::app::context::AppContext;
use crate::app::error::{AppError, AppResult};
use crate::app::hosts::{resolve_host, HostTarget};
use crate::app::nodes::{call_node_rpc, call_readonly_node_rpc, list_managed_hosts};
use crate::deploy::release::check_for_updates;
use crate::fleet::FleetRpcError;
use crate::logs::{query_logs, LogQueryParams};
use crate::version::compare_semver;

fn compare_tag_newer(current: Option<&str>, target: &str) -> bool {
    let Some(cur) = current.filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    compare_semver(target, cur).is_gt()
}

pub async fn check_updates(
    ctx: &AppContext,
    host: Option<&str>,
    force: bool,
    include_nodes: bool,
) -> AppResult<Value> {
    let raw = host.map(str::trim).filter(|s| !s.is_empty());
    let effective_include_nodes = if raw.is_some_and(|h| h.eq_ignore_ascii_case("all")) {
        true
    } else {
        match resolve_host(ctx, raw)? {
            HostTarget::Local => include_nodes,
            HostTarget::Paired(paired) => {
                return call_readonly_node_rpc(
                    ctx,
                    &paired.id,
                    "check_updates",
                    json!({ "force": force }),
                )
                .await;
            }
            HostTarget::Beszel(b) => {
                return Err(AppError::beszel_unsupported(&b.name, "检查更新"));
            }
        }
    };
    let hub_check = check_for_updates(&ctx.http, &ctx.config, force, None).await;
    let mut val = json!(&hub_check);
    if !effective_include_nodes {
        return Ok(val);
    }
    let hosts = list_managed_hosts(ctx).await;
    let target_tag = hub_check
        .latest
        .as_ref()
        .map(|r| r.tag.clone())
        .unwrap_or_else(|| hub_check.current.tag.clone());
    let nodes: Vec<Value> = hosts
        .into_iter()
        .filter(|h| h.source.as_deref() == Some("paired"))
        .map(|n| {
            let upd = compare_tag_newer(n.agent_version.as_deref(), &target_tag);
            json!({
                "id": n.id,
                "name": n.name,
                "status": n.status,
                "agentVersion": n.agent_version,
                "latestTag": target_tag,
                "updateAvailable": upd,
            })
        })
        .collect();
    val["nodes"] = json!(nodes);
    Ok(val)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedNodeUpdateStatus {
    pub node_id: String,
    pub node_name: String,
    pub status: String,
    pub agent_version: String,
    pub rpc_connected: bool,
    pub legacy_node: bool,
    pub job: Value,
}

pub async fn get_paired_node_update_status(
    ctx: &AppContext,
    node_id: &str,
) -> AppResult<PairedNodeUpdateStatus> {
    let Some(node) = ctx
        .store
        .find_paired_node(node_id)
        .map_err(AppError::Internal)?
    else {
        return Err(FleetRpcError::NotFound(node_id.to_string()).into());
    };

    let hosts = list_managed_hosts(ctx).await;
    let live = hosts.iter().find(|h| h.id == node_id);
    let status = live
        .map(|h| h.status.clone())
        .unwrap_or_else(|| node.status.clone());
    let agent_version = live
        .and_then(|h| h.agent_version.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| node.agent.agent_version.clone());
    let live_rpc_connected = live.and_then(|h| h.rpc_connected).unwrap_or(false);

    let mut rpc_connected = false;
    let mut legacy_node = false;
    let mut job = Value::Null;

    if live_rpc_connected {
        match call_node_rpc(ctx, node_id, "get_update_status", json!({}), 4_000).await {
            Ok(val) => {
                rpc_connected = true;
                job = val.get("job").cloned().unwrap_or(Value::Null);
            }
            Err(err) if err.to_string().contains("Unsupported RPC method") => {
                // Legacy v1.3.x node: fall back to VictoriaLogs updater entries.
                rpc_connected = true;
                legacy_node = true;
                job = query_logs(
                    &ctx.http,
                    &ctx.config,
                    &LogQueryParams {
                        host: Some(&node.name),
                        service: Some("updater"),
                        level: None,
                        source_type: None,
                        q: None,
                        since: Some("15m"),
                        limit: Some(5),
                    },
                )
                .await
                .ok()
                .and_then(|resp| {
                    resp.entries.into_iter().find_map(|entry| {
                        let parsed = serde_json::from_str::<Value>(entry.msg.trim()).ok()?;
                        if parsed.get("phase").is_some() && parsed.get("jobId").is_some() {
                            Some(parsed)
                        } else {
                            None
                        }
                    })
                })
                .unwrap_or(Value::Null);
            }
            Err(_) => {}
        }
    }

    Ok(PairedNodeUpdateStatus {
        node_id: node.id,
        node_name: node.name,
        status,
        agent_version,
        rpc_connected,
        legacy_node,
        job,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerts::engine::AlertEngine;
    use crate::app::context::{HubRuntime, LocalRuntime};
    use crate::config::test_config;
    use crate::fleet::registry::NodeRegistry;
    use crate::fleet::{CompletePairingInput, RpcResponse, RpcStreamMsg};
    use crate::host::collector::LocalCollector;
    use crate::services::scheduler::ProbeScheduler;
    use crate::store::MonitorStore;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn paired_node_update_status_covers_online_offline_and_legacy_fallback() {
        // Mock VictoriaLogs server returning a legacy v1.3.x updater JSON entry
        let vl_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let vl_base = format!("http://{}", vl_listener.local_addr().unwrap());
        let vl_srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = vl_listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let body = serde_json::json!({
                        "_time": "2026-01-01T00:00:00Z",
                        "host": "sub-legacy",
                        "service": "updater",
                        "level": "info",
                        "_msg": "{\"jobId\":\"job-13\",\"phase\":\"downloading\",\"progress\":45}"
                    })
                    .to_string()
                        + "\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let mut cfg = test_config(dir.path());
        cfg.victoria_logs_url = vl_base;
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let http = reqwest::Client::new();
        let fleet = NodeRegistry::new();
        let alerts = AlertEngine::new(http.clone(), cfg.clone(), store.clone());
        let ctx = AppContext::hub(
            cfg.clone(),
            store.clone(),
            http,
            LocalRuntime {
                collector: LocalCollector::new(),
                probes: ProbeScheduler::new(),
            },
            HubRuntime {
                fleet: Arc::clone(&fleet),
                alerts,
                boot_meta: crate::version::get_build_meta(&cfg.data_dir),
            },
        );

        let pair = |name: &str| {
            let f = Arc::clone(&fleet);
            let c = cfg.clone();
            let s = store.clone();
            let n = name.to_string();
            async move {
                let tok = f.create_pairing_token(&s, "", Some(15)).unwrap();
                f.complete_pairing(
                    &c,
                    &s,
                    CompletePairingInput {
                        token: tok.code,
                        name: Some(n),
                        agent_version: Some("v2.0.3".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
            }
        };

        let online = pair("sub-online").await;
        let offline = pair("sub-offline").await;
        let legacy = pair("sub-legacy").await;

        // 1. Offline node -> rpcConnected=false, legacyNode=false, job=null
        let st_off = get_paired_node_update_status(&ctx, &offline.node_id)
            .await
            .unwrap();
        assert_eq!(st_off.node_id, offline.node_id);
        assert!(!st_off.rpc_connected);
        assert!(!st_off.legacy_node);
        assert!(st_off.job.is_null());

        // 2. Online node responding to get_update_status RPC
        let (sid_on, mut rx_on) = fleet.register_rpc_stream(&online.node_id).await;
        let f_on = Arc::clone(&fleet);
        let id_on = online.node_id.clone();
        let r_on = tokio::spawn(async move {
            if let Some(RpcStreamMsg::Request(req)) = rx_on.recv().await {
                f_on.resolve_rpc_result(
                    &id_on,
                    RpcResponse {
                        id: req.id,
                        ok: true,
                        result: Some(
                            json!({ "job": { "jobId": "job-on", "phase": "restarting" } }),
                        ),
                        error: None,
                        error_kind: None,
                    },
                )
                .await;
            }
        });
        let st_on = get_paired_node_update_status(&ctx, &online.node_id)
            .await
            .unwrap();
        assert!(st_on.rpc_connected);
        assert!(!st_on.legacy_node);
        assert_eq!(st_on.job["jobId"], "job-on");
        assert_eq!(st_on.job["phase"], "restarting");
        fleet.unregister_rpc_stream(&online.node_id, &sid_on).await;
        r_on.abort();

        // 3. Legacy v1.3.x node returning Unsupported RPC method -> falls back to VictoriaLogs
        let (sid_leg, mut rx_leg) = fleet.register_rpc_stream(&legacy.node_id).await;
        let f_leg = Arc::clone(&fleet);
        let id_leg = legacy.node_id.clone();
        let r_leg = tokio::spawn(async move {
            if let Some(RpcStreamMsg::Request(req)) = rx_leg.recv().await {
                f_leg
                    .resolve_rpc_result(
                        &id_leg,
                        RpcResponse {
                            id: req.id,
                            ok: false,
                            result: None,
                            error: Some("Unsupported RPC method: get_update_status".into()),
                            error_kind: None,
                        },
                    )
                    .await;
            }
        });
        let st_leg = get_paired_node_update_status(&ctx, &legacy.node_id)
            .await
            .unwrap();
        assert!(st_leg.rpc_connected);
        assert!(st_leg.legacy_node);
        assert_eq!(st_leg.job["jobId"], "job-13");
        assert_eq!(st_leg.job["phase"], "downloading");
        fleet.unregister_rpc_stream(&legacy.node_id, &sid_leg).await;
        r_leg.abort();

        // Unknown node -> AppError::NotFound
        assert!(matches!(
            get_paired_node_update_status(&ctx, "node-missing").await,
            Err(AppError::NotFound(_))
        ));

        vl_srv.abort();
    }
}
