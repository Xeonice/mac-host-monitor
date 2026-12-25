use chrono::Utc;
use serde_json::{json, Value};

use crate::host::overview::HostOverview;
use crate::models::HostSummary;
use crate::util::{rfc3339_from_millis, round_to};

fn avg(vals: &[f64]) -> f64 {
    if vals.is_empty() {
        0.0
    } else {
        vals.iter().sum::<f64>() / vals.len() as f64
    }
}

fn max_val(vals: &[f64]) -> f64 {
    vals.iter().copied().fold(0.0_f64, f64::max)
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
    let cpus: Vec<f64> = ov.history.iter().map(|p| p.cpu).collect();
    let mems: Vec<f64> = ov.history.iter().map(|p| p.mem).collect();
    let gpus: Vec<f64> = ov.history.iter().map(|p| p.gpu).collect();
    let temps: Vec<f64> = ov
        .history
        .iter()
        .map(|p| p.temp)
        .filter(|&t| t > 0.0)
        .collect();
    let powers: Vec<f64> = ov
        .history
        .iter()
        .filter_map(|p| p.sys_power)
        .filter(|&w| w > 0.0)
        .collect();

    let mut trend = json!({
        "range": ov.range.as_str(),
        "samples": ov.history.len(),
        "avgCpuPct": round_to(avg(&cpus), 1),
        "peakCpuPct": round_to(max_val(&cpus), 1),
        "avgMemPct": round_to(avg(&mems), 1),
        "peakMemPct": round_to(max_val(&mems), 1),
        "avgGpuPct": round_to(avg(&gpus), 1),
        "peakTempC": round_to(max_val(&temps), 1),
    });
    if !powers.is_empty() {
        trend["avgSysPowerW"] = json!(round_to(avg(&powers), 1));
        trend["peakSysPowerW"] = json!(round_to(max_val(&powers), 1));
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
                    "cpu": round_to(p.cpu, 1),
                    "mem": round_to(p.mem, 1),
                    "gpu": round_to(p.gpu, 1),
                    "temp": round_to(p.temp, 1),
                })
            })
            .collect();
        trend["series"] = json!(series);
    }

    let now_ms = Utc::now().timestamp_millis();
    let power_val = if ov.power.sys_w > 0.0 || ov.power.chip_w > 0.0 {
        json!({
            "sysW": round_to(ov.power.sys_w, 2),
            "chipW": round_to(ov.power.chip_w, 2),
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

    let load_avg = [
        round_to(ov.cpu.load_avg[0], 2),
        round_to(ov.cpu.load_avg[1], 2),
        round_to(ov.cpu.load_avg[2], 2),
    ];

    json!({
        "ts": ov.ts,
        "availableHosts": host_summary_brief(all_hosts),
        "host": {
            "id": ov.host.id,
            "name": ov.host.name,
            "status": ov.host.status,
            "isLocal": ov.host.is_local,
            "cores": ov.host.meta.core_count,
            "uptimeSec": ov.host.uptime_sec,
        },
        "current": {
            "cpuPct": round_to(ov.cpu.pct, 1),
            "loadAvg": load_avg,
            "memory": {
                "usedGb": round_to(ov.memory.used_gb, 1),
                "totalGb": round_to(ov.memory.total_gb, 1),
                "usedPct": round_to(ov.memory.pct, 1),
                "pressurePct": ov.memory.pressure_pct,
                "swapUsedGb": round_to(ov.memory.swap_used_gb, 2),
                "swapTotalGb": round_to(ov.memory.swap_total_gb, 2),
            },
            "gpu": {
                "pct": round_to(ov.gpu.pct, 1),
                "powerW": round_to(ov.gpu.power_w, 2),
            },
            "power": power_val,
            "thermal": {
                "cpuTempC": if ov.thermal.cpu_avg > 0.0 {
                    json!(round_to(ov.thermal.cpu_avg, 1))
                } else {
                    Value::Null
                },
                "gpuTempC": if ov.thermal.gpu_avg > 0.0 {
                    json!(round_to(ov.thermal.gpu_avg, 1))
                } else {
                    Value::Null
                },
                "maxTempC": round_to(ov.thermal.max_temp, 1),
                "fanRpm": ov.thermal.fan_rpm,
                "hottestSensors": hottest,
            },
            "disk": {
                "usedGb": round_to(ov.disk.used_gb, 1),
                "totalGb": round_to(ov.disk.total_gb, 1),
                "usedPct": round_to(ov.disk.pct, 1),
                "readMBs": round_to(ov.disk.read_mb, 2),
                "writeMBs": round_to(ov.disk.write_mb, 2),
            },
            "network": {
                "inMBs": round_to(ov.network.in_mb, 2),
                "outMBs": round_to(ov.network.out_mb, 2),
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
                uptime_sec: 7200,
            },
            cpu: OverviewCpu {
                pct: 27.4,
                load_avg: [1.5, 1.2, 0.9],
                ..Default::default()
            },
            memory: OverviewMemory {
                total_gb: 32.0,
                used_gb: 16.0,
                pct: 50.0,
                pressure_pct: Some(38),
                swap_total_gb: 4.0,
                swap_used_gb: 0.5,
                ..Default::default()
            },
            gpu: OverviewGpu {
                name: "Apple GPU".into(),
                pct: 12.5,
                power_w: 3.25,
                ..Default::default()
            },
            power: OverviewPower {
                sys_w: 22.5,
                chip_w: 10.1,
                ..Default::default()
            },
            thermal: OverviewThermal {
                cpu_avg: 58.2,
                gpu_avg: 54.0,
                max_temp: 71.0,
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
                total_gb: 500.0,
                used_gb: 250.0,
                pct: 50.0,
                read_mb: 4.2,
                write_mb: 1.8,
                total_read_tb: None,
                total_write_tb: None,
            },
            network: OverviewNetwork {
                in_mb: 3.4,
                out_mb: 1.2,
                interfaces: vec![],
            },
            history: vec![HistoryPoint {
                ts: 1_700_000_000_000,
                cpu: 27.4,
                mem: 50.0,
                mem_pressure: Some(38.0),
                gpu: 12.5,
                temp: 58.2,
                cpu_temp: Some(58.2),
                gpu_temp: Some(54.0),
                sys_power: Some(22.5),
                disk_mb: 6.0,
                disk_read_mb: 4.2,
                disk_write_mb: 1.8,
                net_in_mb: 3.4,
                net_out_mb: 1.2,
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
    fn nas_metrics_emit_null_pressure_and_fan_and_real_sample_age() {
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
                uptime_sec: 12_345,
            },
            memory: OverviewMemory {
                total_gb: 16.0,
                used_gb: 8.0,
                pct: 50.0,
                pressure_pct: None,
                ..Default::default()
            },
            thermal: OverviewThermal {
                cpu_avg: 0.0,
                gpu_avg: 0.0,
                max_temp: 48.0,
                fan_rpm: None,
                fan_max_rpm: None,
                sensors: vec![],
            },
            ..Default::default()
        };

        let m = overview_to_metrics_json(&ov, &[], false);
        assert_eq!(m["host"]["isLocal"], false);
        assert!(m["current"]["memory"]["pressurePct"].is_null());
        assert!(m["current"]["thermal"]["fanRpm"].is_null());
        let age = m["current"]["sampleAgeSec"].as_i64().unwrap();
        assert!((41..=45).contains(&age), "unexpected sampleAgeSec={age}");
    }
}
