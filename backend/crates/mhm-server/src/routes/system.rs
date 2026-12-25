use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use mhm_core::deploy::job::read_update_job_state;
use mhm_core::deploy::update::start_background_web_update;
use mhm_core::models::HealthPayload;

use crate::response::json_error;
use crate::routes::{OptionalJsonBody, UpdateStartBody};
use crate::state::AppState;

pub(crate) async fn health_handler(State(state): State<AppState>) -> Json<HealthPayload> {
    let access = state.config().load_access_config();
    let mcp_http = state.config().load_mcp_http_config();
    let (services_monitored, last_probe_at) = state.probes().meta().await;
    Json(HealthPayload {
        status: "ok".to_string(),
        version: state.boot_meta().version.clone(),
        tag: state.boot_meta().tag.clone(),
        built_at: state.boot_meta().built_at.clone(),
        uptime_sec: state.started_at.elapsed().as_secs(),
        macmon_live: state.collector().is_macmon_live().await,
        services_monitored,
        last_probe_at,
        cf_access_enabled: access.enabled,
        mcp_http_enabled: mcp_http.enabled,
    })
}

#[derive(Deserialize)]
pub(crate) struct VersionQuery {
    refresh: Option<String>,
    force: Option<String>,
}

pub(crate) async fn version_handler(
    State(state): State<AppState>,
    Query(q): Query<VersionQuery>,
) -> Json<Value> {
    let force = q.refresh.as_deref() == Some("1") || q.force.as_deref() == Some("1");
    let check = state
        .release_watcher
        .refresh(state.http(), state.config(), state.boot_meta(), force)
        .await;
    let job = read_update_job_state(&state.config().data_dir);
    let mut val = json!(check);
    if let Some(obj) = val.as_object_mut() {
        obj.insert("current".to_string(), json!(state.boot_meta()));
        obj.insert("job".to_string(), json!(job));
    }
    Json(val)
}

pub(crate) async fn update_status_handler(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "boot": state.boot_meta(),
        "job": read_update_job_state(&state.config().data_dir),
    }))
}

pub(crate) async fn update_start_handler(
    State(state): State<AppState>,
    OptionalJsonBody(body): OptionalJsonBody<UpdateStartBody>,
) -> Response {
    let ver = body.into_version();
    match start_background_web_update(state.http(), state.config(), ver.as_deref()).await {
        Ok(res) => {
            state.release_watcher.notify();
            (StatusCode::ACCEPTED, Json(json!(res))).into_response()
        }
        Err(err) => json_error(StatusCode::BAD_REQUEST, err.to_string()),
    }
}
