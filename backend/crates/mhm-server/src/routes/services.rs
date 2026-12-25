use axum::{
    extract::{Path as AxumPath, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use serde_json::{json, Value};

use mhm_core::app::hosts::{try_resolve_host, HostTarget};
use mhm_core::app::services::{
    discover_services, refresh_services, remove_service, save_service, service_definitions,
    service_snapshots, test_service, DiscoverFilter, SaveVerifyMode,
};
use mhm_core::services::definitions::ServiceDef;

use crate::response::json_error;
use crate::routes::{HostOnlyQuery, ServicesQuery};
use crate::state::AppState;

pub(crate) async fn services_get_handler(
    State(state): State<AppState>,
    Query(q): Query<ServicesQuery>,
) -> Json<Value> {
    let res = service_snapshots(&state.app, q.host.as_deref(), q.range.as_deref()).await;
    Json(json!({
        "checkedAt": res.checked_at,
        "range": res.range,
        "services": res.services,
    }))
}

pub(crate) async fn services_refresh_handler(
    State(state): State<AppState>,
    Query(q): Query<ServicesQuery>,
) -> Response {
    match refresh_services(&state.app, q.host.as_deref(), q.range.as_deref()).await {
        Ok(res) => Json(json!({
            "checkedAt": res.checked_at,
            "range": res.range,
            "services": res.services,
        }))
        .into_response(),
        Err(err) => json_error(StatusCode::BAD_GATEWAY, err.to_string()),
    }
}

pub(crate) async fn services_definitions_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
) -> Response {
    match service_definitions(&state.app, q.host.as_deref()).await {
        Ok(res) if res.is_paired => Json(json!({
            "definitions": res.definitions,
            "interval_seconds": res.interval_seconds,
        }))
        .into_response(),
        Ok(res) => Json(json!({ "definitions": res.definitions })).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": err.to_string(),
                "definitions": [],
                "services": [],
            })),
        )
            .into_response(),
    }
}

pub(crate) async fn services_discover_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
) -> Response {
    match discover_services(&state.app, q.host.as_deref(), DiscoverFilter::default()).await {
        Ok(res) => Json(json!({
            "scannedAt": res.scanned_at,
            "candidates": res.candidates,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": err.to_string(),
                "scannedAt": Utc::now().timestamp_millis(),
                "candidates": [],
            })),
        )
            .into_response(),
    }
}

/// Resolves the target host for web service test/upsert requests:
/// uses `?host=` when non-empty; otherwise only routes to `def.host` if it
/// matches a paired sub-node; otherwise targets local Hub (`None`).
fn resolve_web_service_target(
    state: &AppState,
    query_host: Option<&str>,
    def_host: Option<&str>,
) -> Option<String> {
    if let Some(h) = query_host.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(h.to_string());
    }
    let body_host = def_host.map(str::trim).filter(|s| !s.is_empty())?;
    matches!(
        try_resolve_host(&state.app, Some(body_host)),
        Some(HostTarget::Paired(_))
    )
    .then(|| body_host.to_string())
}

pub(crate) async fn services_test_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
    body: Result<Json<ServiceDef>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(def)) = body else {
        return json_error(StatusCode::BAD_REQUEST, "请提供有效的探测配置");
    };
    let has_checks = def.checks.as_ref().map(|c| !c.is_empty()).unwrap_or(false);
    let has_type = !def.svc_type.as_deref().unwrap_or("").trim().is_empty();
    if !has_checks && !has_type {
        return json_error(StatusCode::BAD_REQUEST, "请提供有效的探测配置");
    }
    let target_host = resolve_web_service_target(&state, q.host.as_deref(), def.host.as_deref());
    match test_service(&state.app, target_host.as_deref(), def).await {
        Ok(result) => Json(result).into_response(),
        Err(err) => json_error(StatusCode::BAD_GATEWAY, err.to_string()),
    }
}

pub(crate) async fn services_upsert_handler(
    State(state): State<AppState>,
    Query(q): Query<ServicesQuery>,
    body: Result<Json<ServiceDef>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(def)) = body else {
        return json_error(StatusCode::BAD_REQUEST, "无效请求体");
    };
    let target_host = resolve_web_service_target(&state, q.host.as_deref(), def.host.as_deref());
    match save_service(
        &state.app,
        target_host.as_deref(),
        def,
        SaveVerifyMode::Skip,
        q.range.as_deref(),
    )
    .await
    {
        Ok(res) => Json(json!({
            "saved": res.service,
            "range": res.range,
            "services": res.services,
        }))
        .into_response(),
        Err(err) => json_error(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

pub(crate) async fn services_delete_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<ServicesQuery>,
) -> Response {
    match remove_service(&state.app, q.host.as_deref(), &id, q.range.as_deref()).await {
        Ok(res) if !res.deleted => {
            let msg = if res.is_paired {
                "仅支持删除子节点 services.d/ 中添加的服务"
            } else {
                "仅支持删除通过页面或 services.d/ 添加的服务（主配置请在 services.yaml 中修改）"
            };
            json_error(StatusCode::NOT_FOUND, msg)
        }
        Ok(res) => Json(json!({
            "deleted": true,
            "range": res.range,
            "services": res.services,
        }))
        .into_response(),
        Err(err) => json_error(StatusCode::BAD_REQUEST, err.to_string()),
    }
}
