pub mod auth;

use anyhow::Result;
use axum::{
    body::Body,
    extract::{Path as AxumPath, Query, Request, State},
    http::{header, HeaderValue, Method, StatusCode, Uri},
    middleware,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Redirect, Response,
    },
    routing::{any, delete, get, patch, post},
    Json, Router,
};
use chrono::Utc;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tower_http::{
    cors::{AllowOrigin, Any, CorsLayer},
    services::ServeDir,
};

use mhm_core::alerts::{
    dispatch_notification, get_alert_channels_status, AlertEngine, DispatchNotificationOpts,
    HardwareAlertMetrics,
};
use mhm_core::beszel::{
    get_beszel_containers, get_beszel_history, get_beszel_latest_stats, get_local_host_name,
    list_beszel_hosts,
};
use mhm_core::config::AppConfig;
use mhm_core::discovery::{discover_local_services, get_node_onboarding_info};
use mhm_core::logs::{
    get_victoria_logs_tail_url, list_log_hosts, list_log_services, normalize_level,
    normalize_log_host, query_logs, LogQueryParams,
};
use mhm_core::models::{AlertRulePatch, HealthPayload, HostSummary, LogEntry, VersionPayload};
use mhm_core::probes::{
    delete_dropin_service, normalize_service_range, save_dropin_service, test_service_definition,
    ProbeScheduler, ServiceDef,
};
use mhm_core::store::MonitorStore;
use mhm_core::telemetry::{CollectorSnapshot, LocalCollector};
use mhm_core::version::{get_build_meta, BuildMeta, RELEASES_PAGE_URL, REPO_SLUG};

use crate::auth::{cf_access_middleware, AuthState};

#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub host: String,
    pub port: u16,
    pub gateway_host: String,
    pub gateway_port: u16,
    pub web_dir: PathBuf,
    pub cors_origins: Vec<String>,
}

#[derive(Clone)]
pub struct AppState {
    pub config: AppConfig,
    pub store: MonitorStore,
    pub collector: Arc<LocalCollector>,
    pub probes: Arc<ProbeScheduler>,
    pub alerts: Arc<AlertEngine>,
    pub http: reqwest::Client,
    pub auth: AuthState,
    pub boot_meta: BuildMeta,
    pub started_at: Instant,
    pub web_dir: PathBuf,
}

fn round_to(val: f64, places: i32) -> f64 {
    let factor = 10_f64.powi(places);
    (val * factor).round() / factor
}

fn normalize_host_status(raw: &str) -> String {
    match raw.trim().to_lowercase().as_str() {
        "up" | "online" => "up".to_string(),
        _ => "off".to_string(),
    }
}

fn clean_sensor_name(raw: &str) -> String {
    let s = raw
        .strip_prefix("PMU ")
        .or_else(|| raw.strip_prefix("Apple "))
        .unwrap_or(raw);
    let lower = s.to_lowercase();
    if lower.starts_with("nand ch") && lower.ends_with(" temp") {
        return "NAND".to_string();
    }
    s.strip_suffix(" temp").unwrap_or(s).to_string()
}

fn compute_cpu_pct(snap: &CollectorSnapshot, beszel_latest: Option<&Value>, is_local: bool) -> f64 {
    if let Some(b_cpu) = beszel_latest
        .and_then(|v| v.get("cpu"))
        .and_then(|v| v.as_f64())
    {
        return round_to(b_cpu, 1);
    }
    if is_local {
        if let Some(mm) = &snap.latest {
            let ratio = mm.cpu_active_ratio.unwrap_or(mm.cpu_usage_pct);
            return round_to(ratio * 100.0, 1);
        }
        if let Some(fb) = &snap.cpu_breakdown_fallback {
            return round_to(fb.pct, 1);
        }
    }
    0.0
}

impl AppState {
    pub async fn list_managed_hosts(&self) -> Vec<HostSummary> {
        let local_name = get_local_host_name(&self.config);
        let snap = self.collector.snapshot().await;
        let beszel_hosts = list_beszel_hosts(&self.config);
        let local_beszel = beszel_hosts.iter().find(|b| b.is_local);
        let local_beszel_stats =
            local_beszel.and_then(|b| get_beszel_latest_stats(&self.config, &b.id));
        let local_cpu = compute_cpu_pct(&snap, local_beszel_stats.as_ref(), true);

        let mut hosts = vec![HostSummary {
            id: local_beszel
                .map(|b| b.id.clone())
                .unwrap_or_else(|| "local".to_string()),
            name: local_name.clone(),
            host: if !snap.meta.tailscale_ip.is_empty() {
                snap.meta.tailscale_ip.clone()
            } else {
                snap.meta.lan_ip.clone()
            },
            port: "8095".to_string(),
            status: "up".to_string(),
            is_local: true,
            info: local_beszel
                .map(|b| b.info.clone())
                .unwrap_or_else(|| json!({})),
            role: Some("hub".to_string()),
            source: Some("local".to_string()),
            chip: Some(snap.meta.chip.clone()),
            memory_gb: if snap.meta.memory_gb > 0.0 {
                Some(snap.meta.memory_gb)
            } else {
                None
            },
            os_version: Some(snap.meta.os_version.clone()),
            arch: Some(snap.meta.arch.clone()),
            core_count: Some(snap.meta.core_count),
            lan_ip: Some(snap.meta.lan_ip.clone()),
            tailscale_ip: if snap.meta.tailscale_ip.is_empty() {
                None
            } else {
                Some(snap.meta.tailscale_ip.clone())
            },
            agent_version: Some(self.boot_meta.tag.clone()),
            last_seen_at: Some(Utc::now().timestamp_millis()),
            rpc_connected: Some(true),
            cpu_pct: Some(local_cpu),
        }];

        if let Ok(paired) = self.store.list_paired_nodes() {
            for n in paired {
                let ip = if !n.tailscale_ip.is_empty() {
                    n.tailscale_ip.clone()
                } else if !n.lan_ip.is_empty() {
                    n.lan_ip.clone()
                } else {
                    "node".to_string()
                };
                hosts.push(HostSummary {
                    id: n.id,
                    name: n.name,
                    host: ip,
                    port: "node".to_string(),
                    status: normalize_host_status(&n.status),
                    is_local: false,
                    info: serde_json::from_str(&n.meta_json).unwrap_or_else(|_| json!({})),
                    role: Some("node".to_string()),
                    source: Some("paired".to_string()),
                    chip: if n.chip.is_empty() {
                        None
                    } else {
                        Some(n.chip)
                    },
                    memory_gb: if n.memory_gb > 0.0 {
                        Some(n.memory_gb)
                    } else {
                        None
                    },
                    os_version: if n.os_version.is_empty() {
                        None
                    } else {
                        Some(n.os_version)
                    },
                    arch: if n.arch.is_empty() {
                        None
                    } else {
                        Some(n.arch)
                    },
                    core_count: if n.core_count > 0 {
                        Some(n.core_count)
                    } else {
                        None
                    },
                    lan_ip: if n.lan_ip.is_empty() {
                        None
                    } else {
                        Some(n.lan_ip)
                    },
                    tailscale_ip: if n.tailscale_ip.is_empty() {
                        None
                    } else {
                        Some(n.tailscale_ip)
                    },
                    agent_version: if n.agent_version.is_empty() {
                        None
                    } else {
                        Some(n.agent_version)
                    },
                    last_seen_at: if n.last_seen_at > 0 {
                        Some(n.last_seen_at)
                    } else {
                        None
                    },
                    rpc_connected: None,
                    cpu_pct: None,
                });
            }
        }

        for b in beszel_hosts {
            if b.is_local || b.name.eq_ignore_ascii_case(&local_name) {
                continue;
            }
            if hosts.iter().any(|h| h.name.eq_ignore_ascii_case(&b.name)) {
                continue;
            }
            hosts.push(HostSummary {
                id: b.id,
                name: b.name,
                host: b.host,
                port: b.port,
                status: normalize_host_status(&b.status),
                is_local: false,
                info: b.info,
                role: Some("beszel".to_string()),
                source: Some("beszel".to_string()),
                chip: None,
                memory_gb: None,
                os_version: None,
                arch: None,
                core_count: None,
                lan_ip: None,
                tailscale_ip: None,
                agent_version: None,
                last_seen_at: None,
                rpc_connected: None,
                cpu_pct: None,
            });
        }

        hosts
    }

    pub async fn build_overview(
        &self,
        host_param: Option<&str>,
        range_param: Option<&str>,
    ) -> Value {
        let range = match range_param {
            Some("24h") => "24h",
            Some("7d") => "7d",
            Some("30d") => "30d",
            _ => "1h",
        };
        let snap = self.collector.snapshot().await;
        let beszel_hosts = list_beszel_hosts(&self.config);
        let fallback_local_name = get_local_host_name(&self.config);

        // Paired node overview fallback until Phase 4 wires live paired-node telemetry registry.
        if let Some(hp) = host_param.map(str::trim).filter(|s| !s.is_empty()) {
            if let Ok(paired) = self.store.list_paired_nodes() {
                if let Some(node) = paired
                    .into_iter()
                    .find(|n| n.name.eq_ignore_ascii_case(hp) || n.id == hp)
                {
                    let node_ip = if !node.tailscale_ip.is_empty() {
                        node.tailscale_ip.clone()
                    } else {
                        node.lan_ip.clone()
                    };
                    return json!({
                        "ts": Utc::now().timestamp_millis(),
                        "range": range,
                        "host": {
                            "id": node.id,
                            "name": node.name,
                            "status": normalize_host_status(&node.status),
                            "isLocal": false,
                            "meta": {
                                "hostname": node.name,
                                "chip": if node.chip.is_empty() { "Mac" } else { &node.chip },
                                "osVersion": node.os_version,
                                "arch": node.arch,
                                "coreCount": node.core_count,
                                "lanIp": node.lan_ip,
                                "tailscaleIp": node_ip,
                            },
                            "uptimeSec": 0,
                        },
                        "cpu": {
                            "pct": 0.0,
                            "breakdown": { "user": 0.0, "system": 0.0, "idle": 100.0 },
                            "loadAvg": [0.0, 0.0, 0.0],
                            "pFreqMhz": 0,
                            "sFreqMhz": 0,
                            "powerW": 0.0,
                            "activeRatioPct": 0.0,
                            "cores": [],
                        },
                        "memory": {
                            "totalGb": node.memory_gb,
                            "usedGb": 0.0,
                            "pct": 0.0,
                            "pressurePct": 0,
                            "pressureLevel": 0,
                            "swapTotalGb": 0.0,
                            "swapUsedGb": 0.0,
                            "powerW": 0.0,
                            "breakdown": Value::Null,
                        },
                        "gpu": {
                            "name": "Apple GPU",
                            "pct": 0.0,
                            "freqMhz": 0,
                            "memUsedGb": 0.0,
                            "memAllocGb": 0.0,
                            "powerW": 0.0,
                        },
                        "power": {
                            "sysW": 0.0, "chipW": 0.0, "dcInW": 0.0,
                            "cpuW": 0.0, "gpuW": 0.0, "aneW": 0.0, "ramDcsW": 0.0,
                        },
                        "thermal": {
                            "cpuAvg": 0.0, "gpuAvg": 0.0, "maxTemp": 0.0,
                            "fanRpm": 0, "fanMaxRpm": 4900, "sensors": [],
                        },
                        "disk": {
                            "totalGb": 0.0, "usedGb": 0.0, "pct": 0.0,
                            "readMb": 0.0, "writeMb": 0.0,
                            "totalReadTb": 0.0, "totalWriteTb": 0.0, "nandTemp": 0.0,
                        },
                        "network": { "inMb": 0.0, "outMb": 0.0, "interfaces": [] },
                        "history": [],
                        "services": [],
                    });
                }
            }
        }

        let selected = host_param
            .and_then(|hp| {
                beszel_hosts
                    .iter()
                    .find(|h| h.name == hp || h.id == hp)
                    .cloned()
            })
            .or_else(|| beszel_hosts.iter().find(|h| h.is_local).cloned())
            .or_else(|| beszel_hosts.first().cloned());

        let (sel_id, sel_name, sel_host, sel_status, sel_is_local, sel_info) = match selected {
            Some(b) => (
                b.id,
                b.name,
                b.host,
                normalize_host_status(&b.status),
                b.is_local,
                b.info,
            ),
            None => (
                "local".to_string(),
                fallback_local_name,
                "127.0.0.1".to_string(),
                "up".to_string(),
                true,
                json!({}),
            ),
        };

        let beszel_latest = if sel_id != "local" {
            get_beszel_latest_stats(&self.config, &sel_id)
        } else {
            None
        };
        let beszel_history = if sel_id != "local" {
            get_beszel_history(&self.config, &sel_id, range)
        } else {
            Vec::new()
        };
        let macmon = if sel_is_local {
            snap.latest.as_ref()
        } else {
            None
        };
        let macmon_hist = if sel_is_local {
            self.collector
                .get_macmon_history(&self.config, &self.store, range, Some(&sel_name))
        } else {
            Vec::new()
        };

        let history: Vec<Value> = if sel_is_local && macmon_hist.len() >= 4 {
            macmon_hist
                .into_iter()
                .map(|r| {
                    json!({
                        "ts": r.ts,
                        "cpu": r.cpu_pct,
                        "mem": r.mem_pct,
                        "memPressure": r.mem_pressure,
                        "gpu": r.gpu_pct,
                        "temp": r.cpu_temp.max(r.gpu_temp),
                        "cpuTemp": r.cpu_temp,
                        "gpuTemp": r.gpu_temp,
                        "sysPower": r.sys_power,
                        "diskMb": round_to(r.disk_read_mb + r.disk_write_mb, 2),
                        "diskReadMb": round_to(r.disk_read_mb, 2),
                        "diskWriteMb": round_to(r.disk_write_mb, 2),
                        "netInMb": r.net_in_mb,
                        "netOutMb": r.net_out_mb,
                    })
                })
                .collect()
        } else {
            let fallback_pressure = macmon.map(|m| m.memory.pressure_percent).unwrap_or(0.0);
            beszel_history
                .into_iter()
                .map(|p| {
                    let mem_pressure = if macmon.is_some() {
                        fallback_pressure
                    } else {
                        (p.mem * 0.55).round()
                    };
                    json!({
                        "ts": p.ts,
                        "cpu": p.cpu,
                        "mem": p.mem,
                        "memPressure": mem_pressure,
                        "gpu": p.gpu,
                        "temp": p.temp,
                        "diskMb": p.disk_mb,
                        "diskReadMb": p.disk_read_mb,
                        "diskWriteMb": p.disk_write_mb,
                        "netInMb": p.net_in_mb,
                        "netOutMb": p.net_out_mb,
                    })
                })
                .collect()
        };

        let cpu_pct = compute_cpu_pct(&snap, beszel_latest.as_ref(), sel_is_local);
        let cpu_fb = if sel_is_local {
            snap.cpu_breakdown_fallback.as_ref()
        } else {
            None
        };
        let b_cpub = beszel_latest
            .as_ref()
            .and_then(|v| v.get("cpub"))
            .and_then(|v| v.as_array());
        let cpu_user = round_to(
            b_cpub
                .and_then(|a| a.first())
                .and_then(|v| v.as_f64())
                .or_else(|| cpu_fb.map(|f| f.user))
                .unwrap_or(cpu_pct * 0.72),
            1,
        );
        let cpu_sys = round_to(
            b_cpub
                .and_then(|a| a.get(1))
                .and_then(|v| v.as_f64())
                .or_else(|| cpu_fb.map(|f| f.system))
                .unwrap_or(cpu_pct * 0.28),
            1,
        );
        let cpu_idle = round_to(
            cpu_fb
                .map(|f| f.idle)
                .unwrap_or_else(|| (100.0 - cpu_pct).max(0.0)),
            1,
        );

        let mut cores: Vec<Value> = Vec::new();
        if let Some(arr) = beszel_latest
            .as_ref()
            .and_then(|v| v.get("cpus"))
            .and_then(|v| v.as_array())
            .filter(|a| !a.is_empty())
        {
            let super_start = if arr.len() >= 18 {
                12
            } else {
                (arr.len() as f64 * 0.65).floor() as usize
            };
            for (i, v) in arr.iter().enumerate() {
                let is_super = i >= super_start;
                let label = if is_super {
                    format!("S{}", i - super_start + 1)
                } else {
                    format!("P{}", i + 1)
                };
                cores.push(json!({
                    "label": label,
                    "pct": v.as_f64().unwrap_or(0.0).round() as i64,
                    "tier": if is_super { "S" } else { "P" },
                }));
            }
        } else if let Some(mm) = macmon {
            for tier in &mm.cpu_tiers {
                let t = if tier.label == "S" { "S" } else { "P" };
                for (idx, c) in tier.cores.iter().enumerate() {
                    cores.push(json!({
                        "label": format!("{t}{}", idx + 1),
                        "pct": (c.active_ratio * 100.0).round() as i64,
                        "tier": t,
                    }));
                }
            }
        }

        let gib = 1024_f64.powi(3);
        let ram_total_gb = round_to(
            beszel_latest
                .as_ref()
                .and_then(|v| v.get("m"))
                .and_then(|v| v.as_f64())
                .or_else(|| {
                    macmon
                        .map(|m| m.memory.ram_total / gib)
                        .filter(|v| *v > 0.0)
                })
                .unwrap_or(snap.meta.memory_gb),
            1,
        );
        let local_mem_used_fb = if sel_is_local {
            snap.mem_breakdown.app_gb
                + snap.mem_breakdown.wired_gb
                + snap.mem_breakdown.compressed_gb
        } else {
            0.0
        };
        let ram_used_gb = round_to(
            beszel_latest
                .as_ref()
                .and_then(|v| v.get("mu"))
                .and_then(|v| v.as_f64())
                .or_else(|| {
                    macmon
                        .map(|m| m.memory.ram_usage / gib)
                        .filter(|v| *v > 0.0)
                })
                .unwrap_or(local_mem_used_fb),
            1,
        );
        let ram_pct = round_to(
            beszel_latest
                .as_ref()
                .and_then(|v| v.get("mp"))
                .and_then(|v| v.as_f64())
                .unwrap_or_else(|| {
                    if ram_total_gb > 0.0 {
                        (ram_used_gb / ram_total_gb) * 100.0
                    } else {
                        0.0
                    }
                }),
            1,
        );
        let swap_total_gb = round_to(
            beszel_latest
                .as_ref()
                .and_then(|v| v.get("s"))
                .and_then(|v| v.as_f64())
                .or_else(|| macmon.map(|m| m.memory.swap_total / gib))
                .unwrap_or(0.0),
            2,
        );
        let swap_used_gb = round_to(
            beszel_latest
                .as_ref()
                .and_then(|v| v.get("su"))
                .and_then(|v| v.as_f64())
                .or_else(|| macmon.map(|m| m.memory.swap_usage / gib))
                .unwrap_or(0.0),
            2,
        );

        let gpu_beszel = beszel_latest
            .as_ref()
            .and_then(|v| v.get("g"))
            .and_then(|v| v.as_object())
            .and_then(|m| m.values().next());
        let gpu_pct = round_to(
            macmon
                .map(|m| m.gpu_scaled_ratio * 100.0)
                .or_else(|| gpu_beszel.and_then(|g| g.get("u")).and_then(|v| v.as_f64()))
                .unwrap_or(0.0),
            1,
        );

        let mut sensors: Vec<(String, String, f64)> = if let Some(t_obj) = beszel_latest
            .as_ref()
            .and_then(|v| v.get("t"))
            .and_then(|v| v.as_object())
        {
            t_obj
                .iter()
                .filter_map(|(k, v)| {
                    let temp = round_to(v.as_f64()?, 1);
                    Some((clean_sensor_name(k), k.clone(), temp))
                })
                .collect()
        } else if let Some(mm) = macmon {
            vec![
                (
                    "CPU".to_string(),
                    "CPU Avg".to_string(),
                    round_to(mm.temp.cpu_temp_avg, 1),
                ),
                (
                    "GPU".to_string(),
                    "GPU Avg".to_string(),
                    round_to(mm.temp.gpu_temp_avg, 1),
                ),
            ]
        } else {
            Vec::new()
        };
        sensors.sort_by(|a, b| a.0.cmp(&b.0));

        let max_sensor_temp = round_to(
            sensors
                .iter()
                .map(|s| s.2)
                .chain(macmon.map(|m| m.temp.cpu_temp_avg))
                .chain(macmon.map(|m| m.temp.gpu_temp_avg))
                .fold(0.0_f64, f64::max),
            1,
        );
        let sensors_json: Vec<Value> = sensors
            .into_iter()
            .map(
                |(name, raw_name, temp)| json!({ "name": name, "rawName": raw_name, "temp": temp }),
            )
            .collect();

        let interfaces: Vec<Value> = if sel_is_local && !snap.net_interfaces.is_empty() {
            snap.net_interfaces
                .iter()
                .map(|i| serde_json::to_value(i).unwrap_or(Value::Null))
                .collect()
        } else if let Some(ni) = beszel_latest
            .as_ref()
            .and_then(|v| v.get("ni"))
            .and_then(|v| v.as_object())
        {
            let mut list: Vec<(f64, Value)> = ni
                .iter()
                .filter_map(|(name, vals)| {
                    let a = vals.as_array()?;
                    let tx_rate = round_to(
                        a.first().and_then(|v| v.as_f64()).unwrap_or(0.0) / (1024.0 * 1024.0),
                        2,
                    );
                    let rx_rate = round_to(
                        a.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0) / (1024.0 * 1024.0),
                        2,
                    );
                    let tx_total =
                        round_to(a.get(2).and_then(|v| v.as_f64()).unwrap_or(0.0) / gib, 2);
                    let rx_total =
                        round_to(a.get(3).and_then(|v| v.as_f64()).unwrap_or(0.0) / gib, 2);
                    if tx_total <= 0.01 && rx_total <= 0.01 {
                        return None;
                    }
                    Some((
                        tx_total + rx_total,
                        json!({
                            "name": name,
                            "txRateMb": tx_rate,
                            "rxRateMb": rx_rate,
                            "txTotalGb": tx_total,
                            "rxTotalGb": rx_total,
                        }),
                    ))
                })
                .collect();
            list.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            list.into_iter().take(6).map(|(_, v)| v).collect()
        } else {
            Vec::new()
        };

        let native_net_in: f64 = if sel_is_local {
            snap.net_interfaces.iter().map(|i| i.rx_rate_mb).sum()
        } else {
            0.0
        };
        let native_net_out: f64 = if sel_is_local {
            snap.net_interfaces.iter().map(|i| i.tx_rate_mb).sum()
        } else {
            0.0
        };

        let disk_read_mb = round_to(
            macmon
                .map(|m| m.disk_read / (1024.0 * 1024.0))
                .or_else(|| {
                    beszel_latest
                        .as_ref()
                        .and_then(|v| v.get("dios"))
                        .and_then(|a| a.get(0))
                        .and_then(|v| v.as_f64())
                })
                .unwrap_or(0.0),
            2,
        );
        let disk_write_mb = round_to(
            macmon
                .map(|m| m.disk_write / (1024.0 * 1024.0))
                .or_else(|| {
                    beszel_latest
                        .as_ref()
                        .and_then(|v| v.get("dios"))
                        .and_then(|a| a.get(1))
                        .and_then(|v| v.as_f64())
                })
                .unwrap_or(0.0),
            2,
        );
        let net_in_mb = round_to(
            macmon
                .map(|m| m.net_in / (1024.0 * 1024.0))
                .or_else(|| {
                    beszel_latest
                        .as_ref()
                        .and_then(|v| v.get("nr"))
                        .and_then(|v| v.as_f64())
                })
                .unwrap_or(native_net_in),
            2,
        );
        let net_out_mb = round_to(
            macmon
                .map(|m| m.net_out / (1024.0 * 1024.0))
                .or_else(|| {
                    beszel_latest
                        .as_ref()
                        .and_then(|v| v.get("ns"))
                        .and_then(|v| v.as_f64())
                })
                .unwrap_or(native_net_out),
            2,
        );

        let load_avg = beszel_latest
            .as_ref()
            .and_then(|v| v.get("la"))
            .cloned()
            .unwrap_or_else(|| {
                if sel_is_local {
                    json!(snap.load_avg)
                } else {
                    json!([0.0, 0.0, 0.0])
                }
            });

        let disk_total_gb = if sel_is_local && snap.disk_stats.total_gb > 0.0 {
            snap.disk_stats.total_gb
        } else {
            beszel_latest
                .as_ref()
                .and_then(|v| v.get("d"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
        };
        let disk_used_gb = if sel_is_local && snap.disk_stats.total_gb > 0.0 {
            snap.disk_stats.used_gb
        } else {
            beszel_latest
                .as_ref()
                .and_then(|v| v.get("du"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
        };
        let disk_pct = if sel_is_local && snap.disk_stats.total_gb > 0.0 {
            snap.disk_stats.pct
        } else {
            beszel_latest
                .as_ref()
                .and_then(|v| v.get("dp"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
        };

        let tib = 1024_f64.powi(4);
        let total_read_tb = round_to(
            beszel_latest
                .as_ref()
                .and_then(|v| v.get("diot"))
                .and_then(|a| a.get(0))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                / tib,
            2,
        );
        let total_write_tb = round_to(
            beszel_latest
                .as_ref()
                .and_then(|v| v.get("diot"))
                .and_then(|a| a.get(1))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                / tib,
            2,
        );
        let nand_temp = round_to(
            beszel_latest
                .as_ref()
                .and_then(|v| v.get("t"))
                .and_then(|t| t.get("NAND CH0 temp"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            1,
        );

        let meta_json = if sel_is_local {
            serde_json::to_value(&snap.meta).unwrap_or_else(|_| json!({}))
        } else {
            json!({
                "hostname": sel_name,
                "chip": sel_info.get("m").and_then(|v| v.as_str()).unwrap_or("Remote Node"),
                "osVersion": sel_info.get("k").and_then(|v| v.as_str()).unwrap_or(""),
                "arch": "",
                "coreCount": sel_info.get("c").and_then(|v| v.as_i64()).unwrap_or(0),
                "lanIp": sel_host,
                "tailscaleIp": sel_host,
            })
        };

        let uptime_sec = macmon
            .map(|m| m.uptime.round() as u64)
            .or_else(|| sel_info.get("u").and_then(|v| v.as_u64()))
            .unwrap_or(0);

        let gpu_name = gpu_beszel
            .and_then(|g| g.get("n"))
            .and_then(|v| v.as_str())
            .unwrap_or("Apple GPU");
        let gpu_power = round_to(
            gpu_beszel
                .and_then(|g| g.get("p"))
                .and_then(|v| v.as_f64())
                .or_else(|| macmon.map(|m| m.gpu_power))
                .unwrap_or(0.0),
            2,
        );
        let gpu_avg_temp = round_to(
            macmon
                .map(|m| m.temp.gpu_temp_avg)
                .or_else(|| {
                    beszel_latest
                        .as_ref()
                        .and_then(|v| v.get("t"))
                        .and_then(|t| t.get("Apple GPU"))
                        .and_then(|v| v.as_f64())
                })
                .unwrap_or(0.0),
            1,
        );

        let services: Vec<Value> = self
            .probes
            .snapshots()
            .await
            .into_iter()
            .filter(|s| s.host == sel_name)
            .map(|s| serde_json::to_value(s).unwrap_or(Value::Null))
            .collect();

        json!({
            "ts": Utc::now().timestamp_millis(),
            "range": range,
            "host": {
                "id": sel_id,
                "name": sel_name,
                "status": sel_status,
                "isLocal": sel_is_local,
                "meta": meta_json,
                "uptimeSec": uptime_sec,
            },
            "cpu": {
                "pct": cpu_pct,
                "breakdown": { "user": cpu_user, "system": cpu_sys, "idle": cpu_idle },
                "loadAvg": load_avg,
                "pFreqMhz": macmon.map(|m| m.ecpu_freq_mhz.round() as i64).unwrap_or(0),
                "sFreqMhz": macmon.map(|m| m.pcpu_freq_mhz.round() as i64).unwrap_or(0),
                "powerW": round_to(macmon.map(|m| m.cpu_power).unwrap_or(0.0), 2),
                "activeRatioPct": round_to(macmon.and_then(|m| m.cpu_active_ratio).unwrap_or(0.0) * 100.0, 1),
                "cores": cores,
            },
            "memory": {
                "totalGb": ram_total_gb,
                "usedGb": ram_used_gb,
                "pct": ram_pct,
                "pressurePct": macmon.map(|m| m.memory.pressure_percent.round() as i64).unwrap_or(0),
                "pressureLevel": macmon.map(|m| m.memory.pressure_level).unwrap_or(0),
                "swapTotalGb": swap_total_gb,
                "swapUsedGb": swap_used_gb,
                "powerW": round_to(macmon.map(|m| m.ram_power).unwrap_or(0.0), 2),
                "breakdown": if sel_is_local {
                    serde_json::to_value(&snap.mem_breakdown).unwrap_or(Value::Null)
                } else {
                    Value::Null
                },
            },
            "gpu": {
                "name": gpu_name,
                "pct": gpu_pct,
                "freqMhz": macmon.map(|m| m.gpu_freq_mhz.round() as i64).unwrap_or(0),
                "memUsedGb": round_to(macmon.map(|m| m.gpu_mem_in_use / gib).unwrap_or(0.0), 2),
                "memAllocGb": round_to(macmon.map(|m| m.gpu_mem_alloc / gib).unwrap_or(0.0), 2),
                "powerW": gpu_power,
            },
            "power": {
                "sysW": round_to(macmon.map(|m| m.sys_power).unwrap_or(0.0), 2),
                "chipW": round_to(macmon.map(|m| m.chip_power).unwrap_or(0.0), 2),
                "dcInW": round_to(macmon.map(|m| m.dc_in_power).unwrap_or(0.0), 2),
                "cpuW": round_to(macmon.map(|m| m.cpu_power).unwrap_or(0.0), 2),
                "gpuW": round_to(macmon.map(|m| m.gpu_power).unwrap_or(0.0), 2),
                "aneW": round_to(macmon.map(|m| m.ane_power).unwrap_or(0.0), 2),
                "ramDcsW": round_to(macmon.map(|m| m.ram_power + m.dcs_power).unwrap_or(0.0), 2),
            },
            "thermal": {
                "cpuAvg": round_to(macmon.map(|m| m.temp.cpu_temp_avg).unwrap_or(0.0), 1),
                "gpuAvg": gpu_avg_temp,
                "maxTemp": max_sensor_temp,
                "fanRpm": macmon.and_then(|m| m.fans.first()).map(|f| f.rpm.round() as i64).unwrap_or(0),
                "fanMaxRpm": macmon.and_then(|m| m.fans.first()).map(|f| f.max_rpm.round() as i64).unwrap_or(4900),
                "sensors": sensors_json,
            },
            "disk": {
                "totalGb": round_to(disk_total_gb, 1),
                "usedGb": round_to(disk_used_gb, 1),
                "pct": round_to(disk_pct, 1),
                "readMb": disk_read_mb,
                "writeMb": disk_write_mb,
                "totalReadTb": total_read_tb,
                "totalWriteTb": total_write_tb,
                "nandTemp": nand_temp,
            },
            "network": {
                "inMb": net_in_mb,
                "outMb": net_out_mb,
                "interfaces": interfaces,
            },
            "history": history,
            "services": services,
        })
    }
}

pub fn build_cors_layer(origins: &[String]) -> Option<CorsLayer> {
    if origins.is_empty() {
        return None;
    }
    let layer = CorsLayer::new()
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(Any);
    if origins.iter().any(|o| o == "*") {
        Some(layer.allow_origin(Any))
    } else {
        let parsed: Vec<HeaderValue> = origins
            .iter()
            .filter_map(|o| HeaderValue::from_str(o).ok())
            .collect();
        if parsed.is_empty() {
            None
        } else {
            Some(layer.allow_origin(AllowOrigin::list(parsed)))
        }
    }
}

pub fn build_management_router(state: AppState, cors_origins: &[String]) -> Router {
    let assets_dir = state.web_dir.join("assets");
    let router = Router::new()
        .route("/api/health", get(health_handler))
        .route("/api/version", get(version_handler))
        .route("/api/update/status", get(update_status_handler))
        .route("/api/hosts", get(hosts_handler))
        .route("/api/overview", get(overview_handler))
        .route("/api/stream", get(stream_handler))
        .route("/api/containers", get(containers_handler))
        .route(
            "/api/services",
            get(services_get_handler).post(services_upsert_handler),
        )
        .route("/api/services/refresh", post(services_refresh_handler))
        .route(
            "/api/services/definitions",
            get(services_definitions_handler),
        )
        .route("/api/services/discover", get(services_discover_handler))
        .route("/api/services/test", post(services_test_handler))
        .route("/api/services/{id}", delete(services_delete_handler))
        .route("/api/nodes/onboarding", get(nodes_onboarding_handler))
        .route("/api/logs/services", get(logs_services_handler))
        .route("/api/logs/hosts", get(logs_hosts_handler))
        .route("/api/logs/query", get(logs_query_handler))
        .route("/api/logs/tail", get(logs_tail_handler))
        .route("/api/alerts", get(alerts_handler))
        .route("/api/alerts/rules/{id}", patch(alerts_rule_patch_handler))
        .route("/api/alerts/test", post(alerts_test_handler))
        .route(
            "/vmui",
            get(|| async { Redirect::temporary("/select/vmui/") }),
        )
        .route(
            "/vmui/",
            get(|| async { Redirect::temporary("/select/vmui/") }),
        )
        .route("/select/{*path}", any(victoria_proxy_handler))
        .nest_service("/assets", ServeDir::new(assets_dir))
        .fallback(spa_fallback_handler)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            cf_access_middleware,
        ))
        .with_state(state);

    if let Some(cors) = build_cors_layer(cors_origins) {
        router.layer(cors)
    } else {
        router
    }
}

pub fn build_node_gateway_router(boot_meta: BuildMeta) -> Router {
    Router::new()
        .route(
            "/api/node/ping",
            get(move || {
                let tag = boot_meta.tag.clone();
                async move {
                    Json(json!({
                        "ok": true,
                        "role": "node-gateway",
                        "version": tag,
                    }))
                }
            }),
        )
        .fallback(|| async {
            (
                StatusCode::NOT_FOUND,
                Json(json!({
                    "error": "Mac Host Monitor Node Gateway: only /api/nodes/pair/complete and /api/node/* are exposed here"
                })),
            )
        })
}

pub async fn run_server(cfg: AppConfig, opts: ServerOptions) -> Result<()> {
    let store = MonitorStore::open(&cfg.data_dir)?;
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .build()?;
    let boot_meta = get_build_meta(&cfg.data_dir);
    let collector = LocalCollector::new();
    collector.start(cfg.clone(), store.clone());
    let probes = ProbeScheduler::new();
    let alerts = AlertEngine::new();
    probes.start(
        http.clone(),
        cfg.clone(),
        store.clone(),
        Arc::clone(&alerts),
    );

    let state = AppState {
        config: cfg,
        store,
        collector: Arc::clone(&collector),
        probes: Arc::clone(&probes),
        alerts: Arc::clone(&alerts),
        http,
        auth: AuthState::default(),
        boot_meta: boot_meta.clone(),
        started_at: Instant::now(),
        web_dir: opts.web_dir.clone(),
    };

    let hw_state = state.clone();
    let hw_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let hosts = hw_state.list_managed_hosts().await;
            let online_names: Vec<String> = hosts
                .into_iter()
                .filter(|h| h.status == "up")
                .map(|h| h.name)
                .collect();
            let names = if online_names.is_empty() {
                vec![get_local_host_name(&hw_state.config)]
            } else {
                online_names
            };
            for name in names {
                let ov = hw_state.build_overview(Some(&name), Some("1h")).await;
                let host_id = ov["host"]["name"].as_str().unwrap_or(&name).to_string();
                let metrics = HardwareAlertMetrics {
                    host_id,
                    cpu_pct: ov["cpu"]["pct"].as_f64().unwrap_or(0.0),
                    mem_pct: ov["memory"]["pct"].as_f64().unwrap_or(0.0),
                    max_temp: ov["thermal"]["maxTemp"].as_f64().unwrap_or(0.0),
                    disk_pct: ov["disk"]["pct"].as_f64().unwrap_or(0.0),
                };
                hw_state
                    .alerts
                    .evaluate_hardware_alerts(
                        &hw_state.http,
                        &hw_state.config,
                        &hw_state.store,
                        &metrics,
                    )
                    .await;
            }
        }
    });

    let prune_store = state.store.clone();
    let prune_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(6 * 3600));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let _ = prune_store.prune_old_data();
        }
    });

    let mgmt_app = build_management_router(state.clone(), &opts.cors_origins);
    let mgmt_addr = format!("{}:{}", opts.host, opts.port);
    let mgmt_listener = tokio::net::TcpListener::bind(&mgmt_addr).await?;
    tracing::info!(
        "Mac Host Monitor Rust server listening on http://{} (host={}, web_dir={}, vl={})",
        mgmt_addr,
        get_local_host_name(&state.config),
        opts.web_dir.display(),
        state.config.victoria_logs_url
    );

    if opts.gateway_port != opts.port {
        let gw_addr = format!("{}:{}", opts.gateway_host, opts.gateway_port);
        let gw_app = build_node_gateway_router(boot_meta);
        let gw_listener = tokio::net::TcpListener::bind(&gw_addr).await?;
        tracing::info!("Node gateway listening on http://{}", gw_addr);
        tokio::select! {
            res = axum::serve(mgmt_listener, mgmt_app).with_graceful_shutdown(shutdown_signal()) => { res?; }
            res = axum::serve(gw_listener, gw_app).with_graceful_shutdown(shutdown_signal()) => { res?; }
        }
    } else {
        axum::serve(mgmt_listener, mgmt_app)
            .with_graceful_shutdown(shutdown_signal())
            .await?;
    }

    hw_task.abort();
    prune_task.abort();
    probes.stop();
    collector.stop();
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

async fn health_handler(State(state): State<AppState>) -> Json<HealthPayload> {
    let access = state.config.load_access_config();
    let mcp_http = state.config.load_mcp_http_config();
    let (services_monitored, last_probe_at) = state.probes.meta().await;
    Json(HealthPayload {
        status: "ok".to_string(),
        version: state.boot_meta.version.clone(),
        tag: state.boot_meta.tag.clone(),
        built_at: state.boot_meta.built_at.clone(),
        uptime_sec: state.started_at.elapsed().as_secs(),
        macmon_live: state.collector.is_macmon_live().await,
        services_monitored,
        last_probe_at,
        cf_access_enabled: access.enabled,
        mcp_http_enabled: mcp_http.enabled,
    })
}

async fn version_handler(State(state): State<AppState>) -> Json<VersionPayload> {
    Json(VersionPayload {
        ok: true,
        checked_at: Utc::now().to_rfc3339(),
        cached: true,
        repo: REPO_SLUG.to_string(),
        releases_url: RELEASES_PAGE_URL.to_string(),
        current: state.boot_meta.clone(),
        latest: None,
        update_available: false,
        job: None,
    })
}

async fn update_status_handler(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "boot": state.boot_meta,
        "job": Value::Null,
    }))
}

async fn hosts_handler(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "hosts": state.list_managed_hosts().await,
    }))
}

#[derive(Deserialize)]
struct OverviewQuery {
    host: Option<String>,
    range: Option<String>,
}

async fn overview_handler(
    State(state): State<AppState>,
    Query(q): Query<OverviewQuery>,
) -> Json<Value> {
    Json(
        state
            .build_overview(q.host.as_deref(), q.range.as_deref())
            .await,
    )
}

async fn stream_handler(
    State(state): State<AppState>,
    Query(q): Query<OverviewQuery>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Event, Infallible>>();
    let host = q.host;
    let range = q.range.or_else(|| Some("1h".to_string()));

    tokio::spawn(async move {
        let initial_ov = state
            .build_overview(host.as_deref(), range.as_deref())
            .await;
        if tx
            .send(Ok(Event::default()
                .event("overview")
                .data(initial_ov.to_string())))
            .is_err()
        {
            return;
        }
        let init_version = json!({
            "boot": state.boot_meta,
            "version": Value::Null,
            "job": Value::Null,
        });
        if tx
            .send(Ok(Event::default()
                .event("version")
                .data(init_version.to_string())))
            .is_err()
        {
            return;
        }
        let hosts = state.list_managed_hosts().await;
        if tx
            .send(Ok(Event::default()
                .event("nodes")
                .data(json!({ "hosts": hosts }).to_string())))
            .is_err()
        {
            return;
        }

        let mut ticker = tokio::time::interval(Duration::from_millis(2500));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            if tx.is_closed() {
                break;
            }
            let ov = state
                .build_overview(host.as_deref(), range.as_deref())
                .await;
            if tx
                .send(Ok(Event::default().event("overview").data(ov.to_string())))
                .is_err()
            {
                break;
            }
        }
    });

    Sse::new(UnboundedReceiverStream::new(rx)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    )
}

#[derive(Deserialize)]
struct HostOnlyQuery {
    host: Option<String>,
}

async fn containers_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
) -> Json<Value> {
    let host_param = q.host.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(hp) = host_param {
        if let Ok(paired) = state.store.list_paired_nodes() {
            if let Some(node) = paired
                .into_iter()
                .find(|n| n.name.eq_ignore_ascii_case(hp) || n.id == hp)
            {
                return Json(json!({
                    "host": node.name,
                    "containers": [],
                    "processes": [],
                }));
            }
        }
    }

    let hosts = list_beszel_hosts(&state.config);
    let target = host_param
        .and_then(|hp| hosts.iter().find(|h| h.name == hp || h.id == hp))
        .or_else(|| hosts.iter().find(|h| h.is_local))
        .or_else(|| hosts.first());
    let is_local = target.map(|h| h.is_local).unwrap_or(true);
    let snap = state.collector.snapshot().await;
    let beszel_ctrs = target
        .map(|h| get_beszel_containers(&state.config, &h.id))
        .unwrap_or_default();

    let containers: Value = if is_local && !snap.containers.is_empty() {
        serde_json::to_value(&snap.containers).unwrap_or_else(|_| json!([]))
    } else {
        serde_json::to_value(&beszel_ctrs).unwrap_or_else(|_| json!([]))
    };
    let processes: Value = if is_local {
        serde_json::to_value(&snap.top_processes).unwrap_or_else(|_| json!([]))
    } else {
        json!([])
    };

    Json(json!({
        "host": target.map(|h| h.name.clone()).unwrap_or_else(|| get_local_host_name(&state.config)),
        "containers": containers,
        "processes": processes,
    }))
}

#[derive(Deserialize)]
struct ServicesQuery {
    host: Option<String>,
    range: Option<String>,
}

async fn services_get_handler(
    State(state): State<AppState>,
    Query(q): Query<ServicesQuery>,
) -> Json<Value> {
    let range = normalize_service_range(q.range.as_deref());
    let (checked_at, items) = state
        .probes
        .get_snapshots_for_range(&state.store, range, q.host.as_deref())
        .await;
    Json(json!({
        "checkedAt": checked_at,
        "range": range,
        "services": items,
    }))
}

async fn services_refresh_handler(
    State(state): State<AppState>,
    Query(q): Query<ServicesQuery>,
) -> Json<Value> {
    let range = normalize_service_range(q.range.as_deref());
    let _ = state
        .probes
        .run_cycle(&state.http, &state.config, &state.store, &state.alerts)
        .await;
    let (checked_at, items) = state
        .probes
        .get_snapshots_for_range(&state.store, range, q.host.as_deref())
        .await;
    Json(json!({
        "checkedAt": checked_at,
        "range": range,
        "services": items,
    }))
}

async fn services_definitions_handler(State(state): State<AppState>) -> Json<Value> {
    let defs = state
        .probes
        .definitions_without_source_file(&state.config)
        .await;
    Json(json!({ "definitions": defs }))
}

async fn services_discover_handler(State(state): State<AppState>) -> Json<Value> {
    let blob = state.probes.definitions_blob(&state.config).await;
    Json(discover_local_services(&blob).await)
}

async fn services_test_handler(
    State(state): State<AppState>,
    body: Result<Json<ServiceDef>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(def)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "请提供有效的探测配置" })),
        )
            .into_response();
    };
    let has_checks = def.checks.as_ref().map(|c| !c.is_empty()).unwrap_or(false);
    let has_type = !def.svc_type.as_deref().unwrap_or("").trim().is_empty();
    if !has_checks && !has_type {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "请提供有效的探测配置" })),
        )
            .into_response();
    }
    let result = test_service_definition(&state.http, &state.config, &def).await;
    Json(result).into_response()
}

async fn services_upsert_handler(
    State(state): State<AppState>,
    Query(q): Query<ServicesQuery>,
    body: Result<Json<ServiceDef>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(def)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "无效请求体" })),
        )
            .into_response();
    };
    let range = normalize_service_range(q.range.as_deref());
    let saved = match save_dropin_service(&state.config, &def) {
        Ok(s) => s,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response();
        }
    };
    let _ = state
        .probes
        .run_cycle(&state.http, &state.config, &state.store, &state.alerts)
        .await;
    let (_, items) = state
        .probes
        .get_snapshots_for_range(&state.store, range, q.host.as_deref())
        .await;
    Json(json!({
        "saved": saved.without_source_file(),
        "range": range,
        "services": items,
    }))
    .into_response()
}

async fn services_delete_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<ServicesQuery>,
) -> Response {
    let range = normalize_service_range(q.range.as_deref());
    let res = delete_dropin_service(&state.config, &id);
    if !res.deleted {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": "仅支持删除通过页面或 services.d/ 添加的服务（主配置请在 services.yaml 中修改）"
            })),
        )
            .into_response();
    }
    let _ = state
        .probes
        .run_cycle(&state.http, &state.config, &state.store, &state.alerts)
        .await;
    let (_, items) = state
        .probes
        .get_snapshots_for_range(&state.store, range, q.host.as_deref())
        .await;
    Json(json!({
        "deleted": true,
        "range": range,
        "services": items,
    }))
    .into_response()
}

async fn nodes_onboarding_handler(State(state): State<AppState>) -> Json<Value> {
    let snap = state.collector.snapshot().await;
    Json(get_node_onboarding_info(&state.config, &snap.meta).await)
}

#[derive(Deserialize)]
struct LogsMetaQuery {
    since: Option<String>,
    host: Option<String>,
}

async fn logs_services_handler(
    State(state): State<AppState>,
    Query(q): Query<LogsMetaQuery>,
) -> Json<Value> {
    let since = q.since.as_deref().unwrap_or("24h");
    let host = q.host.as_deref();
    let services = list_log_services(&state.http, &state.config, since, host).await;
    Json(json!({ "services": services }))
}

async fn logs_hosts_handler(
    State(state): State<AppState>,
    Query(q): Query<LogsMetaQuery>,
) -> Json<Value> {
    let since = q.since.as_deref().unwrap_or("24h");
    let known: Vec<String> = state
        .list_managed_hosts()
        .await
        .into_iter()
        .map(|h| h.name)
        .collect();
    let hosts = list_log_hosts(&state.http, &state.config, since, &known).await;
    Json(json!({ "hosts": hosts }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogsSearchQuery {
    host: Option<String>,
    service: Option<String>,
    level: Option<String>,
    source_type: Option<String>,
    q: Option<String>,
    since: Option<String>,
    limit: Option<usize>,
}

async fn logs_query_handler(
    State(state): State<AppState>,
    Query(q): Query<LogsSearchQuery>,
) -> Response {
    let res = query_logs(
        &state.http,
        &state.config,
        &LogQueryParams {
            host: q.host.as_deref(),
            service: q.service.as_deref(),
            level: q.level.as_deref(),
            source_type: q.source_type.as_deref(),
            q: q.q.as_deref(),
            since: q.since.as_deref().or(Some("1h")),
            limit: q.limit.or(Some(120)),
        },
    )
    .await;
    match res {
        Ok(data) => Json(data).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": err.to_string(), "entries": [] })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct LogsTailQuery {
    host: Option<String>,
    service: Option<String>,
    level: Option<String>,
    q: Option<String>,
}

async fn logs_tail_handler(
    State(state): State<AppState>,
    Query(q): Query<LogsTailQuery>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let tail_url = get_victoria_logs_tail_url(
        &state.config,
        q.host.as_deref(),
        q.service.as_deref(),
        q.level.as_deref(),
        q.q.as_deref(),
    );
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Event, Infallible>>();
    let client = state.http.clone();
    let cfg = state.config.clone();

    tokio::spawn(async move {
        let Ok(resp) = client.get(&tail_url).send().await else {
            let _ = tx.send(Ok(Event::default()
                .event("error")
                .data("VictoriaLogs tail unreachable")));
            return;
        };
        if !resp.status().is_success() {
            let _ = tx.send(Ok(Event::default().event("error").data(format!(
                "VictoriaLogs tail failed ({})",
                resp.status().as_u16()
            ))));
            return;
        }
        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        while let Some(chunk) = stream.next().await {
            if tx.is_closed() {
                break;
            }
            let Ok(bytes) = chunk else {
                break;
            };
            buf.push_str(&String::from_utf8_lossy(&bytes));
            while let Some(idx) = buf.find('\n') {
                let line = buf[..idx].trim().to_string();
                buf.drain(..=idx);
                if line.is_empty() {
                    continue;
                }
                if let Ok(obj) = serde_json::from_str::<Value>(&line) {
                    let entry = LogEntry {
                        ts: obj
                            .get("_time")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        level: normalize_level(obj.get("level").and_then(|v| v.as_str())),
                        service: obj
                            .get("service")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unknown")
                            .to_string(),
                        source_type: obj
                            .get("source_type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("host")
                            .to_string(),
                        host: normalize_log_host(
                            &cfg,
                            obj.get("host").and_then(|v| v.as_str()).unwrap_or(""),
                        ),
                        msg: obj
                            .get("_msg")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    };
                    if let Ok(data) = serde_json::to_string(&entry) {
                        if tx
                            .send(Ok(Event::default().event("log").data(data)))
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
        }
    });

    Sse::new(UnboundedReceiverStream::new(rx)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    )
}

async fn alerts_handler(State(state): State<AppState>) -> Response {
    let rules = match state.store.get_alert_rules() {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response()
        }
    };
    let channels = get_alert_channels_status(&state.http, &state.config).await;
    let events = state.store.get_recent_alert_events(40).unwrap_or_default();
    Json(json!({
        "channels": channels,
        "rules": rules,
        "events": events,
    }))
    .into_response()
}

async fn alerts_rule_patch_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(patch): Json<AlertRulePatch>,
) -> Response {
    match state.store.update_alert_rule(&id, &patch) {
        Ok(Some(rule)) => Json(json!({ "rule": rule })).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Rule not found" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize, Default)]
struct AlertTestBody {
    mode: Option<String>,
}

async fn alerts_test_handler(
    State(state): State<AppState>,
    body: Option<Json<AlertTestBody>>,
) -> Json<Value> {
    let force_direct = body
        .and_then(|Json(b)| b.mode)
        .map(|m| m == "direct")
        .unwrap_or(false);
    let host_id = get_local_host_name(&state.config);
    let target = if force_direct {
        "Telegram 直发通道"
    } else {
        "Webhook 告警通道"
    };
    let title = if force_direct {
        "测试告警（Telegram 直发）"
    } else {
        "Test Alert"
    };
    let message = if force_direct {
        format!("这是一条来自 {host_id} 主机监控台的 Telegram 直发测试消息。")
    } else {
        format!("This is a test notification from {host_id} Host Monitor.")
    };
    let res = dispatch_notification(
        &state.http,
        &state.config,
        &state.store,
        DispatchNotificationOpts {
            host_id: &host_id,
            rule_id: "manual_test",
            target,
            severity: "info",
            title,
            message: &message,
            force_direct,
        },
    )
    .await;
    Json(json!(res))
}

async fn victoria_proxy_handler(State(state): State<AppState>, uri: Uri, req: Request) -> Response {
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or(uri.path());
    let target = format!("{}{}", state.config.victoria_logs_url, path_and_query);
    let method = req.method().clone();
    let req_headers = req.headers().clone();

    let mut builder = state.http.request(method.clone(), &target);
    for (name, value) in &req_headers {
        if name == header::HOST || name == header::ACCEPT_ENCODING {
            continue;
        }
        builder = builder.header(name, value);
    }

    if method != Method::GET && method != Method::HEAD {
        if let Ok(bytes) = axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024).await {
            builder = builder.body(bytes);
        }
    }

    match builder.send().await {
        Ok(upstream) => {
            let status = upstream.status();
            let mut resp_headers = axum::http::HeaderMap::new();
            for (name, value) in upstream.headers() {
                if name == header::CONTENT_ENCODING
                    || name == header::CONTENT_LENGTH
                    || name == header::TRANSFER_ENCODING
                {
                    continue;
                }
                resp_headers.insert(name.clone(), value.clone());
            }
            let body = Body::from_stream(upstream.bytes_stream());
            let mut resp = Response::new(body);
            *resp.status_mut() = status;
            *resp.headers_mut() = resp_headers;
            resp
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            format!("VictoriaLogs upstream error: {err}"),
        )
            .into_response(),
    }
}

async fn spa_fallback_handler(State(state): State<AppState>) -> Response {
    let idx_path = state.web_dir.join("index.html");
    match tokio::fs::read_to_string(&idx_path).await {
        Ok(html) => {
            let mut resp = (StatusCode::OK, axum::response::Html(html)).into_response();
            resp.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-cache, no-store, must-revalidate"),
            );
            resp
        }
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Frontend not built yet. Run `pnpm build` inside frontend/.",
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn spawn_router(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        format!("http://{}", addr)
    }

    #[tokio::test]
    async fn node_gateway_isolates_non_node_routes() {
        let meta = BuildMeta {
            version: "2.0.0-alpha.1".into(),
            tag: "v2.0.0-alpha.1".into(),
            commit: "test".into(),
            built_at: "".into(),
            source: "local-build".into(),
        };
        let base = spawn_router(build_node_gateway_router(meta)).await;
        let client = reqwest::Client::new();

        let ping = client
            .get(format!("{base}/api/node/ping"))
            .send()
            .await
            .unwrap();
        assert_eq!(ping.status(), 200);
        let body: Value = ping.json().await.unwrap();
        assert_eq!(body["role"], "node-gateway");

        let denied = client
            .get(format!("{base}/api/hosts"))
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), 404);
    }

    #[tokio::test]
    async fn cf_access_middleware_enforces_jwt_and_loopback_rules() {
        let dir = tempfile::tempdir().unwrap();
        let access_file = dir.path().join("access.env");
        std::fs::write(
            &access_file,
            "CF_ACCESS_TEAM_DOMAIN=example.cloudflareaccess.com\nCF_ACCESS_AUD=test-aud-123\nCF_ACCESS_ENFORCE=true\n",
        )
        .unwrap();
        let cfg = AppConfig {
            config_dir: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
            node_env_file: dir.path().join("node.env"),
            access_env_file: access_file,
            mcp_env_file: dir.path().join("mcp.env"),
            alerts_env_file: dir.path().join("alerts.env"),
            services_config_file: None,
            services_d_dir: dir.path().join("services.d"),
            victoria_logs_url: "http://127.0.0.1:9428".into(),
            beszel_db_path: dir.path().join("beszel.db"),
        };
        let state = AppState {
            store: MonitorStore::open(dir.path()).unwrap(),
            collector: LocalCollector::new(),
            probes: ProbeScheduler::new(),
            alerts: AlertEngine::new(),
            config: cfg,
            http: reqwest::Client::new(),
            auth: AuthState::default(),
            boot_meta: BuildMeta {
                version: "2.0.0-alpha.1".into(),
                tag: "v2.0.0-alpha.1".into(),
                commit: "test".into(),
                built_at: "".into(),
                source: "local-build".into(),
            },
            started_at: Instant::now(),
            web_dir: dir.path().to_path_buf(),
        };
        let base = spawn_router(build_management_router(state, &[])).await;
        let client = reqwest::Client::new();

        let health = client
            .get(format!("{base}/api/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), 200);

        let unauth = client
            .get(format!("{base}/api/hosts"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        let bad_jwt = client
            .get(format!("{base}/api/hosts"))
            .header("cf-access-jwt-assertion", "not-a-jwt")
            .send()
            .await
            .unwrap();
        assert_eq!(bad_jwt.status(), 403);

        let cf_internal = client
            .get(format!("{base}/api/internal/nodes"))
            .header("cf-ray", "abc123")
            .send()
            .await
            .unwrap();
        assert_eq!(cf_internal.status(), 403);
    }

    #[test]
    fn normalizes_paired_node_status_strings() {
        assert_eq!(normalize_host_status("online"), "up");
        assert_eq!(normalize_host_status("up"), "up");
        assert_eq!(normalize_host_status("offline"), "off");
        assert_eq!(normalize_host_status(""), "off");
    }

    #[tokio::test]
    async fn phase3_services_and_alerts_routes_validate_and_persist() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = AppConfig {
            config_dir: dir.path().to_path_buf(),
            data_dir: dir.path().join("data"),
            node_env_file: dir.path().join("node.env"),
            access_env_file: dir.path().join("access.env"),
            mcp_env_file: dir.path().join("mcp.env"),
            alerts_env_file: dir.path().join("alerts.env"),
            services_config_file: None,
            services_d_dir: dir.path().join("services.d"),
            victoria_logs_url: "http://127.0.0.1:9".into(),
            beszel_db_path: dir.path().join("beszel.db"),
        };
        let state = AppState {
            store: MonitorStore::open(&cfg.data_dir).unwrap(),
            collector: LocalCollector::new(),
            probes: ProbeScheduler::new(),
            alerts: AlertEngine::new(),
            config: cfg,
            http: reqwest::Client::new(),
            auth: AuthState::default(),
            boot_meta: BuildMeta {
                version: "2.0.0-alpha.1".into(),
                tag: "v2.0.0-alpha.1".into(),
                commit: "test".into(),
                built_at: "".into(),
                source: "local-build".into(),
            },
            started_at: Instant::now(),
            web_dir: dir.path().to_path_buf(),
        };
        let base = spawn_router(build_management_router(state, &[])).await;
        let client = reqwest::Client::new();

        // PATCH /api/alerts/rules/{id} returns { rule: ... }
        let patched = client
            .patch(format!("{base}/api/alerts/rules/cpu_high"))
            .json(&json!({ "enabled": false, "threshold": 82.0 }))
            .send()
            .await
            .unwrap();
        assert_eq!(patched.status(), 200);
        let p_body: Value = patched.json().await.unwrap();
        assert_eq!(p_body["rule"]["id"], "cpu_high");
        assert_eq!(p_body["rule"]["enabled"], 0);
        assert_eq!(p_body["rule"]["threshold"], 82.0);

        // POST /api/services/test rejects empty definition
        let bad_test = client
            .post(format!("{base}/api/services/test"))
            .json(&json!({ "id": "empty", "name": "Empty" }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_test.status(), 400);

        // DELETE /api/services/{id} returns 404 on non-dropin service
        let bad_del = client
            .delete(format!("{base}/api/services/monitor-stack"))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_del.status(), 404);
    }
}
