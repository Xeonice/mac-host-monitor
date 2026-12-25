use axum::{
    extract::{Query, State},
    response::sse::{Event, KeepAlive, Sse},
};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::time::Duration;
use tokio_stream::wrappers::UnboundedReceiverStream;

use mhm_core::deploy::job::{job_signature, read_update_job_state};

use crate::routes::OverviewQuery;
use crate::state::AppState;

async fn push_sse_overview(
    tx: &tokio::sync::mpsc::UnboundedSender<Result<Event, Infallible>>,
    state: &AppState,
    host: Option<&str>,
    range: Option<&str>,
) -> bool {
    // On unknown host (or error), skip overview events while keeping the SSE stream open
    // for version and nodes events.
    let Ok(ov) = state.build_overview(host, range).await else {
        return !tx.is_closed();
    };
    let data = serde_json::to_string(&ov).unwrap_or_else(|_| "{}".into());
    tx.send(Ok(Event::default().event("overview").data(data)))
        .is_ok()
}

async fn push_sse_version(
    tx: &tokio::sync::mpsc::UnboundedSender<Result<Event, Infallible>>,
    state: &AppState,
) -> Option<String> {
    let snap = state
        .release_watcher
        .get_snapshot(state.boot_meta(), &state.config().data_dir)
        .await;
    let sig = job_signature(snap.job.as_ref());
    tx.send(Ok(Event::default()
        .event("version")
        .data(json!(snap).to_string())))
        .is_ok()
        .then_some(sig)
}

async fn push_sse_nodes(
    tx: &tokio::sync::mpsc::UnboundedSender<Result<Event, Infallible>>,
    state: &AppState,
    meta: Option<Value>,
) -> bool {
    let mut payload = json!({ "hosts": state.list_managed_hosts().await });
    if let (Some(obj), Some(Value::Object(m))) = (payload.as_object_mut(), meta) {
        for (k, v) in m {
            obj.insert(k, v);
        }
    }
    tx.send(Ok(Event::default()
        .event("nodes")
        .data(payload.to_string())))
        .is_ok()
}

pub(crate) async fn stream_handler(
    State(state): State<AppState>,
    Query(q): Query<OverviewQuery>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Event, Infallible>>();
    // Shorten EventSource reconnect delay from the 3-5s browser default so restarts recover quickly.
    let _ = tx.send(Ok(Event::default().retry(Duration::from_secs(1))));
    let host = q.host;
    let range = q.range.or_else(|| Some("1h".to_string()));
    let mut ver_rx = state.release_watcher.subscribe();
    let mut nodes_rx = state.fleet().subscribe();

    tokio::spawn(async move {
        if !push_sse_overview(&tx, &state, host.as_deref(), range.as_deref()).await {
            return;
        }
        let Some(mut last_job_sig) = push_sse_version(&tx, &state).await else {
            return;
        };
        if !push_sse_nodes(&tx, &state, None).await {
            return;
        }

        let mut ticker = tokio::time::interval(Duration::from_millis(2500));
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = tx.closed() => break,
                _ = ticker.tick() => {
                    if !push_sse_overview(&tx, &state, host.as_deref(), range.as_deref()).await {
                        break;
                    }
                    let cur_job = read_update_job_state(&state.config().data_dir);
                    let cur_sig = job_signature(cur_job.as_ref());
                    if cur_sig != last_job_sig {
                        let Some(sig) = push_sse_version(&tx, &state).await else {
                            break;
                        };
                        last_job_sig = sig;
                    }
                }
                res = ver_rx.recv() => {
                    if matches!(res, Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) {
                        let Some(sig) = push_sse_version(&tx, &state).await else {
                            break;
                        };
                        last_job_sig = sig;
                    } else if res.is_err() {
                        break;
                    }
                }
                res = nodes_rx.recv() => {
                    let meta = match res {
                        Ok(ev) => Some(ev.meta),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => None,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    };
                    if !push_sse_nodes(&tx, &state, meta).await {
                        break;
                    }
                }
            }
        }
    });

    Sse::new(UnboundedReceiverStream::new(rx)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    )
}
