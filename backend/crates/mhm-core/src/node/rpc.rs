use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use crate::app::context::AppContext;
use crate::app::doctor::run_doctor;
use crate::app::error::{AppError, AppResult};
use crate::app::log_sources::list_log_sources;
use crate::app::services::{
    discover_services, refresh_services, remove_service, save_service, service_definitions,
    test_service, DiscoverFilter, SaveVerifyMode,
};
use crate::app::workloads::filter_and_sort_workloads;
use crate::config::{should_skip_launchd, NodeRoleConfig};
use crate::deploy::job::read_update_job_state;
use crate::deploy::launchd;
use crate::deploy::paths::DeployPaths;
use crate::deploy::plist::LABEL_VECTOR;
use crate::deploy::release::check_for_updates;
use crate::deploy::update::start_background_web_update;
use crate::deploy::vector::{retarget_managed_vector_configs, VectorRetargetIntent};
use crate::fleet::{RpcRequest, RpcResponse};
use crate::host::workloads::{sample_all_host_processes, sample_docker_containers};
use crate::hub_client::build_hub_headers;
use crate::node::agent::{collect_node_service_snapshots, push_telemetry, NodeAgentState};
use crate::node::membership::{leave_hub, save_node_config};
use crate::services::definitions::ServiceDef;
use crate::services::scheduler::LocalServiceSnapshots;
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
) -> LocalServiceSnapshots {
    let app_c = Arc::clone(app);
    let n = node.clone();
    tokio::spawn(async move {
        push_telemetry(&app_c, &n).await;
    });
    collect_node_service_snapshots(app).await
}

fn attach_services_meta(mut obj: Value, s: LocalServiceSnapshots) -> Value {
    if let Some(map) = obj.as_object_mut() {
        map.insert("intervalSeconds".into(), json!(s.interval_seconds));
        map.insert("configIssues".into(), json!(s.config_issues));
        map.insert("services".into(), json!(s.snapshots));
    }
    obj
}

pub(super) async fn dispatch_rpc(app: Arc<AppContext>, agent: NodeAgentState, rpc_req: RpcRequest) {
    let cur_node = agent.node_state.read().await.clone();
    let params = &rpc_req.params;
    let mut after_rotate: Option<NodeRoleConfig> = None;
    let mut trigger_unpair = false;

    let outcome: AppResult<Value> = match rpc_req.method.as_str() {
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
                "configIssues": r.config_issues,
                "services": r.definitions,
            })
        }),
        "test_service" => match serde_json::from_value::<ServiceDef>(params.clone()) {
            Ok(def) => test_service(&app, None, def).await.map(|out| json!(out)),
            Err(e) => Err(AppError::invalid_input(format!("无效的服务定义：{e}"))),
        },
        "upsert_service" => match serde_json::from_value::<ServiceDef>(params.clone()) {
            Ok(def) => match save_service(&app, None, def, SaveVerifyMode::Skip, None).await {
                Ok(res) => {
                    let s = push_and_raw_services(&app, &cur_node).await;
                    Ok(attach_services_meta(json!({ "saved": res.service }), s))
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(AppError::invalid_input(format!("无效的服务定义：{e}"))),
        },
        "remove_service" => {
            let id = params.get("id").and_then(|v| v.as_str()).unwrap_or("");
            match remove_service(&app, None, id, None).await {
                Ok(res) => {
                    let s = push_and_raw_services(&app, &cur_node).await;
                    Ok(attach_services_meta(
                        json!({ "deleted": res.deleted, "file": res.file }),
                        s,
                    ))
                }
                Err(e) => Err(e),
            }
        }
        "refresh_services" => match refresh_services(&app, None, None).await {
            Ok(_) => {
                let s = push_and_raw_services(&app, &cur_node).await;
                let checked_at = s.checked_at;
                Ok(attach_services_meta(json!({ "checkedAt": checked_at }), s))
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
                Err(e) => Err(AppError::invalid_input(e.to_string())),
            }
        }
        "rotate_token" => {
            let new_tok = params
                .get("newToken")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if new_tok.is_empty() {
                Err(AppError::invalid_input("newToken required"))
            } else {
                let mut next = cur_node.clone();
                next.node_token = new_tok.to_string();
                match save_node_config(&app.config, &next) {
                    Err(err) => {
                        tracing::warn!("rotate_token: failed to write node.env: {err}");
                        Err(AppError::Internal(anyhow::anyhow!(
                            "写入 node.env 失败：{err}"
                        )))
                    }
                    Ok(()) => {
                        let vec_report = retarget_managed_vector_configs(
                            &app.config,
                            &DeployPaths::from_home(),
                            VectorRetargetIntent::SyncHub(&next),
                            &[next.hub_url.as_str()],
                            true,
                        )
                        .await;
                        for ve in &vec_report.errors {
                            tracing::warn!(
                                "rotate_token: failed to update {}: {}",
                                ve.file,
                                ve.error
                            );
                        }
                        after_rotate = Some(next);
                        Ok(json!({
                            "rotated": true,
                            "vectorErrors": vec_report.errors,
                        }))
                    }
                }
            }
        }
        "unpair" => {
            trigger_unpair = true;
            Ok(json!({ "unpaired": true }))
        }
        other => Err(AppError::unsupported(format!(
            "Unsupported RPC method: {other}"
        ))),
    };

    let rpc_res = match outcome {
        Ok(val) => RpcResponse {
            id: rpc_req.id,
            ok: true,
            result: Some(val),
            error: None,
            error_kind: None,
        },
        Err(err) => RpcResponse {
            id: rpc_req.id,
            ok: false,
            result: None,
            error: Some(err.to_string()),
            error_kind: Some(err.to_rpc_error_kind()),
        },
    };
    post_rpc_result(&app.http, &cur_node, &rpc_res).await;

    if let Some(next_cfg) = after_rotate {
        let cfg_c = app.config.clone();
        let ns_c = Arc::clone(&agent.node_state);
        let rn_c = Arc::clone(&agent.reconnect_notify);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            if !should_skip_launchd(false, &cfg_c.config_dir) {
                let _ = launchd::kickstart_ok(LABEL_VECTOR).await;
            }
            *ns_c.write().await = next_cfg;
            rn_c.notify_waiters();
        });
    } else if trigger_unpair {
        let skip = should_skip_launchd(false, &app.config.config_dir);
        match leave_hub(&app.config, skip).await {
            Ok(leave_res) => {
                for ve in &leave_res.vector_errors {
                    tracing::warn!("remote unpair: failed to clean {}: {}", ve.file, ve.error);
                }
                for w in &leave_res.unmanaged_warnings {
                    tracing::warn!(
                        "remote unpair: unmanaged config {w} still references old Hub URL"
                    );
                }
            }
            Err(err) => {
                tracing::error!(
                    "remote unpair: failed to remove node.env or clean local state: {err}"
                );
            }
        }
        agent.stopped.store(true, Ordering::SeqCst);
        agent.reconnect_notify.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use crate::deploy::vector::NODE_VECTOR_HEADER;
    use crate::host::collector::LocalCollector;
    use crate::services::scheduler::ProbeScheduler;
    use crate::store::MonitorStore;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::{Mutex, Notify, RwLock};

    #[tokio::test]
    async fn subnode_rotate_token_aborts_when_node_env_write_fails() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = Arc::new(Mutex::new(None::<Value>));
        let recv_c = Arc::clone(&received);
        let srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                if let Some((_, body)) = text.split_once("\r\n\r\n") {
                    *recv_c.lock().await = serde_json::from_str(body).ok();
                }
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await;
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::create_dir_all(&cfg.config_dir).unwrap();
        let node = NodeRoleConfig {
            hub_url: format!("http://127.0.0.1:{port}"),
            node_id: "node-1".into(),
            node_name: "sub-mac".into(),
            node_token: "old_tok_123".into(),
            cf_client_id: None,
            cf_client_secret: None,
        };
        save_node_config(&cfg, &node).unwrap();
        let vec_yaml = format!(
            "{NODE_VECTOR_HEADER}\nsinks:\n  hub_logs:\n    type: http\n    inputs: [normalize_host]\n    uri: http://127.0.0.1:{port}/api/node/logs/ingest\n    auth:\n      strategy: bearer\n      token: old_tok_123\n"
        );
        std::fs::write(cfg.vector_config_file(), &vec_yaml).unwrap();

        // Open store BEFORE making config_dir read-only so only node.env write fails
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        std::fs::set_permissions(&cfg.config_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let app = Arc::new(AppContext::node(
            cfg.clone(),
            store,
            reqwest::Client::new(),
            LocalCollector::new(),
            ProbeScheduler::new_node("sub-mac".into()),
        ));
        let agent = NodeAgentState {
            node_state: Arc::new(RwLock::new(node.clone())),
            stopped: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            reconnect_notify: Arc::new(Notify::new()),
        };

        dispatch_rpc(
            app,
            agent.clone(),
            RpcRequest {
                id: "rpc-1".into(),
                method: "rotate_token".into(),
                params: json!({ "newToken": "new_tok_999" }),
            },
        )
        .await;

        std::fs::set_permissions(&cfg.config_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        srv.await.unwrap();

        let rpc_resp = received.lock().await.clone().expect("rpc response posted");
        assert_eq!(rpc_resp["ok"], false);
        assert!(rpc_resp["error"]
            .as_str()
            .unwrap_or("")
            .contains("node.env"));
        assert_eq!(agent.node_state.read().await.node_token, "old_tok_123");
        assert_eq!(
            std::fs::read_to_string(cfg.vector_config_file()).unwrap(),
            vec_yaml
        );
    }
}
