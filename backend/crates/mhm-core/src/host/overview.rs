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

fn deserialize_opt_u64_flexible<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let val: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    let Some(v) = val else {
        return Ok(None);
    };
    if let Some(u) = v.as_u64() {
        Ok(Some(u))
    } else if let Some(i) = v.as_i64() {
        Ok((i >= 0).then_some(i as u64))
    } else if let Some(f) = v.as_f64() {
        Ok((f.is_finite() && f >= 0.0).then(|| f.round() as u64))
    } else {
        Ok(None)
    }
}

fn deserialize_opt_load_avg<'de, D>(deserializer: D) -> Result<Option<[f64; 3]>, D::Error>
where
    D: Deserializer<'de>,
{
    let vals: Option<Vec<f64>> = Option::deserialize(deserializer)?;
    let Some(v) = vals else {
        return Ok(None);
    };
    if v.len() < 3 {
        return Ok(None);
    }
    Ok(Some([v[0], v[1], v[2]]))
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
    #[serde(default, deserialize_with = "deserialize_opt_u64_flexible")]
    pub uptime_sec: Option<u64>,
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
    pub pct: Option<f64>,
    pub breakdown: Option<CpuBreakdown>,
    #[serde(default, deserialize_with = "deserialize_opt_load_avg")]
    pub load_avg: Option<[f64; 3]>,
    pub p_freq_mhz: Option<i64>,
    pub s_freq_mhz: Option<i64>,
    pub power_w: Option<f64>,
    pub active_ratio_pct: Option<f64>,
    pub cores: Vec<CpuCoreUsage>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewMemory {
    pub total_gb: Option<f64>,
    pub used_gb: Option<f64>,
    pub pct: Option<f64>,
    pub pressure_pct: Option<i64>,
    pub pressure_level: Option<i64>,
    pub swap_total_gb: Option<f64>,
    pub swap_used_gb: Option<f64>,
    pub power_w: Option<f64>,
    pub breakdown: Option<MemoryBreakdown>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewGpu {
    pub name: String,
    pub pct: Option<f64>,
    pub freq_mhz: Option<i64>,
    pub mem_used_gb: Option<f64>,
    pub mem_alloc_gb: Option<f64>,
    pub power_w: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewPower {
    pub sys_w: Option<f64>,
    pub chip_w: Option<f64>,
    pub dc_in_w: Option<f64>,
    pub cpu_w: Option<f64>,
    pub gpu_w: Option<f64>,
    pub ane_w: Option<f64>,
    pub ram_dcs_w: Option<f64>,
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
    pub cpu_avg: Option<f64>,
    pub gpu_avg: Option<f64>,
    pub max_temp: Option<f64>,
    pub fan_rpm: Option<i64>,
    pub fan_max_rpm: Option<i64>,
    pub sensors: Vec<SensorReading>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewDisk {
    pub total_gb: Option<f64>,
    pub used_gb: Option<f64>,
    pub pct: Option<f64>,
    pub read_mb: Option<f64>,
    pub write_mb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_read_tb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_write_tb: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OverviewNetwork {
    pub in_mb: Option<f64>,
    pub out_mb: Option<f64>,
    pub interfaces: Vec<NativeNetInterface>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct HistoryPoint {
    pub ts: i64,
    pub cpu: Option<f64>,
    pub mem: Option<f64>,
    pub mem_pressure: Option<f64>,
    pub gpu: Option<f64>,
    pub temp: Option<f64>,
    pub cpu_temp: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub sys_power: Option<f64>,
    pub disk_mb: Option<f64>,
    pub disk_read_mb: Option<f64>,
    pub disk_write_mb: Option<f64>,
    pub net_in_mb: Option<f64>,
    pub net_out_mb: Option<f64>,
}
