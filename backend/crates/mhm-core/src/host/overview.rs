use serde::{Deserialize, Deserializer, Serialize};

use crate::host::system::{MemoryBreakdown, NativeNetInterface};
use crate::models::{MachineMeta, ServiceStatusSnapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OverviewRange {
    #[default]
    #[serde(rename = "1h")]
    OneHour,
    #[serde(rename = "24h")]
    TwentyFourHours,
    #[serde(rename = "7d")]
    SevenDays,
    #[serde(rename = "30d")]
    ThirtyDays,
}

impl OverviewRange {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("24h") => Self::TwentyFourHours,
            Some("7d") => Self::SevenDays,
            Some("30d") => Self::ThirtyDays,
            _ => Self::OneHour,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::OneHour => "1h",
            Self::TwentyFourHours => "24h",
            Self::SevenDays => "7d",
            Self::ThirtyDays => "30d",
        }
    }

    pub fn duration_secs(self) -> i64 {
        match self {
            Self::OneHour => 3600,
            Self::TwentyFourHours => 24 * 3600,
            Self::SevenDays => 7 * 24 * 3600,
            Self::ThirtyDays => 30 * 24 * 3600,
        }
    }

    pub fn duration_ms(self) -> i64 {
        self.duration_secs() * 1000
    }
}

fn deserialize_u64_flexible<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    let val: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    let Some(v) = val else {
        return Ok(0);
    };
    if let Some(u) = v.as_u64() {
        Ok(u)
    } else if let Some(i) = v.as_i64() {
        Ok(i.max(0) as u64)
    } else if let Some(f) = v.as_f64() {
        Ok(if f.is_finite() && f > 0.0 {
            f.round() as u64
        } else {
            0
        })
    } else {
        Ok(0)
    }
}

fn deserialize_load_avg<'de, D>(deserializer: D) -> Result<[f64; 3], D::Error>
where
    D: Deserializer<'de>,
{
    let vals: Option<Vec<f64>> = Option::deserialize(deserializer)?;
    let Some(v) = vals else {
        return Ok([0.0, 0.0, 0.0]);
    };
    Ok([
        v.first().copied().unwrap_or(0.0),
        v.get(1).copied().unwrap_or(0.0),
        v.get(2).copied().unwrap_or(0.0),
    ])
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostOverview {
    pub ts: i64,
    pub range: OverviewRange,
    pub host: OverviewHost,
    pub cpu: OverviewCpu,
    pub memory: OverviewMemory,
    pub gpu: OverviewGpu,
    pub power: OverviewPower,
    pub thermal: OverviewThermal,
    pub disk: OverviewDisk,
    pub network: OverviewNetwork,
    pub history: Vec<HistoryPoint>,
    pub services: Vec<ServiceStatusSnapshot>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewHost {
    pub id: String,
    pub name: String,
    pub status: String,
    pub is_local: bool,
    pub meta: OverviewHostMeta,
    #[serde(default, deserialize_with = "deserialize_u64_flexible")]
    pub uptime_sec: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewHostMeta {
    pub hostname: String,
    pub chip: String,
    pub os_version: String,
    pub arch: String,
    pub core_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_gb: Option<f64>,
    pub lan_ip: String,
    pub tailscale_ip: String,
}

impl From<&MachineMeta> for OverviewHostMeta {
    fn from(m: &MachineMeta) -> Self {
        Self {
            hostname: m.hostname.clone(),
            chip: m.chip.clone(),
            os_version: m.os_version.clone(),
            arch: m.arch.clone(),
            core_count: m.core_count,
            memory_gb: Some(m.memory_gb),
            lan_ip: m.lan_ip.clone(),
            tailscale_ip: m.tailscale_ip.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CpuBreakdown {
    pub user: f64,
    pub system: f64,
    pub idle: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CpuCoreUsage {
    pub label: String,
    pub pct: i64,
    pub tier: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewCpu {
    pub pct: f64,
    pub breakdown: CpuBreakdown,
    #[serde(default, deserialize_with = "deserialize_load_avg")]
    pub load_avg: [f64; 3],
    pub p_freq_mhz: i64,
    pub s_freq_mhz: i64,
    pub power_w: f64,
    pub active_ratio_pct: f64,
    pub cores: Vec<CpuCoreUsage>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewMemory {
    pub total_gb: f64,
    pub used_gb: f64,
    pub pct: f64,
    pub pressure_pct: Option<i64>,
    pub pressure_level: i64,
    pub swap_total_gb: f64,
    pub swap_used_gb: f64,
    pub power_w: f64,
    pub breakdown: Option<MemoryBreakdown>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewGpu {
    pub name: String,
    pub pct: f64,
    pub freq_mhz: i64,
    pub mem_used_gb: f64,
    pub mem_alloc_gb: f64,
    pub power_w: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewPower {
    pub sys_w: f64,
    pub chip_w: f64,
    pub dc_in_w: f64,
    pub cpu_w: f64,
    pub gpu_w: f64,
    pub ane_w: f64,
    pub ram_dcs_w: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SensorReading {
    pub name: String,
    pub raw_name: String,
    pub temp: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewThermal {
    pub cpu_avg: f64,
    pub gpu_avg: f64,
    pub max_temp: f64,
    pub fan_rpm: Option<i64>,
    pub fan_max_rpm: Option<i64>,
    pub sensors: Vec<SensorReading>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewDisk {
    pub total_gb: f64,
    pub used_gb: f64,
    pub pct: f64,
    pub read_mb: f64,
    pub write_mb: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_read_tb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_write_tb: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewNetwork {
    pub in_mb: f64,
    pub out_mb: f64,
    pub interfaces: Vec<NativeNetInterface>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct HistoryPoint {
    pub ts: i64,
    pub cpu: f64,
    pub mem: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_pressure: Option<f64>,
    pub gpu: f64,
    pub temp: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_temp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sys_power: Option<f64>,
    pub disk_mb: f64,
    pub disk_read_mb: f64,
    pub disk_write_mb: f64,
    pub net_in_mb: f64,
    pub net_out_mb: f64,
}
