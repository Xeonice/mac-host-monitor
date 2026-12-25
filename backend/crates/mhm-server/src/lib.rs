mod auth;
mod gateway;
mod mcp_http;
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
use mhm_core::config::AppConfig;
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
    pub host: String,
    pub web_dir: PathBuf,
    pub cors_origins: Vec<String>,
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

    let mgmt_app = build_management_router(state.clone(), &opts.cors_origins);
    let mgmt_addr = format!("{}:{}", opts.host, state.config().port);
    let mgmt_listener = tokio::net::TcpListener::bind(&mgmt_addr).await?;
    tracing::info!(
        "Mac Host Monitor Rust server listening on http://{} (host={}, web_dir={}, vl={})",
        mgmt_addr,
        state.config().local_host_name(),
        opts.web_dir.display(),
        state.config().victoria_logs_url
    );

    if state.config().has_dedicated_gateway_port() {
        let gw_addr = format!(
            "{}:{}",
            state.config().gateway_host,
            state.config().gateway_port
        );
        let gw_app = build_node_gateway_router(state.clone());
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

    hw_task.abort();
    prune_task.abort();
    release_watcher.stop();
    fleet.stop_watchdog();
    probes.stop();
    collector.stop();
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
