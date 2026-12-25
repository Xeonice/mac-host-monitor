use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::util::{default_search_path, find_binary, find_executable};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MacmonCore {
    #[serde(default)]
    pub core_id: i64,
    #[serde(default)]
    pub freq_mhz: f64,
    #[serde(default)]
    pub active_ratio: f64,
    #[serde(default)]
    pub scaled_ratio: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MacmonCpuTier {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub freq_mhz: f64,
    #[serde(default)]
    pub active_ratio: f64,
    #[serde(default)]
    pub cores: Vec<MacmonCore>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MacmonTemp {
    #[serde(default)]
    pub cpu_temp_avg: f64,
    #[serde(default)]
    pub gpu_temp_avg: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MacmonFan {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub rpm: f64,
    #[serde(default)]
    pub max_rpm: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MacmonMemory {
    #[serde(default)]
    pub ram_total: f64,
    #[serde(default)]
    pub ram_usage: f64,
    #[serde(default)]
    pub swap_total: f64,
    #[serde(default)]
    pub swap_usage: f64,
    #[serde(default)]
    pub pressure_level: i64,
    #[serde(default)]
    pub pressure_percent: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MacmonSample {
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub uptime: f64,
    #[serde(default)]
    pub cpu_usage_pct: f64,
    #[serde(default)]
    pub cpu_active_ratio: Option<f64>,
    #[serde(default)]
    pub pcpu_freq_mhz: f64,
    #[serde(default)]
    pub ecpu_freq_mhz: f64,
    #[serde(default)]
    pub cpu_tiers: Vec<MacmonCpuTier>,
    #[serde(default)]
    pub gpu_freq_mhz: f64,
    #[serde(default)]
    pub gpu_active_ratio: f64,
    #[serde(default)]
    pub gpu_scaled_ratio: f64,
    #[serde(default)]
    pub gpu_mem_alloc: f64,
    #[serde(default)]
    pub gpu_mem_in_use: f64,
    #[serde(default)]
    pub cpu_power: f64,
    #[serde(default)]
    pub gpu_power: f64,
    #[serde(default)]
    pub ane_power: f64,
    #[serde(default)]
    pub ram_power: f64,
    #[serde(default)]
    pub dcs_power: f64,
    #[serde(default)]
    pub chip_power: f64,
    #[serde(default)]
    pub sys_power: f64,
    #[serde(default)]
    pub dc_in_power: f64,
    #[serde(default)]
    pub all_power: f64,
    #[serde(default)]
    pub temp: MacmonTemp,
    #[serde(default)]
    pub fans: Vec<MacmonFan>,
    #[serde(default)]
    pub memory: MacmonMemory,
    #[serde(default)]
    pub disk_read: f64,
    #[serde(default)]
    pub disk_write: f64,
    #[serde(default)]
    pub net_in: f64,
    #[serde(default)]
    pub net_out: f64,
}

pub fn find_macmon_bin() -> Option<PathBuf> {
    let env_bin = std::env::var("MACMON_BIN").unwrap_or_default();
    find_executable(&[env_bin.as_str()]).or_else(|| find_binary("macmon"))
}

pub fn parse_macmon_line(line: &str) -> Option<MacmonSample> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<MacmonSample>(trimmed).ok()
}

/// Samples a single `macmon` reading using `macmon pipe -s 1 -i 1000`, stopping
/// the child process as soon as the first valid sample arrives (does not rely on
/// `macmon` exiting on its own) with a bounded total timeout.
pub async fn sample_macmon_once_from_bin(bin: &Path, timeout_ms: u64) -> Option<MacmonSample> {
    let mut cmd = Command::new(bin);
    cmd.args(["pipe", "-s", "1", "-i", "1000"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("PATH", default_search_path())
        .kill_on_drop(true);
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let mut lines = BufReader::new(stdout).lines();
    let sample = tokio::time::timeout(Duration::from_millis(timeout_ms), async {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(parsed) = parse_macmon_line(&line) {
                return Some(parsed);
            }
        }
        None
    })
    .await
    .ok()
    .flatten();
    let _ = child.kill().await;
    let _ = child.wait().await;
    sample
}

#[cfg(test)]
pub(crate) fn sample_macmon() -> MacmonSample {
    use crate::util::{GIB, MIB};

    MacmonSample {
        timestamp: "2025-01-01T00:00:00Z".into(),
        uptime: 3600.4,
        cpu_usage_pct: 0.25,
        cpu_active_ratio: Some(0.324),
        pcpu_freq_mhz: 3504.2,
        ecpu_freq_mhz: 2100.6,
        cpu_tiers: vec![
            MacmonCpuTier {
                label: "P".into(),
                freq_mhz: 2100.0,
                active_ratio: 0.3,
                cores: vec![MacmonCore {
                    core_id: 0,
                    freq_mhz: 2100.0,
                    active_ratio: 0.42,
                    scaled_ratio: 0.4,
                }],
            },
            MacmonCpuTier {
                label: "S".into(),
                freq_mhz: 3504.0,
                active_ratio: 0.5,
                cores: vec![MacmonCore {
                    core_id: 1,
                    freq_mhz: 3504.0,
                    active_ratio: 0.67,
                    scaled_ratio: 0.6,
                }],
            },
        ],
        gpu_freq_mhz: 1100.4,
        gpu_active_ratio: 0.2,
        gpu_scaled_ratio: 0.185,
        gpu_mem_alloc: 4.0 * GIB,
        gpu_mem_in_use: 1.5 * GIB,
        cpu_power: 7.25,
        gpu_power: 2.34,
        ane_power: 0.5,
        ram_power: 1.1,
        dcs_power: 0.4,
        chip_power: 11.59,
        sys_power: 24.68,
        dc_in_power: 25.0,
        all_power: 25.0,
        temp: MacmonTemp {
            cpu_temp_avg: 58.4,
            gpu_temp_avg: 52.1,
        },
        fans: vec![MacmonFan {
            name: "Fan 1".into(),
            rpm: 1234.6,
            max_rpm: 4800.0,
        }],
        memory: MacmonMemory {
            ram_total: 24.0 * GIB,
            ram_usage: 14.4 * GIB,
            swap_total: 2.0 * GIB,
            swap_usage: 0.25 * GIB,
            pressure_level: 1,
            pressure_percent: 42.3,
        },
        disk_read: 3.5 * MIB,
        disk_write: 1.25 * MIB,
        net_in: 6.0 * MIB,
        net_out: 2.5 * MIB,
    }
}
