use std::sync::Arc;

use crate::alerts::engine::AlertEngine;
use crate::config::AppConfig;
use crate::fleet::registry::NodeRegistry;
use crate::host::collector::LocalCollector;
use crate::services::scheduler::ProbeScheduler;
use crate::store::MonitorStore;
use crate::version::BuildMeta;

#[derive(Clone)]
pub struct LocalRuntime {
    pub collector: Arc<LocalCollector>,
    pub probes: Arc<ProbeScheduler>,
}

#[derive(Clone)]
pub struct HubRuntime {
    pub fleet: Arc<NodeRegistry>,
    pub alerts: Arc<AlertEngine>,
    pub boot_meta: BuildMeta,
}

#[derive(Clone)]
pub struct AppContext {
    pub config: AppConfig,
    pub store: MonitorStore,
    pub http: reqwest::Client,
    /// 本机实时数据：采集器 + 探测调度器。web 服务和子节点代理有；CLI、stdio MCP 没有。
    pub local: Option<LocalRuntime>,
    /// 主机独有：子节点登记处 + 告警引擎。只有 web 服务有。
    pub hub: Option<HubRuntime>,
}

impl AppContext {
    pub fn standalone(config: AppConfig, store: MonitorStore) -> Self {
        Self {
            config,
            store,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            local: None,
            hub: None,
        }
    }

    pub fn node(
        config: AppConfig,
        store: MonitorStore,
        http: reqwest::Client,
        collector: Arc<LocalCollector>,
        probes: Arc<ProbeScheduler>,
    ) -> Self {
        Self {
            config,
            store,
            http,
            local: Some(LocalRuntime { collector, probes }),
            hub: None,
        }
    }

    pub fn hub(
        config: AppConfig,
        store: MonitorStore,
        http: reqwest::Client,
        local: LocalRuntime,
        hub: HubRuntime,
    ) -> Self {
        Self {
            config,
            store,
            http,
            local: Some(local),
            hub: Some(hub),
        }
    }

    /// Returns the running `LocalCollector` if present; otherwise creates a
    /// temporary collector and refreshes local machine metadata before returning.
    pub async fn local_collector(&self) -> Arc<LocalCollector> {
        if let Some(local) = &self.local {
            return Arc::clone(&local.collector);
        }
        let col = LocalCollector::new();
        col.refresh_meta().await;
        col
    }
}
