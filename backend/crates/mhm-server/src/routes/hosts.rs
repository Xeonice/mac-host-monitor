use axum::{
    extract::{Query, State},
    Json,
};
use serde_json::{json, Value};

use mhm_core::app::workloads::{host_workloads, HostWorkloads, WorkloadFetchOpts};
use mhm_core::host::overview::HostOverview;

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
) -> Json<HostOverview> {
    Json(
        state
            .build_overview(q.host.as_deref(), q.range.as_deref())
            .await,
    )
}

pub(crate) async fn containers_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
) -> Json<HostWorkloads> {
    let workloads = host_workloads(
        &state.app,
        q.host.as_deref(),
        WorkloadFetchOpts {
            include_containers: true,
            include_processes: true,
            all_local_processes: false,
        },
    )
    .await;
    Json(workloads)
}
