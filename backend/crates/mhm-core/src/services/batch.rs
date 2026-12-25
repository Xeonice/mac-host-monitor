use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Duration;

use crate::config::detect_docker_socket;
use crate::deploy::launchd;
use crate::docker::{list_docker_containers, DockerContainerInfo};
use crate::services::definitions::ServiceDef;
use crate::services::labels::json_string_map;
use crate::util::{find_binary, run_cmd_stdout};

#[derive(Debug, Clone)]
pub(super) struct K8sPodSummary {
    pub(super) namespace: String,
    pub(super) name: String,
    pub(super) ready: bool,
    pub(super) waiting_reason: Option<String>,
    pub(super) labels: BTreeMap<String, String>,
    pub(super) annotations: BTreeMap<String, String>,
}

#[derive(Debug, Default)]
pub(super) struct SharedBatchContext {
    pub(super) k8s_ready: bool,
    pub(super) k8s_node_count: usize,
    pub(super) pods: Vec<K8sPodSummary>,
    pub(super) docker_containers: Vec<DockerContainerInfo>,
    pub(super) ts_backend_state: String,
    pub(super) ts_online: bool,
    pub(super) ts_ip: String,
    pub(super) ts_serve_count: usize,
    pub(super) launchctl_loaded: HashMap<String, String>,
}

pub(super) async fn collect_docker_containers(
    docker_socket: Option<&Path>,
) -> Vec<DockerContainerInfo> {
    let Some(sock) = docker_socket else {
        return Vec::new();
    };
    list_docker_containers(sock, Duration::from_secs(3))
        .await
        .unwrap_or_default()
}

pub(super) async fn collect_k8s_state(needs_k8s: bool) -> (bool, usize, Vec<K8sPodSummary>) {
    if !needs_k8s {
        return (false, 0usize, Vec::new());
    }
    let Some(kubectl_bin) = find_binary("kubectl") else {
        return (false, 0usize, Vec::new());
    };
    let (nodes_out, pods_out) = tokio::join!(
        run_cmd_stdout(&kubectl_bin, &["get", "nodes", "-o", "json"], 6000, &[]),
        run_cmd_stdout(
            &kubectl_bin,
            &["get", "pods", "-A", "-o", "json"],
            6000,
            &[]
        ),
    );
    let (Some(nodes_s), Some(pods_s)) = (nodes_out, pods_out) else {
        return (false, 0usize, Vec::new());
    };
    let nodes_val: Value = serde_json::from_str(&nodes_s).unwrap_or(Value::Null);
    let nodes = nodes_val
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let node_count = nodes.len();
    let k8s_ready = !nodes.is_empty()
        && nodes.iter().all(|n| {
            n.get("status")
                .and_then(|s| s.get("conditions"))
                .and_then(|c| c.as_array())
                .map(|conds| {
                    conds.iter().any(|c| {
                        c.get("type").and_then(|v| v.as_str()) == Some("Ready")
                            && c.get("status").and_then(|v| v.as_str()) == Some("True")
                    })
                })
                .unwrap_or(false)
        });

    let pods_val: Value = serde_json::from_str(&pods_s).unwrap_or(Value::Null);
    let pods = pods_val
        .get("items")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .map(|p| {
                    let cs = p
                        .get("status")
                        .and_then(|s| s.get("containerStatuses"))
                        .and_then(|v| v.as_array());
                    let ready = cs
                        .map(|arr| {
                            !arr.is_empty()
                                && arr
                                    .iter()
                                    .all(|c| c.get("ready").and_then(|v| v.as_bool()) == Some(true))
                        })
                        .unwrap_or(false);
                    let waiting_reason = cs.and_then(|arr| {
                        arr.iter().find_map(|c| {
                            c.get("state")
                                .and_then(|st| st.get("waiting"))
                                .and_then(|w| w.get("reason"))
                                .and_then(|v| v.as_str())
                                .map(String::from)
                        })
                    });
                    K8sPodSummary {
                        namespace: p
                            .get("metadata")
                            .and_then(|m| m.get("namespace"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("default")
                            .to_string(),
                        name: p
                            .get("metadata")
                            .and_then(|m| m.get("name"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        ready,
                        waiting_reason,
                        labels: json_string_map(p.get("metadata").and_then(|m| m.get("labels"))),
                        annotations: json_string_map(
                            p.get("metadata").and_then(|m| m.get("annotations")),
                        ),
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    (k8s_ready, node_count, pods)
}

pub(super) async fn collect_shared_batch(services: &[ServiceDef]) -> SharedBatchContext {
    let docker_socket = detect_docker_socket();
    let needs_k8s = services.iter().any(|s| {
        matches!(
            s.svc_type.as_deref(),
            Some("colima" | "k8s_dual" | "k8s_pods" | "k8s_multi_port")
        ) || s
            .checks
            .as_ref()
            .map(|cs| cs.iter().any(|c| c.check_type == "k8s_pod"))
            .unwrap_or(false)
    }) || docker_socket.is_some();

    let needs_tailscale = services
        .iter()
        .any(|s| s.svc_type.as_deref() == Some("tailscale"));
    let needs_launchd = services.iter().any(|s| {
        s.extra_str("launchd_label")
            .map(|l| !l.is_empty())
            .unwrap_or(false)
            || s.checks
                .as_ref()
                .map(|cs| cs.iter().any(|c| c.check_type == "launchd"))
                .unwrap_or(false)
    });

    let docker_fut = collect_docker_containers(docker_socket.as_deref());
    let k8s_fut = collect_k8s_state(needs_k8s);

    let ts_fut = async {
        if !needs_tailscale {
            return ("Unknown".to_string(), false, String::new(), 0usize);
        }
        let Some(ts_bin) = find_binary("tailscale") else {
            return ("Unknown".to_string(), false, String::new(), 0usize);
        };
        let ts_env = [("TAILSCALE_BE_CLI", "1"), ("TERM", "xterm-256color")];
        let (st_out, srv_out) = tokio::join!(
            run_cmd_stdout(&ts_bin, &["status", "--json"], 5000, &ts_env),
            run_cmd_stdout(&ts_bin, &["serve", "status", "--json"], 5000, &ts_env),
        );
        let Some(st_s) = st_out else {
            return ("Error".to_string(), false, String::new(), 0usize);
        };
        let Ok(st) = serde_json::from_str::<Value>(&st_s) else {
            return ("Error".to_string(), false, String::new(), 0usize);
        };
        let backend_state = st
            .get("BackendState")
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown")
            .to_string();
        let online = st
            .get("Self")
            .and_then(|s| s.get("Online"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let ip = st
            .get("Self")
            .and_then(|s| s.get("TailscaleIPs"))
            .and_then(|a| a.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let serve_count = srv_out
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.get("Web").and_then(|w| w.as_object()).map(|m| m.len()))
            .unwrap_or(0);
        (backend_state, online, ip, serve_count)
    };

    let launchd_fut = async {
        if !needs_launchd {
            return HashMap::new();
        }
        launchd::list_services().await
    };

    let (
        docker_containers,
        (k8s_ready, k8s_node_count, pods),
        (ts_backend_state, ts_online, ts_ip, ts_serve_count),
        launchctl_loaded,
    ) = tokio::join!(docker_fut, k8s_fut, ts_fut, launchd_fut);

    SharedBatchContext {
        k8s_ready,
        k8s_node_count,
        pods,
        docker_containers,
        ts_backend_state,
        ts_online,
        ts_ip,
        ts_serve_count,
        launchctl_loaded,
    }
}
