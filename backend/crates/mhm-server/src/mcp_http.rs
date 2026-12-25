use axum::{
    body::Bytes,
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use futures_util::future::join_all;
use serde_json::{json, Value};
use subtle::ConstantTimeEq;

use mhm_core::config::McpHttpConfig;
use mhm_core::mcp::{process_jsonrpc_message, McpScope};

use crate::response::json_error;
use crate::state::AppState;

fn safe_token_equal(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() || a.len() != b.len() {
        return false;
    }
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

fn authenticate_mcp_bearer(headers: &HeaderMap, cfg: &McpHttpConfig) -> Option<McpScope> {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();
    let (scheme, tok) = auth.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let supplied = tok.trim();
    if safe_token_equal(supplied, &cfg.admin_token) {
        return Some(McpScope::Admin);
    }
    if safe_token_equal(supplied, &cfg.readonly_token) {
        return Some(McpScope::Readonly);
    }
    None
}

#[allow(clippy::result_large_err)]
fn require_mcp_http_enabled(
    state: &AppState,
    disabled_msg: &'static str,
) -> Result<McpHttpConfig, Response> {
    let cfg = state.config().load_mcp_http_config();
    if cfg.enabled {
        Ok(cfg)
    } else {
        Err(json_error(StatusCode::NOT_FOUND, disabled_msg))
    }
}

pub(crate) async fn mcp_get_handler(State(state): State<AppState>) -> Response {
    if let Err(resp) = require_mcp_http_enabled(&state, "Remote Streamable HTTP MCP is disabled.") {
        return resp;
    }
    let mut resp = (
        StatusCode::METHOD_NOT_ALLOWED,
        "Method Not Allowed: use POST /mcp with JSON-RPC 2.0",
    )
        .into_response();
    resp.headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("POST, DELETE"));
    resp
}

pub(crate) async fn mcp_delete_handler(State(state): State<AppState>) -> Response {
    if let Err(resp) = require_mcp_http_enabled(&state, "Remote Streamable HTTP MCP is disabled.") {
        return resp;
    }
    StatusCode::NO_CONTENT.into_response()
}

pub(crate) async fn mcp_post_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let cfg = match require_mcp_http_enabled(
        &state,
        "Remote Streamable HTTP MCP is disabled. Enable it in ~/.config/macmini-monitor/mcp.env.",
    ) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let Some(scope) = authenticate_mcp_bearer(&headers, &cfg) else {
        let mut resp = json_error(
            StatusCode::UNAUTHORIZED,
            "Unauthorized: valid Bearer token required for /mcp",
        );
        resp.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"mac-host-monitor-mcp\""),
        );
        return resp;
    };

    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": "Parse error: invalid JSON" }
            })),
        )
            .into_response();
    };

    if let Value::Array(items) = parsed {
        let futs = items
            .into_iter()
            .map(|item| process_jsonrpc_message(&state.app, item, scope));
        let responses: Vec<Value> = join_all(futs).await.into_iter().flatten().collect();
        if responses.is_empty() {
            return StatusCode::ACCEPTED.into_response();
        }
        return (StatusCode::OK, Json(Value::Array(responses))).into_response();
    }

    match process_jsonrpc_message(&state.app, parsed, scope).await {
        Some(resp) => (StatusCode::OK, Json(resp)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}
