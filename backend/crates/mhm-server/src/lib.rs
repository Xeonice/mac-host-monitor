mod auth;
mod gateway;
mod mcp_http;
mod origin;
mod proxy;
mod response;
mod router;
mod routes;
mod state;
mod stream;
#[cfg(test)]
mod tests;

use anyhow::Result;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mhm_core::alerts::engine::AlertEngine;
use mhm_core::app::alerts::start_hardware_alert_loop;
use mhm_core::app::context::{AppContext, HubRuntime, LocalRuntime};
use mhm_core::config::{local_connect_host, AppConfig};
use mhm_core::deploy::release::ReleaseWatcher;
use mhm_core::fleet::hub_ipc::ensure_hub_local_token;
use mhm_core::fleet::registry::NodeRegistry;
use mhm_core::host::collector::LocalCollector;
use mhm_core::host::identity::migrate_legacy_local_name;
use mhm_core::services::scheduler::ProbeScheduler;
use mhm_core::store::MonitorStore;
use mhm_core::version::get_build_meta;

use crate::auth::AuthState;
use crate::router::{build_management_router, build_node_gateway_router};
use crate::state::AppState;

#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub web_dir: PathBuf,
}

fn format_bind_addr(host: &str, port: u16) -> String {
    let h = host.trim();
    if h.contains(':') && !h.starts_with('[') {
        format!("[{h}]:{port}")
    } else {
        format!("{h}:{port}")
    }
}

pub async fn run_server(cfg: AppConfig, opts: ServerOptions) -> Result<()> {
    let store = MonitorStore::open(&cfg.data_dir)?;
    if let Err(err) = migrate_legacy_local_name(&cfg, &store) {
        tracing::error!(
            "legacy local host name migration failed (will retry on next startup): {:#}",
            err
        );
    }
    let _ = ensure_hub_local_token(&cfg.data_dir)?;
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .build()?;
    let boot_meta = get_build_meta(&cfg.data_dir);
    let collector = LocalCollector::new();
    collector.start(cfg.clone(), store.clone());
    let probes = ProbeScheduler::new();
    let alerts = AlertEngine::new(http.clone(), cfg.clone(), store.clone());
    probes.start(
        http.clone(),
        cfg.clone(),
        store.clone(),
        Arc::clone(&alerts),
    );
    let fleet = NodeRegistry::new();
    fleet.start_watchdog(store.clone(), Arc::clone(&alerts));
    let release_watcher = ReleaseWatcher::new(&cfg.data_dir, &boot_meta);
    release_watcher.start(http.clone(), cfg.clone(), boot_meta.clone());

    let app = Arc::new(AppContext::hub(
        cfg,
        store,
        http,
        LocalRuntime {
            collector: Arc::clone(&collector),
            probes: Arc::clone(&probes),
        },
        HubRuntime {
            fleet: Arc::clone(&fleet),
            alerts: Arc::clone(&alerts),
            boot_meta,
        },
    ));

    let state = AppState {
        app,
        release_watcher: Arc::clone(&release_watcher),
        auth: AuthState::default(),
        started_at: Instant::now(),
        web_dir: opts.web_dir.clone(),
    };

    let hw_task = start_hardware_alert_loop(Arc::clone(&state.app));

    let prune_store = state.store().clone();
    let prune_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(6 * 3600));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let _ = prune_store.prune_old_data();
        }
    });

    if state.config().cors_origins.iter().any(|o| o.trim() == "*") {
        tracing::warn!(
            "CORS_ORIGINS=* is configured: cross-origin write requests from any non-null Origin are allowed (CSRF risk); prefer explicit origins in monitor.env"
        );
    }

    let mgmt_app = build_management_router(state.clone(), &state.config().cors_origins);
    let mgmt_addr = format_bind_addr(&state.config().web_host, state.config().port);
    let mgmt_listener = tokio::net::TcpListener::bind(&mgmt_addr).await?;
    let gw_bind = if state.config().has_dedicated_gateway_port() {
        let gw_addr = format_bind_addr(&state.config().gateway_host, state.config().gateway_port);
        let gw_listener = tokio::net::TcpListener::bind(&gw_addr).await?;
        Some((gw_addr, gw_listener))
    } else {
        None
    };

    let bound_addr = mgmt_listener.local_addr()?;
    let bound_url = format!(
        "http://{}:{}",
        local_connect_host(&bound_addr.ip().to_string()),
        bound_addr.port()
    );
    let my_pid = std::process::id();
    if let Err(err) = state
        .config()
        .write_runtime_web_endpoint(&bound_url, my_pid)
    {
        tracing::warn!("failed to write runtime .web-endpoint file: {err}");
    }
    tracing::info!(
        "Mac Host Monitor Rust server listening on {} (bind={}, host={}, web_dir={}, vl={})",
        bound_url,
        mgmt_addr,
        state.config().local_host_name(),
        opts.web_dir.display(),
        state.config().victoria_logs_url
    );

    let serve_res = if let Some((gw_addr, gw_listener)) = gw_bind {
        let gw_app = build_node_gateway_router(state.clone());
        tracing::info!("Node gateway listening on http://{}", gw_addr);
        tokio::select! {
            res = axum::serve(mgmt_listener, mgmt_app).with_graceful_shutdown(shutdown_signal()) => { res }
            res = axum::serve(gw_listener, gw_app).with_graceful_shutdown(shutdown_signal()) => { res }
        }
    } else {
        axum::serve(mgmt_listener, mgmt_app)
            .with_graceful_shutdown(shutdown_signal())
            .await
    };

    state.config().remove_runtime_web_endpoint_if_owned(my_pid);
    hw_task.abort();
    prune_task.abort();
    release_watcher.stop();
    fleet.stop_watchdog();
    probes.stop();
    collector.stop();
    serve_res?;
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
