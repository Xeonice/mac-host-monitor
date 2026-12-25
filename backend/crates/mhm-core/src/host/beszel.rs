use anyhow::{Context, Result};
use chrono::{Duration, Utc};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::config::AppConfig;
use crate::host::normalize_host_status;
use crate::host::overview::{
    CpuBreakdown, CpuCoreUsage, HistoryPoint, HostOverview, OverviewCpu, OverviewDisk, OverviewGpu,
    OverviewHost, OverviewHostMeta, OverviewMemory, OverviewNetwork, OverviewPower, OverviewRange,
    OverviewThermal, SensorReading,
};
use crate::host::system::NativeNetInterface;
use crate::host::workloads::NativeContainerRow;
use crate::models::ServiceStatusSnapshot;
use crate::util::{round_to, GIB, MIB, TIB};

fn null_as_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeszelHost {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: String,
    pub status: String,
    pub is_local: bool,
    pub info: Value,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct BeszelHostInfo {
    #[serde(deserialize_with = "null_as_default")]
    pub m: String,
    #[serde(deserialize_with = "null_as_default")]
    pub k: String,
    #[serde(deserialize_with = "null_as_default")]
    pub c: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub u: u64,
    #[serde(deserialize_with = "null_as_default")]
    pub v: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct BeszelGpuStats {
    #[serde(deserialize_with = "null_as_default")]
    pub n: Option<String>,
    #[serde(deserialize_with = "null_as_default")]
    pub u: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub p: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct BeszelStats {
    #[serde(deserialize_with = "null_as_default")]
    pub cpu: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub cpub: Vec<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub cpus: Vec<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub la: Vec<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub m: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub mu: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub mp: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub s: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub su: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub d: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub du: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub dp: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub dios: Vec<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub dio: Vec<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub diot: Vec<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub nr: Option<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub ns: Option<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub b: Vec<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub ni: BTreeMap<String, Vec<f64>>,
    #[serde(deserialize_with = "null_as_default")]
    pub t: BTreeMap<String, f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub g: BTreeMap<String, BeszelGpuStats>,
}

impl BeszelStats {
    pub fn disk_read_mb(&self) -> f64 {
        self.dios
            .first()
            .copied()
            .or_else(|| self.dio.first().copied().map(|v| v / MIB))
            .unwrap_or(0.0)
    }

    pub fn disk_write_mb(&self) -> f64 {
        self.dios
            .get(1)
            .copied()
            .or_else(|| self.dio.get(1).copied().map(|v| v / MIB))
            .unwrap_or(0.0)
    }

    pub fn net_in_mb(&self) -> f64 {
        self.nr
            .or_else(|| self.b.get(1).copied().map(|v| v / MIB))
            .unwrap_or(0.0)
    }

    pub fn net_out_mb(&self) -> f64 {
        self.ns
            .or_else(|| self.b.first().copied().map(|v| v / MIB))
            .unwrap_or(0.0)
    }

    pub fn primary_gpu(&self) -> Option<&BeszelGpuStats> {
        self.g.values().next()
    }

    pub fn gpu_pct(&self) -> f64 {
        self.primary_gpu().map(|g| g.u).unwrap_or(0.0)
    }

    pub fn max_temp(&self) -> f64 {
        self.t.values().copied().fold(0.0_f64, f64::max)
    }

    pub fn total_read_tb(&self) -> f64 {
        round_to(self.diot.first().copied().unwrap_or(0.0) / TIB, 2)
    }

    pub fn total_write_tb(&self) -> f64 {
        round_to(self.diot.get(1).copied().unwrap_or(0.0) / TIB, 2)
    }

    pub fn cores(&self) -> Vec<CpuCoreUsage> {
        self.cpus
            .iter()
            .enumerate()
            .map(|(i, v)| CpuCoreUsage {
                label: format!("C{}", i + 1),
                pct: v.round() as i64,
                tier: "P".to_string(),
            })
            .collect()
    }

    pub fn sensors(&self) -> Vec<SensorReading> {
        let mut out: Vec<SensorReading> = self
            .t
            .iter()
            .map(|(k, v)| SensorReading {
                name: k.clone(),
                raw_name: k.clone(),
                temp: round_to(*v, 1),
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn net_interfaces(&self) -> Vec<NativeNetInterface> {
        let mut list: Vec<(f64, NativeNetInterface)> = self
            .ni
            .iter()
            .filter_map(|(name, a)| {
                let tx_rate = round_to(a.first().copied().unwrap_or(0.0) / MIB, 2);
                let rx_rate = round_to(a.get(1).copied().unwrap_or(0.0) / MIB, 2);
                let tx_total = round_to(a.get(2).copied().unwrap_or(0.0) / GIB, 2);
                let rx_total = round_to(a.get(3).copied().unwrap_or(0.0) / GIB, 2);
                if tx_total <= 0.01 && rx_total <= 0.01 {
                    return None;
                }
                Some((
                    tx_total + rx_total,
                    NativeNetInterface {
                        name: name.clone(),
                        tx_rate_mb: tx_rate,
                        rx_rate_mb: rx_rate,
                        tx_total_gb: tx_total,
                        rx_total_gb: rx_total,
                    },
                ))
            })
            .collect();
        list.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        list.into_iter().take(6).map(|(_, v)| v).collect()
    }

    pub fn to_history_point(&self, ts: i64) -> HistoryPoint {
        let disk_read = self.disk_read_mb();
        let disk_write = self.disk_write_mb();
        let net_in = self.net_in_mb();
        let net_out = self.net_out_mb();
        HistoryPoint {
            ts,
            cpu: self.cpu,
            mem: self.mp,
            mem_pressure: None,
            gpu: self.gpu_pct(),
            temp: self.max_temp(),
            cpu_temp: None,
            gpu_temp: None,
            sys_power: None,
            disk_mb: round_to(disk_read + disk_write, 2),
            disk_read_mb: round_to(disk_read, 2),
            disk_write_mb: round_to(disk_write, 2),
            net_in_mb: round_to(net_in, 2),
            net_out_mb: round_to(net_out, 2),
        }
    }
}

fn try_open_read_only(cfg: &AppConfig) -> Result<Option<Connection>> {
    if !cfg.beszel_db_path.exists() {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(
        &cfg.beszel_db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("failed to open Beszel DB {}", cfg.beszel_db_path.display()))?;
    Ok(Some(conn))
}

fn open_read_only(cfg: &AppConfig) -> Option<Connection> {
    try_open_read_only(cfg).ok().flatten()
}

/// Reads all Beszel `systems` rows including any legacy local record.
/// Internal to `mhm-core` so only the one-shot legacy-name migration can see local records.
pub(crate) fn try_list_all_beszel_hosts(cfg: &AppConfig) -> Result<Vec<BeszelHost>> {
    let Some(conn) = try_open_read_only(cfg)? else {
        return Ok(Vec::new());
    };
    let has_systems: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'systems'",
            [],
            |r| r.get(0),
        )
        .optional()
        .context("failed to inspect Beszel DB schema")?;
    if has_systems.is_none() {
        return Ok(Vec::new());
    }
    let default_local = cfg.local_host_name();
    let mut stmt = conn
        .prepare("SELECT id, name, host, port, status, info FROM systems ORDER BY created ASC")
        .context("failed to prepare Beszel systems query")?;
    let rows = stmt
        .query_map([], |r| {
            let id: String = r.get(0)?;
            let name: String = r.get(1)?;
            let host: String = r.get(2)?;
            let port: String = r.get(3)?;
            let status: String = r.get::<_, Option<String>>(4)?.unwrap_or_default();
            let info_str: String = r.get::<_, Option<String>>(5)?.unwrap_or_default();
            let info: Value = serde_json::from_str(&info_str)
                .unwrap_or_else(|_| Value::Object(Default::default()));
            let is_local = host == "127.0.0.1"
                || host == "localhost"
                || host == "::1"
                || name == default_local;
            Ok(BeszelHost {
                id,
                name,
                host,
                port,
                status: if status.is_empty() {
                    "unknown".to_string()
                } else {
                    status
                },
                is_local,
                info,
            })
        })
        .context("failed to query Beszel systems")?;
    let hosts = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to read Beszel system row")?;
    Ok(hosts)
}

/// Lists non-local Beszel hosts (Linux/NAS). Local Mac records are excluded.
pub fn list_beszel_hosts(cfg: &AppConfig) -> Vec<BeszelHost> {
    match try_list_all_beszel_hosts(cfg) {
        Ok(hosts) => hosts.into_iter().filter(|h| !h.is_local).collect(),
        Err(err) => {
            tracing::warn!("failed to list Beszel hosts: {:#}", err);
            Vec::new()
        }
    }
}

pub fn get_beszel_latest_stats(cfg: &AppConfig, system_id: &str) -> Option<(BeszelStats, i64)> {
    let conn = open_read_only(cfg)?;
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT stats, created FROM system_stats WHERE system = ?1 AND type = '1m' ORDER BY created DESC LIMIT 1",
            params![system_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten()
        .or_else(|| {
            conn.query_row(
                "SELECT stats, created FROM system_stats WHERE system = ?1 ORDER BY created DESC LIMIT 1",
                params![system_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
        });
    let (stats_str, created) = row?;
    let parsed: BeszelStats = serde_json::from_str(&stats_str).ok()?;
    let ts = parse_beszel_ts(&created);
    Some((parsed, ts))
}

fn parse_beszel_ts(created: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(&created.replace(' ', "T"))
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(|_| Utc::now().timestamp_millis())
}

pub fn get_beszel_history(
    cfg: &AppConfig,
    system_id: &str,
    range: OverviewRange,
) -> Vec<HistoryPoint> {
    let Some(conn) = open_read_only(cfg) else {
        return Vec::new();
    };
    let types: &[&str] = match range {
        OverviewRange::TwentyFourHours => &["10m", "20m", "1m"],
        OverviewRange::SevenDays => &["120m", "20m", "10m", "1m"],
        OverviewRange::ThirtyDays => &["480m", "120m", "20m", "1m"],
        OverviewRange::OneHour => &["1m"],
    };
    let since_iso = (Utc::now() - Duration::seconds(range.duration_secs()))
        .format("%Y-%m-%d %H:%M:%S%.3fZ")
        .to_string();

    let mut rows: Vec<(String, String)> = Vec::new();
    for t in types {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT created, stats FROM system_stats WHERE system = ?1 AND type = ?2 AND created >= ?3 ORDER BY created ASC LIMIT 240",
        ) {
            if let Ok(iter) = stmt.query_map(params![system_id, t, since_iso], |r| {
                Ok((r.get(0)?, r.get(1)?))
            }) {
                rows = iter.flatten().collect();
                if rows.len() >= 4 {
                    break;
                }
            }
        }
    }
    if rows.is_empty() {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT created, stats FROM system_stats WHERE system = ?1 ORDER BY created DESC LIMIT 60",
        ) {
            if let Ok(iter) = stmt.query_map(params![system_id], |r| Ok((r.get(0)?, r.get(1)?))) {
                rows = iter.flatten().collect();
                rows.reverse();
            }
        }
    }

    rows.into_iter()
        .filter_map(|(created, stats_str)| {
            let stats: BeszelStats = serde_json::from_str(&stats_str).ok()?;
            Some(stats.to_history_point(parse_beszel_ts(&created)))
        })
        .collect()
}

pub fn get_beszel_containers(cfg: &AppConfig, system_id: &str) -> Vec<NativeContainerRow> {
    let Some(conn) = open_read_only(cfg) else {
        return Vec::new();
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, name, image, status, health, cpu, memory, net, updated
         FROM containers WHERE system = ?1 ORDER BY cpu DESC, memory DESC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map(params![system_id], |r| {
        Ok(NativeContainerRow {
            id: r.get(0)?,
            name: r.get(1)?,
            image: r.get(2)?,
            status: r.get(3)?,
            health: r.get(4)?,
            cpu: r.get(5)?,
            memory: r.get(6)?,
            net: r.get(7)?,
            updated: r.get(8)?,
        })
    }) else {
        return Vec::new();
    };
    rows.flatten()
        .filter(|c| !c.name.starts_with("k8s_POD_"))
        .collect()
}

pub fn build_beszel_overview(
    cfg: &AppConfig,
    host: &BeszelHost,
    range: OverviewRange,
    services: Vec<ServiceStatusSnapshot>,
) -> HostOverview {
    let latest = get_beszel_latest_stats(cfg, &host.id);
    let history = get_beszel_history(cfg, &host.id, range);
    let (stats, ts) = match &latest {
        Some((s, ts)) => (Some(s), *ts),
        None => (
            None,
            history
                .last()
                .map(|p| p.ts)
                .unwrap_or_else(|| Utc::now().timestamp_millis()),
        ),
    };
    build_beszel_overview_from_data(host, stats, ts, range, history, services)
}

pub fn build_beszel_overview_from_data(
    host: &BeszelHost,
    stats: Option<&BeszelStats>,
    ts: i64,
    range: OverviewRange,
    history: Vec<HistoryPoint>,
    services: Vec<ServiceStatusSnapshot>,
) -> HostOverview {
    let info: BeszelHostInfo = serde_json::from_value(host.info.clone()).unwrap_or_default();

    let cpu_pct = round_to(stats.map(|s| s.cpu).unwrap_or(0.0), 1);
    let cpu_user = round_to(
        stats
            .and_then(|s| s.cpub.first().copied())
            .unwrap_or(cpu_pct * 0.72),
        1,
    );
    let cpu_sys = round_to(
        stats
            .and_then(|s| s.cpub.get(1).copied())
            .unwrap_or(cpu_pct * 0.28),
        1,
    );
    let cpu_idle = round_to((100.0 - cpu_pct).max(0.0), 1);

    let load_avg = stats
        .map(|s| {
            [
                round_to(s.la.first().copied().unwrap_or(0.0), 2),
                round_to(s.la.get(1).copied().unwrap_or(0.0), 2),
                round_to(s.la.get(2).copied().unwrap_or(0.0), 2),
            ]
        })
        .unwrap_or([0.0, 0.0, 0.0]);

    let ram_total_gb = round_to(stats.map(|s| s.m).unwrap_or(0.0), 1);
    let ram_used_gb = round_to(stats.map(|s| s.mu).unwrap_or(0.0), 1);
    let ram_pct = round_to(
        stats
            .map(|s| {
                if s.mp > 0.0 {
                    s.mp
                } else if ram_total_gb > 0.0 {
                    (ram_used_gb / ram_total_gb) * 100.0
                } else {
                    0.0
                }
            })
            .unwrap_or(0.0),
        1,
    );

    let primary_gpu = stats.and_then(|s| s.primary_gpu());
    let gpu_name = primary_gpu
        .and_then(|g| g.n.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or("GPU")
        .to_string();
    let gpu_pct = round_to(stats.map(|s| s.gpu_pct()).unwrap_or(0.0), 1);
    let gpu_power = round_to(primary_gpu.map(|g| g.p).unwrap_or(0.0), 2);

    let sensors = stats.map(|s| s.sensors()).unwrap_or_default();
    let max_temp = round_to(stats.map(|s| s.max_temp()).unwrap_or(0.0), 1);

    HostOverview {
        ts,
        range,
        host: OverviewHost {
            id: host.id.clone(),
            name: host.name.clone(),
            status: normalize_host_status(&host.status),
            is_local: false,
            meta: OverviewHostMeta {
                hostname: host.name.clone(),
                chip: if info.m.is_empty() {
                    "Remote Node".to_string()
                } else {
                    info.m
                },
                os_version: info.k,
                arch: String::new(),
                core_count: info.c,
                memory_gb: None,
                lan_ip: host.host.clone(),
                tailscale_ip: host.host.clone(),
            },
            uptime_sec: info.u,
        },
        cpu: OverviewCpu {
            pct: cpu_pct,
            breakdown: CpuBreakdown {
                user: cpu_user,
                system: cpu_sys,
                idle: cpu_idle,
            },
            load_avg,
            p_freq_mhz: 0,
            s_freq_mhz: 0,
            power_w: 0.0,
            active_ratio_pct: 0.0,
            cores: stats.map(|s| s.cores()).unwrap_or_default(),
        },
        memory: OverviewMemory {
            total_gb: ram_total_gb,
            used_gb: ram_used_gb,
            pct: ram_pct,
            pressure_pct: None,
            pressure_level: 0,
            swap_total_gb: round_to(stats.map(|s| s.s).unwrap_or(0.0), 2),
            swap_used_gb: round_to(stats.map(|s| s.su).unwrap_or(0.0), 2),
            power_w: 0.0,
            breakdown: None,
        },
        gpu: OverviewGpu {
            name: gpu_name,
            pct: gpu_pct,
            freq_mhz: 0,
            mem_used_gb: 0.0,
            mem_alloc_gb: 0.0,
            power_w: gpu_power,
        },
        power: OverviewPower::default(),
        thermal: OverviewThermal {
            cpu_avg: 0.0,
            gpu_avg: 0.0,
            max_temp,
            fan_rpm: None,
            fan_max_rpm: None,
            sensors,
        },
        disk: OverviewDisk {
            total_gb: round_to(stats.map(|s| s.d).unwrap_or(0.0), 1),
            used_gb: round_to(stats.map(|s| s.du).unwrap_or(0.0), 1),
            pct: round_to(stats.map(|s| s.dp).unwrap_or(0.0), 1),
            read_mb: round_to(stats.map(|s| s.disk_read_mb()).unwrap_or(0.0), 2),
            write_mb: round_to(stats.map(|s| s.disk_write_mb()).unwrap_or(0.0), 2),
            total_read_tb: Some(stats.map(|s| s.total_read_tb()).unwrap_or(0.0)),
            total_write_tb: Some(stats.map(|s| s.total_write_tb()).unwrap_or(0.0)),
        },
        network: OverviewNetwork {
            in_mb: round_to(stats.map(|s| s.net_in_mb()).unwrap_or(0.0), 2),
            out_mb: round_to(stats.map(|s| s.net_out_mb()).unwrap_or(0.0), 2),
            interfaces: stats.map(|s| s.net_interfaces()).unwrap_or_default(),
        },
        history,
        services,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    #[test]
    fn parses_full_missing_and_fallback_beszel_stats() {
        // 1. Full stats
        let full: BeszelStats = serde_json::from_str(
            r#"{
                "cpu": 34.5,
                "cpub": [22.0, 12.5],
                "cpus": [10.2, 55.6, 80.1],
                "la": [1.1, 0.9, 0.7],
                "m": 32.0,
                "mu": 16.0,
                "mp": 50.0,
                "s": 4.0,
                "su": 0.5,
                "d": 1000.0,
                "du": 420.0,
                "dp": 42.0,
                "dios": [12.5, 8.25],
                "diot": [2199023255552.0, 1099511627776.0],
                "nr": 4.5,
                "ns": 2.25,
                "t": {"PMU CPU temp": 52.3, "Core 0": 61.8},
                "g": {"0": {"n": "NVIDIA T4", "u": 18.0, "p": 35.4}}
            }"#,
        )
        .unwrap();
        assert_eq!(full.disk_read_mb(), 12.5);
        assert_eq!(full.disk_write_mb(), 8.25);
        assert_eq!(full.net_in_mb(), 4.5);
        assert_eq!(full.net_out_mb(), 2.25);
        assert_eq!(full.total_read_tb(), 2.0);
        assert_eq!(full.total_write_tb(), 1.0);
        assert_eq!(full.gpu_pct(), 18.0);
        assert_eq!(full.max_temp(), 61.8);

        let cores = full.cores();
        assert_eq!(cores.len(), 3);
        assert_eq!(cores[0].label, "C1");
        assert_eq!(cores[0].tier, "P");
        assert_eq!(cores[2].label, "C3");
        assert_eq!(cores[2].tier, "P");

        // 2. Fallback from dios -> dio and nr/ns -> b (b[0]=sent, b[1]=recv)
        let fallback: BeszelStats = serde_json::from_str(
            r#"{
                "cpu": 12.0,
                "dio": [5242880.0, 2097152.0],
                "b": [1048576.0, 3145728.0]
            }"#,
        )
        .unwrap();
        assert_eq!(fallback.disk_read_mb(), 5.0);
        assert_eq!(fallback.disk_write_mb(), 2.0);
        assert_eq!(fallback.net_in_mb(), 3.0);
        assert_eq!(fallback.net_out_mb(), 1.0);

        let pt = fallback.to_history_point(1000);
        assert_eq!(pt.disk_read_mb, 5.0);
        assert_eq!(pt.disk_write_mb, 2.0);
        assert_eq!(pt.net_in_mb, 3.0);
        assert_eq!(pt.net_out_mb, 1.0);

        // 3. Empty / null fields tolerated without error
        let empty: BeszelStats =
            serde_json::from_str(r#"{"t": null, "g": null, "cpus": null}"#).unwrap();
        assert_eq!(empty.cpu, 0.0);
        assert_eq!(empty.disk_read_mb(), 0.0);
        assert_eq!(empty.net_in_mb(), 0.0);
    }

    #[test]
    fn linux_overview_json_keys_match_contract() {
        let host = BeszelHost {
            id: "bz-nas".into(),
            name: "nas-linux".into(),
            host: "192.168.1.50".into(),
            port: "45876".into(),
            status: "online".into(),
            is_local: false,
            info: json!({"m": "Intel N100", "k": "Linux 6.6", "c": 4, "u": 86400}),
        };
        let stats: BeszelStats = serde_json::from_str(
            r#"{"cpu": 25.0, "cpus": [20.0, 30.0], "m": 16.0, "mu": 8.0, "mp": 50.0, "d": 500.0, "du": 100.0, "dp": 20.0, "dio": [1048576.0, 2097152.0], "b": [1048576.0, 4194304.0]}"#,
        )
        .unwrap();
        let ov = build_beszel_overview_from_data(
            &host,
            Some(&stats),
            1_700_000_000_000,
            OverviewRange::OneHour,
            vec![stats.to_history_point(1000)],
            vec![],
        );
        let v = serde_json::to_value(&ov).unwrap();

        let keys = |val: &Value| -> BTreeSet<String> {
            val.as_object().unwrap().keys().cloned().collect()
        };
        let expected =
            |arr: &[&str]| -> BTreeSet<String> { arr.iter().map(|s| s.to_string()).collect() };

        assert_eq!(
            keys(&v),
            expected(&[
                "ts", "range", "host", "cpu", "memory", "gpu", "power", "thermal", "disk",
                "network", "history", "services",
            ])
        );
        assert_eq!(v["ts"], 1_700_000_000_000_i64);
        assert_eq!(v["host"]["status"], "up");
        assert_eq!(v["host"]["isLocal"], false);
        assert_eq!(v["gpu"]["name"], "GPU");
        assert!(v["memory"]["pressurePct"].is_null());
        assert!(v["memory"]["breakdown"].is_null());
        assert!(v["thermal"]["fanRpm"].is_null());
        assert!(v["thermal"]["fanMaxRpm"].is_null());
        // Linux disk includes totalReadTb & totalWriteTb, and never nandTemp
        assert_eq!(
            keys(&v["disk"]),
            expected(&[
                "totalGb",
                "usedGb",
                "pct",
                "readMb",
                "writeMb",
                "totalReadTb",
                "totalWriteTb",
            ])
        );
        assert_eq!(v["disk"]["readMb"], 1.0);
        assert_eq!(v["disk"]["writeMb"], 2.0);
        assert_eq!(v["network"]["inMb"], 4.0);
        assert_eq!(v["network"]["outMb"], 1.0);
        // Beszel history point omits Mac-only memPressure/cpuTemp/gpuTemp/sysPower
        assert_eq!(
            keys(&v["history"][0]),
            expected(&[
                "ts",
                "cpu",
                "mem",
                "gpu",
                "temp",
                "diskMb",
                "diskReadMb",
                "diskWriteMb",
                "netInMb",
                "netOutMb",
            ])
        );
    }
}
