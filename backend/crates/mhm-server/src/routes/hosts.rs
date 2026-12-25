use axum::{
    extract::{Query, State},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use mhm_core::app::workloads::{host_workloads, WorkloadFetchOpts};

use crate::response::app_error_response;
use crate::routes::{HostOnlyQuery, OverviewQuery};
use crate::state::AppState;

pub(crate) async fn hosts_handler(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "hosts": state.list_managed_hosts().await,
    }))
}

pub(crate) async fn overview_handler(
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

pub(crate) async fn containers_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
) -> Response {
    match host_workloads(
        &state.app,
        q.host.as_deref(),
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
