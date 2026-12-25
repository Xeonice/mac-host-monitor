use axum::{
    extract::{Path as AxumPath, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

use mhm_core::app::services::{
    discover_services, refresh_services, remove_service, save_service_with_snapshot_host,
    service_definitions, service_snapshots, test_service, DiscoverFilter, SaveVerifyMode,
};
use mhm_core::services::definitions::ServiceDef;

use crate::response::{app_error_response, json_error};
use crate::routes::{HostOnlyQuery, JsonBody, ServicesQuery};
use crate::state::AppState;

pub(crate) async fn services_get_handler(
    State(state): State<AppState>,
    Query(q): Query<ServicesQuery>,
) -> Response {
    match service_snapshots(&state.app, q.host.as_deref(), q.range.as_deref()).await {
        Ok(res) => Json(res).into_response(),
        Err(err) => app_error_response(err),
    }
}

pub(crate) async fn services_refresh_handler(
    State(state): State<AppState>,
    Query(q): Query<ServicesQuery>,
) -> Response {
    match refresh_services(&state.app, q.host.as_deref(), q.range.as_deref()).await {
        Ok(res) => Json(res).into_response(),
        Err(err) => app_error_response(err),
    }
}

pub(crate) async fn services_definitions_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
) -> Response {
    match service_definitions(&state.app, q.host.as_deref()).await {
        Ok(res) => Json(json!({
            "definitions": res.definitions,
            "interval_seconds": res.interval_seconds,
            "configIssues": res.config_issues,
        }))
        .into_response(),
        Err(err) => app_error_response(err),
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
        Err(err) => app_error_response(err),
    }
}

/// Picks the target host name for web service test/upsert requests (`?host=` takes precedence
/// over `def.host`) without performing host resolution itself.
fn resolve_web_service_target(query_host: Option<&str>, def_host: Option<&str>) -> Option<String> {
    query_host
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| def_host.map(str::trim).filter(|s| !s.is_empty()))
        .map(String::from)
}

pub(crate) async fn services_test_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
    JsonBody(def): JsonBody<ServiceDef>,
) -> Response {
    let target_host = resolve_web_service_target(q.host.as_deref(), def.host.as_deref());
    match test_service(&state.app, target_host.as_deref(), def).await {
        Ok(result) => Json(result).into_response(),
        Err(err) => app_error_response(err),
    }
}

pub(crate) async fn services_upsert_handler(
    State(state): State<AppState>,
    Query(q): Query<ServicesQuery>,
    JsonBody(def): JsonBody<ServiceDef>,
) -> Response {
    let target_host = resolve_web_service_target(q.host.as_deref(), def.host.as_deref());
    match save_service_with_snapshot_host(
        &state.app,
        target_host.as_deref(),
        q.host.as_deref(),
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
        Err(err) => app_error_response(err),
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
        Err(err) => app_error_response(err),
    }
}
