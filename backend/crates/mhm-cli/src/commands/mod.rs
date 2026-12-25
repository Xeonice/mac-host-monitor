pub(crate) mod alerts;
pub(crate) mod deploy;
pub(crate) mod doctor;
pub(crate) mod logs;
pub(crate) mod metrics;
pub(crate) mod nodes;
pub(crate) mod serve;
pub(crate) mod services;
pub(crate) mod update;

use anyhow::Result;
use mhm_core::app::context::AppContext;
use mhm_core::config::AppConfig;
use mhm_core::store::MonitorStore;

pub(crate) fn open_standalone_ctx(cfg: AppConfig) -> Result<AppContext> {
    let store = MonitorStore::open(&cfg.data_dir)?;
    Ok(AppContext::standalone(cfg, store))
}
