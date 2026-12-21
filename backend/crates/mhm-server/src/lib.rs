pub mod auth;

use anyhow::Result;
use axum::{
    body::Body,
    extract::{Path as AxumPath, Query, Request, State},
    http::{header, HeaderValue, Method, StatusCode, Uri},
    middleware,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Redirect, Response,
    },
    routing::{any, get, patch},
    Json, Router,
};
use chrono::Utc;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tower_http::{
    cors::{AllowOrigin, Any, CorsLayer},
    services::ServeDir,
};

use mhm_core::beszel::{get_local_host_name, list_beszel_hosts};
use mhm_core::config::AppConfig;
use mhm_core::logs::{
    get_victoria_logs_tail_url, list_log_hosts, list_log_services, normalize_level,
    normalize_log_host, query_logs, LogQueryParams,
};
use mhm_core::models::{AlertRulePatch, HealthPayload, HostSummary, LogEntry, VersionPayload};
use mhm_core::store::MonitorStore;
use mhm_core::version::{get_build_meta, BuildMeta, RELEASES_PAGE_URL, REPO_SLUG};

use crate::auth::{cf_access_middleware, AuthState};

#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub host: String,
    pub port: u16,
    pub gateway_host: String,
    pub gateway_port: u16,
    pub web_dir: PathBuf,
    pub cors_origins: Vec<String>,
}

#[derive(Clone)]
pub struct AppState {
    pub config: AppConfig,
    pub store: MonitorStore,
    pub http: reqwest::Client,
    pub auth: AuthState,
    pub boot_meta: BuildMeta,
    pub started_at: Instant,
    pub web_dir: PathBuf,
}

impl AppState {
    pub fn list_managed_hosts(&self) -> Vec<HostSummary> {
        let local_name = get_local_host_name(&self.config);
        let mut hosts = vec![HostSummary {
            id: "local".to_string(),
            name: local_name.clone(),
            host: "127.0.0.1".to_string(),
            port: "8095".to_string(),
            status: "up".to_string(),
            is_local: true,
            info: json!({}),
            role: Some("hub".to_string()),
            source: Some("local".to_string()),
            chip: None,
            memory_gb: None,
            os_version: None,
            arch: None,
            core_count: None,
            lan_ip: None,
            tailscale_ip: None,
            agent_version: Some(self.boot_meta.tag.clone()),
            last_seen_at: Some(Utc::now().timestamp_millis()),
            rpc_connected: Some(true),
            cpu_pct: None,
        }];

        if let Ok(paired) = self.store.list_paired_nodes() {
            for n in paired {
                let ip = if !n.tailscale_ip.is_empty() {
                    n.tailscale_ip.clone()
                } else if !n.lan_ip.is_empty() {
                    n.lan_ip.clone()
                } else {
                    "node".to_string()
                };
                hosts.push(HostSummary {
                    id: n.id,
                    name: n.name,
                    host: ip,
                    port: "node".to_string(),
                    status: n.status,
                    is_local: false,
                    info: serde_json::from_str(&n.meta_json).unwrap_or_else(|_| json!({})),
                    role: Some("node".to_string()),
                    source: Some("paired".to_string()),
                    chip: if n.chip.is_empty() {
                        None
                    } else {
                        Some(n.chip)
                    },
                    memory_gb: if n.memory_gb > 0.0 {
                        Some(n.memory_gb)
                    } else {
                        None
                    },
                    os_version: if n.os_version.is_empty() {
                        None
                    } else {
                        Some(n.os_version)
                    },
                    arch: if n.arch.is_empty() {
                        None
                    } else {
                        Some(n.arch)
                    },
                    core_count: if n.core_count > 0 {
                        Some(n.core_count)
                    } else {
                        None
                    },
                    lan_ip: if n.lan_ip.is_empty() {
                        None
                    } else {
                        Some(n.lan_ip)
                    },
                    tailscale_ip: if n.tailscale_ip.is_empty() {
                        None
                    } else {
                        Some(n.tailscale_ip)
                    },
                    agent_version: if n.agent_version.is_empty() {
                        None
                    } else {
                        Some(n.agent_version)
                    },
                    last_seen_at: if n.last_seen_at > 0 {
                        Some(n.last_seen_at)
                    } else {
                        None
                    },
                    rpc_connected: None,
                    cpu_pct: None,
                });
            }
        }

        for b in list_beszel_hosts(&self.config) {
            if b.is_local || b.name.eq_ignore_ascii_case(&local_name) {
                continue;
            }
            if hosts.iter().any(|h| h.name.eq_ignore_ascii_case(&b.name)) {
                continue;
            }
            hosts.push(HostSummary {
                id: b.id,
                name: b.name,
                host: b.host,
                port: b.port,
                status: b.status,
                is_local: false,
                info: b.info,
                role: Some("beszel".to_string()),
                source: Some("beszel".to_string()),
                chip: None,
                memory_gb: None,
                os_version: None,
                arch: None,
                core_count: None,
                lan_ip: None,
                tailscale_ip: None,
                agent_version: None,
                last_seen_at: None,
                rpc_connected: None,
                cpu_pct: None,
            });
        }

        hosts
    }
}

pub fn build_cors_layer(origins: &[String]) -> Option<CorsLayer> {
    if origins.is_empty() {
        return None;
    }
    let layer = CorsLayer::new()
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(Any);
    if origins.iter().any(|o| o == "*") {
        Some(layer.allow_origin(Any))
    } else {
        let parsed: Vec<HeaderValue> = origins
            .iter()
            .filter_map(|o| HeaderValue::from_str(o).ok())
            .collect();
        if parsed.is_empty() {
            None
        } else {
            Some(layer.allow_origin(AllowOrigin::list(parsed)))
        }
    }
}

pub fn build_management_router(state: AppState, cors_origins: &[String]) -> Router {
    let assets_dir = state.web_dir.join("assets");
    let router = Router::new()
        .route("/api/health", get(health_handler))
        .route("/api/version", get(version_handler))
        .route("/api/update/status", get(update_status_handler))
        .route("/api/hosts", get(hosts_handler))
        .route("/api/overview", get(overview_handler))
        .route("/api/stream", get(stream_handler))
        .route("/api/logs/services", get(logs_services_handler))
        .route("/api/logs/hosts", get(logs_hosts_handler))
        .route("/api/logs/query", get(logs_query_handler))
        .route("/api/logs/tail", get(logs_tail_handler))
        .route("/api/alerts", get(alerts_handler))
        .route("/api/alerts/rules/{id}", patch(alerts_rule_patch_handler))
        .route(
            "/vmui",
            get(|| async { Redirect::temporary("/select/vmui/") }),
        )
        .route(
            "/vmui/",
            get(|| async { Redirect::temporary("/select/vmui/") }),
        )
        .route("/select/{*path}", any(victoria_proxy_handler))
        .nest_service("/assets", ServeDir::new(assets_dir))
        .fallback(spa_fallback_handler)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            cf_access_middleware,
        ))
        .with_state(state);

    if let Some(cors) = build_cors_layer(cors_origins) {
        router.layer(cors)
    } else {
        router
    }
}

pub fn build_node_gateway_router(boot_meta: BuildMeta) -> Router {
    Router::new()
        .route(
            "/api/node/ping",
            get(move || {
                let tag = boot_meta.tag.clone();
                async move {
                    Json(json!({
                        "ok": true,
                        "role": "node-gateway",
                        "version": tag,
                    }))
                }
            }),
        )
        .fallback(|| async {
            (
                StatusCode::NOT_FOUND,
                Json(json!({
                    "error": "Mac Host Monitor Node Gateway: only /api/nodes/pair/complete and /api/node/* are exposed here"
                })),
            )
        })
}

pub async fn run_server(cfg: AppConfig, opts: ServerOptions) -> Result<()> {
    let store = MonitorStore::open(&cfg.data_dir)?;
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .build()?;
    let boot_meta = get_build_meta(&cfg.data_dir);

    let state = AppState {
        config: cfg,
        store,
        http,
        auth: AuthState::default(),
        boot_meta: boot_meta.clone(),
        started_at: Instant::now(),
        web_dir: opts.web_dir.clone(),
    };

    let mgmt_app = build_management_router(state.clone(), &opts.cors_origins);
    let mgmt_addr = format!("{}:{}", opts.host, opts.port);
    let mgmt_listener = tokio::net::TcpListener::bind(&mgmt_addr).await?;
    tracing::info!(
        "Mac Host Monitor Rust server listening on http://{} (host={}, web_dir={}, vl={})",
        mgmt_addr,
        get_local_host_name(&state.config),
        opts.web_dir.display(),
        state.config.victoria_logs_url
    );

    if opts.gateway_port != opts.port {
        let gw_addr = format!("{}:{}", opts.gateway_host, opts.gateway_port);
        let gw_app = build_node_gateway_router(boot_meta);
        let gw_listener = tokio::net::TcpListener::bind(&gw_addr).await?;
        tracing::info!("Node gateway listening on http://{}", gw_addr);
        tokio::select! {
            res = axum::serve(mgmt_listener, mgmt_app).with_graceful_shutdown(shutdown_signal()) => { res?; }
            res = axum::serve(gw_listener, gw_app).with_graceful_shutdown(shutdown_signal()) => { res?; }
        }
    } else {
        axum::serve(mgmt_listener, mgmt_app)
            .with_graceful_shutdown(shutdown_signal())
            .await?;
    }

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

async fn health_handler(State(state): State<AppState>) -> Json<HealthPayload> {
    let access = state.config.load_access_config();
    let mcp_http = state.config.load_mcp_http_config();
    Json(HealthPayload {
        status: "ok".to_string(),
        version: state.boot_meta.version.clone(),
        tag: state.boot_meta.tag.clone(),
        built_at: state.boot_meta.built_at.clone(),
        uptime_sec: state.started_at.elapsed().as_secs(),
        macmon_live: false,
        services_monitored: 0,
        last_probe_at: 0,
        cf_access_enabled: access.enabled,
        mcp_http_enabled: mcp_http.enabled,
    })
}

async fn version_handler(State(state): State<AppState>) -> Json<VersionPayload> {
    Json(VersionPayload {
        ok: true,
        checked_at: Utc::now().to_rfc3339(),
        cached: true,
        repo: REPO_SLUG.to_string(),
        releases_url: RELEASES_PAGE_URL.to_string(),
        current: state.boot_meta.clone(),
        latest: None,
        update_available: false,
        job: None,
    })
}

async fn update_status_handler(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "boot": state.boot_meta,
        "job": Value::Null,
    }))
}

async fn hosts_handler(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "hosts": state.list_managed_hosts(),
    }))
}

#[derive(Deserialize)]
struct OverviewQuery {
    host: Option<String>,
    range: Option<String>,
}

async fn overview_handler(
    State(state): State<AppState>,
    Query(q): Query<OverviewQuery>,
) -> Json<Value> {
    let now = Utc::now().timestamp_millis();
    let local_name = get_local_host_name(&state.config);
    let target_host = q
        .host
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&local_name)
        .to_string();
    let range = q
        .range
        .as_deref()
        .filter(|r| matches!(*r, "1h" | "24h" | "7d" | "30d"))
        .unwrap_or("1h")
        .to_string();
    let hosts = state.list_managed_hosts();
    let matched = hosts
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case(&target_host));
    let chip = matched
        .and_then(|h| h.chip.clone())
        .unwrap_or_else(|| "Apple Silicon".to_string());
    let mem_total = matched.and_then(|h| h.memory_gb).unwrap_or(0.0);
    let os_ver = matched
        .and_then(|h| h.os_version.clone())
        .unwrap_or_else(|| "macOS".to_string());
    let arch = matched
        .and_then(|h| h.arch.clone())
        .unwrap_or_else(|| std::env::consts::ARCH.to_string());
    let core_count = matched.and_then(|h| h.core_count).unwrap_or(0);
    let lan_ip = matched.and_then(|h| h.lan_ip.clone()).unwrap_or_default();
    let tailscale_ip = matched
        .and_then(|h| h.tailscale_ip.clone())
        .unwrap_or_default();
    let is_local = matched.map(|h| h.is_local).unwrap_or(true);
    let host_id = matched
        .map(|h| h.id.clone())
        .unwrap_or_else(|| "local".to_string());

    Json(json!({
        "ts": now,
        "range": range,
        "host": {
            "id": host_id,
            "name": target_host,
            "status": matched.map(|h| h.status.as_str()).unwrap_or("up"),
            "isLocal": is_local,
            "meta": {
                "hostname": target_host,
                "chip": chip,
                "osVersion": os_ver,
                "arch": arch,
                "coreCount": core_count,
                "lanIp": lan_ip,
                "tailscaleIp": tailscale_ip,
            },
            "uptimeSec": state.started_at.elapsed().as_secs(),
        },
        "cpu": {
            "pct": 0.0,
            "breakdown": { "user": 0.0, "system": 0.0, "idle": 100.0 },
            "loadAvg": [0.0, 0.0, 0.0],
            "pFreqMhz": 0,
            "sFreqMhz": 0,
            "powerW": 0.0,
            "activeRatioPct": 0.0,
            "cores": [],
        },
        "memory": {
            "totalGb": mem_total,
            "usedGb": 0.0,
            "pct": 0.0,
            "pressurePct": 0,
            "pressureLevel": 0,
            "swapTotalGb": 0.0,
            "swapUsedGb": 0.0,
            "powerW": 0.0,
            "breakdown": Value::Null,
        },
        "gpu": {
            "name": "GPU",
            "pct": 0.0,
            "freqMhz": 0,
            "memUsedGb": 0.0,
            "memAllocGb": 0.0,
            "powerW": 0.0,
        },
        "power": {
            "sysW": 0.0,
            "chipW": 0.0,
            "dcInW": 0.0,
            "cpuW": 0.0,
            "gpuW": 0.0,
            "aneW": 0.0,
            "ramDcsW": 0.0,
        },
        "thermal": {
            "cpuAvg": 0.0,
            "gpuAvg": 0.0,
            "maxTemp": 0.0,
            "fanRpm": 0,
            "fanMaxRpm": 0,
            "sensors": [],
        },
        "disk": {
            "totalGb": 0.0,
            "usedGb": 0.0,
            "pct": 0.0,
            "readMb": 0.0,
            "writeMb": 0.0,
            "totalReadTb": 0.0,
            "totalWriteTb": 0.0,
            "nandTemp": 0.0,
        },
        "network": {
            "inMb": 0.0,
            "outMb": 0.0,
            "interfaces": [],
        },
        "history": [],
        "services": [],
    }))
}

async fn stream_handler(
    State(state): State<AppState>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Event, Infallible>>();
    let init_payload = json!({
        "boot": state.boot_meta,
        "version": Value::Null,
        "job": Value::Null,
    });
    let _ = tx.send(Ok(Event::default()
        .event("version")
        .data(init_payload.to_string())));

    let hosts = state.list_managed_hosts();
    let _ = tx.send(Ok(Event::default()
        .event("nodes")
        .data(json!({ "hosts": hosts }).to_string())));

    Sse::new(UnboundedReceiverStream::new(rx)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    )
}

#[derive(Deserialize)]
struct LogsMetaQuery {
    since: Option<String>,
    host: Option<String>,
}

async fn logs_services_handler(
    State(state): State<AppState>,
    Query(q): Query<LogsMetaQuery>,
) -> Json<Value> {
    let since = q.since.as_deref().unwrap_or("24h");
    let host = q.host.as_deref();
    let services = list_log_services(&state.http, &state.config, since, host).await;
    Json(json!({ "services": services }))
}

async fn logs_hosts_handler(
    State(state): State<AppState>,
    Query(q): Query<LogsMetaQuery>,
) -> Json<Value> {
    let since = q.since.as_deref().unwrap_or("24h");
    let known: Vec<String> = state
        .list_managed_hosts()
        .into_iter()
        .map(|h| h.name)
        .collect();
    let hosts = list_log_hosts(&state.http, &state.config, since, &known).await;
    Json(json!({ "hosts": hosts }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogsSearchQuery {
    host: Option<String>,
    service: Option<String>,
    level: Option<String>,
    source_type: Option<String>,
    q: Option<String>,
    since: Option<String>,
    limit: Option<usize>,
}

async fn logs_query_handler(
    State(state): State<AppState>,
    Query(q): Query<LogsSearchQuery>,
) -> Response {
    let res = query_logs(
        &state.http,
        &state.config,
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
struct LogsTailQuery {
    host: Option<String>,
    service: Option<String>,
    level: Option<String>,
    q: Option<String>,
}

async fn logs_tail_handler(
    State(state): State<AppState>,
    Query(q): Query<LogsTailQuery>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let tail_url = get_victoria_logs_tail_url(
        &state.config,
        q.host.as_deref(),
        q.service.as_deref(),
        q.level.as_deref(),
        q.q.as_deref(),
    );
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Event, Infallible>>();
    let client = state.http.clone();
    let cfg = state.config.clone();

    tokio::spawn(async move {
        let Ok(resp) = client.get(&tail_url).send().await else {
            let _ = tx.send(Ok(Event::default()
                .event("error")
                .data("VictoriaLogs tail unreachable")));
            return;
        };
        if !resp.status().is_success() {
            let _ = tx.send(Ok(Event::default().event("error").data(format!(
                "VictoriaLogs tail failed ({})",
                resp.status().as_u16()
            ))));
            return;
        }
        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        while let Some(chunk) = stream.next().await {
            if tx.is_closed() {
                break;
            }
            let Ok(bytes) = chunk else {
                break;
            };
            buf.push_str(&String::from_utf8_lossy(&bytes));
            while let Some(idx) = buf.find('\n') {
                let line = buf[..idx].trim().to_string();
                buf.drain(..=idx);
                if line.is_empty() {
                    continue;
                }
                if let Ok(obj) = serde_json::from_str::<Value>(&line) {
                    let entry = LogEntry {
                        ts: obj
                            .get("_time")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        level: normalize_level(obj.get("level").and_then(|v| v.as_str())),
                        service: obj
                            .get("service")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unknown")
                            .to_string(),
                        source_type: obj
                            .get("source_type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("host")
                            .to_string(),
                        host: normalize_log_host(
                            &cfg,
                            obj.get("host").and_then(|v| v.as_str()).unwrap_or(""),
                        ),
                        msg: obj
                            .get("_msg")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    };
                    if let Ok(data) = serde_json::to_string(&entry) {
                        if tx
                            .send(Ok(Event::default().event("log").data(data)))
                            .is_err()
                        {
                            return;
                        }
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

async fn alerts_handler(State(state): State<AppState>) -> Response {
    let rules = match state.store.get_alert_rules() {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response()
        }
    };
    let events = state.store.get_recent_alert_events(40).unwrap_or_default();
    Json(json!({
        "channels": {
            "hermes": { "configured": false, "healthy": false, "endpoint": "" },
            "telegramDirect": { "configured": false, "chatId": Value::Null },
        },
        "rules": rules,
        "events": events,
    }))
    .into_response()
}

async fn alerts_rule_patch_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(patch): Json<AlertRulePatch>,
) -> Response {
    match state.store.update_alert_rule(&id, &patch) {
        Ok(Some(rule)) => Json(rule).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Alert rule not found" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn victoria_proxy_handler(State(state): State<AppState>, uri: Uri, req: Request) -> Response {
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or(uri.path());
    let target = format!("{}{}", state.config.victoria_logs_url, path_and_query);
    let method = req.method().clone();
    let req_headers = req.headers().clone();

    let mut builder = state.http.request(method.clone(), &target);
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

async fn spa_fallback_handler(State(state): State<AppState>) -> Response {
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

#[cfg(test)]
mod tests {
    use super::*;

    async fn spawn_router(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        format!("http://{}", addr)
    }

    #[tokio::test]
    async fn node_gateway_isolates_non_node_routes() {
        let meta = BuildMeta {
            version: "2.0.0-alpha.1".into(),
            tag: "v2.0.0-alpha.1".into(),
            commit: "test".into(),
            built_at: "".into(),
            source: "local-build".into(),
        };
        let base = spawn_router(build_node_gateway_router(meta)).await;
        let client = reqwest::Client::new();

        let ping = client
            .get(format!("{base}/api/node/ping"))
            .send()
            .await
            .unwrap();
        assert_eq!(ping.status(), 200);
        let body: Value = ping.json().await.unwrap();
        assert_eq!(body["role"], "node-gateway");

        let denied = client
            .get(format!("{base}/api/hosts"))
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), 404);
    }

    #[tokio::test]
    async fn cf_access_middleware_enforces_jwt_and_loopback_rules() {
        let dir = tempfile::tempdir().unwrap();
        let access_file = dir.path().join("access.env");
        std::fs::write(
            &access_file,
            "CF_ACCESS_TEAM_DOMAIN=example.cloudflareaccess.com\nCF_ACCESS_AUD=test-aud-123\nCF_ACCESS_ENFORCE=true\n",
        )
        .unwrap();
        let cfg = AppConfig {
            config_dir: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
            node_env_file: dir.path().join("node.env"),
            access_env_file: access_file,
            mcp_env_file: dir.path().join("mcp.env"),
            victoria_logs_url: "http://127.0.0.1:9428".into(),
            beszel_db_path: dir.path().join("beszel.db"),
        };
        let state = AppState {
            store: MonitorStore::open(dir.path()).unwrap(),
            config: cfg,
            http: reqwest::Client::new(),
            auth: AuthState::default(),
            boot_meta: BuildMeta {
                version: "2.0.0-alpha.1".into(),
                tag: "v2.0.0-alpha.1".into(),
                commit: "test".into(),
                built_at: "".into(),
                source: "local-build".into(),
            },
            started_at: Instant::now(),
            web_dir: dir.path().to_path_buf(),
        };
        let base = spawn_router(build_management_router(state, &[])).await;
        let client = reqwest::Client::new();

        // Loopback health check passes
        let health = client
            .get(format!("{base}/api/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), 200);

        // Missing JWT -> 401
        let unauth = client
            .get(format!("{base}/api/hosts"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        // Malformed JWT -> 403
        let bad_jwt = client
            .get(format!("{base}/api/hosts"))
            .header("cf-access-jwt-assertion", "not-a-jwt")
            .send()
            .await
            .unwrap();
        assert_eq!(bad_jwt.status(), 403);

        // Internal route coming through CF -> 403
        let cf_internal = client
            .get(format!("{base}/api/internal/nodes"))
            .header("cf-ray", "abc123")
            .send()
            .await
            .unwrap();
        assert_eq!(cf_internal.status(), 403);
    }
}
