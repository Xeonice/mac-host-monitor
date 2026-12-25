use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use crate::app::context::AppContext;
use crate::app::doctor::run_doctor;
use crate::app::log_sources::list_log_sources;
use crate::app::services::{
    discover_services, refresh_services, remove_service, save_service, service_definitions,
    test_service, DiscoverFilter, SaveVerifyMode,
};
use crate::app::workloads::filter_and_sort_workloads;
use crate::config::{should_skip_launchd, NodeRoleConfig};
use crate::deploy::job::read_update_job_state;
use crate::deploy::release::check_for_updates;
use crate::deploy::update::start_background_web_update;
use crate::deploy::vector::rotate_managed_dropin_tokens;
use crate::fleet::{RpcRequest, RpcResponse};
use crate::host::workloads::{sample_all_host_processes, sample_docker_containers};
use crate::hub_client::build_hub_headers;
use crate::models::ServiceStatusSnapshot;
use crate::node::agent::{push_telemetry, NodeAgentState};
use crate::node::membership::{leave_hub, render_node_vector_config, save_node_config};
use crate::services::definitions::ServiceDef;
use crate::version::get_build_meta;

async fn post_rpc_result(http: &reqwest::Client, node: &NodeRoleConfig, res: &RpcResponse) {
    let req = build_hub_headers(
        node,
        http.post(format!("{}/api/node/rpc/result", node.hub_url))
            .timeout(Duration::from_secs(10))
            .json(res),
    );
    let _ = req.send().await;
}

async fn push_and_raw_services(
    app: &Arc<AppContext>,
    node: &NodeRoleConfig,
) -> (i64, Vec<ServiceStatusSnapshot>) {
    let app_c = Arc::clone(app);
    let n = node.clone();
    tokio::spawn(async move {
        push_telemetry(&app_c, &n).await;
    });
    match &app.local {
        Some(local) => local.probes.snapshots_with_checked_at().await,
        None => (0, Vec::new()),
    }
}

pub(super) async fn dispatch_rpc(app: Arc<AppContext>, agent: NodeAgentState, rpc_req: RpcRequest) {
    let cur_node = agent.node_state.read().await.clone();
    let params = &rpc_req.params;
    let mut after_rotate: Option<NodeRoleConfig> = None;
    let mut trigger_unpair = false;

    let outcome: Result<Value> = match rpc_req.method.as_str() {
        "discover_services" => discover_services(&app, None, DiscoverFilter::default())
            .await
            .map(|r| {
                json!({
                    "scannedAt": r.scanned_at,
                    "candidates": r.candidates,
                })
            }),
        "list_services" => service_definitions(&app, None).await.map(|r| {
            json!({
                "interval_seconds": r.interval_seconds,
                "services": r.definitions,
            })
        }),
        "test_service" => {
            let def: ServiceDef = serde_json::from_value(params.clone()).unwrap_or_default();
            test_service(&app, None, def).await.map(|out| json!(out))
        }
        "upsert_service" => match serde_json::from_value::<ServiceDef>(params.clone()) {
            Ok(def) => match save_service(&app, None, def, SaveVerifyMode::Skip, None).await {
                Ok(res) => {
                    let (_, svcs) = push_and_raw_services(&app, &cur_node).await;
                    Ok(json!({
                        "saved": res.service,
                        "services": svcs,
                    }))
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(anyhow!("Invalid service definition: {e}")),
        },
        "remove_service" => {
            let id = params.get("id").and_then(|v| v.as_str()).unwrap_or("");
            match remove_service(&app, None, id, None).await {
                Ok(res) => {
                    let (_, svcs) = push_and_raw_services(&app, &cur_node).await;
                    Ok(json!({
                        "deleted": res.deleted,
                        "file": res.file,
                        "services": svcs,
                    }))
                }
                Err(e) => Err(e),
            }
        }
        "refresh_services" => match refresh_services(&app, None, None).await {
            Ok(_) => {
                let (checked_at, svcs) = push_and_raw_services(&app, &cur_node).await;
                Ok(json!({
                    "checkedAt": checked_at,
                    "services": svcs,
                }))
            }
            Err(e) => Err(e),
        },
        "list_workloads" => {
            let kind = params.get("kind").and_then(|v| v.as_str()).unwrap_or("all");
            let sort_by_memory = params.get("sortBy").and_then(|v| v.as_str()) == Some("memory");
            let sort_by = if sort_by_memory { "memory" } else { "cpu" };
            let query = params.get("query").and_then(|v| v.as_str());
            let limit = params
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(15)
                .clamp(1, 50) as usize;

            let containers = if kind == "all" || kind == "containers" {
                sample_docker_containers().await
            } else {
                Vec::new()
            };
            let processes = if kind == "all" || kind == "processes" {
                sample_all_host_processes().await
            } else {
                Vec::new()
            };
            let filtered =
                filter_and_sort_workloads(containers, processes, query, sort_by_memory, limit);

            Ok(json!({
                "host": cur_node.node_name,
                "sortBy": sort_by,
                "containersTotal": filtered.containers_total,
                "containers": filtered.containers,
                "processesTotal": filtered.processes_total,
                "processes": filtered.processes,
            }))
        }
        "get_doctor" => Ok(run_doctor(&app).await),
        "list_log_sources" => Ok(json!({ "sources": list_log_sources(&app.config) })),
        "check_updates" => {
            let force = params
                .get("force")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let res = check_for_updates(&app.http, &app.config, force, None).await;
            Ok(json!(res))
        }
        "get_update_status" => Ok(json!({
            "current": get_build_meta(&app.config.data_dir),
            "job": read_update_job_state(&app.config.data_dir),
        })),
        "trigger_update" => {
            let ver = params
                .get("version")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match start_background_web_update(&app.http, &app.config, ver).await {
                Ok(res) => Ok(json!(res)),
                Err(e) => Err(e),
            }
        }
        "rotate_token" => {
            let new_tok = params
                .get("newToken")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if new_tok.is_empty() {
                Err(anyhow!("newToken required"))
            } else {
                let mut next = cur_node.clone();
                next.node_token = new_tok.to_string();
                after_rotate = Some(next);
                Ok(json!({ "rotated": true }))
            }
        }
        "unpair" => {
            trigger_unpair = true;
            Ok(json!({ "unpaired": true }))
        }
        other => Err(anyhow!("Unsupported RPC method: {other}")),
    };

    let rpc_res = match outcome {
        Ok(val) => RpcResponse {
            id: rpc_req.id,
            ok: true,
            result: Some(val),
            error: None,
        },
        Err(err) => RpcResponse {
            id: rpc_req.id,
            ok: false,
            result: None,
            error: Some(err.to_string()),
        },
    };
    post_rpc_result(&app.http, &cur_node, &rpc_res).await;

    if let Some(next_cfg) = after_rotate {
        let cfg_c = app.config.clone();
        let ns_c = Arc::clone(&agent.node_state);
        let rn_c = Arc::clone(&agent.reconnect_notify);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let reload_vec = !should_skip_launchd(false, &cfg_c.config_dir);
            let _ = save_node_config(&cfg_c, &next_cfg);
            let _ = rotate_managed_dropin_tokens(&cfg_c, &next_cfg.node_token);
            let _ = render_node_vector_config(&cfg_c, &next_cfg, reload_vec).await;
            *ns_c.write().await = next_cfg;
            rn_c.notify_waiters();
        });
    } else if trigger_unpair {
        let skip = should_skip_launchd(false, &app.config.config_dir);
        let _ = leave_hub(&app.config, skip).await;
        agent.stopped.store(true, Ordering::SeqCst);
        agent.reconnect_notify.notify_one();
    }
}
