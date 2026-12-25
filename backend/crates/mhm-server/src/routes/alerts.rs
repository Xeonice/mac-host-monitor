use axum::{
    extract::{Path as AxumPath, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use mhm_core::alerts::channels::get_alert_channels_status;
use mhm_core::app::alerts::{send_test_alert, update_alert_rule, TestAlertSource};
use mhm_core::models::AlertRulePatch;

use crate::response::{app_error_response, json_error};
use crate::routes::{JsonBody, OptionalJsonBody};
use crate::state::AppState;

pub(crate) async fn alerts_handler(State(state): State<AppState>) -> Response {
    let rules = match state.store().get_alert_rules() {
        Ok(r) => r,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let events = match state.store().get_recent_alert_events(40) {
        Ok(ev) => ev,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let channels = get_alert_channels_status(state.http(), state.config()).await;
    Json(json!({
        "channels": channels,
        "rules": rules,
        "events": events,
    }))
    .into_response()
}

pub(crate) async fn alerts_rule_patch_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    JsonBody(patch): JsonBody<AlertRulePatch>,
) -> Response {
    match update_alert_rule(&state.app, &id, &patch).await {
        Ok(rule) => Json(json!({ "rule": rule })).into_response(),
        Err(err) => app_error_response(err),
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct AlertTestBody {
    mode: Option<String>,
}

pub(crate) async fn alerts_test_handler(
    State(state): State<AppState>,
    OptionalJsonBody(body): OptionalJsonBody<AlertTestBody>,
) -> Json<Value> {
    let mode = body.mode.unwrap_or_else(|| "webhook".to_string());
    Json(json!(
        send_test_alert(&state.app, &mode, TestAlertSource::Web).await
    ))
}
