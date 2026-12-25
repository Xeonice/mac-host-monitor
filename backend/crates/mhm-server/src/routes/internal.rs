use axum::{
    extract::{Path as AxumPath, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use mhm_core::app::nodes::{is_readonly_rpc_method, paired_node_services};
use mhm_core::app::workloads::{host_workloads, WorkloadFetchOpts};
use mhm_core::host::overview::HostOverview;
use mhm_core::models::PairedNodeRow;
use mhm_core::services::history::normalize_service_range;

use crate::response::json_error;
use crate::routes::{HostOnlyQuery, OverviewQuery, ServicesQuery};
use crate::state::AppState;

pub(crate) async fn internal_nodes_handler(State(state): State<AppState>) -> Json<Value> {
    Json(json!({ "hosts": state.list_managed_hosts().await }))
}

pub(crate) async fn internal_nodes_overview_handler(
    State(state): State<AppState>,
    Query(q): Query<OverviewQuery>,
) -> Json<HostOverview> {
    Json(
        state
            .build_overview(q.host.as_deref(), q.range.as_deref())
            .await,
    )
}

#[allow(clippy::result_large_err)]
fn resolve_paired_node_or_404(
    state: &AppState,
    host: Option<&str>,
) -> Result<PairedNodeRow, Response> {
    host.and_then(|h| state.store().find_paired_node(h).ok().flatten())
        .ok_or_else(|| json_error(StatusCode::NOT_FOUND, "Paired node not found"))
}

pub(crate) async fn internal_nodes_workloads_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
) -> Response {
    let node = match resolve_paired_node_or_404(&state, q.host.as_deref()) {
        Ok(n) => n,
        Err(resp) => return resp,
    };
    let workloads = host_workloads(
        &state.app,
        Some(&node.id),
        WorkloadFetchOpts {
            include_containers: true,
            include_processes: true,
            all_local_processes: false,
        },
    )
    .await;
    Json(workloads).into_response()
}

pub(crate) async fn internal_nodes_services_handler(
    State(state): State<AppState>,
    Query(q): Query<ServicesQuery>,
) -> Response {
    let range = normalize_service_range(q.range.as_deref());
    let node = match resolve_paired_node_or_404(&state, q.host.as_deref()) {
        Ok(n) => n,
        Err(resp) => return resp,
    };
    let (checked_at, services) = paired_node_services(&state.app, &node, range).await;
    Json(json!({
        "host": node.name,
        "checkedAt": checked_at,
        "range": range,
        "services": services,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct InternalRpcBody {
    method: Option<String>,
    params: Option<Value>,
}

pub(crate) async fn internal_node_rpc_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<InternalRpcBody>>,
) -> Response {
    let Some(Json(req_body)) = body else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid RPC request body");
    };
    let method = req_body.method.unwrap_or_default();
    if !is_readonly_rpc_method(method.as_str()) {
        return json_error(
            StatusCode::FORBIDDEN,
            format!("Forbidden: RPC method \"{method}\" is not allowed on read-only internal IPC"),
        );
    }
    let params = req_body.params.unwrap_or_else(|| json!({}));
    match state
        .fleet()
        .call_node_rpc(state.store(), &id, &method, params, 15_000)
        .await
    {
        Ok(result) => Json(json!({ "ok": true, "result": result })).into_response(),
        Err(err) => json_error(StatusCode::BAD_GATEWAY, err.to_string()),
    }
}
