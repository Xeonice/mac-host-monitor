mod mutations;
mod queries;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::nodes::PairedNodeServicesData;
use crate::models::ServiceStatusSnapshot;
use crate::services::definitions::{DeleteDropinResult, ServiceConfigIssue, ServiceDef};
use crate::services::probe::ProbeOutcome;

pub use mutations::{
    refresh_services, remove_service, save_service, save_service_with_snapshot_host, test_service,
    test_service_with_def,
};
pub use queries::{
    discover_services, get_services_overview, service_definitions, service_snapshots,
};

pub(super) const NODE_SERVICE_RPC_TIMEOUT_MS: u64 = 15_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceSnapshotsResult {
    pub checked_at: i64,
    pub range: String,
    pub interval_seconds: Option<u64>,
    pub config_issues: Vec<ServiceConfigIssue>,
    pub services: Vec<ServiceStatusSnapshot>,
}

impl ServiceSnapshotsResult {
    pub fn from_paired(range: &str, data: PairedNodeServicesData) -> Self {
        Self {
            checked_at: data.checked_at,
            range: range.to_string(),
            interval_seconds: data.interval_seconds,
            config_issues: data.config_issues,
            services: data.services,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceDefinitionsResult {
    pub host: String,
    pub is_paired: bool,
    pub interval_seconds: Option<u64>,
    #[serde(rename = "configIssues")]
    pub config_issues: Vec<ServiceConfigIssue>,
    pub definitions: Vec<ServiceDef>,
}

#[derive(Debug, Clone, Default)]
pub struct DiscoverFilter {
    pub kind: Option<String>,
    pub unmonitored_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverCandidate {
    pub key: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub already_monitored: bool,
    pub draft: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverServicesResult {
    pub host: String,
    pub scanned_at: i64,
    pub candidates: Vec<DiscoverCandidate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveVerifyMode {
    /// Save without running a pre-save probe.
    Skip,
    /// Probe before saving; refuse to save if the probe returns `down`.
    RequireHealthy,
    /// Probe before saving, but save even if the probe returns `down`.
    ProbeAndAllowUnhealthy,
}

#[derive(Debug, Clone)]
pub struct SaveServiceResult {
    pub saved: bool,
    pub service: Option<ServiceDef>,
    pub file: Option<String>,
    pub interval_seconds: Option<u64>,
    pub probe_result: Option<ProbeOutcome>,
    pub range: String,
    pub services: Vec<ServiceStatusSnapshot>,
}

#[derive(Debug, Clone)]
pub struct RemoveServiceResult {
    pub deleted: bool,
    pub file: Option<String>,
    pub is_paired: bool,
    pub range: String,
    pub services: Vec<ServiceStatusSnapshot>,
}

impl RemoveServiceResult {
    pub fn to_delete_result(&self) -> DeleteDropinResult {
        DeleteDropinResult {
            deleted: self.deleted,
            file: self.file.clone(),
        }
    }
}
