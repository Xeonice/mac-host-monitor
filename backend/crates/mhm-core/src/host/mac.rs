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
    CpuBreakdownFallback, MemoryBreakdown, NativeDiskStats, NativeNetInterface,
};
use crate::models::{MachineMeta, MacmonSampleRecord, ServiceStatusSnapshot};
use crate::store::MonitorStore;
use crate::util::{round_to, GIB, MIB};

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
pub fn build_mac_host_info(meta: &MachineMeta, uptime_sec: f64) -> Value {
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

#[derive(Debug, Clone, Default)]
pub struct MacSource<'a> {
    pub macmon: Option<&'a MacmonSample>,
    pub cpu_fallback: Option<&'a CpuBreakdownFallback>,
    pub mem_breakdown: Option<&'a MemoryBreakdown>,
    pub disk: Option<&'a NativeDiskStats>,
    pub net_interfaces: &'a [NativeNetInterface],
    pub load_avg: [f64; 3],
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
    pub cpu_pct: f64,
    pub mem_total_gb: f64,
    pub mem_used_gb: f64,
    pub mem_pct: f64,
    pub mem_pressure_pct: f64,
    pub mem_pressure_level: i64,
    pub swap_total_gb: f64,
    pub swap_used_gb: f64,
    pub gpu_pct: f64,
    pub cpu_temp: f64,
    pub gpu_temp: f64,
    pub fan_rpm: Option<i64>,
    pub fan_max_rpm: Option<i64>,
    pub sys_power: f64,
    pub chip_power: f64,
    pub dc_in_power: f64,
    pub cpu_power: f64,
    pub gpu_power: f64,
    pub ane_power: f64,
    pub ram_power: f64,
    pub ram_dcs_power: f64,
    pub disk_read_mb: f64,
    pub disk_write_mb: f64,
    pub net_in_mb: f64,
    pub net_out_mb: f64,
    pub uptime_sec: u64,
}

/// Derives unified hardware readings from a Mac telemetry source, following
/// the strict priority: macmon -> system command fallback -> latest history -> 0.
pub fn derive_mac_readings(
    src: &MacSource<'_>,
    latest_hist: Option<&MacmonSampleRecord>,
) -> MacReadings {
    let mac = src.macmon;

    let cpu_pct = compute_mac_cpu_pct(mac, src.cpu_fallback)
        .or_else(|| latest_hist.map(|h| h.cpu_pct))
        .unwrap_or(0.0);

    let mem_total_gb = mac
        .map(|m| m.memory.ram_total / GIB)
        .filter(|&v| v > 0.0)
        .unwrap_or(src.memory_total_gb);

    let mem_used_gb = mac
        .map(|m| m.memory.ram_usage / GIB)
        .filter(|&v| v > 0.0)
        .or_else(|| {
            src.mem_breakdown
                .map(|b| b.app_gb + b.wired_gb + b.compressed_gb)
                .filter(|&v| v > 0.0)
        })
        .or_else(|| {
            latest_hist
                .filter(|_| mem_total_gb > 0.0)
                .map(|h| (mem_total_gb * h.mem_pct) / 100.0)
        })
        .unwrap_or(0.0);

    let mem_pct = if mem_total_gb > 0.0 && (mac.is_some() || src.mem_breakdown.is_some()) {
        ((mem_used_gb / mem_total_gb) * 100.0).min(100.0)
    } else if let Some(h) = latest_hist {
        h.mem_pct
    } else if mem_total_gb > 0.0 {
        ((mem_used_gb / mem_total_gb) * 100.0).min(100.0)
    } else {
        0.0
    };

    let mem_pressure_pct = mac
        .map(|m| m.memory.pressure_percent)
        .or_else(|| {
            src.mem_breakdown
                .map(|_| (mem_pct * 0.55).round())
                .or_else(|| latest_hist.map(|h| h.mem_pressure))
        })
        .unwrap_or_else(|| (mem_pct * 0.55).round());

    let mem_pressure_level = mac.map(|m| m.memory.pressure_level).unwrap_or(0);
    let swap_total_gb = mac.map(|m| m.memory.swap_total / GIB).unwrap_or(0.0);
    let swap_used_gb = mac.map(|m| m.memory.swap_usage / GIB).unwrap_or(0.0);

    let gpu_pct = mac
        .map(|m| m.gpu_scaled_ratio * 100.0)
        .or_else(|| latest_hist.map(|h| h.gpu_pct))
        .unwrap_or(0.0);

    let cpu_temp = mac
        .map(|m| m.temp.cpu_temp_avg)
        .or_else(|| latest_hist.map(|h| h.cpu_temp))
        .unwrap_or(0.0);
    let gpu_temp = mac
        .map(|m| m.temp.gpu_temp_avg)
        .or_else(|| latest_hist.map(|h| h.gpu_temp))
        .unwrap_or(0.0);

    let (fan_rpm, fan_max_rpm) = if let Some(m) = mac {
        match m.fans.first() {
            Some(f) => (
                Some(f.rpm.round() as i64),
                (f.max_rpm > 0.0).then(|| f.max_rpm.round() as i64),
            ),
            None => (None, None),
        }
    } else {
        let hist_rpm = latest_hist.map(|h| h.fan_rpm).filter(|&rpm| rpm > 0);
        (hist_rpm, None)
    };

    let sys_power = mac
        .map(|m| m.sys_power)
        .or_else(|| latest_hist.map(|h| h.sys_power))
        .unwrap_or(0.0);
    let chip_power = mac
        .map(|m| m.chip_power)
        .or_else(|| latest_hist.map(|h| h.chip_power))
        .unwrap_or(0.0);
    let dc_in_power = mac.map(|m| m.dc_in_power).unwrap_or(0.0);
    let cpu_power = mac.map(|m| m.cpu_power).unwrap_or(0.0);
    let gpu_power = mac.map(|m| m.gpu_power).unwrap_or(0.0);
    let ane_power = mac.map(|m| m.ane_power).unwrap_or(0.0);
    let ram_power = mac.map(|m| m.ram_power).unwrap_or(0.0);
    let ram_dcs_power = mac.map(|m| m.ram_power + m.dcs_power).unwrap_or(0.0);

    let disk_read_mb = mac
        .map(|m| m.disk_read / MIB)
        .or_else(|| latest_hist.map(|h| h.disk_read_mb))
        .unwrap_or(0.0);
    let disk_write_mb = mac
        .map(|m| m.disk_write / MIB)
        .or_else(|| latest_hist.map(|h| h.disk_write_mb))
        .unwrap_or(0.0);

    let net_in_mb = mac
        .map(|m| m.net_in / MIB)
        .or_else(|| {
            (!src.net_interfaces.is_empty())
                .then(|| src.net_interfaces.iter().map(|i| i.rx_rate_mb).sum())
        })
        .or_else(|| latest_hist.map(|h| h.net_in_mb))
        .unwrap_or(0.0);
    let net_out_mb = mac
        .map(|m| m.net_out / MIB)
        .or_else(|| {
            (!src.net_interfaces.is_empty())
                .then(|| src.net_interfaces.iter().map(|i| i.tx_rate_mb).sum())
        })
        .or_else(|| latest_hist.map(|h| h.net_out_mb))
        .unwrap_or(0.0);

    let uptime_sec = src
        .uptime_sec
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v.round() as u64)
        .unwrap_or(0);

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

/// Builds a database sample row from `MacSource`. Returns `None` when no live
/// telemetry data is available (no macmon, no CPU fallback, no memory breakdown)
/// so empty all-zero rows are never persisted.
pub fn build_mac_sample_input(
    src: &MacSource<'_>,
    host_id: String,
    ts: i64,
) -> Option<MacmonSampleRecord> {
    if src.macmon.is_none() && src.cpu_fallback.is_none() && src.mem_breakdown.is_none() {
        return None;
    }
    let r = derive_mac_readings(src, None);
    Some(MacmonSampleRecord {
        ts,
        host_id,
        cpu_pct: r.cpu_pct,
        mem_pct: r.mem_pct,
        mem_pressure: r.mem_pressure_pct,
        gpu_pct: r.gpu_pct,
        cpu_temp: r.cpu_temp,
        gpu_temp: r.gpu_temp,
        fan_rpm: r.fan_rpm.unwrap_or(0),
        sys_power: r.sys_power,
        chip_power: r.chip_power,
        disk_read_mb: r.disk_read_mb,
        disk_write_mb: r.disk_write_mb,
        net_in_mb: r.net_in_mb,
        net_out_mb: r.net_out_mb,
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

pub(crate) fn build_mac_overview(
    host: OverviewHost,
    src: &MacSource<'_>,
    range: OverviewRange,
    hist_rows: Vec<MacmonSampleRecord>,
    latest_hist_override: Option<&MacmonSampleRecord>,
    services: Vec<ServiceStatusSnapshot>,
    ts: i64,
) -> HostOverview {
    let fallback_hist = latest_hist_override.or_else(|| hist_rows.last());
    let r = derive_mac_readings(src, fallback_hist);
    let mac = src.macmon;

    let cpu_pct = round_to(r.cpu_pct, 1);
    let cpu_breakdown = if let Some(fb) = src.cpu_fallback {
        CpuBreakdown {
            user: round_to(fb.user, 1),
            system: round_to(fb.system, 1),
            idle: round_to(fb.idle, 1),
        }
    } else {
        CpuBreakdown {
            user: round_to(cpu_pct * 0.72, 1),
            system: round_to(cpu_pct * 0.28, 1),
            idle: round_to((100.0 - cpu_pct).max(0.0), 1),
        }
    };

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

    let cpu_temp = round_to(r.cpu_temp, 1);
    let gpu_temp = round_to(r.gpu_temp, 1);
    let max_temp = round_to(cpu_temp.max(gpu_temp), 1);
    let mut sensors = Vec::new();
    if cpu_temp > 0.0 {
        sensors.push(SensorReading {
            name: "CPU".to_string(),
            raw_name: "CPU Avg".to_string(),
            temp: cpu_temp,
        });
    }
    if gpu_temp > 0.0 {
        sensors.push(SensorReading {
            name: "GPU".to_string(),
            raw_name: "GPU Avg".to_string(),
            temp: gpu_temp,
        });
    }

    let disk_stats = src.disk.cloned().unwrap_or_default();
    let history: Vec<HistoryPoint> = hist_rows
        .into_iter()
        .map(|pt| HistoryPoint {
            ts: pt.ts,
            cpu: pt.cpu_pct,
            mem: pt.mem_pct,
            mem_pressure: Some(pt.mem_pressure),
            gpu: pt.gpu_pct,
            temp: pt.cpu_temp.max(pt.gpu_temp),
            cpu_temp: Some(pt.cpu_temp),
            gpu_temp: Some(pt.gpu_temp),
            sys_power: Some(pt.sys_power),
            disk_mb: round_to(pt.disk_read_mb + pt.disk_write_mb, 2),
            disk_read_mb: round_to(pt.disk_read_mb, 2),
            disk_write_mb: round_to(pt.disk_write_mb, 2),
            net_in_mb: pt.net_in_mb,
            net_out_mb: pt.net_out_mb,
        })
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
            load_avg: [
                round_to(src.load_avg[0], 2),
                round_to(src.load_avg[1], 2),
                round_to(src.load_avg[2], 2),
            ],
            p_freq_mhz: mac.map(|m| m.ecpu_freq_mhz.round() as i64).unwrap_or(0),
            s_freq_mhz: mac.map(|m| m.pcpu_freq_mhz.round() as i64).unwrap_or(0),
            power_w: round_to(r.cpu_power, 2),
            active_ratio_pct: round_to(
                mac.and_then(|m| m.cpu_active_ratio).unwrap_or(0.0) * 100.0,
                1,
            ),
            cores,
        },
        memory: OverviewMemory {
            total_gb: round_to(r.mem_total_gb, 1),
            used_gb: round_to(r.mem_used_gb, 1),
            pct: round_to(r.mem_pct, 1),
            pressure_pct: Some(r.mem_pressure_pct.round() as i64),
            pressure_level: r.mem_pressure_level,
            swap_total_gb: round_to(r.swap_total_gb, 2),
            swap_used_gb: round_to(r.swap_used_gb, 2),
            power_w: round_to(r.ram_power, 2),
            breakdown: src.mem_breakdown.cloned(),
        },
        gpu: OverviewGpu {
            name: "Apple GPU".to_string(),
            pct: round_to(r.gpu_pct, 1),
            freq_mhz: mac.map(|m| m.gpu_freq_mhz.round() as i64).unwrap_or(0),
            mem_used_gb: round_to(mac.map(|m| m.gpu_mem_in_use / GIB).unwrap_or(0.0), 2),
            mem_alloc_gb: round_to(mac.map(|m| m.gpu_mem_alloc / GIB).unwrap_or(0.0), 2),
            power_w: round_to(r.gpu_power, 2),
        },
        power: OverviewPower {
            sys_w: round_to(r.sys_power, 2),
            chip_w: round_to(r.chip_power, 2),
            dc_in_w: round_to(r.dc_in_power, 2),
            cpu_w: round_to(r.cpu_power, 2),
            gpu_w: round_to(r.gpu_power, 2),
            ane_w: round_to(r.ane_power, 2),
            ram_dcs_w: round_to(r.ram_dcs_power, 2),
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
            total_gb: round_to(disk_stats.total_gb, 1),
            used_gb: round_to(disk_stats.used_gb, 1),
            pct: round_to(disk_stats.pct, 1),
            read_mb: round_to(r.disk_read_mb, 2),
            write_mb: round_to(r.disk_write_mb, 2),
            total_read_tb: None,
            total_write_tb: None,
        },
        network: OverviewNetwork {
            in_mb: round_to(r.net_in_mb, 2),
            out_mb: round_to(r.net_out_mb, 2),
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
    let host = OverviewHost {
        id: "local".to_string(),
        name: local_name.to_string(),
        status: "up".to_string(),
        is_local: true,
        meta: OverviewHostMeta::from(&snap.meta),
        uptime_sec: 0,
    };
    build_mac_overview(
        host,
        &src,
        range,
        hist_rows,
        latest_hist_override,
        services,
        ts,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::macmon::sample_macmon;
    use std::collections::BTreeSet;

    #[test]
    fn fallback_priority_intel_history_and_empty_no_persist() {
        // 1. Empty source must NOT produce a persistable sample
        let empty = CollectorSnapshot::default();
        let empty_src = MacSource::from_collector_snapshot(&empty);
        assert!(build_mac_sample_input(&empty_src, "mac".into(), 1000).is_none());

        // 2. No macmon (Intel Mac): falls back to system commands
        let intel_snap = CollectorSnapshot {
            cpu_breakdown_fallback: Some(CpuBreakdownFallback {
                pct: 36.4,
                user: 24.1,
                system: 12.3,
                idle: 63.6,
            }),
            mem_breakdown: MemoryBreakdown {
                app_gb: 8.0,
                wired_gb: 3.0,
                compressed_gb: 1.0,
                cached_gb: 2.0,
                free_gb: 2.0,
            },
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
        assert_eq!(sample.mem_pressure, 41.0); // round(75.0 * 0.55)

        let intel_ov = build_local_mac_overview(
            "intel-mac",
            &intel_snap,
            OverviewRange::OneHour,
            vec![],
            None,
            vec![],
            2000,
        );
        assert_eq!(intel_ov.cpu.pct, 36.4);
        assert_eq!(intel_ov.cpu.breakdown.user, 24.1);
        assert_eq!(intel_ov.cpu.breakdown.system, 12.3);
        assert_eq!(intel_ov.cpu.breakdown.idle, 63.6);
        assert_eq!(intel_ov.memory.used_gb, 12.0);
        assert_eq!(intel_ov.memory.pct, 75.0);
        assert_eq!(intel_ov.memory.pressure_pct, Some(41));
        assert_eq!(intel_ov.thermal.fan_rpm, None);
        assert_eq!(intel_ov.thermal.fan_max_rpm, None);

        // 3. No live data at all: falls back to latest history sample
        let hist_pt = MacmonSampleRecord {
            ts: 1500,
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
        let hist_ov = build_local_mac_overview(
            "mac",
            &empty_with_mem_meta,
            OverviewRange::OneHour,
            vec![],
            Some(&hist_pt),
            vec![],
            1500,
        );
        assert_eq!(hist_ov.cpu.pct, 48.2);
        assert_eq!(hist_ov.memory.pct, 50.0);
        assert_eq!(hist_ov.memory.used_gb, 16.0);
        assert_eq!(hist_ov.gpu.pct, 14.5);
        assert_eq!(hist_ov.thermal.cpu_avg, 61.0);
        assert_eq!(hist_ov.thermal.gpu_avg, 59.0);
        assert_eq!(hist_ov.thermal.max_temp, 61.0);
        assert_eq!(hist_ov.thermal.fan_rpm, Some(1500));
        assert_eq!(hist_ov.thermal.fan_max_rpm, None);
        assert_eq!(hist_ov.power.sys_w, 19.5);
        assert_eq!(hist_ov.disk.read_mb, 1.2);
        assert_eq!(hist_ov.network.in_mb, 3.1);

        // 4. Fanless Mac (macmon with empty fans) outputs null fan fields
        let mut fanless_mac = sample_macmon();
        fanless_mac.fans.clear();
        let fanless_snap = CollectorSnapshot {
            latest: Some(fanless_mac),
            ..Default::default()
        };
        let fanless_ov = build_local_mac_overview(
            "macbook-air",
            &fanless_snap,
            OverviewRange::OneHour,
            vec![],
            None,
            vec![],
            3000,
        );
        assert_eq!(fanless_ov.thermal.fan_rpm, None);
        assert_eq!(fanless_ov.thermal.fan_max_rpm, None);
        assert!(fanless_ov.memory.pressure_pct.is_some());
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
        // Mac disk must NOT have nandTemp, totalReadTb, or totalWriteTb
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
