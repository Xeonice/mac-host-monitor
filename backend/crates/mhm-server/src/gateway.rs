use axum::{
    body::Bytes,
    extract::{FromRequestParts, State},
    http::{header, request::Parts, HeaderMap, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use chrono::Utc;
use flate2::read::GzDecoder;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;
use tokio_stream::wrappers::UnboundedReceiverStream;

use mhm_core::fleet::telemetry::NodeTelemetryPayload;
use mhm_core::fleet::{CompletePairingInput, RpcResponse, RpcStreamMsg};
use mhm_core::logs::victoria_logs_ingest_url;
use mhm_core::models::PairedNodeRow;

use crate::response::json_error;
use crate::state::AppState;

pub(crate) async fn node_ping_handler(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "role": "node-gateway",
        "version": state.boot_meta().version,
    }))
}

pub(crate) async fn nodes_pair_complete_handler(
    State(state): State<AppState>,
    body: Result<Json<CompletePairingInput>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(input)) = body else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid pairing payload");
    };
    match state
        .fleet()
        .complete_pairing(state.config(), state.store(), input)
        .await
    {
        Ok(issued) => (StatusCode::OK, Json(json!(issued))).into_response(),
        Err(err) => {
            let status = StatusCode::from_u16(err.status).unwrap_or(StatusCode::BAD_REQUEST);
            json_error(status, err.message)
        }
    }
}

pub(crate) struct AuthenticatedNode(PairedNodeRow);

impl FromRequestParts<AppState> for AuthenticatedNode {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let auth = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        match state.fleet().authenticate_node_bearer(state.store(), auth) {
            Some(node) => Ok(Self(node)),
            None => Err(json_error(
                StatusCode::UNAUTHORIZED,
                "Unauthorized node token",
            )),
        }
    }
}

pub(crate) async fn node_telemetry_handler(
    State(state): State<AppState>,
    AuthenticatedNode(node): AuthenticatedNode,
    body: Result<Json<NodeTelemetryPayload>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(payload)) = body else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid telemetry payload");
    };
    state
        .fleet()
        .ingest_telemetry(state.store(), state.alerts(), &node, payload)
        .await;
    Json(json!({
        "ok": true,
        "ts": Utc::now().timestamp_millis(),
    }))
    .into_response()
}

pub(crate) async fn node_logs_ingest_handler(
    State(state): State<AppState>,
    AuthenticatedNode(node): AuthenticatedNode,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let ce = headers
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    let is_gzip = ce.contains("gzip") || (body.len() >= 2 && body[0] == 0x1f && body[1] == 0x8b);
    let raw_bytes: Vec<u8> = if is_gzip {
        let mut decoder = GzDecoder::new(&body[..]);
        let mut out = Vec::new();
        if decoder.read_to_end(&mut out).is_err() {
            return json_error(StatusCode::BAD_REQUEST, "Invalid gzip log payload");
        }
        out
    } else {
        body.to_vec()
    };

    let text = String::from_utf8_lossy(&raw_bytes).trim().to_string();
    if text.is_empty() {
        return Json(json!({ "ok": true, "ingested": 0 })).into_response();
    }

    let mut out_lines: Vec<String> = Vec::new();
    let mut push_obj = |val: Value| {
        if let Value::Object(mut map) = val {
            map.insert("host".to_string(), Value::String(node.name.clone()));
            if let Ok(line) = serde_json::to_string(&Value::Object(map)) {
                out_lines.push(line);
            }
        }
    };

    if text.starts_with('[') {
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Array(arr)) => {
                for item in arr {
                    push_obj(item);
                }
            }
            _ => {
                return json_error(StatusCode::BAD_REQUEST, "Invalid JSON array log payload");
            }
        }
    } else {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                push_obj(val);
            }
        }
    }

    if out_lines.is_empty() {
        return Json(json!({ "ok": true, "ingested": 0 })).into_response();
    }

    let target_url = victoria_logs_ingest_url(&state.config().victoria_logs_url);
    let mut payload = out_lines.join("\n");
    payload.push('\n');
    match state
        .http()
        .post(&target_url)
        .timeout(Duration::from_secs(8))
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .body(payload)
        .send()
        .await
    {
        Ok(upstream) if upstream.status().is_success() => Json(json!({
            "ok": true,
            "ingested": out_lines.len(),
        }))
        .into_response(),
        Ok(upstream) => {
            let status = upstream.status().as_u16();
            let msg = upstream.text().await.unwrap_or_default();
            let snippet: String = msg.chars().take(160).collect();
            json_error(
                StatusCode::BAD_GATEWAY,
                format!("VictoriaLogs ingest HTTP {status}: {snippet}"),
            )
        }
        Err(err) => json_error(
            StatusCode::BAD_GATEWAY,
            format!("VictoriaLogs unreachable: {err}"),
        ),
    }
}

pub(crate) async fn node_rpc_stream_handler(
    State(state): State<AppState>,
    AuthenticatedNode(node): AuthenticatedNode,
) -> Response {
    let (stream_id, mut rpc_rx) = state.fleet().register_rpc_stream(&node.id).await;
    let fleet = Arc::clone(state.fleet());
    let node_id = node.id.clone();
    let node_name = node.name.clone();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Event, Infallible>>();

    tokio::spawn(async move {
        let connected = json!({
            "nodeId": node_id,
            "nodeName": node_name,
            "ts": Utc::now().timestamp_millis(),
        });
        if tx
            .send(Ok(Event::default()
                .event("connected")
                .data(connected.to_string())))
            .is_ok()
        {
            let mut ping_ticker = tokio::time::interval(Duration::from_secs(20));
            ping_ticker.tick().await;
            loop {
                tokio::select! {
                    _ = tx.closed() => break,
                    _ = ping_ticker.tick() => {
                        if tx
                            .send(Ok(Event::default()
                                .event("ping")
                                .data(Utc::now().timestamp_millis().to_string())))
                            .is_err()
                        {
                            break;
                        }
                    }
                    msg = rpc_rx.recv() => match msg {
                        Some(RpcStreamMsg::Request(req)) => {
                            if let Ok(data) = serde_json::to_string(&req) {
                                if tx
                                    .send(Ok(Event::default().event("rpc").data(data)))
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        }
                        Some(RpcStreamMsg::Close) | None => break,
                    }
                }
            }
        }
        fleet.unregister_rpc_stream(&node_id, &stream_id).await;
    });

    Sse::new(UnboundedReceiverStream::new(rx))
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(20))
                .text("ping"),
        )
        .into_response()
}

pub(crate) async fn node_rpc_result_handler(
    State(state): State<AppState>,
    AuthenticatedNode(node): AuthenticatedNode,
    body: Result<Json<RpcResponse>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(res)) = body else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid RPC result");
    };
    let matched = state.fleet().resolve_rpc_result(&node.id, res).await;
    Json(json!({ "ok": true, "matched": matched })).into_response()
}
