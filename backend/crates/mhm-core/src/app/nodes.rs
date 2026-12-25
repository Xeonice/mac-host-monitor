use chrono::Utc;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use crate::app::context::AppContext;
use crate::app::error::{AppError, AppResult};
use crate::fleet::hub_ipc::{query_hub_internal, HubIpcError};
use crate::fleet::registry::NodeRegistry;
use crate::fleet::{NodeServicesUpdate, RotateTokenOutput, UnpairOutput};
use crate::host::overview::{HostOverview, OverviewRange};
use crate::host::workloads::{HostProcess, NativeContainerRow};
use crate::models::{HostSummary, PairedNodeRow, ServiceStatusSnapshot};
use crate::services::definitions::ServiceConfigIssue;
use crate::version::get_build_meta;

const HUB_IPC_UNAVAILABLE_MSG: &str =
    "无法连接运行中的 Hub 本地接口（请确认 Hub 服务 local.monitor.web 正在运行）";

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

fn map_hub_ipc_error(err: HubIpcError) -> AppError {
    AppError::from_http_status(err.status, err.message)
}

fn node_registry(ctx: &AppContext) -> Arc<NodeRegistry> {
    ctx.hub
        .as_ref()
        .map(|h| Arc::clone(&h.fleet))
        .unwrap_or_else(NodeRegistry::new)
}

pub async fn list_managed_hosts(ctx: &AppContext) -> Vec<HostSummary> {
    list_managed_hosts_with_status(ctx).await.0
}

pub async fn list_managed_hosts_with_status(ctx: &AppContext) -> (Vec<HostSummary>, bool) {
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
                    return (hosts, true);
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
        .list_managed_hosts_with_status(&ctx.config, &ctx.store, &col, &boot)
        .await
}

/// When running outside the Hub server (CLI / stdio MCP), tries fetching a host
/// overview from the running Hub over internal loopback IPC first.
/// Propagates Hub HTTP errors (such as 404 unknown host) verbatim instead of
/// falling back to local sampling.
pub(crate) async fn try_fetch_hub_overview(
    ctx: &AppContext,
    query: Option<&str>,
    range: OverviewRange,
) -> AppResult<Option<HostOverview>> {
    if ctx.hub.is_some() {
        return Ok(None);
    }
    let mut api_path = format!(
        "/api/internal/nodes/overview?range={}",
        urlencoding::encode(range.as_str())
    );
    if let Some(h) = query.map(str::trim).filter(|s| !s.is_empty()) {
        api_path.push_str("&host=");
        api_path.push_str(&urlencoding::encode(h));
    }
    let Some(val) = query_hub_internal(&ctx.config, &ctx.http, &api_path, "GET", None, 4000)
        .await
        .map_err(map_hub_ipc_error)?
    else {
        return Ok(None);
    };
    let ov = serde_json::from_value::<HostOverview>(val)
        .map_err(|e| AppError::upstream(format!("解析 Hub 概览响应失败：{e}")))?;
    Ok(Some(ov))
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
) -> AppResult<(Vec<NativeContainerRow>, Vec<HostProcess>)> {
    let mut containers = Vec::new();
    let mut processes = Vec::new();
    if let Some(hub) = &ctx.hub {
        if include_containers {
            containers = hub.fleet.get_node_containers(&node.id).await;
        }
        if include_processes {
            processes = hub.fleet.get_node_processes(&node.id).await;
        }
        return Ok((containers, processes));
    }

    let api_path = format!(
        "/api/internal/nodes/workloads?host={}",
        urlencoding::encode(&node.name)
    );
    let ipc = query_hub_internal(&ctx.config, &ctx.http, &api_path, "GET", None, 4000)
        .await
        .map_err(map_hub_ipc_error)?
        .ok_or_else(|| AppError::upstream(HUB_IPC_UNAVAILABLE_MSG))?;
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
    Ok((containers, processes))
}

pub struct PairedNodeServicesData {
    pub checked_at: i64,
    pub interval_seconds: Option<u64>,
    pub config_issues: Vec<ServiceConfigIssue>,
    pub services: Vec<ServiceStatusSnapshot>,
}

pub async fn paired_node_services_full(
    ctx: &AppContext,
    node: &PairedNodeRow,
    range: &str,
    require_live_ipc: bool,
) -> AppResult<PairedNodeServicesData> {
    if ctx.hub.is_none() {
        let api_path = format!(
            "/api/internal/nodes/services?host={}&range={}",
            urlencoding::encode(&node.name),
            urlencoding::encode(range)
        );
        let ipc_opt = query_hub_internal(&ctx.config, &ctx.http, &api_path, "GET", None, 4000)
            .await
            .map_err(map_hub_ipc_error)?;
        if let Some(ipc) = ipc_opt {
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
                    let interval_seconds = ipc.get("intervalSeconds").and_then(|v| v.as_u64());
                    let config_issues = ipc
                        .get("configIssues")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();
                    return Ok(PairedNodeServicesData {
                        checked_at,
                        interval_seconds,
                        config_issues,
                        services: list,
                    });
                }
            }
        } else if require_live_ipc {
            return Err(AppError::upstream(HUB_IPC_UNAVAILABLE_MSG));
        }
    }

    let fleet = node_registry(ctx);
    let checked_at = fleet.get_node_live_checked_at(node).await;
    let (interval_seconds, config_issues) = fleet.get_node_service_meta(&node.id).await;
    let services = fleet
        .get_node_services_for_range(&ctx.store, node, range)
        .await;
    Ok(PairedNodeServicesData {
        checked_at,
        interval_seconds,
        config_issues,
        services,
    })
}

pub(crate) async fn update_paired_node_services(
    ctx: &AppContext,
    node: &PairedNodeRow,
    update: NodeServicesUpdate,
) {
    if let Some(hub) = &ctx.hub {
        hub.fleet
            .update_node_services(&ctx.store, &hub.alerts, node, update)
            .await;
    }
}

pub(crate) async fn call_readonly_node_rpc(
    ctx: &AppContext,
    node_id: &str,
    method: &str,
    params: Value,
) -> AppResult<Value> {
    if !is_readonly_rpc_method(method) {
        return Err(AppError::invalid_input(format!(
            "只读内部接口不允许调用 RPC 方法 \"{method}\""
        )));
    }
    call_node_rpc(ctx, node_id, method, params, 15_000).await
}

pub async fn call_node_rpc(
    ctx: &AppContext,
    node_id: &str,
    method: &str,
    params: Value,
    timeout_ms: u64,
) -> AppResult<Value> {
    if let Some(hub) = &ctx.hub {
        return hub
            .fleet
            .call_node_rpc(&ctx.store, node_id, method, params, timeout_ms)
            .await
            .map_err(AppError::from);
    }
    if !is_readonly_rpc_method(method) {
        return Err(AppError::unsupported(format!(
            "子节点 RPC 方法 \"{method}\" 需要通过运行中的 Hub 服务端执行"
        )));
    }
    let path = format!("/api/internal/nodes/{}/rpc", urlencoding::encode(node_id));
    let body = json!({ "method": method, "params": params });
    let resp = query_hub_internal(&ctx.config, &ctx.http, &path, "POST", Some(&body), 18_000)
        .await
        .map_err(map_hub_ipc_error)?
        .ok_or_else(|| AppError::upstream(HUB_IPC_UNAVAILABLE_MSG))?;
    if resp.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(AppError::upstream(
            resp.get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("子节点 RPC 调用失败"),
        ));
    }
    Ok(resp.get("result").cloned().unwrap_or(Value::Null))
}

pub async fn rotate_paired_node_token(
    ctx: &AppContext,
    node_id: &str,
) -> AppResult<RotateTokenOutput> {
    let hub = ctx
        .hub
        .as_ref()
        .ok_or_else(|| AppError::unsupported("轮换子节点令牌需要通过 Hub 服务端执行"))?;
    hub.fleet
        .rotate_node_token(&ctx.store, node_id)
        .await
        .map_err(AppError::from)
}

pub async fn unpair_paired_node(ctx: &AppContext, node_id: &str) -> AppResult<UnpairOutput> {
    let hub = ctx
        .hub
        .as_ref()
        .ok_or_else(|| AppError::unsupported("解绑子节点需要通过 Hub 服务端执行"))?;
    hub.fleet
        .unpair_node(&ctx.store, &hub.alerts, node_id)
        .await
        .map_err(AppError::from)
}

pub async fn trigger_paired_node_update(
    ctx: &AppContext,
    node_id: &str,
    version: Option<&str>,
) -> AppResult<Value> {
    let params = match version {
        Some(v) => json!({ "version": v }),
        None => json!({}),
    };
    call_node_rpc(ctx, node_id, "trigger_update", params, 15_000).await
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
