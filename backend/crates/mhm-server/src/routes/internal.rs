use axum::{
    extract::{Path as AxumPath, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use mhm_core::app::error::{AppError, AppResult};
use mhm_core::app::nodes::{call_node_rpc, is_readonly_rpc_method, paired_node_services_full};
use mhm_core::app::services::ServiceSnapshotsResult;
use mhm_core::app::workloads::{host_workloads, WorkloadFetchOpts};
use mhm_core::models::PairedNodeRow;
use mhm_core::services::history::normalize_service_range;

use crate::response::{app_error_response, json_error};
use crate::routes::{HostOnlyQuery, JsonBody, OverviewQuery, ServicesQuery};
use crate::state::AppState;

pub(crate) async fn internal_nodes_handler(State(state): State<AppState>) -> Json<Value> {
    Json(json!({ "hosts": state.list_managed_hosts().await }))
}

pub(crate) async fn internal_nodes_overview_handler(
    State(state): State<AppState>,
    Query(q): Query<OverviewQuery>,
) -> Response {
    match state
        .build_overview(q.host.as_deref(), q.range.as_deref())
        .await
    {
        Ok(ov) => Json(ov).into_response(),
        Err(err) => app_error_response(err),
    }
}

fn resolve_paired_node(state: &AppState, host: Option<&str>) -> AppResult<PairedNodeRow> {
    let raw = host
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::not_found("未找到已配对的子节点"))?;
    state
        .store()
        .find_paired_node(raw)
        .map_err(AppError::Internal)?
        .ok_or_else(|| AppError::not_found(format!("未找到已配对的子节点：{raw}")))
}

pub(crate) async fn internal_nodes_workloads_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
) -> Response {
    let node = match resolve_paired_node(&state, q.host.as_deref()) {
        Ok(n) => n,
        Err(err) => return app_error_response(err),
    };
    match host_workloads(
        &state.app,
        Some(&node.id),
        WorkloadFetchOpts {
            include_containers: true,
            include_processes: true,
            all_local_processes: false,
        },
    )
    .await
    {
        Ok(workloads) => Json(workloads).into_response(),
        Err(err) => app_error_response(err),
    }
}

pub(crate) async fn internal_nodes_services_handler(
    State(state): State<AppState>,
    Query(q): Query<ServicesQuery>,
) -> Response {
    let range = normalize_service_range(q.range.as_deref());
    let node = match resolve_paired_node(&state, q.host.as_deref()) {
        Ok(n) => n,
        Err(err) => return app_error_response(err),
    };
    match paired_node_services_full(&state.app, &node, range, false).await {
        Ok(data) => {
            let mut val = json!(ServiceSnapshotsResult::from_paired(range, data));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("host".to_string(), json!(node.name));
            }
            Json(val).into_response()
        }
        Err(err) => app_error_response(err),
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct InternalRpcBody {
    method: Option<String>,
    params: Option<Value>,
}

pub(crate) async fn internal_node_rpc_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    JsonBody(req_body): JsonBody<InternalRpcBody>,
) -> Response {
    let method = req_body.method.unwrap_or_default();
    if !is_readonly_rpc_method(method.as_str()) {
        return json_error(
            StatusCode::FORBIDDEN,
            format!("Forbidden: RPC method \"{method}\" is not allowed on read-only internal IPC"),
        );
    }
    let params = req_body.params.unwrap_or_else(|| json!({}));
    match call_node_rpc(&state.app, &id, &method, params, 15_000).await {
        Ok(result) => Json(json!({ "ok": true, "result": result })).into_response(),
        Err(err) => app_error_response(err),
    }
}
