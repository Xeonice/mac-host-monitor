use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use mhm_core::alerts::engine::AlertEngine;
use mhm_core::app::context::AppContext;
use mhm_core::app::error::AppResult;
use mhm_core::app::hosts::host_overview;
use mhm_core::app::nodes::list_managed_hosts;
use mhm_core::config::AppConfig;
use mhm_core::deploy::release::ReleaseWatcher;
use mhm_core::fleet::registry::NodeRegistry;
use mhm_core::host::collector::LocalCollector;
use mhm_core::host::overview::{HostOverview, OverviewRange};
use mhm_core::models::HostSummary;
use mhm_core::services::scheduler::ProbeScheduler;
use mhm_core::store::MonitorStore;
use mhm_core::version::BuildMeta;

use crate::auth::AuthState;

#[derive(Clone)]
pub struct AppState {
    pub app: Arc<AppContext>,
    pub release_watcher: Arc<ReleaseWatcher>,
    pub auth: AuthState,
    pub started_at: Instant,
    pub web_dir: PathBuf,
}

impl AppState {
    pub fn config(&self) -> &AppConfig {
        &self.app.config
    }

    pub fn store(&self) -> &MonitorStore {
        &self.app.store
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.app.http
    }

    pub fn collector(&self) -> &Arc<LocalCollector> {
        &self
            .app
            .local
            .as_ref()
            .expect("Hub AppContext has local runtime")
            .collector
    }

    pub fn probes(&self) -> &Arc<ProbeScheduler> {
        &self
            .app
            .local
            .as_ref()
            .expect("Hub AppContext has local runtime")
            .probes
    }

    pub fn fleet(&self) -> &Arc<NodeRegistry> {
        &self
            .app
            .hub
            .as_ref()
            .expect("Hub AppContext has hub runtime")
            .fleet
    }

    pub fn alerts(&self) -> &Arc<AlertEngine> {
        &self
            .app
            .hub
            .as_ref()
            .expect("Hub AppContext has hub runtime")
            .alerts
    }

    pub fn boot_meta(&self) -> &BuildMeta {
        &self
            .app
            .hub
            .as_ref()
            .expect("Hub AppContext has hub runtime")
            .boot_meta
    }

    pub async fn list_managed_hosts(&self) -> Vec<HostSummary> {
        list_managed_hosts(&self.app).await
    }

    pub async fn build_overview(
        &self,
        host_param: Option<&str>,
        range_param: Option<&str>,
    ) -> AppResult<HostOverview> {
        host_overview(&self.app, host_param, OverviewRange::parse(range_param)).await
    }
}
