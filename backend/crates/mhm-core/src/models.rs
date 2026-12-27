use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::version::BuildMeta;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthPayload {
    pub status: String,
    pub version: String,
    pub tag: String,
    pub built_at: String,
    pub uptime_sec: u64,
    pub macmon_live: bool,
    pub services_monitored: usize,
    pub last_probe_at: i64,
    pub cf_access_enabled: bool,
    pub mcp_http_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSummary {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: String,
    pub status: String,
    pub is_local: bool,
    pub info: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_gb: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lan_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tailscale_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rpc_connected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_pct: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub ts: String,
    pub level: String,
    pub service: String,
    pub source_type: String,
    pub host: String,
    pub msg: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogServiceStat {
    pub service: String,
    pub source_type: String,
    pub count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogHostStat {
    pub host: String,
    pub count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogQueryResponse {
    pub query: String,
    pub entries: Vec<LogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertRuleRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub threshold: f64,
    pub duration_mins: i64,
    pub channel: String,
    pub enabled: i64,
    pub description: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AlertRulePatch {
    pub enabled: Option<bool>,
    pub threshold: Option<f64>,
    pub duration_mins: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertEventRow {
    pub id: i64,
    pub ts: i64,
    pub host_id: String,
    pub rule_id: String,
    pub target: String,
    pub severity: String,
    pub title: String,
    pub message: String,
    pub channel_used: String,
    pub delivered: i64,
}

#[derive(Debug, Clone)]
pub struct NewAlertEvent {
    pub host_id: String,
    pub rule_id: String,
    pub target: String,
    pub severity: String,
    pub title: String,
    pub message: String,
    pub channel_used: String,
    pub delivered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertStateRow {
    pub rule_id: String,
    pub host_id: String,
    pub target: String,
    pub source: String,
    pub phase: String,
    pub level: String,
    pub since_ms: i64,
    pub event_id: i64,
    pub delivered: bool,
    pub ever_delivered: bool,
    pub attempts: u32,
    pub next_retry_at: Option<i64>,
    pub force_direct: bool,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct MachineMeta {
    pub hostname: String,
    pub chip: String,
    pub os_version: String,
    pub arch: String,
    pub core_count: i64,
    pub memory_gb: f64,
    pub lan_ip: String,
    pub tailscale_ip: String,
}

impl MachineMeta {
    /// Initial metadata used by `LocalCollector` before the first system probe completes.
    /// Unknown fields (`chip`, `os_version`, `lan_ip`, `tailscale_ip`) stay empty so startup
    /// telemetry never overwrites known Hub state; display fallbacks are applied on read.
    pub fn local_placeholder() -> Self {
        Self {
            hostname: hostname::get()
                .ok()
                .and_then(|s| s.into_string().ok())
                .unwrap_or_else(|| "local-mac".to_string()),
            chip: String::new(),
            os_version: String::new(),
            arch: std::env::consts::ARCH.to_string(),
            core_count: std::thread::available_parallelism()
                .map(|n| n.get() as i64)
                .unwrap_or(1),
            memory_gb: 0.0,
            lan_ip: String::new(),
            tailscale_ip: String::new(),
        }
    }

    pub fn with_defaults(&self, default_chip: &str) -> Self {
        let mut out = self.clone();
        if out.chip.trim().is_empty() {
            out.chip = default_chip.to_string();
        }
        if out.os_version.trim().is_empty() {
            out.os_version = "macOS".to_string();
        }
        out
    }

    /// Returns a copy with display fallbacks for unknown local host fields.
    pub fn local_display(&self) -> Self {
        self.with_defaults("Apple Silicon")
    }

    /// Returns the Tailscale IP when present, otherwise the LAN IP when present.
    pub fn preferred_ip(&self) -> Option<&str> {
        let ts = self.tailscale_ip.trim();
        if !ts.is_empty() {
            return Some(ts);
        }
        let lan = self.lan_ip.trim();
        if !lan.is_empty() {
            return Some(lan);
        }
        None
    }

    /// Merges incoming telemetry machine metadata into `self`.
    /// Empty fields retain the previous value, except `tailscale_ip` which
    /// always follows the incoming payload when `incoming` is present (an empty
    /// string indicates Tailscale was turned off).
    pub fn merge_telemetry(
        &self,
        incoming: Option<&MachineMeta>,
        macmon_ram_gb: Option<f64>,
    ) -> MachineMeta {
        let pick_str = |new_val: Option<&str>, old_val: &str| -> String {
            new_val
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| old_val.to_string())
        };
        let memory_gb = incoming
            .map(|m| m.memory_gb)
            .filter(|&g| g > 0.0)
            .or_else(|| macmon_ram_gb.filter(|&g| g > 0.0))
            .unwrap_or(self.memory_gb);
        MachineMeta {
            hostname: pick_str(incoming.map(|m| m.hostname.as_str()), &self.hostname),
            chip: pick_str(incoming.map(|m| m.chip.as_str()), &self.chip),
            os_version: pick_str(incoming.map(|m| m.os_version.as_str()), &self.os_version),
            arch: pick_str(incoming.map(|m| m.arch.as_str()), &self.arch),
            core_count: incoming
                .map(|m| m.core_count)
                .filter(|&c| c > 0)
                .unwrap_or(self.core_count),
            memory_gb,
            lan_ip: pick_str(incoming.map(|m| m.lan_ip.as_str()), &self.lan_ip),
            tailscale_ip: incoming
                .map(|m| m.tailscale_ip.clone())
                .unwrap_or_else(|| self.tailscale_ip.clone()),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentBuildInfo {
    pub agent_version: String,
    pub agent_commit: String,
    pub agent_built_at: String,
}

impl AgentBuildInfo {
    pub fn merge_from_build_meta(&self, b_meta: Option<&BuildMeta>) -> Self {
        let next_ver = b_meta
            .map(|b| {
                if !b.tag.is_empty() {
                    b.tag.clone()
                } else if !b.version.is_empty() {
                    format!("v{}", b.version)
                } else {
                    String::new()
                }
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.agent_version.clone());
        let next_commit = b_meta
            .map(|b| b.commit.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.agent_commit.clone());
        let next_built_at = b_meta
            .map(|b| b.built_at.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.agent_built_at.clone());
        Self {
            agent_version: next_ver,
            agent_commit: next_commit,
            agent_built_at: next_built_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedNodeRow {
    pub id: String,
    pub name: String,
    pub token_hash: String,
    #[serde(flatten)]
    pub machine: MachineMeta,
    #[serde(flatten)]
    pub agent: AgentBuildInfo,
    pub status: String,
    pub last_seen_at: i64,
    pub created_at: i64,
    pub meta_json: String,
}

impl PairedNodeRow {
    pub fn display_machine(&self) -> MachineMeta {
        let mut m = self.machine.with_defaults("Mac Node");
        m.hostname = self.name.clone();
        m
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingTokenRow {
    pub id: String,
    pub code_hint: String,
    pub hub_url: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacmonSampleRecord {
    pub ts: i64,
    pub host_id: String,
    pub cpu_pct: f64,
    pub mem_pct: f64,
    pub mem_pressure: f64,
    pub gpu_pct: f64,
    pub cpu_temp: f64,
    pub gpu_temp: f64,
    pub fan_rpm: i64,
    pub sys_power: f64,
    pub chip_power: f64,
    pub disk_read_mb: f64,
    pub disk_write_mb: f64,
    pub net_in_mb: f64,
    pub net_out_mb: f64,
}

#[derive(Debug, Clone)]
pub struct ServiceCheckHourlyInput {
    pub ts: i64,
    pub host_id: String,
    pub service_id: String,
    pub status: String,
    pub latency_ms: i64,
    pub summary: String,
    pub layers_json: String,
}

#[derive(Debug, Clone)]
pub struct ServiceCheckRow {
    pub ts: i64,
    pub status: String,
    pub latency_ms: i64,
    pub summary: String,
    pub layers_json: String,
}

#[derive(Debug, Clone)]
pub struct ServiceCheckHourlyRow {
    pub hour_ts: i64,
    pub total_count: i64,
    pub up_count: i64,
    pub warn_count: i64,
    pub down_count: i64,
    pub latency_sum: i64,
    pub latency_count: i64,
    pub latency_max: i64,
    pub last_incident_ts: Option<i64>,
    pub last_incident_status: Option<String>,
    pub last_incident_summary: Option<String>,
    pub last_incident_layers_json: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LatestServiceCheckRow {
    pub ts: i64,
    pub service_id: String,
    pub status: String,
    pub latency_ms: i64,
    pub summary: String,
    pub layers_json: String,
}

#[derive(Debug, Clone)]
pub struct CompletePairingDbInput {
    pub token_row_id: String,
    pub default_node_id: String,
    pub node_name: String,
    pub node_token_hash: String,
    pub machine: MachineMeta,
    pub agent: AgentBuildInfo,
    pub now_ms: i64,
}

#[derive(Debug, Clone)]
pub struct PairedNodeTelemetryDbPatch {
    pub machine: MachineMeta,
    pub agent: AgentBuildInfo,
    pub last_seen_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeLayer {
    pub text: String,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceBucketIncident {
    pub ts: i64,
    pub status: String,
    pub summary: String,
    pub failed_layers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceBucket {
    pub start_ts: i64,
    pub end_ts: i64,
    pub status: String,
    pub total: i64,
    pub up_count: i64,
    pub warn_count: i64,
    pub down_count: i64,
    pub uptime_pct: Option<f64>,
    pub avg_latency_ms: i64,
    pub max_latency_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incident: Option<ServiceBucketIncident>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceStatusSnapshot {
    pub id: String,
    pub badge: String,
    pub host: String,
    pub group: String,
    pub name: String,
    pub status: String,
    pub latency_ms: i64,
    pub summary: String,
    pub layers: Vec<ProbeLayer>,
    pub log_service: String,
    pub force_direct_telegram: bool,
    pub source: String,
    pub editable: bool,
    pub checked_at: i64,
    #[serde(rename = "uptime24h", default)]
    pub uptime_24h: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    #[serde(default)]
    pub uptime_pct: Option<f64>,
    pub strip: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buckets: Option<Vec<ServiceBucket>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_meta_merge_preserves_old_on_empty_and_clears_tailscale_ip() {
        let old = MachineMeta {
            hostname: "sub-mac".into(),
            chip: "Apple M4".into(),
            os_version: "macOS 15.1".into(),
            arch: "aarch64".into(),
            core_count: 10,
            memory_gb: 24.0,
            lan_ip: "192.168.1.20".into(),
            tailscale_ip: "100.64.0.9".into(),
        };

        // Incoming has empty fields AND empty tailscale_ip (Tailscale turned off)
        let incoming = MachineMeta {
            hostname: String::new(),
            chip: String::new(),
            os_version: "macOS 15.2".into(),
            arch: String::new(),
            core_count: 0,
            memory_gb: 0.0,
            lan_ip: String::new(),
            tailscale_ip: String::new(),
        };
        let merged = old.merge_telemetry(Some(&incoming), None);
        assert_eq!(merged.hostname, "sub-mac");
        assert_eq!(merged.chip, "Apple M4");
        assert_eq!(merged.os_version, "macOS 15.2");
        assert_eq!(merged.arch, "aarch64");
        assert_eq!(merged.core_count, 10);
        assert_eq!(merged.memory_gb, 24.0);
        assert_eq!(merged.lan_ip, "192.168.1.20");
        assert_eq!(merged.tailscale_ip, "");

        // When incoming is None, tailscale_ip is preserved
        let merged_none = old.merge_telemetry(None, Some(32.0));
        assert_eq!(merged_none.tailscale_ip, "100.64.0.9");
        assert_eq!(merged_none.memory_gb, 32.0);
    }

    #[test]
    fn local_placeholder_preserves_known_node_fields_and_has_no_preferred_ip() {
        let known = MachineMeta {
            hostname: "sub-mac".into(),
            chip: "Apple M4".into(),
            os_version: "macOS 15.1".into(),
            arch: "aarch64".into(),
            core_count: 10,
            memory_gb: 24.0,
            lan_ip: "192.168.1.20".into(),
            tailscale_ip: "100.64.0.9".into(),
        };
        let placeholder = MachineMeta::local_placeholder();
        assert_eq!(placeholder.preferred_ip(), None);

        let merged = known.merge_telemetry(Some(&placeholder), None);
        assert_eq!(merged.chip, "Apple M4");
        assert_eq!(merged.os_version, "macOS 15.1");
        assert_eq!(merged.lan_ip, "192.168.1.20");
    }
}
