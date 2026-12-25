use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderValue, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};

use crate::state::AppState;

pub(crate) async fn victoria_proxy_handler(
    State(state): State<AppState>,
    uri: Uri,
    req: Request,
) -> Response {
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or(uri.path());
    let target = format!("{}{}", state.config().victoria_logs_url, path_and_query);
    let method = req.method().clone();
    let req_headers = req.headers().clone();

    let mut builder = state.http().request(method.clone(), &target);
    for (name, value) in &req_headers {
        if name == header::HOST || name == header::ACCEPT_ENCODING {
            continue;
        }
        builder = builder.header(name, value);
    }

    if method != Method::GET && method != Method::HEAD {
        if let Ok(bytes) = axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024).await {
            builder = builder.body(bytes);
        }
    }

    match builder.send().await {
        Ok(upstream) => {
            let status = upstream.status();
            let mut resp_headers = axum::http::HeaderMap::new();
            for (name, value) in upstream.headers() {
                if name == header::CONTENT_ENCODING
                    || name == header::CONTENT_LENGTH
                    || name == header::TRANSFER_ENCODING
                {
                    continue;
                }
                resp_headers.insert(name.clone(), value.clone());
            }
            let body = Body::from_stream(upstream.bytes_stream());
            let mut resp = Response::new(body);
            *resp.status_mut() = status;
            *resp.headers_mut() = resp_headers;
            resp
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            format!("VictoriaLogs upstream error: {err}"),
        )
            .into_response(),
    }
}

pub(crate) async fn spa_fallback_handler(State(state): State<AppState>) -> Response {
    let idx_path = state.web_dir.join("index.html");
    match tokio::fs::read_to_string(&idx_path).await {
        Ok(html) => {
            let mut resp = (StatusCode::OK, axum::response::Html(html)).into_response();
            resp.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-cache, no-store, must-revalidate"),
            );
            resp
        }
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Frontend not built yet. Run `pnpm build` inside frontend/.",
        )
            .into_response(),
    }
}
