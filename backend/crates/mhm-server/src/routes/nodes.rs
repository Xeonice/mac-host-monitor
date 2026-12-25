use axum::{
    extract::{Path as AxumPath, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use mhm_core::app::onboarding::{get_node_onboarding_info, recommended_hub_url};
use mhm_core::app::updates::get_paired_node_update_status;

use crate::response::json_error;
use crate::routes::UpdateStartBody;
use crate::state::AppState;

pub(crate) async fn nodes_list_handler(State(state): State<AppState>) -> Json<Value> {
    let hosts = state.list_managed_hosts().await;
    let snap = state.collector().snapshot().await;
    let meta = snap.meta;
    let cfg = state.config();
    let active_tokens = state
        .store()
        .list_active_pairing_tokens()
        .unwrap_or_default();
    Json(json!({
        "hubName": cfg.local_host_name(),
        "hubVersion": state.boot_meta().tag,
        "hosts": hosts,
        "gateway": {
            "enabled": cfg.has_dedicated_gateway_port(),
            "port": cfg.gateway_port,
            "tailscaleIp": meta.tailscale_ip,
            "lanIp": meta.lan_ip,
            "recommendedUrl": recommended_hub_url(cfg, &meta),
            "cfAccessEnabled": cfg.load_access_config().enabled,
        },
        "activeTokens": active_tokens,
    }))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PairCreateBody {
    hub_url: Option<String>,
    ttl_minutes: Option<i64>,
}

pub(crate) async fn nodes_pair_create_handler(
    State(state): State<AppState>,
    body: Option<Json<PairCreateBody>>,
) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or_default();
    let hub_url = if let Some(u) = b.hub_url.filter(|s| !s.trim().is_empty()) {
        u
    } else {
        let snap = state.collector().snapshot().await;
        recommended_hub_url(state.config(), &snap.meta)
    };
    match state
        .fleet()
        .create_pairing_token(state.store(), &hub_url, b.ttl_minutes)
    {
        Ok(issued) => (StatusCode::CREATED, Json(json!(issued))).into_response(),
        Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

pub(crate) async fn nodes_pair_revoke_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Json<Value> {
    let revoked = state.fleet().revoke_pairing_token(state.store(), &id);
    Json(json!({ "revoked": revoked }))
}

pub(crate) async fn nodes_rotate_token_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.fleet().rotate_node_token(state.store(), &id).await {
        Ok(res) => Json(json!(res)).into_response(),
        Err(err) => json_error(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

pub(crate) async fn nodes_trigger_update_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<UpdateStartBody>>,
) -> Response {
    let ver = UpdateStartBody::normalized_version(body);
    let params = match ver {
        Some(v) => json!({ "version": v }),
        None => json!({}),
    };
    match state
        .fleet()
        .call_node_rpc(state.store(), &id, "trigger_update", params, 15_000)
        .await
    {
        Ok(res) => (StatusCode::ACCEPTED, Json(res)).into_response(),
        Err(err) => json_error(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

pub(crate) async fn nodes_update_status_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match get_paired_node_update_status(&state.app, &id).await {
        Some(status) => Json(status).into_response(),
        None => json_error(StatusCode::NOT_FOUND, "Paired node not found"),
    }
}

pub(crate) async fn nodes_unpair_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let res = state
        .fleet()
        .unpair_node(state.store(), state.alerts(), &id)
        .await;
    if !res.deleted {
        return json_error(StatusCode::NOT_FOUND, "Paired node not found");
    }
    Json(json!(res)).into_response()
}

pub(crate) async fn nodes_onboarding_handler(State(state): State<AppState>) -> Json<Value> {
    let snap = state.collector().snapshot().await;
    Json(get_node_onboarding_info(state.config(), &snap.meta).await)
}
