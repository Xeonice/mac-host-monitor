use chrono::Utc;
use serde_json::{json, Value};

use crate::host::overview::HostOverview;
use crate::models::HostSummary;
use crate::util::{opt_round, rfc3339_from_millis, round_to};

fn avg_opt(vals: &[f64]) -> Option<f64> {
    if vals.is_empty() {
        None
    } else {
        Some(round_to(vals.iter().sum::<f64>() / vals.len() as f64, 1))
    }
}

fn max_opt(vals: &[f64]) -> Option<f64> {
    opt_round(vals.iter().copied().reduce(f64::max), 1)
}

fn host_summary_brief(hosts: &[HostSummary]) -> Vec<Value> {
    hosts
        .iter()
        .map(|h| {
            json!({
                "name": h.name,
                "status": h.status,
                "isLocal": h.is_local,
                "role": h.role,
                "source": h.source,
                "host": h.host,
            })
        })
        .collect()
}

/// Converts a strongly-typed `HostOverview` into the compact CLI / MCP metrics
/// and trend JSON representation shared across local Mac, paired Mac, and Linux/NAS hosts.
pub fn overview_to_metrics_json(
    ov: &HostOverview,
    all_hosts: &[HostSummary],
    include_series: bool,
) -> Value {
    let cpus: Vec<f64> = ov.history.iter().filter_map(|p| p.cpu).collect();
    let mems: Vec<f64> = ov.history.iter().filter_map(|p| p.mem).collect();
    let gpus: Vec<f64> = ov.history.iter().filter_map(|p| p.gpu).collect();
    let temps: Vec<f64> = ov.history.iter().filter_map(|p| p.temp).collect();
    let powers: Vec<f64> = ov.history.iter().filter_map(|p| p.sys_power).collect();

    let mut trend = json!({
        "range": ov.range.as_str(),
        "samples": ov.history.len(),
        "avgCpuPct": avg_opt(&cpus),
        "peakCpuPct": max_opt(&cpus),
        "avgMemPct": avg_opt(&mems),
        "peakMemPct": max_opt(&mems),
        "avgGpuPct": avg_opt(&gpus),
        "peakTempC": max_opt(&temps),
    });
    if !powers.is_empty() {
        trend["avgSysPowerW"] = json!(avg_opt(&powers));
        trend["peakSysPowerW"] = json!(max_opt(&powers));
    }
    if include_series && !ov.history.is_empty() {
        let step = ov.history.len().div_ceil(24).max(1);
        let series: Vec<Value> = ov
            .history
            .iter()
            .enumerate()
            .filter(|(i, _)| i % step == 0 || *i == ov.history.len() - 1)
            .map(|(_, p)| {
                let ts_iso = rfc3339_from_millis(p.ts).unwrap_or_default();
                json!({
                    "ts": ts_iso,
                    "cpu": opt_round(p.cpu, 1),
                    "mem": opt_round(p.mem, 1),
                    "gpu": opt_round(p.gpu, 1),
                    "temp": opt_round(p.temp, 1),
                })
            })
            .collect();
        trend["series"] = json!(series);
    }

    let now_ms = Utc::now().timestamp_millis();
    let power_val = if ov.power.sys_w.is_some() || ov.power.chip_w.is_some() {
        json!({
            "sysW": opt_round(ov.power.sys_w, 2),
            "chipW": opt_round(ov.power.chip_w, 2),
        })
    } else {
        Value::Null
    };

    let mut sorted_sensors = ov.thermal.sensors.clone();
    sorted_sensors.sort_by(|a, b| {
        b.temp
            .partial_cmp(&a.temp)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.cmp(&b.name))
    });
    let hottest: Vec<Value> = sorted_sensors
        .into_iter()
        .take(5)
        .map(|s| {
            json!({
                "name": s.name,
                "rawName": s.raw_name,
                "temp": round_to(s.temp, 1),
            })
        })
        .collect();

    let load_avg = ov
        .cpu
        .load_avg
        .map(|[a, b, c]| [round_to(a, 2), round_to(b, 2), round_to(c, 2)]);

    json!({
        "ts": ov.ts,
        "availableHosts": host_summary_brief(all_hosts),
        "host": {
            "id": ov.host.id,
            "name": ov.host.name,
            "status": ov.host.status,
            "isLocal": ov.host.is_local,
            "cores": (ov.host.meta.core_count > 0).then_some(ov.host.meta.core_count),
            "uptimeSec": ov.host.uptime_sec,
        },
        "current": {
            "cpuPct": opt_round(ov.cpu.pct, 1),
            "loadAvg": load_avg,
            "memory": {
                "usedGb": opt_round(ov.memory.used_gb, 1),
                "totalGb": opt_round(ov.memory.total_gb, 1),
                "usedPct": opt_round(ov.memory.pct, 1),
                "pressurePct": ov.memory.pressure_pct,
                "swapUsedGb": opt_round(ov.memory.swap_used_gb, 2),
                "swapTotalGb": opt_round(ov.memory.swap_total_gb, 2),
            },
            "gpu": {
                "pct": opt_round(ov.gpu.pct, 1),
                "powerW": opt_round(ov.gpu.power_w, 2),
            },
            "power": power_val,
            "thermal": {
                "cpuTempC": opt_round(ov.thermal.cpu_avg, 1),
                "gpuTempC": opt_round(ov.thermal.gpu_avg, 1),
                "maxTempC": opt_round(ov.thermal.max_temp, 1),
                "fanRpm": ov.thermal.fan_rpm,
                "hottestSensors": hottest,
            },
            "disk": {
                "usedGb": opt_round(ov.disk.used_gb, 1),
                "totalGb": opt_round(ov.disk.total_gb, 1),
                "usedPct": opt_round(ov.disk.pct, 1),
                "readMBs": opt_round(ov.disk.read_mb, 2),
                "writeMBs": opt_round(ov.disk.write_mb, 2),
            },
            "network": {
                "inMBs": opt_round(ov.network.in_mb, 2),
                "outMBs": opt_round(ov.network.out_mb, 2),
            },
            "sampleAgeSec": ((now_ms - ov.ts).max(0)) / 1000,
        },
        "trend": trend,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::overview::{
        HistoryPoint, OverviewCpu, OverviewDisk, OverviewGpu, OverviewHost, OverviewHostMeta,
        OverviewMemory, OverviewNetwork, OverviewPower, OverviewRange, OverviewThermal,
        SensorReading,
    };

    #[test]
    fn metrics_match_overview_values_and_sort_hottest_sensors() {
        let ov = HostOverview {
            ts: Utc::now().timestamp_millis() - 5_000,
            range: OverviewRange::TwentyFourHours,
            host: OverviewHost {
                id: "local".into(),
                name: "my-mac".into(),
                status: "up".into(),
                is_local: true,
                meta: OverviewHostMeta {
                    core_count: 12,
                    ..Default::default()
                },
                uptime_sec: Some(7200),
            },
            cpu: OverviewCpu {
                pct: Some(27.4),
                load_avg: Some([1.5, 1.2, 0.9]),
                ..Default::default()
            },
            memory: OverviewMemory {
                total_gb: Some(32.0),
                used_gb: Some(16.0),
                pct: Some(50.0),
                pressure_pct: Some(38),
                swap_total_gb: Some(4.0),
                swap_used_gb: Some(0.5),
                ..Default::default()
            },
            gpu: OverviewGpu {
                name: "Apple GPU".into(),
                pct: Some(12.5),
                power_w: Some(3.25),
                ..Default::default()
            },
            power: OverviewPower {
                sys_w: Some(22.5),
                chip_w: Some(10.1),
                ..Default::default()
            },
            thermal: OverviewThermal {
                cpu_avg: Some(58.2),
                gpu_avg: Some(54.0),
                max_temp: Some(71.0),
                fan_rpm: Some(1400),
                fan_max_rpm: Some(4900),
                sensors: vec![
                    SensorReading {
                        name: "S1".into(),
                        raw_name: "Raw S1".into(),
                        temp: 40.0,
                    },
                    SensorReading {
                        name: "S2".into(),
                        raw_name: "Raw S2".into(),
                        temp: 71.0,
                    },
                    SensorReading {
                        name: "S3".into(),
                        raw_name: "Raw S3".into(),
                        temp: 55.0,
                    },
                    SensorReading {
                        name: "S4".into(),
                        raw_name: "Raw S4".into(),
                        temp: 68.5,
                    },
                    SensorReading {
                        name: "S5".into(),
                        raw_name: "Raw S5".into(),
                        temp: 60.0,
                    },
                    SensorReading {
                        name: "S6".into(),
                        raw_name: "Raw S6".into(),
                        temp: 45.0,
                    },
                ],
            },
            disk: OverviewDisk {
                total_gb: Some(500.0),
                used_gb: Some(250.0),
                pct: Some(50.0),
                read_mb: Some(4.2),
                write_mb: Some(1.8),
                total_read_tb: None,
                total_write_tb: None,
            },
            network: OverviewNetwork {
                in_mb: Some(3.4),
                out_mb: Some(1.2),
                interfaces: vec![],
            },
            history: vec![HistoryPoint {
                ts: 1_700_000_000_000,
                cpu: Some(27.4),
                mem: Some(50.0),
                mem_pressure: Some(38.0),
                gpu: Some(12.5),
                temp: Some(58.2),
                cpu_temp: Some(58.2),
                gpu_temp: Some(54.0),
                sys_power: Some(22.5),
                disk_mb: Some(6.0),
                disk_read_mb: Some(4.2),
                disk_write_mb: Some(1.8),
                net_in_mb: Some(3.4),
                net_out_mb: Some(1.2),
            }],
            services: vec![],
        };

        let m = overview_to_metrics_json(&ov, &[], true);
        assert_eq!(m["host"]["id"], "local");
        assert_eq!(m["host"]["name"], "my-mac");
        assert_eq!(m["host"]["isLocal"], true);
        assert_eq!(m["current"]["cpuPct"], 27.4);
        assert_eq!(m["current"]["memory"]["usedPct"], 50.0);
        assert_eq!(m["current"]["memory"]["pressurePct"], 38);
        assert_eq!(m["current"]["gpu"]["pct"], 12.5);
        assert_eq!(m["current"]["power"]["sysW"], 22.5);
        assert_eq!(m["current"]["thermal"]["maxTempC"], 71.0);
        assert_eq!(m["current"]["disk"]["readMBs"], 4.2);
        assert_eq!(m["current"]["network"]["inMBs"], 3.4);
        assert_eq!(m["trend"]["range"], "24h");
        assert_eq!(m["trend"]["samples"], 1);
        assert_eq!(m["trend"]["series"].as_array().unwrap().len(), 1);

        let hottest = m["current"]["thermal"]["hottestSensors"]
            .as_array()
            .unwrap();
        assert_eq!(hottest.len(), 5);
        assert_eq!(hottest[0]["name"], "S2");
        assert_eq!(hottest[0]["rawName"], "Raw S2");
        assert_eq!(hottest[0]["temp"], 71.0);
        assert_eq!(hottest[1]["name"], "S4");
        assert_eq!(hottest[4]["name"], "S6");
    }

    #[test]
    fn nas_metrics_emit_null_unknowns_and_real_sample_age() {
        let sampled_ts = Utc::now().timestamp_millis() - 42_000;
        let ov = HostOverview {
            ts: sampled_ts,
            range: OverviewRange::OneHour,
            host: OverviewHost {
                id: "bz-nas".into(),
                name: "nas-linux".into(),
                status: "up".into(),
                is_local: false,
                meta: OverviewHostMeta {
                    core_count: 4,
                    ..Default::default()
                },
                uptime_sec: Some(12_345),
            },
            memory: OverviewMemory {
                total_gb: Some(16.0),
                used_gb: Some(8.0),
                pct: Some(50.0),
                pressure_pct: None,
                ..Default::default()
            },
            thermal: OverviewThermal {
                cpu_avg: None,
                gpu_avg: None,
                max_temp: Some(48.0),
                fan_rpm: None,
                fan_max_rpm: None,
                sensors: vec![],
            },
            ..Default::default()
        };

        let m = overview_to_metrics_json(&ov, &[], false);
        assert_eq!(m["host"]["isLocal"], false);
        assert!(m["current"]["cpuPct"].is_null());
        assert!(m["current"]["loadAvg"].is_null());
        assert!(m["current"]["memory"]["pressurePct"].is_null());
        assert!(m["current"]["thermal"]["fanRpm"].is_null());
        assert!(m["current"]["power"].is_null());
        assert!(m["trend"]["avgCpuPct"].is_null());
        assert!(m["trend"]["peakTempC"].is_null());
        let age = m["current"]["sampleAgeSec"].as_i64().unwrap();
        assert!((41..=45).contains(&age), "unexpected sampleAgeSec={age}");

        // core_count == 0 emits JSON null instead of 0
        let mut unknown_cores_ov = ov;
        unknown_cores_ov.host.meta.core_count = 0;
        let m2 = overview_to_metrics_json(&unknown_cores_ov, &[], false);
        assert!(m2["host"]["cores"].is_null());
    }
}
