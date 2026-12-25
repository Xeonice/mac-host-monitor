use anyhow::{Context, Result};
use chrono::{Duration, Utc};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::config::{is_tailscale_host, AppConfig};
use crate::host::normalize_host_status;
use crate::host::overview::{
    CpuBreakdown, CpuCoreUsage, HistoryPoint, HostOverview, OverviewCpu, OverviewDisk, OverviewGpu,
    OverviewHost, OverviewHostMeta, OverviewMemory, OverviewNetwork, OverviewPower, OverviewRange,
    OverviewThermal, SensorReading,
};
use crate::host::system::NativeNetInterface;
use crate::host::workloads::NativeContainerRow;
use crate::models::ServiceStatusSnapshot;
use crate::util::{opt_round, round_to, GIB, MIB, TIB};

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

impl BeszelHost {
    /// Returns the reported CPU/chip model, or `None` when Beszel omitted it.
    pub fn chip_name(&self) -> Option<String> {
        self.info
            .get("m")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    }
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
    pub u: Option<u64>,
    #[serde(deserialize_with = "null_as_default")]
    pub v: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct BeszelGpuStats {
    pub n: Option<String>,
    pub u: Option<f64>,
    pub p: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct BeszelStats {
    pub cpu: Option<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub cpub: Vec<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub cpus: Vec<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub la: Vec<f64>,
    pub m: Option<f64>,
    pub mu: Option<f64>,
    pub mp: Option<f64>,
    pub s: Option<f64>,
    pub su: Option<f64>,
    pub d: Option<f64>,
    pub du: Option<f64>,
    pub dp: Option<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub dios: Vec<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub dio: Vec<f64>,
    #[serde(deserialize_with = "null_as_default")]
    pub diot: Vec<f64>,
    pub nr: Option<f64>,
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
    pub fn cpu_breakdown(&self) -> Option<CpuBreakdown> {
        if self.cpub.len() < 2 {
            return None;
        }
        let user = self.cpub[0];
        let system = self.cpub[1];
        // Beszel `cpub` order: [user, system, iowait, steal, idle, ...]
        let idle = self
            .cpub
            .get(4)
            .copied()
            .or_else(|| self.cpu.map(|c| (100.0 - c).max(0.0)))
            .unwrap_or_else(|| (100.0 - user - system).max(0.0));
        Some(CpuBreakdown {
            user: round_to(user, 1),
            system: round_to(system, 1),
            idle: round_to(idle, 1),
        })
    }

    pub fn load_avg(&self) -> Option<[f64; 3]> {
        if self.la.len() < 3 {
            return None;
        }
        Some([
            round_to(self.la[0], 2),
            round_to(self.la[1], 2),
            round_to(self.la[2], 2),
        ])
    }

    pub fn disk_read_mb(&self) -> Option<f64> {
        self.dios
            .first()
            .copied()
            .or_else(|| self.dio.first().copied().map(|v| v / MIB))
    }

    pub fn disk_write_mb(&self) -> Option<f64> {
        self.dios
            .get(1)
            .copied()
            .or_else(|| self.dio.get(1).copied().map(|v| v / MIB))
    }

    pub fn net_in_mb(&self) -> Option<f64> {
        self.nr.or_else(|| self.b.get(1).copied().map(|v| v / MIB))
    }

    pub fn net_out_mb(&self) -> Option<f64> {
        self.ns.or_else(|| self.b.first().copied().map(|v| v / MIB))
    }

    pub fn primary_gpu(&self) -> Option<&BeszelGpuStats> {
        self.g.values().next()
    }

    pub fn gpu_pct(&self) -> Option<f64> {
        self.primary_gpu().and_then(|g| g.u)
    }

    pub fn max_temp(&self) -> Option<f64> {
        self.t.values().copied().reduce(f64::max)
    }

    pub fn total_read_tb(&self) -> Option<f64> {
        self.diot.first().copied().map(|v| round_to(v / TIB, 2))
    }

    pub fn total_write_tb(&self) -> Option<f64> {
        self.diot.get(1).copied().map(|v| round_to(v / TIB, 2))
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
        let disk_read = opt_round(self.disk_read_mb(), 2);
        let disk_write = opt_round(self.disk_write_mb(), 2);
        let disk_mb = match (disk_read, disk_write) {
            (Some(r), Some(w)) => Some(round_to(r + w, 2)),
            (Some(r), None) => Some(r),
            (None, Some(w)) => Some(w),
            (None, None) => None,
        };
        HistoryPoint {
            ts,
            cpu: self.cpu,
            mem: self.mp,
            mem_pressure: None,
            gpu: self.gpu_pct(),
            temp: opt_round(self.max_temp(), 1),
            cpu_temp: None,
            gpu_temp: None,
            sys_power: None,
            disk_mb,
            disk_read_mb: disk_read,
            disk_write_mb: disk_write,
            net_in_mb: opt_round(self.net_in_mb(), 2),
            net_out_mb: opt_round(self.net_out_mb(), 2),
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

/// Lists non-local Beszel hosts (Linux/NAS), propagating DB read errors so
/// callers can distinguish a transient failure from an empty host list.
pub(crate) fn try_list_beszel_hosts(cfg: &AppConfig) -> Result<Vec<BeszelHost>> {
    Ok(try_list_all_beszel_hosts(cfg)?
        .into_iter()
        .filter(|h| !h.is_local)
        .collect())
}

/// Lists non-local Beszel hosts (Linux/NAS). Local Mac records are excluded.
pub fn list_beszel_hosts(cfg: &AppConfig) -> Vec<BeszelHost> {
    match try_list_beszel_hosts(cfg) {
        Ok(hosts) => hosts,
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
    let status = normalize_host_status(&host.status);
    // Offline Beszel/NAS hosts expose null in live sections while retaining history.
    let live_stats = if status == "up" { stats } else { None };

    let cpu_pct = opt_round(live_stats.and_then(|s| s.cpu), 1);
    let cpu_breakdown = live_stats.and_then(|s| s.cpu_breakdown());
    let load_avg = live_stats.and_then(|s| s.load_avg());

    let ram_total_gb = opt_round(live_stats.and_then(|s| s.m), 1);
    let ram_used_gb = opt_round(live_stats.and_then(|s| s.mu), 1);
    let ram_pct = opt_round(
        live_stats.and_then(|s| {
            s.mp.or_else(|| match (s.m, s.mu) {
                (Some(tot), Some(used)) if tot > 0.0 => Some((used / tot) * 100.0),
                _ => None,
            })
        }),
        1,
    );

    let disk_total_gb = opt_round(live_stats.and_then(|s| s.d), 1);
    let disk_used_gb = opt_round(live_stats.and_then(|s| s.du), 1);
    let disk_pct = opt_round(
        live_stats.and_then(|s| {
            s.dp.or_else(|| match (s.d, s.du) {
                (Some(tot), Some(used)) if tot > 0.0 => Some((used / tot) * 100.0),
                _ => None,
            })
        }),
        1,
    );

    let primary_gpu = live_stats.and_then(|s| s.primary_gpu());
    let gpu_name = primary_gpu
        .and_then(|g| g.n.as_deref())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let gpu_pct = opt_round(live_stats.and_then(|s| s.gpu_pct()), 1);
    let gpu_power = opt_round(primary_gpu.and_then(|g| g.p), 2);

    let sensors = live_stats.map(|s| s.sensors()).unwrap_or_default();
    let max_temp = opt_round(live_stats.and_then(|s| s.max_temp()), 1);

    let (lan_ip, tailscale_ip) = if is_tailscale_host(&host.host) {
        (String::new(), host.host.clone())
    } else {
        (host.host.clone(), String::new())
    };

    HostOverview {
        ts,
        range,
        host: OverviewHost {
            id: host.id.clone(),
            name: host.name.clone(),
            status: status.clone(),
            is_local: false,
            meta: OverviewHostMeta {
                hostname: host.name.clone(),
                chip: host.chip_name().unwrap_or_default(),
                os_version: info.k,
                arch: String::new(),
                core_count: info.c,
                memory_gb: None,
                lan_ip,
                tailscale_ip,
            },
            uptime_sec: (status == "up")
                .then(|| info.u.filter(|&u| u > 0))
                .flatten(),
        },
        cpu: OverviewCpu {
            pct: cpu_pct,
            breakdown: cpu_breakdown,
            load_avg,
            p_freq_mhz: None,
            s_freq_mhz: None,
            power_w: None,
            active_ratio_pct: None,
            cores: live_stats.map(|s| s.cores()).unwrap_or_default(),
        },
        memory: OverviewMemory {
            total_gb: ram_total_gb,
            used_gb: ram_used_gb,
            pct: ram_pct,
            pressure_pct: None,
            pressure_level: None,
            swap_total_gb: opt_round(live_stats.and_then(|s| s.s), 2),
            swap_used_gb: opt_round(live_stats.and_then(|s| s.su), 2),
            power_w: None,
            breakdown: None,
        },
        gpu: OverviewGpu {
            name: gpu_name,
            pct: gpu_pct,
            freq_mhz: None,
            mem_used_gb: None,
            mem_alloc_gb: None,
            power_w: gpu_power,
        },
        power: OverviewPower::default(),
        thermal: OverviewThermal {
            cpu_avg: None,
            gpu_avg: None,
            max_temp,
            fan_rpm: None,
            fan_max_rpm: None,
            sensors,
        },
        disk: OverviewDisk {
            total_gb: disk_total_gb,
            used_gb: disk_used_gb,
            pct: disk_pct,
            read_mb: opt_round(live_stats.and_then(|s| s.disk_read_mb()), 2),
            write_mb: opt_round(live_stats.and_then(|s| s.disk_write_mb()), 2),
            total_read_tb: live_stats.and_then(|s| s.total_read_tb()),
            total_write_tb: live_stats.and_then(|s| s.total_write_tb()),
        },
        network: OverviewNetwork {
            in_mb: opt_round(live_stats.and_then(|s| s.net_in_mb()), 2),
            out_mb: opt_round(live_stats.and_then(|s| s.net_out_mb()), 2),
            interfaces: live_stats.map(|s| s.net_interfaces()).unwrap_or_default(),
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
        let full: BeszelStats = serde_json::from_str(
            r#"{
                "cpu": 34.5,
                "cpub": [22.0, 12.5, 1.0, 0.0, 64.5],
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
        assert_eq!(
            full.cpu_breakdown(),
            Some(CpuBreakdown {
                user: 22.0,
                system: 12.5,
                idle: 64.5
            })
        );
        assert_eq!(full.disk_read_mb(), Some(12.5));
        assert_eq!(full.disk_write_mb(), Some(8.25));
        assert_eq!(full.net_in_mb(), Some(4.5));
        assert_eq!(full.net_out_mb(), Some(2.25));
        assert_eq!(full.total_read_tb(), Some(2.0));
        assert_eq!(full.total_write_tb(), Some(1.0));
        assert_eq!(full.gpu_pct(), Some(18.0));
        assert_eq!(full.max_temp(), Some(61.8));

        let cores = full.cores();
        assert_eq!(cores.len(), 3);
        assert_eq!(cores[0].label, "C1");
        assert_eq!(cores[2].label, "C3");

        // Fallback from dios -> dio and nr/ns -> b (b[0]=sent, b[1]=recv)
        let fallback: BeszelStats = serde_json::from_str(
            r#"{
                "cpu": 12.0,
                "dio": [5242880.0, 2097152.0],
                "b": [1048576.0, 3145728.0]
            }"#,
        )
        .unwrap();
        assert_eq!(fallback.cpu_breakdown(), None);
        assert_eq!(fallback.disk_read_mb(), Some(5.0));
        assert_eq!(fallback.disk_write_mb(), Some(2.0));
        assert_eq!(fallback.net_in_mb(), Some(3.0));
        assert_eq!(fallback.net_out_mb(), Some(1.0));
        assert_eq!(fallback.total_read_tb(), None);
        assert_eq!(fallback.total_write_tb(), None);

        let pt = fallback.to_history_point(1000);
        assert_eq!(pt.disk_read_mb, Some(5.0));
        assert_eq!(pt.disk_write_mb, Some(2.0));
        assert_eq!(pt.net_in_mb, Some(3.0));
        assert_eq!(pt.net_out_mb, Some(1.0));
        assert_eq!(pt.temp, None);
        assert_eq!(pt.gpu, None);

        // Missing / null fields become None (never fabricated 0.0)
        let empty: BeszelStats =
            serde_json::from_str(r#"{"t": null, "g": null, "cpus": null}"#).unwrap();
        assert_eq!(empty.cpu, None);
        assert_eq!(empty.disk_read_mb(), None);
        assert_eq!(empty.net_in_mb(), None);
        assert_eq!(empty.max_temp(), None);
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
        assert_eq!(v["host"]["uptimeSec"], 86400);
        // No cpub -> null breakdown (never fabricated 72/28)
        assert!(v["cpu"]["breakdown"].is_null());
        assert!(v["cpu"]["loadAvg"].is_null());
        assert!(v["cpu"]["pFreqMhz"].is_null());
        assert!(v["cpu"]["powerW"].is_null());
        // No GPU -> empty name, null metrics
        assert_eq!(v["gpu"]["name"], "");
        assert!(v["gpu"]["pct"].is_null());
        assert!(v["gpu"]["powerW"].is_null());
        assert!(v["memory"]["pressurePct"].is_null());
        assert!(v["memory"]["pressureLevel"].is_null());
        assert!(v["memory"]["swapTotalGb"].is_null());
        assert!(v["memory"]["breakdown"].is_null());
        assert!(v["power"]["sysW"].is_null());
        assert!(v["thermal"]["cpuAvg"].is_null());
        assert!(v["thermal"]["maxTemp"].is_null());
        assert!(v["thermal"]["fanRpm"].is_null());
        assert!(v["thermal"]["fanMaxRpm"].is_null());
        // No diot -> totalReadTb & totalWriteTb omitted
        assert_eq!(
            keys(&v["disk"]),
            expected(&["totalGb", "usedGb", "pct", "readMb", "writeMb"])
        );
        assert_eq!(v["disk"]["readMb"], 1.0);
        assert_eq!(v["disk"]["writeMb"], 2.0);
        assert_eq!(v["network"]["inMb"], 4.0);
        assert_eq!(v["network"]["outMb"], 1.0);
        // HistoryPoint always includes all fields, with null for unknown
        assert_eq!(
            keys(&v["history"][0]),
            expected(&[
                "ts",
                "cpu",
                "mem",
                "memPressure",
                "gpu",
                "temp",
                "cpuTemp",
                "gpuTemp",
                "sysPower",
                "diskMb",
                "diskReadMb",
                "diskWriteMb",
                "netInMb",
                "netOutMb",
            ])
        );
        assert!(v["history"][0]["memPressure"].is_null());
        assert!(v["history"][0]["temp"].is_null());

        // Offline NAS host: live sections are all null while history is preserved;
        // missing chip model renders as empty string (never "Remote Node").
        let mut offline_host = host;
        offline_host.status = "down".into();
        offline_host.info = json!({"k": "Linux 6.6", "c": 4});
        assert_eq!(offline_host.chip_name(), None);
        let off_ov = build_beszel_overview_from_data(
            &offline_host,
            Some(&stats),
            1_700_000_000_000,
            OverviewRange::OneHour,
            vec![stats.to_history_point(1000)],
            vec![],
        );
        assert_eq!(off_ov.host.status, "off");
        assert_eq!(off_ov.host.meta.chip, "");
        assert_eq!(off_ov.host.uptime_sec, None);
        assert_eq!(off_ov.cpu.pct, None);
        assert_eq!(off_ov.memory.used_gb, None);
        assert_eq!(off_ov.disk.read_mb, None);
        assert_eq!(off_ov.network.in_mb, None);
        assert_eq!(off_ov.history.len(), 1);
    }

    #[test]
    fn beszel_overview_classifies_tailscale_vs_lan_addresses_only_for_cgnat_or_ts_net() {
        let make_host = |addr: &str| BeszelHost {
            id: "bz-1".into(),
            name: "nas-box".into(),
            host: addr.into(),
            port: "45876".into(),
            status: "up".into(),
            info: json!({}),
            is_local: false,
        };

        let ov_lan = build_beszel_overview_from_data(
            &make_host("192.168.1.50"),
            None,
            1_700_000_000_000,
            OverviewRange::OneHour,
            vec![],
            vec![],
        );
        assert_eq!(ov_lan.host.meta.lan_ip, "192.168.1.50");
        assert_eq!(ov_lan.host.meta.tailscale_ip, "");

        let ov_not_ts = build_beszel_overview_from_data(
            &make_host("100.128.0.1"),
            None,
            1_700_000_000_000,
            OverviewRange::OneHour,
            vec![],
            vec![],
        );
        assert_eq!(ov_not_ts.host.meta.lan_ip, "100.128.0.1");
        assert_eq!(ov_not_ts.host.meta.tailscale_ip, "");

        let ov_ts_ip = build_beszel_overview_from_data(
            &make_host("100.64.12.34"),
            None,
            1_700_000_000_000,
            OverviewRange::OneHour,
            vec![],
            vec![],
        );
        assert_eq!(ov_ts_ip.host.meta.lan_ip, "");
        assert_eq!(ov_ts_ip.host.meta.tailscale_ip, "100.64.12.34");

        let ov_ts_dns = build_beszel_overview_from_data(
            &make_host("nas.tail1234.ts.net"),
            None,
            1_700_000_000_000,
            OverviewRange::OneHour,
            vec![],
            vec![],
        );
        assert_eq!(ov_ts_dns.host.meta.lan_ip, "");
        assert_eq!(ov_ts_dns.host.meta.tailscale_ip, "nas.tail1234.ts.net");
    }

    #[test]
    fn beszel_containers_preserve_nulls_without_dropping_rows() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = crate::config::test_config(dir.path());
        std::fs::create_dir_all(cfg.beszel_db_path.parent().unwrap()).unwrap();
        let conn = Connection::open(&cfg.beszel_db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE containers (
                id TEXT, system TEXT, name TEXT, image TEXT, status TEXT,
                health INTEGER, cpu REAL, memory REAL, net REAL, updated TEXT
            );
            INSERT INTO containers VALUES
                ('c1', 'sys-1', 'null-ctr', 'busybox', 'Up', 1, NULL, NULL, NULL, '2026-01-01'),
                ('c2', 'sys-1', 'known-ctr', 'nginx', 'Up', 1, 2.5, 120.0, 4.2, '2026-01-01');",
        )
        .unwrap();

        let rows = get_beszel_containers(&cfg, "sys-1");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "known-ctr");
        assert_eq!(rows[0].cpu, Some(2.5));
        assert_eq!(rows[0].memory, Some(120.0));
        assert_eq!(rows[0].net, Some(4.2));
        assert_eq!(rows[1].name, "null-ctr");
        assert_eq!(rows[1].cpu, None);
        assert_eq!(rows[1].memory, None);
        assert_eq!(rows[1].net, None);
    }
}
