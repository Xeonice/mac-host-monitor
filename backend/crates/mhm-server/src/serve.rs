use axum::{
    body::Body,
    extract::{Request, State},
    http::header,
    middleware::{self, Next},
    response::Response,
    Router,
};
use futures_util::{future::try_join_all, StreamExt};
use std::future::{Future, IntoFuture};
use std::io;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::watch;

/// Serves every listener until `exit` resolves, then stops accepting connections, ends event
/// streams and returns once all remaining requests have finished, or after `grace` at the latest.
pub(crate) async fn serve_until(
    servers: Vec<(TcpListener, Router)>,
    exit: impl Future<Output = ()>,
    grace: Duration,
) -> io::Result<()> {
    let (stop_tx, stop_rx) = watch::channel(false);
    let drained = try_join_all(servers.into_iter().map(|(listener, router)| {
        let app = router.layer(middleware::from_fn_with_state(
            stop_rx.clone(),
            end_event_stream_on_stop,
        ));
        axum::serve(listener, app)
            .with_graceful_shutdown(stopped(stop_rx.clone()))
            .into_future()
    }));
    let deadline = async {
        exit.await;
        let _ = stop_tx.send(true);
        tokio::time::sleep(grace).await;
    };
    tokio::select! {
        res = drained => res.map(|_| ()),
        () = deadline => {
            tracing::warn!("requests still running {grace:?} after the exit signal; closing them");
            Ok(())
        }
    }
}

async fn stopped(mut stop: watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

/// Event streams never finish on their own, so graceful shutdown would wait for them forever.
async fn end_event_stream_on_stop(
    State(stop): State<watch::Receiver<bool>>,
    req: Request,
    next: Next,
) -> Response {
    let res = next.run(req).await;
    let is_event_stream = res
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
    if !is_event_stream {
        return res;
    }
    res.map(|body| Body::from_stream(body.into_data_stream().take_until(stopped(stop))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use std::sync::Arc;
    use std::time::Instant;
    use tokio::sync::{oneshot, Notify};
    use tokio::time::timeout;

    async fn bind() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        (listener, url)
    }

    /// Answers only after `release` fires; `arrived` fires once a request has reached the handler.
    fn blocking_router(arrived: &Arc<Notify>, release: &Arc<Notify>) -> Router {
        let (arrived, release) = (Arc::clone(arrived), Arc::clone(release));
        Router::new().fallback(get(move || {
            let (arrived, release) = (Arc::clone(&arrived), Arc::clone(&release));
            async move {
                arrived.notify_one();
                release.notified().await;
                "done"
            }
        }))
    }

    #[tokio::test]
    async fn waits_for_running_requests_on_every_listener() {
        let (arrived, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let (idle, _) = bind().await;
        let (busy, url) = bind().await;
        let (exit_tx, exit_rx) = oneshot::channel();
        let mut serving = tokio::spawn(serve_until(
            vec![
                (idle, Router::new()),
                (busy, blocking_router(&arrived, &release)),
            ],
            async { exit_rx.await.unwrap() },
            Duration::from_secs(30),
        ));
        let request = tokio::spawn(reqwest::get(url));
        arrived.notified().await;

        exit_tx.send(()).unwrap();
        assert!(
            timeout(Duration::from_millis(200), &mut serving)
                .await
                .is_err(),
            "returned while a request was still running"
        );
        release.notify_one();
        let res = request.await.unwrap().unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(res.text().await.unwrap(), "done");
        serving.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn gives_up_on_stuck_requests_after_grace() {
        let arrived = Arc::new(Notify::new());
        let (listener, url) = bind().await;
        let (exit_tx, exit_rx) = oneshot::channel();
        let grace = Duration::from_millis(200);
        let serving = tokio::spawn(serve_until(
            vec![(listener, blocking_router(&arrived, &Arc::default()))],
            async { exit_rx.await.unwrap() },
            grace,
        ));
        let _request = tokio::spawn(reqwest::get(url));
        arrived.notified().await;

        let exit_at = Instant::now();
        exit_tx.send(()).unwrap();
        timeout(Duration::from_secs(5), serving)
            .await
            .expect("must not wait for a stuck request")
            .unwrap()
            .unwrap();
        assert!(exit_at.elapsed() >= grace);
    }
}
