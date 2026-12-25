use anyhow::{anyhow, Result};
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use crate::app::context::AppContext;
use crate::fleet::hub_ipc::query_hub_internal;
use crate::fleet::registry::NodeRegistry;
use crate::fleet::NodeServicesUpdate;
use crate::host::overview::{HostOverview, OverviewRange};
use crate::host::workloads::{HostProcess, NativeContainerRow};
use crate::models::{HostSummary, PairedNodeRow, ServiceStatusSnapshot};
use crate::version::get_build_meta;

/// Single source of truth for RPC methods allowed over read-only internal IPC
/// and read-only CLI/MCP paths.
static READONLY_NODE_RPC_METHODS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "discover_services",
        "list_services",
        "get_doctor",
        "list_log_sources",
        "check_updates",
        "get_update_status",
        "list_workloads",
    ])
});

pub fn is_readonly_rpc_method(method: &str) -> bool {
    READONLY_NODE_RPC_METHODS.contains(method)
}

fn node_registry(ctx: &AppContext) -> Arc<NodeRegistry> {
    ctx.hub
        .as_ref()
        .map(|h| Arc::clone(&h.fleet))
        .unwrap_or_else(NodeRegistry::new)
}

pub async fn list_managed_hosts(ctx: &AppContext) -> Vec<HostSummary> {
    if ctx.hub.is_none() {
        if let Ok(Some(ipc)) = query_hub_internal(
            &ctx.config,
            &ctx.http,
            "/api/internal/nodes",
            "GET",
            None,
            4000,
        )
        .await
        {
            if let Some(hosts_val) = ipc.get("hosts") {
                if let Ok(hosts) = serde_json::from_value::<Vec<HostSummary>>(hosts_val.clone()) {
                    return hosts;
                }
            }
        }
    }

    let fleet = node_registry(ctx);
    let col = ctx.local_collector().await;
    let boot = ctx
        .hub
        .as_ref()
        .map(|h| h.boot_meta.clone())
        .unwrap_or_else(|| get_build_meta(&ctx.config.data_dir));
    fleet
        .list_managed_hosts(&ctx.config, &ctx.store, &col, &boot)
        .await
}

/// When running outside the Hub server (CLI / stdio MCP), tries fetching a host
/// overview from the running Hub over internal loopback IPC first.
pub(crate) async fn try_fetch_hub_overview(
    ctx: &AppContext,
    query: Option<&str>,
    range: OverviewRange,
) -> Option<HostOverview> {
    if ctx.hub.is_some() {
        return None;
    }
    let mut api_path = format!(
        "/api/internal/nodes/overview?range={}",
        urlencoding::encode(range.as_str())
    );
    if let Some(h) = query.map(str::trim).filter(|s| !s.is_empty()) {
        api_path.push_str("&host=");
        api_path.push_str(&urlencoding::encode(h));
    }
    let val = query_hub_internal(&ctx.config, &ctx.http, &api_path, "GET", None, 4000)
        .await
        .ok()??;
    serde_json::from_value::<HostOverview>(val).ok()
}

pub(crate) async fn paired_node_overview(
    ctx: &AppContext,
    node: &PairedNodeRow,
    range: OverviewRange,
) -> HostOverview {
    node_registry(ctx)
        .build_paired_node_overview(&ctx.store, node, range)
        .await
}

pub(crate) async fn paired_node_workloads(
    ctx: &AppContext,
    node: &PairedNodeRow,
    include_containers: bool,
    include_processes: bool,
) -> (Vec<NativeContainerRow>, Vec<HostProcess>) {
    let mut containers = Vec::new();
    let mut processes = Vec::new();
    if let Some(hub) = &ctx.hub {
        if include_containers {
            containers = hub.fleet.get_node_containers(&node.id).await;
        }
        if include_processes {
            processes = hub.fleet.get_node_processes(&node.id).await;
        }
        return (containers, processes);
    }

    let api_path = format!(
        "/api/internal/nodes/workloads?host={}",
        urlencoding::encode(&node.name)
    );
    if let Ok(Some(ipc)) =
        query_hub_internal(&ctx.config, &ctx.http, &api_path, "GET", None, 4000).await
    {
        if include_containers {
            if let Some(arr) = ipc.get("containers") {
                containers = serde_json::from_value(arr.clone()).unwrap_or_default();
            }
        }
        if include_processes {
            if let Some(arr) = ipc.get("processes") {
                processes = serde_json::from_value(arr.clone()).unwrap_or_default();
            }
        }
    }
    (containers, processes)
}

pub async fn paired_node_services(
    ctx: &AppContext,
    node: &PairedNodeRow,
    range: &str,
) -> (i64, Vec<ServiceStatusSnapshot>) {
    if ctx.hub.is_none() {
        let api_path = format!(
            "/api/internal/nodes/services?host={}&range={}",
            urlencoding::encode(&node.name),
            urlencoding::encode(range)
        );
        if let Ok(Some(ipc)) =
            query_hub_internal(&ctx.config, &ctx.http, &api_path, "GET", None, 4000).await
        {
            if let Some(arr) = ipc.get("services") {
                if let Ok(list) = serde_json::from_value::<Vec<ServiceStatusSnapshot>>(arr.clone())
                {
                    let checked_at = ipc
                        .get("checkedAt")
                        .and_then(|v| v.as_i64())
                        .or_else(|| list.first().map(|s| s.checked_at))
                        .unwrap_or_else(|| {
                            if node.last_seen_at > 0 {
                                node.last_seen_at
                            } else {
                                Utc::now().timestamp_millis()
                            }
                        });
                    return (checked_at, list);
                }
            }
        }
    }

    let fleet = node_registry(ctx);
    let checked_at = fleet.get_node_live_checked_at(node).await;
    let items = fleet
        .get_node_services_for_range(&ctx.store, node, range)
        .await;
    (checked_at, items)
}

pub(crate) async fn update_paired_node_services(
    ctx: &AppContext,
    node: &PairedNodeRow,
    services: Vec<ServiceStatusSnapshot>,
    checked_at: Option<i64>,
) {
    if let Some(hub) = &ctx.hub {
        hub.fleet
            .update_node_services(
                &ctx.store,
                &hub.alerts,
                node,
                NodeServicesUpdate {
                    services,
                    checked_at,
                },
            )
            .await;
    }
}

pub(crate) async fn call_readonly_node_rpc(
    ctx: &AppContext,
    node_id: &str,
    method: &str,
    params: Value,
) -> Result<Value> {
    if !is_readonly_rpc_method(method) {
        return Err(anyhow!(
            "Forbidden: RPC method \"{method}\" is not allowed on read-only IPC"
        ));
    }
    call_node_rpc(ctx, node_id, method, params, 15_000).await
}

pub(crate) async fn call_node_rpc(
    ctx: &AppContext,
    node_id: &str,
    method: &str,
    params: Value,
    timeout_ms: u64,
) -> Result<Value> {
    if let Some(hub) = &ctx.hub {
        return hub
            .fleet
            .call_node_rpc(&ctx.store, node_id, method, params, timeout_ms)
            .await;
    }
    if !is_readonly_rpc_method(method) {
        return Err(anyhow!(
            "Node RPC method \"{method}\" requires running Hub server"
        ));
    }
    let path = format!("/api/internal/nodes/{}/rpc", urlencoding::encode(node_id));
    let body = json!({ "method": method, "params": params });
    let resp = query_hub_internal(&ctx.config, &ctx.http, &path, "POST", Some(&body), 18_000)
        .await?
        .ok_or_else(|| {
            anyhow!("Hub internal IPC unavailable (ensure local.monitor.web is running on Hub)")
        })?;
    if resp.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(anyhow!(
            "{}",
            resp.get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("Remote RPC failed")
        ));
    }
    Ok(resp.get("result").cloned().unwrap_or(Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use crate::store::MonitorStore;

    #[tokio::test]
    async fn standalone_list_managed_hosts_populates_local_memory_gb() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let ctx = AppContext::standalone(cfg, store);

        let hosts = list_managed_hosts(&ctx).await;
        let local = hosts.iter().find(|h| h.is_local).expect("local host entry");
        assert!(
            local.memory_gb.unwrap_or(0.0) > 0.0,
            "expected real local memory_gb > 0 when Hub server is not running, got {:?}",
            local.memory_gb
        );
    }
}
