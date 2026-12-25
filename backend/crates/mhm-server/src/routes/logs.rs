use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::time::Duration;

use mhm_core::logs::{
    list_log_hosts, list_log_services, query_logs, stream_log_tail, LogQueryParams, LogTailEvent,
};

use crate::state::AppState;

#[derive(Deserialize)]
pub(crate) struct LogsMetaQuery {
    since: Option<String>,
    host: Option<String>,
}

pub(crate) async fn logs_services_handler(
    State(state): State<AppState>,
    Query(q): Query<LogsMetaQuery>,
) -> Json<Value> {
    let since = q.since.as_deref().unwrap_or("24h");
    let host = q.host.as_deref();
    let services = list_log_services(state.http(), state.config(), since, host).await;
    Json(json!({ "services": services }))
}

pub(crate) async fn logs_hosts_handler(
    State(state): State<AppState>,
    Query(q): Query<LogsMetaQuery>,
) -> Json<Value> {
    let since = q.since.as_deref().unwrap_or("24h");
    let known: Vec<String> = state
        .list_managed_hosts()
        .await
        .into_iter()
        .map(|h| h.name)
        .collect();
    let hosts = list_log_hosts(state.http(), state.config(), since, &known).await;
    Json(json!({ "hosts": hosts }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LogsSearchQuery {
    host: Option<String>,
    service: Option<String>,
    level: Option<String>,
    source_type: Option<String>,
    q: Option<String>,
    since: Option<String>,
    limit: Option<usize>,
}

pub(crate) async fn logs_query_handler(
    State(state): State<AppState>,
    Query(q): Query<LogsSearchQuery>,
) -> Response {
    let res = query_logs(
        state.http(),
        state.config(),
        &LogQueryParams {
            host: q.host.as_deref(),
            service: q.service.as_deref(),
            level: q.level.as_deref(),
            source_type: q.source_type.as_deref(),
            q: q.q.as_deref(),
            since: q.since.as_deref().or(Some("1h")),
            limit: q.limit.or(Some(120)),
        },
    )
    .await;
    match res {
        Ok(data) => Json(data).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": err.to_string(), "entries": [] })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub(crate) struct LogsTailQuery {
    host: Option<String>,
    service: Option<String>,
    level: Option<String>,
    q: Option<String>,
}

pub(crate) async fn logs_tail_handler(
    State(state): State<AppState>,
    Query(q): Query<LogsTailQuery>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let stream = stream_log_tail(
        state.http().clone(),
        state.config().clone(),
        &LogQueryParams {
            host: q.host.as_deref(),
            service: q.service.as_deref(),
            level: q.level.as_deref(),
            q: q.q.as_deref(),
            ..Default::default()
        },
    )
    .filter_map(|ev| async move {
        match ev {
            LogTailEvent::Entry(entry) => serde_json::to_string(&entry)
                .ok()
                .map(|data| Ok(Event::default().event("log").data(data))),
            LogTailEvent::Error(msg) => Some(Ok(Event::default().event("error").data(msg))),
        }
    });

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    )
}
