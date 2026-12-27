use chrono::Utc;
use serde_json::{json, Value};

use crate::host::collector::CollectorSnapshot;
use crate::host::macmon::MacmonSample;
use crate::host::overview::{
    CpuBreakdown, CpuCoreUsage, HistoryPoint, HostOverview, OverviewCpu, OverviewDisk, OverviewGpu,
    OverviewHost, OverviewHostMeta, OverviewMemory, OverviewNetwork, OverviewPower, OverviewRange,
    OverviewThermal, SensorReading,
};
use crate::host::system::{
    CpuBreakdownFallback, MemoryBreakdown, NativeDiskStats, NativeNetInterface, SwapUsage,
};
use crate::models::{MachineMeta, MacmonSampleRecord, ServiceStatusSnapshot};
use crate::store::MonitorStore;
use crate::util::{opt_round, round_to, GIB, MIB};

/// Maximum age of a persisted DB sample that may still fill in live readings.
pub const HIST_FALLBACK_MAX_AGE_MS: i64 = 2 * 60_000;

/// Computes CPU usage percentage (0..100) from a macmon sample if available,
/// falling back to the system-command CPU breakdown.
pub fn compute_mac_cpu_pct(
    macmon: Option<&MacmonSample>,
    fallback: Option<&CpuBreakdownFallback>,
) -> Option<f64> {
    macmon
        .map(|m| m.cpu_active_ratio.unwrap_or(m.cpu_usage_pct) * 100.0)
        .or_else(|| fallback.map(|f| f.pct))
}

/// Builds the host `info` summary object (`m`/`k`/`c`/`u`) shared by the local
/// Hub Mac and paired Mac sub-nodes.
pub fn build_mac_host_info(meta: &MachineMeta, uptime_sec: Option<u64>) -> Value {
    json!({
        "m": meta.chip,
        "k": meta.os_version,
        "c": meta.core_count,
        "u": uptime_sec,
    })
}

pub(crate) fn has_mem_breakdown_data(b: &MemoryBreakdown) -> bool {
    b.app_gb + b.wired_gb + b.compressed_gb + b.cached_gb + b.free_gb > 0.0
}

fn hist_has_macmon(pt: &MacmonSampleRecord) -> bool {
    pt.cpu_temp > 0.0 || pt.gpu_temp > 0.0
}

#[derive(Debug, Clone, Default)]
pub struct MacSource<'a> {
    pub macmon: Option<&'a MacmonSample>,
    pub cpu_fallback: Option<&'a CpuBreakdownFallback>,
    pub mem_breakdown: Option<&'a MemoryBreakdown>,
    pub swap: Option<&'a SwapUsage>,
    pub mem_pressure_pct: Option<f64>,
    pub disk: Option<&'a NativeDiskStats>,
    pub net_interfaces: &'a [NativeNetInterface],
    pub load_avg: Option<[f64; 3]>,
    pub uptime_sec: Option<f64>,
    pub memory_total_gb: f64,
}

impl<'a> MacSource<'a> {
    pub fn from_collector_snapshot(snap: &'a CollectorSnapshot) -> Self {
        Self {
            macmon: snap.latest.as_ref(),
            cpu_fallback: snap.cpu_breakdown_fallback.as_ref(),
            mem_breakdown: has_mem_breakdown_data(&snap.mem_breakdown)
                .then_some(&snap.mem_breakdown),
            swap: snap.swap.as_ref(),
            mem_pressure_pct: snap.mem_pressure_pct,
            disk: (snap.disk_stats.total_gb > 0.0).then_some(&snap.disk_stats),
            net_interfaces: &snap.net_interfaces,
            load_avg: snap.load_avg,
            uptime_sec: snap
                .uptime_sec
                .or_else(|| snap.latest.as_ref().map(|m| m.uptime)),
            memory_total_gb: snap.meta.memory_gb,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct MacReadings {
    pub cpu_pct: Option<f64>,
    pub mem_total_gb: Option<f64>,
    pub mem_used_gb: Option<f64>,
    pub mem_pct: Option<f64>,
    pub mem_pressure_pct: Option<f64>,
    pub mem_pressure_level: Option<i64>,
    pub swap_total_gb: Option<f64>,
    pub swap_used_gb: Option<f64>,
    pub gpu_pct: Option<f64>,
    pub cpu_temp: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub fan_rpm: Option<i64>,
    pub fan_max_rpm: Option<i64>,
    pub sys_power: Option<f64>,
    pub chip_power: Option<f64>,
    pub dc_in_power: Option<f64>,
    pub cpu_power: Option<f64>,
    pub gpu_power: Option<f64>,
    pub ane_power: Option<f64>,
    pub ram_power: Option<f64>,
    pub ram_dcs_power: Option<f64>,
    pub disk_read_mb: Option<f64>,
    pub disk_write_mb: Option<f64>,
    pub net_in_mb: Option<f64>,
    pub net_out_mb: Option<f64>,
    pub uptime_sec: Option<u64>,
}

/// Derives unified hardware readings from a Mac telemetry source following
/// strict priority: macmon -> system command fallback -> fresh history (<= 2 min) -> None.
/// Never fabricates 0 or guessed values when a measurement is unavailable.
pub fn derive_mac_readings(
    src: &MacSource<'_>,
    latest_hist: Option<&MacmonSampleRecord>,
    now_ms: i64,
) -> MacReadings {
    let mac = src.macmon;
    let fresh_hist = latest_hist.filter(|h| now_ms - h.ts <= HIST_FALLBACK_MAX_AGE_MS);
    let fresh_macmon_hist = fresh_hist.filter(|h| hist_has_macmon(h));

    let cpu_pct =
        compute_mac_cpu_pct(mac, src.cpu_fallback).or_else(|| fresh_hist.map(|h| h.cpu_pct));

    let mem_total_gb = mac
        .map(|m| m.memory.ram_total / GIB)
        .filter(|&v| v > 0.0)
        .or_else(|| (src.memory_total_gb > 0.0).then_some(src.memory_total_gb));

    let mem_used_gb = mac
        .map(|m| m.memory.ram_usage / GIB)
        .filter(|&v| v > 0.0)
        .or_else(|| {
            src.mem_breakdown
                .map(|b| b.app_gb + b.wired_gb + b.compressed_gb)
                .filter(|&v| v > 0.0)
        })
        .or_else(|| fresh_hist.and_then(|h| mem_total_gb.map(|tot| (tot * h.mem_pct) / 100.0)));

    let mem_pct = match (mem_used_gb, mem_total_gb) {
        (Some(used), Some(tot)) if tot > 0.0 && (mac.is_some() || src.mem_breakdown.is_some()) => {
            Some(((used / tot) * 100.0).min(100.0))
        }
        _ => fresh_hist
            .map(|h| h.mem_pct)
            .or_else(|| match (mem_used_gb, mem_total_gb) {
                (Some(used), Some(tot)) if tot > 0.0 => Some(((used / tot) * 100.0).min(100.0)),
                _ => None,
            }),
    };

    let mem_pressure_pct = mac
        .map(|m| m.memory.pressure_percent)
        .or(src.mem_pressure_pct)
        .or_else(|| fresh_hist.and_then(|h| (h.mem_pressure > 0.0).then_some(h.mem_pressure)));

    let mem_pressure_level = mac.map(|m| m.memory.pressure_level);

    let swap_total_gb = mac
        .map(|m| m.memory.swap_total / GIB)
        .or_else(|| src.swap.map(|s| s.total_gb));
    let swap_used_gb = mac
        .map(|m| m.memory.swap_usage / GIB)
        .or_else(|| src.swap.map(|s| s.used_gb));

    let gpu_pct = mac
        .map(|m| m.gpu_scaled_ratio * 100.0)
        .or_else(|| fresh_macmon_hist.map(|h| h.gpu_pct));

    let cpu_temp = mac
        .map(|m| m.temp.cpu_temp_avg)
        .filter(|&t| t > 0.0)
        .or_else(|| fresh_macmon_hist.and_then(|h| (h.cpu_temp > 0.0).then_some(h.cpu_temp)));
    let gpu_temp = mac
        .map(|m| m.temp.gpu_temp_avg)
        .filter(|&t| t > 0.0)
        .or_else(|| fresh_macmon_hist.and_then(|h| (h.gpu_temp > 0.0).then_some(h.gpu_temp)));

    let (fan_rpm, fan_max_rpm) = if let Some(m) = mac {
        match m.fans.first() {
            Some(f) => (
                Some(f.rpm.round() as i64),
                (f.max_rpm > 0.0).then(|| f.max_rpm.round() as i64),
            ),
            None => (None, None),
        }
    } else {
        let hist_rpm = fresh_macmon_hist.map(|h| h.fan_rpm).filter(|&rpm| rpm > 0);
        (hist_rpm, None)
    };

    let sys_power = mac
        .map(|m| m.sys_power)
        .or_else(|| fresh_macmon_hist.map(|h| h.sys_power));
    let chip_power = mac
        .map(|m| m.chip_power)
        .or_else(|| fresh_macmon_hist.and_then(|h| (h.chip_power > 0.0).then_some(h.chip_power)));
    let dc_in_power = mac.map(|m| m.dc_in_power);
    let cpu_power = mac.map(|m| m.cpu_power);
    let gpu_power = mac.map(|m| m.gpu_power);
    let ane_power = mac.map(|m| m.ane_power);
    let ram_power = mac.map(|m| m.ram_power);
    let ram_dcs_power = mac.map(|m| m.ram_power + m.dcs_power);

    let disk_read_mb = mac
        .map(|m| m.disk_read / MIB)
        .or_else(|| fresh_macmon_hist.map(|h| h.disk_read_mb));
    let disk_write_mb = mac
        .map(|m| m.disk_write / MIB)
        .or_else(|| fresh_macmon_hist.map(|h| h.disk_write_mb));

    let net_in_mb = mac
        .map(|m| m.net_in / MIB)
        .or_else(|| {
            (!src.net_interfaces.is_empty())
                .then(|| src.net_interfaces.iter().map(|i| i.rx_rate_mb).sum())
        })
        .or_else(|| fresh_hist.map(|h| h.net_in_mb));
    let net_out_mb = mac
        .map(|m| m.net_out / MIB)
        .or_else(|| {
            (!src.net_interfaces.is_empty())
                .then(|| src.net_interfaces.iter().map(|i| i.tx_rate_mb).sum())
        })
        .or_else(|| fresh_hist.map(|h| h.net_out_mb));

    let uptime_sec = src
        .uptime_sec
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v.round() as u64);

    MacReadings {
        cpu_pct,
        mem_total_gb,
        mem_used_gb,
        mem_pct,
        mem_pressure_pct,
        mem_pressure_level,
        swap_total_gb,
        swap_used_gb,
        gpu_pct,
        cpu_temp,
        gpu_temp,
        fan_rpm,
        fan_max_rpm,
        sys_power,
        chip_power,
        dc_in_power,
        cpu_power,
        gpu_power,
        ane_power,
        ram_power,
        ram_dcs_power,
        disk_read_mb,
        disk_write_mb,
        net_in_mb,
        net_out_mb,
        uptime_sec,
    }
}

/// Builds a database sample row from `MacSource`. Returns `None` when any of the
/// core non-macmon readings (CPU, memory, network in/out) is unknown so unknown
/// measurements are never persisted as 0 and later read back as real data.
pub fn build_mac_sample_input(
    src: &MacSource<'_>,
    host_id: String,
    ts: i64,
) -> Option<MacmonSampleRecord> {
    let r = derive_mac_readings(src, None, ts);
    let (Some(cpu_pct), Some(mem_pct), Some(net_in_mb), Some(net_out_mb)) =
        (r.cpu_pct, r.mem_pct, r.net_in_mb, r.net_out_mb)
    else {
        return None;
    };
    Some(MacmonSampleRecord {
        ts,
        host_id,
        cpu_pct,
        mem_pct,
        mem_pressure: r.mem_pressure_pct.unwrap_or(0.0),
        gpu_pct: r.gpu_pct.unwrap_or(0.0),
        cpu_temp: r.cpu_temp.unwrap_or(0.0),
        gpu_temp: r.gpu_temp.unwrap_or(0.0),
        fan_rpm: r.fan_rpm.unwrap_or(0),
        sys_power: r.sys_power.unwrap_or(0.0),
        chip_power: r.chip_power.unwrap_or(0.0),
        disk_read_mb: r.disk_read_mb.unwrap_or(0.0),
        disk_write_mb: r.disk_write_mb.unwrap_or(0.0),
        net_in_mb,
        net_out_mb,
    })
}

/// Queries Mac history for the given host and range, falling back from hourly
/// rollups to raw samples when fewer than 4 points exist, and downsampling to
/// ~72 points while always preserving the latest point.
pub fn query_mac_history(
    store: &MonitorStore,
    host_id: &str,
    range: OverviewRange,
) -> Vec<MacmonSampleRecord> {
    let since = Utc::now().timestamp_millis() - range.duration_ms();
    let mut rows = if range != OverviewRange::OneHour {
        store
            .get_macmon_hourly_history(host_id, since)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    if rows.len() < 4 {
        rows = store
            .get_macmon_raw_samples(host_id, since)
            .unwrap_or_default();
    }
    if rows.len() <= 72 {
        return rows;
    }
    let step = rows.len().div_ceil(72);
    let mut out = Vec::with_capacity(74);
    for (idx, row) in rows.iter().enumerate() {
        if idx % step == 0 {
            out.push(row.clone());
        }
    }
    if let Some(last) = rows.last() {
        if out.last().map(|r| r.ts) != Some(last.ts) {
            out.push(last.clone());
        }
    }
    out
}

/// Computes real CPU user/system/idle breakdown:
/// - With both macmon and iostat: keeps macmon total CPU and splits it by iostat's real user/sys ratio.
/// - Without macmon: uses iostat readings directly.
/// - Without iostat: returns `None` (never fabricates a fixed 72/28 split).
fn build_mac_cpu_breakdown(
    cpu_pct: Option<f64>,
    has_macmon: bool,
    cpu_fallback: Option<&CpuBreakdownFallback>,
) -> Option<CpuBreakdown> {
    let fb = cpu_fallback?;
    if has_macmon {
        let total = cpu_pct?.clamp(0.0, 100.0);
        let denom = fb.user + fb.system;
        let (user, system) = if denom > 0.0 {
            (
                round_to(total * (fb.user / denom), 1),
                round_to(total * (fb.system / denom), 1),
            )
        } else {
            (0.0, 0.0)
        };
        Some(CpuBreakdown {
            user,
            system,
            idle: round_to((100.0 - total).max(0.0), 1),
        })
    } else {
        Some(CpuBreakdown {
            user: round_to(fb.user, 1),
            system: round_to(fb.system, 1),
            idle: round_to(fb.idle, 1),
        })
    }
}

fn max_opt_f64(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

fn mac_sample_to_history_point(pt: MacmonSampleRecord) -> HistoryPoint {
    let has_mm = hist_has_macmon(&pt);
    let cpu_temp = if has_mm && pt.cpu_temp > 0.0 {
        Some(pt.cpu_temp)
    } else {
        None
    };
    let gpu_temp = if has_mm && pt.gpu_temp > 0.0 {
        Some(pt.gpu_temp)
    } else {
        None
    };
    let temp = max_opt_f64(cpu_temp, gpu_temp);
    HistoryPoint {
        ts: pt.ts,
        cpu: Some(pt.cpu_pct),
        mem: Some(pt.mem_pct),
        mem_pressure: (pt.mem_pressure > 0.0).then_some(pt.mem_pressure),
        gpu: has_mm.then_some(pt.gpu_pct),
        temp,
        cpu_temp,
        gpu_temp,
        sys_power: has_mm.then_some(pt.sys_power),
        disk_mb: has_mm.then(|| round_to(pt.disk_read_mb + pt.disk_write_mb, 2)),
        disk_read_mb: has_mm.then(|| round_to(pt.disk_read_mb, 2)),
        disk_write_mb: has_mm.then(|| round_to(pt.disk_write_mb, 2)),
        net_in_mb: Some(pt.net_in_mb),
        net_out_mb: Some(pt.net_out_mb),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_mac_overview(
    host: OverviewHost,
    src: &MacSource<'_>,
    range: OverviewRange,
    hist_rows: Vec<MacmonSampleRecord>,
    latest_hist_override: Option<&MacmonSampleRecord>,
    allow_hist_fallback: bool,
    services: Vec<ServiceStatusSnapshot>,
    ts: i64,
    now_ms: i64,
) -> HostOverview {
    let fallback_hist = if allow_hist_fallback {
        latest_hist_override.or_else(|| hist_rows.last())
    } else {
        None
    };
    let r = derive_mac_readings(src, fallback_hist, now_ms);
    let mac = src.macmon;

    let cpu_pct = opt_round(r.cpu_pct, 1);
    let cpu_breakdown = build_mac_cpu_breakdown(cpu_pct, mac.is_some(), src.cpu_fallback);

    let mut cores = Vec::new();
    if let Some(m) = mac {
        for tier in &m.cpu_tiers {
            let t = if tier.label == "S" { "S" } else { "P" };
            for (idx, c) in tier.cores.iter().enumerate() {
                cores.push(CpuCoreUsage {
                    label: format!("{t}{}", idx + 1),
                    pct: (c.active_ratio * 100.0).round() as i64,
                    tier: t.to_string(),
                });
            }
        }
    }

    let cpu_temp = opt_round(r.cpu_temp, 1);
    let gpu_temp = opt_round(r.gpu_temp, 1);
    let max_temp = opt_round(max_opt_f64(cpu_temp, gpu_temp), 1);
    let mut sensors = Vec::new();
    if let Some(ct) = cpu_temp {
        sensors.push(SensorReading {
            name: "CPU".to_string(),
            raw_name: "CPU Avg".to_string(),
            temp: ct,
        });
    }
    if let Some(gt) = gpu_temp {
        sensors.push(SensorReading {
            name: "GPU".to_string(),
            raw_name: "GPU Avg".to_string(),
            temp: gt,
        });
    }

    let history: Vec<HistoryPoint> = hist_rows
        .into_iter()
        .map(mac_sample_to_history_point)
        .collect();

    let mut host = host;
    host.uptime_sec = r.uptime_sec;

    HostOverview {
        ts,
        range,
        host,
        cpu: OverviewCpu {
            pct: cpu_pct,
            breakdown: cpu_breakdown,
            load_avg: src
                .load_avg
                .map(|[a, b, c]| [round_to(a, 2), round_to(b, 2), round_to(c, 2)]),
            p_freq_mhz: mac.map(|m| m.ecpu_freq_mhz.round() as i64),
            s_freq_mhz: mac.map(|m| m.pcpu_freq_mhz.round() as i64),
            power_w: opt_round(r.cpu_power, 2),
            active_ratio_pct: opt_round(mac.and_then(|m| m.cpu_active_ratio).map(|v| v * 100.0), 1),
            cores,
        },
        memory: OverviewMemory {
            total_gb: opt_round(r.mem_total_gb, 1),
            used_gb: opt_round(r.mem_used_gb, 1),
            pct: opt_round(r.mem_pct, 1),
            pressure_pct: r.mem_pressure_pct.map(|v| v.round() as i64),
            pressure_level: r.mem_pressure_level,
            swap_total_gb: opt_round(r.swap_total_gb, 2),
            swap_used_gb: opt_round(r.swap_used_gb, 2),
            power_w: opt_round(r.ram_power, 2),
            breakdown: src.mem_breakdown.cloned(),
        },
        gpu: OverviewGpu {
            name: if mac.is_some() {
                "Apple GPU".to_string()
            } else {
                String::new()
            },
            pct: opt_round(r.gpu_pct, 1),
            freq_mhz: mac.map(|m| m.gpu_freq_mhz.round() as i64),
            mem_used_gb: opt_round(mac.map(|m| m.gpu_mem_in_use / GIB), 2),
            mem_alloc_gb: opt_round(mac.map(|m| m.gpu_mem_alloc / GIB), 2),
            power_w: opt_round(r.gpu_power, 2),
        },
        power: OverviewPower {
            sys_w: opt_round(r.sys_power, 2),
            chip_w: opt_round(r.chip_power, 2),
            dc_in_w: opt_round(r.dc_in_power, 2),
            cpu_w: opt_round(r.cpu_power, 2),
            gpu_w: opt_round(r.gpu_power, 2),
            ane_w: opt_round(r.ane_power, 2),
            ram_dcs_w: opt_round(r.ram_dcs_power, 2),
        },
        thermal: OverviewThermal {
            cpu_avg: cpu_temp,
            gpu_avg: gpu_temp,
            max_temp,
            fan_rpm: r.fan_rpm,
            fan_max_rpm: r.fan_max_rpm,
            sensors,
        },
        disk: OverviewDisk {
            total_gb: opt_round(src.disk.map(|d| d.total_gb), 1),
            used_gb: opt_round(src.disk.map(|d| d.used_gb), 1),
            pct: opt_round(src.disk.map(|d| d.pct), 1),
            read_mb: opt_round(r.disk_read_mb, 2),
            write_mb: opt_round(r.disk_write_mb, 2),
            total_read_tb: None,
            total_write_tb: None,
        },
        network: OverviewNetwork {
            in_mb: opt_round(r.net_in_mb, 2),
            out_mb: opt_round(r.net_out_mb, 2),
            interfaces: src.net_interfaces.to_vec(),
        },
        history,
        services,
    }
}

pub fn build_local_mac_overview(
    local_name: &str,
    snap: &CollectorSnapshot,
    range: OverviewRange,
    hist_rows: Vec<MacmonSampleRecord>,
    latest_hist_override: Option<&MacmonSampleRecord>,
    services: Vec<ServiceStatusSnapshot>,
    ts: i64,
) -> HostOverview {
    let src = MacSource::from_collector_snapshot(snap);
    let local_display = snap.meta.local_display();
    let host = OverviewHost {
        id: "local".to_string(),
        name: local_name.to_string(),
        status: "up".to_string(),
        is_local: true,
        meta: OverviewHostMeta::from(&local_display),
        uptime_sec: None,
    };
    build_mac_overview(
        host,
        &src,
        range,
        hist_rows,
        latest_hist_override,
        true,
        services,
        ts,
        ts,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::macmon::sample_macmon;
    use std::collections::BTreeSet;

    #[test]
    fn fallback_priority_intel_fresh_vs_stale_history_and_no_fabrication() {
        // 1. Empty source must NOT produce a persistable sample
        let empty = CollectorSnapshot::default();
        let empty_src = MacSource::from_collector_snapshot(&empty);
        assert!(build_mac_sample_input(&empty_src, "mac".into(), 1000).is_none());

        // 2. No macmon (Intel Mac): uses iostat + vm_stat + vm.swapusage + kern.memorystatus_level + netstat;
        //    unmeasured hardware fields (temp/power/gpu/fan/disk_rw) are None (never 0 or guessed!)
        let intel_snap = CollectorSnapshot {
            cpu_breakdown_fallback: Some(CpuBreakdownFallback {
                pct: 36.4,
                user: 24.1,
                system: 12.3,
                idle: 63.6,
            }),
            swap: Some(SwapUsage {
                total_gb: 6.0,
                used_gb: 4.5,
            }),
            mem_pressure_pct: Some(56.0),
            mem_breakdown: MemoryBreakdown {
                app_gb: 8.0,
                wired_gb: 3.0,
                compressed_gb: 1.0,
                cached_gb: 2.0,
                free_gb: 2.0,
            },
            net_interfaces: vec![NativeNetInterface {
                name: "en0".into(),
                rx_rate_mb: 0.0,
                tx_rate_mb: 0.0,
                rx_total_gb: 1.0,
                tx_total_gb: 0.5,
            }],
            meta: MachineMeta {
                memory_gb: 16.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let intel_src = MacSource::from_collector_snapshot(&intel_snap);
        let sample = build_mac_sample_input(&intel_src, "intel-mac".into(), 2000).unwrap();
        assert_eq!(sample.cpu_pct, 36.4);
        assert_eq!(sample.mem_pct, 75.0);
        assert_eq!(sample.mem_pressure, 56.0);
        assert_eq!(sample.cpu_temp, 0.0);
        assert_eq!(sample.net_in_mb, 0.0);
        assert_eq!(sample.net_out_mb, 0.0);

        // Missing any of CPU / memory / network must NOT write a sample row and must stay null in overview
        let mut missing_net = intel_snap.clone();
        missing_net.net_interfaces.clear();
        assert!(build_mac_sample_input(
            &MacSource::from_collector_snapshot(&missing_net),
            "intel-mac".into(),
            2000
        )
        .is_none());
        let missing_net_ov = build_local_mac_overview(
            "intel-mac",
            &missing_net,
            OverviewRange::OneHour,
            vec![],
            None,
            vec![],
            2000,
        );
        assert_eq!(missing_net_ov.network.in_mb, None);
        assert_eq!(missing_net_ov.network.out_mb, None);

        let mut missing_mem = intel_snap.clone();
        missing_mem.mem_breakdown = MemoryBreakdown::default();
        assert!(build_mac_sample_input(
            &MacSource::from_collector_snapshot(&missing_mem),
            "intel-mac".into(),
            2000
        )
        .is_none());
        let missing_mem_ov = build_local_mac_overview(
            "intel-mac",
            &missing_mem,
            OverviewRange::OneHour,
            vec![],
            None,
            vec![],
            2000,
        );
        assert_eq!(missing_mem_ov.memory.pct, None);

        let mut missing_cpu = intel_snap.clone();
        missing_cpu.cpu_breakdown_fallback = None;
        assert!(build_mac_sample_input(
            &MacSource::from_collector_snapshot(&missing_cpu),
            "intel-mac".into(),
            2000
        )
        .is_none());

        // Real 0.0 CPU + real 0.0 network still writes and renders as Some(0.0)
        let mut zero_cpu = intel_snap.clone();
        zero_cpu.cpu_breakdown_fallback = Some(CpuBreakdownFallback {
            pct: 0.0,
            user: 0.0,
            system: 0.0,
            idle: 100.0,
        });
        let zero_sample = build_mac_sample_input(
            &MacSource::from_collector_snapshot(&zero_cpu),
            "intel-mac".into(),
            2000,
        )
        .unwrap();
        assert_eq!(zero_sample.cpu_pct, 0.0);
        assert_eq!(zero_sample.net_in_mb, 0.0);
        let zero_ov = build_local_mac_overview(
            "intel-mac",
            &zero_cpu,
            OverviewRange::OneHour,
            vec![zero_sample],
            None,
            vec![],
            2000,
        );
        assert_eq!(zero_ov.cpu.pct, Some(0.0));
        assert_eq!(zero_ov.network.in_mb, Some(0.0));

        let intel_ov = build_local_mac_overview(
            "intel-mac",
            &intel_snap,
            OverviewRange::OneHour,
            vec![sample],
            None,
            vec![],
            2000,
        );
        assert_eq!(intel_ov.cpu.pct, Some(36.4));
        assert_eq!(
            intel_ov.cpu.breakdown,
            Some(CpuBreakdown {
                user: 24.1,
                system: 12.3,
                idle: 63.6
            })
        );
        assert_eq!(intel_ov.cpu.load_avg, None);
        assert_eq!(intel_ov.cpu.power_w, None);
        assert_eq!(intel_ov.memory.used_gb, Some(12.0));
        assert_eq!(intel_ov.memory.pct, Some(75.0));
        assert_eq!(intel_ov.memory.pressure_pct, Some(56));
        assert_eq!(intel_ov.memory.pressure_level, None);
        assert_eq!(intel_ov.memory.swap_total_gb, Some(6.0));
        assert_eq!(intel_ov.memory.swap_used_gb, Some(4.5));
        assert_eq!(intel_ov.gpu.name, "");
        assert_eq!(intel_ov.gpu.pct, None);
        assert_eq!(intel_ov.thermal.max_temp, None);
        assert_eq!(intel_ov.thermal.fan_rpm, None);
        assert_eq!(intel_ov.power.sys_w, None);
        assert_eq!(intel_ov.disk.read_mb, None);

        // No-macmon DB history point reads temp=0 as None for temp/gpu/power/disk_rw
        let hp = &intel_ov.history[0];
        assert_eq!(hp.cpu, Some(36.4));
        assert_eq!(hp.mem_pressure, Some(56.0));
        assert_eq!(hp.temp, None);
        assert_eq!(hp.gpu, None);
        assert_eq!(hp.sys_power, None);
        assert_eq!(hp.disk_mb, None);

        // 3. Macmon + iostat: keeps macmon total CPU and splits by real iostat user/sys ratio
        let mm_snap = CollectorSnapshot {
            latest: Some(sample_macmon()), // cpu_active_ratio = 0.324 => 32.4%
            cpu_breakdown_fallback: Some(CpuBreakdownFallback {
                pct: 40.0,
                user: 30.0,   // 75% of active
                system: 10.0, // 25% of active
                idle: 60.0,
            }),
            ..Default::default()
        };
        let mm_ov = build_local_mac_overview(
            "m4-mac",
            &mm_snap,
            OverviewRange::OneHour,
            vec![],
            None,
            vec![],
            3000,
        );
        assert_eq!(mm_ov.cpu.pct, Some(32.4));
        assert_eq!(
            mm_ov.cpu.breakdown,
            Some(CpuBreakdown {
                user: 24.3,  // 32.4 * 0.75
                system: 8.1, // 32.4 * 0.25
                idle: 67.6,
            })
        );

        // Macmon without iostat -> breakdown is None (never fabricated 72/28!)
        let mm_only_snap = CollectorSnapshot {
            latest: Some(sample_macmon()),
            ..Default::default()
        };
        let mm_only_ov = build_local_mac_overview(
            "m4-mac",
            &mm_only_snap,
            OverviewRange::OneHour,
            vec![],
            None,
            vec![],
            3000,
        );
        assert_eq!(mm_only_ov.cpu.breakdown, None);

        // 4. Fresh history (<= 2m) fills in live readings; stale history (> 2m) returns None
        let hist_pt = MacmonSampleRecord {
            ts: 100_000,
            host_id: "mac".into(),
            cpu_pct: 48.2,
            mem_pct: 50.0,
            mem_pressure: 33.0,
            gpu_pct: 14.5,
            cpu_temp: 61.0,
            gpu_temp: 59.0,
            fan_rpm: 1500,
            sys_power: 19.5,
            chip_power: 8.2,
            disk_read_mb: 1.2,
            disk_write_mb: 0.8,
            net_in_mb: 3.1,
            net_out_mb: 1.4,
        };
        let empty_with_mem_meta = CollectorSnapshot {
            meta: MachineMeta {
                memory_gb: 32.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let fresh_ov = build_local_mac_overview(
            "mac",
            &empty_with_mem_meta,
            OverviewRange::OneHour,
            vec![],
            Some(&hist_pt),
            vec![],
            100_000 + 60_000,
        );
        assert_eq!(fresh_ov.cpu.pct, Some(48.2));
        assert_eq!(fresh_ov.memory.used_gb, Some(16.0));
        assert_eq!(fresh_ov.gpu.pct, Some(14.5));
        assert_eq!(fresh_ov.thermal.max_temp, Some(61.0));
        assert_eq!(fresh_ov.thermal.fan_rpm, Some(1500));

        // Stale (> 2 min old) -> live fields are None!
        let stale_ov = build_local_mac_overview(
            "mac",
            &empty_with_mem_meta,
            OverviewRange::OneHour,
            vec![hist_pt.clone()],
            Some(&hist_pt),
            vec![],
            100_000 + HIST_FALLBACK_MAX_AGE_MS + 1,
        );
        assert_eq!(stale_ov.cpu.pct, None);
        assert_eq!(stale_ov.memory.used_gb, None);
        assert_eq!(stale_ov.gpu.pct, None);
        assert_eq!(stale_ov.thermal.max_temp, None);
        assert_eq!(stale_ov.power.sys_w, None);
        assert_eq!(stale_ov.history.len(), 1);
    }

    #[test]
    fn mac_overview_json_keys_match_contract() {
        let snap = CollectorSnapshot {
            latest: Some(sample_macmon()),
            ..Default::default()
        };
        let ov = build_local_mac_overview(
            "mac-hub",
            &snap,
            OverviewRange::OneHour,
            vec![],
            None,
            vec![],
            1_700_000_000_000,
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
        assert_eq!(
            keys(&v["host"]),
            expected(&["id", "name", "status", "isLocal", "meta", "uptimeSec"])
        );
        assert_eq!(
            keys(&v["cpu"]),
            expected(&[
                "pct",
                "breakdown",
                "loadAvg",
                "pFreqMhz",
                "sFreqMhz",
                "powerW",
                "activeRatioPct",
                "cores",
            ])
        );
        assert_eq!(
            keys(&v["memory"]),
            expected(&[
                "totalGb",
                "usedGb",
                "pct",
                "pressurePct",
                "pressureLevel",
                "swapTotalGb",
                "swapUsedGb",
                "powerW",
                "breakdown",
            ])
        );
        assert!(v["memory"]["breakdown"].is_null());
        assert_eq!(
            keys(&v["gpu"]),
            expected(&[
                "name",
                "pct",
                "freqMhz",
                "memUsedGb",
                "memAllocGb",
                "powerW"
            ])
        );
        assert_eq!(
            keys(&v["power"]),
            expected(&["sysW", "chipW", "dcInW", "cpuW", "gpuW", "aneW", "ramDcsW"])
        );
        assert_eq!(
            keys(&v["thermal"]),
            expected(&[
                "cpuAvg",
                "gpuAvg",
                "maxTemp",
                "fanRpm",
                "fanMaxRpm",
                "sensors",
            ])
        );
        assert_eq!(
            keys(&v["disk"]),
            expected(&["totalGb", "usedGb", "pct", "readMb", "writeMb"])
        );
        assert_eq!(
            keys(&v["network"]),
            expected(&["inMb", "outMb", "interfaces"])
        );
    }
}
