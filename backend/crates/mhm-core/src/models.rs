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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedNodeRow {
    pub id: String,
    pub name: String,
    pub token_hash: String,
    pub chip: String,
    pub os_version: String,
    pub arch: String,
    pub core_count: i64,
    pub memory_gb: f64,
    pub lan_ip: String,
    pub tailscale_ip: String,
    pub agent_version: String,
    pub agent_commit: String,
    pub agent_built_at: String,
    pub status: String,
    pub last_seen_at: i64,
    pub created_at: i64,
    pub meta_json: String,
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

#[derive(Debug, Clone)]
pub struct MacmonSampleInput {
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacmonHourlyPoint {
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionPayload {
    pub ok: bool,
    pub checked_at: String,
    pub cached: bool,
    pub repo: String,
    pub releases_url: String,
    pub current: BuildMeta,
    pub latest: Option<Value>,
    pub update_available: bool,
    pub job: Option<Value>,
}
