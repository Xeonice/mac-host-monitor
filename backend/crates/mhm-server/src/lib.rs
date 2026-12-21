pub mod auth;

use anyhow::Result;
use axum::{
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path as AxumPath, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri},
    middleware::{self, Next},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Redirect, Response,
    },
    routing::{any, delete, get, patch, post},
    Json, Router,
};
use chrono::Utc;
use flate2::read::GzDecoder;
use futures_util::{future::join_all, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::convert::Infallible;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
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
use mhm_core::config::{AppConfig, McpHttpConfig};
use mhm_core::discovery::{discover_local_services, get_node_onboarding_info};
use mhm_core::fleet::{
    ensure_hub_local_token, verify_hub_local_token, CompletePairingInput, NodeRegistry,
    NodeTelemetryPayload, RpcResponse, RpcStreamMsg,
};
use mhm_core::logs::{
    get_victoria_logs_tail_url, list_log_hosts, list_log_services, normalize_level,
    normalize_log_host, query_logs, LogQueryParams,
};
use mhm_core::mcp::{process_jsonrpc_message, McpScope};
use mhm_core::models::{AlertRulePatch, HealthPayload, HostSummary, LogEntry};
use mhm_core::ops::OpsContext;
use mhm_core::probes::{
    delete_dropin_service, normalize_service_range, save_dropin_service, test_service_definition,
    ProbeScheduler, ServiceDef,
};
use mhm_core::store::MonitorStore;
use mhm_core::telemetry::{CollectorSnapshot, LocalCollector};
use mhm_core::updater::{
    job_signature, read_update_job_state, start_background_web_update, ReleaseWatcher,
};
use mhm_core::version::{get_build_meta, BuildMeta};

use crate::auth::{cf_access_middleware, AuthState};

static READONLY_RPC_METHODS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "discover_services",
        "list_services",
        "get_doctor",
        "list_log_sources",
        "check_updates",
        "get_update_status",
        "list_workloads",
    ])
});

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
    pub fleet: Arc<NodeRegistry>,
    pub release_watcher: Arc<ReleaseWatcher>,
    pub http: reqwest::Client,
    pub auth: AuthState,
    pub boot_meta: BuildMeta,
    pub started_at: Instant,
    pub web_dir: PathBuf,
    pub port: u16,
    pub gateway_enabled: bool,
    pub gateway_port: u16,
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
        self.fleet
            .list_managed_hosts(&self.config, &self.store, &self.collector, &self.boot_meta)
            .await
    }

    pub async fn build_overview(
        &self,
        host_param: Option<&str>,
        range_param: Option<&str>,
    ) -> Value {
        if let Some(node) = self.fleet.resolve_paired_node(&self.store, host_param) {
            return self
                .fleet
                .build_paired_node_overview(&self.store, &node, range_param)
                .await;
        }

        let range = match range_param {
            Some("24h") => "24h",
            Some("7d") => "7d",
            Some("30d") => "30d",
            _ => "1h",
        };
        let snap = self.collector.snapshot().await;
        let beszel_hosts = list_beszel_hosts(&self.config);
        let fallback_local_name = get_local_host_name(&self.config);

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

fn register_node_protocol_routes(router: Router<AppState>) -> Router<AppState> {
    router
        .route("/api/node/ping", get(node_ping_handler))
        .route(
            "/api/nodes/pair/complete",
            post(nodes_pair_complete_handler),
        )
        .route("/api/node/telemetry", post(node_telemetry_handler))
        .route(
            "/api/node/logs/ingest",
            post(node_logs_ingest_handler).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route("/api/node/rpc/stream", get(node_rpc_stream_handler))
        .route("/api/node/rpc/result", post(node_rpc_result_handler))
}

async fn internal_ipc_guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let via_cf = headers.contains_key("cf-ray") || headers.contains_key("cf-connecting-ip");
    if via_cf {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Forbidden: internal loopback endpoint" })),
        )
            .into_response();
    }
    let supplied = headers
        .get("x-hub-local-token")
        .and_then(|v| v.to_str().ok());
    if !verify_hub_local_token(&state.config.data_dir, supplied) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized internal IPC call" })),
        )
            .into_response();
    }
    next.run(req).await
}

pub fn build_management_router(state: AppState, cors_origins: &[String]) -> Router {
    let assets_dir = state.web_dir.join("assets");
    let internal_router = Router::new()
        .route("/nodes", get(internal_nodes_handler))
        .route("/nodes/overview", get(internal_nodes_overview_handler))
        .route("/nodes/workloads", get(internal_nodes_workloads_handler))
        .route("/nodes/services", get(internal_nodes_services_handler))
        .route("/nodes/{id}/rpc", post(internal_node_rpc_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            internal_ipc_guard,
        ));

    let base_router = Router::new()
        .route("/api/health", get(health_handler))
        .route("/api/version", get(version_handler))
        .route("/api/update/status", get(update_status_handler))
        .route("/api/update/start", post(update_start_handler))
        .route("/api/nodes", get(nodes_list_handler))
        .route("/api/nodes/pair", post(nodes_pair_create_handler))
        .route("/api/nodes/pair/{id}", delete(nodes_pair_revoke_handler))
        .route(
            "/api/nodes/{id}/rotate-token",
            post(nodes_rotate_token_handler),
        )
        .route("/api/nodes/{id}/update", post(nodes_trigger_update_handler))
        .route(
            "/api/nodes/{id}/update-status",
            get(nodes_update_status_handler),
        )
        .route("/api/nodes/{id}", delete(nodes_unpair_handler))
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
            "/mcp",
            post(mcp_post_handler)
                .get(mcp_get_handler)
                .delete(mcp_delete_handler),
        )
        .route(
            "/vmui",
            get(|| async { Redirect::temporary("/select/vmui/") }),
        )
        .route(
            "/vmui/",
            get(|| async { Redirect::temporary("/select/vmui/") }),
        )
        .route("/select/{*path}", any(victoria_proxy_handler))
        .nest("/api/internal", internal_router)
        .nest_service("/assets", ServeDir::new(assets_dir))
        .fallback(spa_fallback_handler);

    let router = register_node_protocol_routes(base_router)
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

pub fn build_node_gateway_router(state: AppState) -> Router {
    register_node_protocol_routes(Router::new())
        .fallback(|| async {
            (
                StatusCode::NOT_FOUND,
                Json(json!({
                    "error": "Mac Host Monitor Node Gateway: only /api/nodes/pair/complete and /api/node/* are exposed here"
                })),
            )
        })
        .with_state(state)
}

pub async fn run_server(cfg: AppConfig, opts: ServerOptions) -> Result<()> {
    let store = MonitorStore::open(&cfg.data_dir)?;
    let _ = ensure_hub_local_token(&cfg.data_dir)?;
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
    let fleet = NodeRegistry::new();
    fleet.start_watchdog(
        http.clone(),
        cfg.clone(),
        store.clone(),
        Arc::clone(&alerts),
    );
    let release_watcher = ReleaseWatcher::new(&cfg.data_dir, &boot_meta);
    release_watcher.start(http.clone(), cfg.clone(), boot_meta.clone());

    let gateway_enabled = std::env::var("NODE_GATEWAY_ENABLED")
        .map(|v| !v.eq_ignore_ascii_case("false"))
        .unwrap_or(true)
        && opts.gateway_port != opts.port;

    let state = AppState {
        config: cfg,
        store,
        collector: Arc::clone(&collector),
        probes: Arc::clone(&probes),
        alerts: Arc::clone(&alerts),
        fleet: Arc::clone(&fleet),
        release_watcher: Arc::clone(&release_watcher),
        http,
        auth: AuthState::default(),
        boot_meta: boot_meta.clone(),
        started_at: Instant::now(),
        web_dir: opts.web_dir.clone(),
        port: opts.port,
        gateway_enabled,
        gateway_port: opts.gateway_port,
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

    if gateway_enabled {
        let gw_addr = format!("{}:{}", opts.gateway_host, opts.gateway_port);
        let gw_app = build_node_gateway_router(state.clone());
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
    release_watcher.stop();
    fleet.stop_watchdog();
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

#[derive(Deserialize)]
struct VersionQuery {
    refresh: Option<String>,
    force: Option<String>,
}

async fn version_handler(
    State(state): State<AppState>,
    Query(q): Query<VersionQuery>,
) -> Json<Value> {
    let force = q.refresh.as_deref() == Some("1") || q.force.as_deref() == Some("1");
    let check = state
        .release_watcher
        .refresh(&state.http, &state.config, &state.boot_meta, force)
        .await;
    let job = read_update_job_state(&state.config.data_dir);
    let mut val = serde_json::to_value(check).unwrap_or_else(|_| json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            "current".to_string(),
            serde_json::to_value(&state.boot_meta).unwrap_or(Value::Null),
        );
        obj.insert(
            "job".to_string(),
            job.and_then(|j| serde_json::to_value(j).ok())
                .unwrap_or(Value::Null),
        );
    }
    Json(val)
}

async fn update_status_handler(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "boot": state.boot_meta,
        "job": read_update_job_state(&state.config.data_dir),
    }))
}

#[derive(Deserialize, Default)]
struct UpdateStartBody {
    version: Option<String>,
}

async fn update_start_handler(
    State(state): State<AppState>,
    body: Option<Json<UpdateStartBody>>,
) -> Response {
    let ver = body
        .and_then(|Json(b)| b.version)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    match start_background_web_update(&state.http, &state.config, ver.as_deref()).await {
        Ok(res) => {
            state.release_watcher.notify();
            (StatusCode::ACCEPTED, Json(json!(res))).into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

// ==================== SHARED SUB-NODE PROTOCOL HANDLERS ====================

async fn node_ping_handler(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "role": "node-gateway",
        "version": state.boot_meta.version,
    }))
}

async fn nodes_pair_complete_handler(
    State(state): State<AppState>,
    body: Result<Json<CompletePairingInput>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(input)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid pairing payload" })),
        )
            .into_response();
    };
    match state
        .fleet
        .complete_pairing(&state.config, &state.store, input)
        .await
    {
        Ok(issued) => (StatusCode::OK, Json(json!(issued))).into_response(),
        Err(err) => {
            let status = StatusCode::from_u16(err.status).unwrap_or(StatusCode::BAD_REQUEST);
            (status, Json(json!({ "error": err.message }))).into_response()
        }
    }
}

async fn node_telemetry_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<NodeTelemetryPayload>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let Some(node) = state.fleet.authenticate_node_bearer(&state.store, auth) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized node token" })),
        )
            .into_response();
    };
    let Ok(Json(payload)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid telemetry payload" })),
        )
            .into_response();
    };
    state
        .fleet
        .ingest_telemetry(
            &state.http,
            &state.config,
            &state.store,
            &state.alerts,
            &node,
            payload,
        )
        .await;
    Json(json!({
        "ok": true,
        "ts": Utc::now().timestamp_millis(),
    }))
    .into_response()
}

async fn node_logs_ingest_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let Some(node) = state.fleet.authenticate_node_bearer(&state.store, auth) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized node token" })),
        )
            .into_response();
    };

    let ce = headers
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    let is_gzip = ce.contains("gzip") || (body.len() >= 2 && body[0] == 0x1f && body[1] == 0x8b);
    let raw_bytes: Vec<u8> = if is_gzip {
        let mut decoder = GzDecoder::new(&body[..]);
        let mut out = Vec::new();
        if decoder.read_to_end(&mut out).is_err() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Invalid gzip log payload" })),
            )
                .into_response();
        }
        out
    } else {
        body.to_vec()
    };

    let text = String::from_utf8_lossy(&raw_bytes).trim().to_string();
    if text.is_empty() {
        return Json(json!({ "ok": true, "ingested": 0 })).into_response();
    }

    let mut out_lines: Vec<String> = Vec::new();
    let mut push_obj = |val: Value| {
        if let Value::Object(mut map) = val {
            map.insert("host".to_string(), Value::String(node.name.clone()));
            if let Ok(line) = serde_json::to_string(&Value::Object(map)) {
                out_lines.push(line);
            }
        }
    };

    if text.starts_with('[') {
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Array(arr)) => {
                for item in arr {
                    push_obj(item);
                }
            }
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Invalid JSON array log payload" })),
                )
                    .into_response();
            }
        }
    } else {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                push_obj(val);
            }
        }
    }

    if out_lines.is_empty() {
        return Json(json!({ "ok": true, "ingested": 0 })).into_response();
    }

    let target_url = format!(
        "{}/insert/jsonline?_stream_fields=host,source_type,service&_msg_field=message&_time_field=timestamp",
        state.config.victoria_logs_url
    );
    let mut payload = out_lines.join("\n");
    payload.push('\n');
    match state
        .http
        .post(&target_url)
        .timeout(Duration::from_secs(8))
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .body(payload)
        .send()
        .await
    {
        Ok(upstream) if upstream.status().is_success() => Json(json!({
            "ok": true,
            "ingested": out_lines.len(),
        }))
        .into_response(),
        Ok(upstream) => {
            let status = upstream.status().as_u16();
            let msg = upstream.text().await.unwrap_or_default();
            let snippet: String = msg.chars().take(160).collect();
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("VictoriaLogs ingest HTTP {status}: {snippet}") })),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": format!("VictoriaLogs unreachable: {err}") })),
        )
            .into_response(),
    }
}

async fn node_rpc_stream_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let Some(node) = state.fleet.authenticate_node_bearer(&state.store, auth) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized node token" })),
        )
            .into_response();
    };

    let (stream_id, mut rpc_rx) = state.fleet.register_rpc_stream(&node.id).await;
    let fleet = Arc::clone(&state.fleet);
    let node_id = node.id.clone();
    let node_name = node.name.clone();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Event, Infallible>>();

    tokio::spawn(async move {
        let connected = json!({
            "nodeId": node_id,
            "nodeName": node_name,
            "ts": Utc::now().timestamp_millis(),
        });
        if tx
            .send(Ok(Event::default()
                .event("connected")
                .data(connected.to_string())))
            .is_ok()
        {
            let mut ping_ticker = tokio::time::interval(Duration::from_secs(20));
            ping_ticker.tick().await;
            loop {
                tokio::select! {
                    _ = tx.closed() => break,
                    _ = ping_ticker.tick() => {
                        if tx
                            .send(Ok(Event::default()
                                .event("ping")
                                .data(Utc::now().timestamp_millis().to_string())))
                            .is_err()
                        {
                            break;
                        }
                    }
                    msg = rpc_rx.recv() => match msg {
                        Some(RpcStreamMsg::Request(req)) => {
                            if let Ok(data) = serde_json::to_string(&req) {
                                if tx
                                    .send(Ok(Event::default().event("rpc").data(data)))
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        }
                        Some(RpcStreamMsg::Close) | None => break,
                    }
                }
            }
        }
        fleet.unregister_rpc_stream(&node_id, &stream_id).await;
    });

    Sse::new(UnboundedReceiverStream::new(rx))
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(20))
                .text("ping"),
        )
        .into_response()
}

async fn node_rpc_result_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<RpcResponse>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let Some(node) = state.fleet.authenticate_node_bearer(&state.store, auth) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized node token" })),
        )
            .into_response();
    };
    let Ok(Json(res)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid RPC result" })),
        )
            .into_response();
    };
    let matched = state.fleet.resolve_rpc_result(&node.id, res).await;
    Json(json!({ "ok": true, "matched": matched })).into_response()
}

// ==================== LOOPBACK INTERNAL IPC HANDLERS ====================

async fn internal_nodes_handler(State(state): State<AppState>) -> Json<Value> {
    Json(json!({ "hosts": state.list_managed_hosts().await }))
}

async fn internal_nodes_overview_handler(
    State(state): State<AppState>,
    Query(q): Query<OverviewQuery>,
) -> Response {
    let Some(node) = state
        .fleet
        .resolve_paired_node(&state.store, q.host.as_deref())
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Paired node not found" })),
        )
            .into_response();
    };
    let ov = state
        .fleet
        .build_paired_node_overview(&state.store, &node, q.range.as_deref())
        .await;
    Json(ov).into_response()
}

async fn internal_nodes_workloads_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
) -> Response {
    let Some(node) = state
        .fleet
        .resolve_paired_node(&state.store, q.host.as_deref())
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Paired node not found" })),
        )
            .into_response();
    };
    Json(json!({
        "host": node.name,
        "containers": state.fleet.get_node_containers(&node.id).await,
        "processes": state.fleet.get_node_processes(&node.id).await,
    }))
    .into_response()
}

async fn internal_nodes_services_handler(
    State(state): State<AppState>,
    Query(q): Query<ServicesQuery>,
) -> Response {
    let range = normalize_service_range(q.range.as_deref());
    let Some(node) = state
        .fleet
        .resolve_paired_node(&state.store, q.host.as_deref())
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Paired node not found" })),
        )
            .into_response();
    };
    let services = state
        .fleet
        .get_node_services_for_range(&state.store, &node, range)
        .await;
    Json(json!({
        "host": node.name,
        "range": range,
        "services": services,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
struct InternalRpcBody {
    method: Option<String>,
    params: Option<Value>,
}

async fn internal_node_rpc_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<InternalRpcBody>>,
) -> Response {
    let Some(Json(req_body)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid RPC request body" })),
        )
            .into_response();
    };
    let method = req_body.method.unwrap_or_default();
    if !READONLY_RPC_METHODS.contains(method.as_str()) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": format!("Forbidden: RPC method \"{method}\" is not allowed on read-only internal IPC")
            })),
        )
            .into_response();
    }
    let params = req_body.params.unwrap_or_else(|| json!({}));
    match state
        .fleet
        .call_node_rpc(&state.store, &id, &method, params, 15_000)
        .await
    {
        Ok(result) => Json(json!({ "ok": true, "result": result })).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

// ==================== ADMIN MULTI-NODE MANAGEMENT HANDLERS ====================

async fn nodes_list_handler(State(state): State<AppState>) -> Json<Value> {
    let hosts = state.list_managed_hosts().await;
    let snap = state.collector.snapshot().await;
    let meta = snap.meta;
    let preferred_host = if !meta.tailscale_ip.is_empty() {
        meta.tailscale_ip.as_str()
    } else if !meta.lan_ip.is_empty() && meta.lan_ip != "127.0.0.1" {
        meta.lan_ip.as_str()
    } else {
        "127.0.0.1"
    };
    let recommended_port = if state.gateway_enabled {
        state.gateway_port
    } else {
        state.port
    };
    let active_tokens = state.store.list_active_pairing_tokens().unwrap_or_default();
    Json(json!({
        "hubName": get_local_host_name(&state.config),
        "hubVersion": state.boot_meta.tag,
        "hosts": hosts,
        "gateway": {
            "enabled": state.gateway_enabled,
            "port": state.gateway_port,
            "tailscaleIp": meta.tailscale_ip,
            "lanIp": meta.lan_ip,
            "recommendedUrl": format!("http://{preferred_host}:{recommended_port}"),
            "cfAccessEnabled": state.config.load_access_config().enabled,
        },
        "activeTokens": active_tokens,
    }))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PairCreateBody {
    hub_url: Option<String>,
    ttl_minutes: Option<i64>,
}

async fn nodes_pair_create_handler(
    State(state): State<AppState>,
    body: Option<Json<PairCreateBody>>,
) -> Response {
    let b = body.map(|Json(v)| v).unwrap_or_default();
    let hub_url = if let Some(u) = b.hub_url.filter(|s| !s.trim().is_empty()) {
        u
    } else {
        let snap = state.collector.snapshot().await;
        let preferred_host = if !snap.meta.tailscale_ip.is_empty() {
            snap.meta.tailscale_ip.as_str()
        } else if !snap.meta.lan_ip.is_empty() && snap.meta.lan_ip != "127.0.0.1" {
            snap.meta.lan_ip.as_str()
        } else {
            "127.0.0.1"
        };
        let p = if state.gateway_enabled {
            state.gateway_port
        } else {
            state.port
        };
        format!("http://{preferred_host}:{p}")
    };
    match state
        .fleet
        .create_pairing_token(&state.store, &hub_url, b.ttl_minutes)
    {
        Ok(issued) => (StatusCode::CREATED, Json(json!(issued))).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn nodes_pair_revoke_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Json<Value> {
    let revoked = state.fleet.revoke_pairing_token(&state.store, &id);
    Json(json!({ "revoked": revoked }))
}

async fn nodes_rotate_token_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.fleet.rotate_node_token(&state.store, &id).await {
        Ok(res) => Json(json!(res)).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn nodes_trigger_update_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<UpdateStartBody>>,
) -> Response {
    let ver = body
        .and_then(|Json(b)| b.version)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let params = match ver {
        Some(v) => json!({ "version": v }),
        None => json!({}),
    };
    match state
        .fleet
        .call_node_rpc(&state.store, &id, "trigger_update", params, 15_000)
        .await
    {
        Ok(res) => (StatusCode::ACCEPTED, Json(res)).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn nodes_update_status_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let nodes = state.store.list_paired_nodes().unwrap_or_default();
    let Some(node) = nodes.into_iter().find(|n| n.id == id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Paired node not found" })),
        )
            .into_response();
    };

    let hosts = state.list_managed_hosts().await;
    let live = hosts.iter().find(|h| h.id == id);
    let status = live
        .map(|h| h.status.clone())
        .unwrap_or_else(|| node.status.clone());
    let agent_version = live
        .and_then(|h| h.agent_version.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| node.agent_version.clone());
    let rpc_connected = live.and_then(|h| h.rpc_connected).unwrap_or(false);

    if rpc_connected {
        match state
            .fleet
            .call_node_rpc(&state.store, &id, "get_update_status", json!({}), 4_000)
            .await
        {
            Ok(val) => {
                let job = val.get("job").cloned().unwrap_or(Value::Null);
                return Json(json!({
                    "nodeId": node.id,
                    "nodeName": node.name,
                    "status": status,
                    "agentVersion": agent_version,
                    "rpcConnected": true,
                    "legacyNode": false,
                    "job": job,
                }))
                .into_response();
            }
            Err(err) => {
                let msg = err.to_string();
                if msg.contains("Unsupported RPC method") {
                    // Legacy v1.3.x node: fall back to VictoriaLogs updater entries.
                    let job = query_logs(
                        &state.http,
                        &state.config,
                        &LogQueryParams {
                            host: Some(&node.name),
                            service: Some("updater"),
                            level: None,
                            source_type: None,
                            q: None,
                            since: Some("15m"),
                            limit: Some(5),
                        },
                    )
                    .await
                    .ok()
                    .and_then(|resp| {
                        resp.entries.into_iter().find_map(|entry| {
                            let parsed = serde_json::from_str::<Value>(entry.msg.trim()).ok()?;
                            if parsed.get("phase").is_some() && parsed.get("jobId").is_some() {
                                Some(parsed)
                            } else {
                                None
                            }
                        })
                    })
                    .unwrap_or(Value::Null);

                    return Json(json!({
                        "nodeId": node.id,
                        "nodeName": node.name,
                        "status": status,
                        "agentVersion": agent_version,
                        "rpcConnected": true,
                        "legacyNode": true,
                        "job": job,
                    }))
                    .into_response();
                }

                return Json(json!({
                    "nodeId": node.id,
                    "nodeName": node.name,
                    "status": status,
                    "agentVersion": agent_version,
                    "rpcConnected": false,
                    "legacyNode": false,
                    "job": Value::Null,
                }))
                .into_response();
            }
        }
    }

    Json(json!({
        "nodeId": node.id,
        "nodeName": node.name,
        "status": status,
        "agentVersion": agent_version,
        "rpcConnected": false,
        "legacyNode": false,
        "job": Value::Null,
    }))
    .into_response()
}

async fn nodes_unpair_handler(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let res = state
        .fleet
        .unpair_node(&state.http, &state.config, &state.store, &state.alerts, &id)
        .await;
    if !res.deleted {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Paired node not found" })),
        )
            .into_response();
    }
    Json(json!(res)).into_response()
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
    let mut ver_rx = state.release_watcher.subscribe();
    let mut nodes_rx = state.fleet.subscribe();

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
        let init_ver = state
            .release_watcher
            .get_snapshot(&state.boot_meta, &state.config.data_dir)
            .await;
        let mut last_job_sig = job_signature(init_ver.job.as_ref());
        if tx
            .send(Ok(Event::default()
                .event("version")
                .data(json!(init_ver).to_string())))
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
            tokio::select! {
                _ = tx.closed() => break,
                _ = ticker.tick() => {
                    let ov = state
                        .build_overview(host.as_deref(), range.as_deref())
                        .await;
                    if tx
                        .send(Ok(Event::default().event("overview").data(ov.to_string())))
                        .is_err()
                    {
                        break;
                    }
                    let cur_job = read_update_job_state(&state.config.data_dir);
                    let cur_sig = job_signature(cur_job.as_ref());
                    if cur_sig != last_job_sig {
                        last_job_sig = cur_sig;
                        let snap = state
                            .release_watcher
                            .get_snapshot(&state.boot_meta, &state.config.data_dir)
                            .await;
                        if tx
                            .send(Ok(Event::default()
                                .event("version")
                                .data(json!(snap).to_string())))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                res = ver_rx.recv() => {
                    if matches!(res, Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) {
                        let snap = state
                            .release_watcher
                            .get_snapshot(&state.boot_meta, &state.config.data_dir)
                            .await;
                        last_job_sig = job_signature(snap.job.as_ref());
                        if tx
                            .send(Ok(Event::default()
                                .event("version")
                                .data(json!(snap).to_string())))
                            .is_err()
                        {
                            break;
                        }
                    } else if res.is_err() {
                        break;
                    }
                }
                res = nodes_rx.recv() => {
                    let meta = match res {
                        Ok(ev) => Some(ev.meta),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => None,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    };
                    let mut payload = json!({ "hosts": state.list_managed_hosts().await });
                    if let (Some(obj), Some(Value::Object(m))) = (payload.as_object_mut(), meta) {
                        for (k, v) in m {
                            obj.insert(k, v);
                        }
                    }
                    if tx
                        .send(Ok(Event::default()
                            .event("nodes")
                            .data(payload.to_string())))
                        .is_err()
                    {
                        break;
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

#[derive(Deserialize)]
struct HostOnlyQuery {
    host: Option<String>,
}

async fn containers_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
) -> Json<Value> {
    let host_param = q.host.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(node) = state.fleet.resolve_paired_node(&state.store, host_param) {
        return Json(json!({
            "host": node.name,
            "containers": state.fleet.get_node_containers(&node.id).await,
            "processes": state.fleet.get_node_processes(&node.id).await,
        }));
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
    if let Some(node) = state
        .fleet
        .resolve_paired_node(&state.store, q.host.as_deref())
    {
        let checked_at = state.fleet.get_node_live_checked_at(&node).await;
        let items = state
            .fleet
            .get_node_services_for_range(&state.store, &node, range)
            .await;
        return Json(json!({
            "checkedAt": checked_at,
            "range": range,
            "services": items,
        }));
    }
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
) -> Response {
    let range = normalize_service_range(q.range.as_deref());
    if let Some(node) = state
        .fleet
        .resolve_paired_node(&state.store, q.host.as_deref())
    {
        match state
            .fleet
            .call_node_rpc(
                &state.store,
                &node.id,
                "refresh_services",
                json!({}),
                15_000,
            )
            .await
        {
            Ok(rpc_res) => {
                let checked_at = rpc_res
                    .get("checkedAt")
                    .and_then(|v| v.as_i64())
                    .unwrap_or_else(|| Utc::now().timestamp_millis());
                if let Some(svcs_val) = rpc_res.get("services") {
                    if let Ok(svcs) = serde_json::from_value(svcs_val.clone()) {
                        state
                            .fleet
                            .ingest_telemetry(
                                &state.http,
                                &state.config,
                                &state.store,
                                &state.alerts,
                                &node,
                                NodeTelemetryPayload {
                                    services: Some(svcs),
                                    services_checked_at: Some(checked_at),
                                    ..Default::default()
                                },
                            )
                            .await;
                    }
                }
                let items = state
                    .fleet
                    .get_node_services_for_range(&state.store, &node, range)
                    .await;
                return Json(json!({
                    "checkedAt": checked_at,
                    "range": range,
                    "services": items,
                }))
                .into_response();
            }
            Err(err) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "error": err.to_string() })),
                )
                    .into_response();
            }
        }
    }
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
    .into_response()
}

async fn services_definitions_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
) -> Response {
    if let Some(node) = state
        .fleet
        .resolve_paired_node(&state.store, q.host.as_deref())
    {
        match state
            .fleet
            .call_node_rpc(&state.store, &node.id, "list_services", json!({}), 12_000)
            .await
        {
            Ok(res) => {
                let defs = res
                    .get("definitions")
                    .or_else(|| res.get("services"))
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                return Json(json!({
                    "definitions": defs,
                    "interval_seconds": res.get("interval_seconds"),
                }))
                .into_response();
            }
            Err(err) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({
                        "error": err.to_string(),
                        "definitions": [],
                        "services": [],
                    })),
                )
                    .into_response();
            }
        }
    }
    let defs = state
        .probes
        .definitions_without_source_file(&state.config)
        .await;
    Json(json!({ "definitions": defs })).into_response()
}

async fn services_discover_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
) -> Response {
    if let Some(node) = state
        .fleet
        .resolve_paired_node(&state.store, q.host.as_deref())
    {
        return match state
            .fleet
            .call_node_rpc(
                &state.store,
                &node.id,
                "discover_services",
                json!({}),
                15_000,
            )
            .await
        {
            Ok(res) => Json(res).into_response(),
            Err(err) => (
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "error": err.to_string(),
                    "scannedAt": Utc::now().timestamp_millis(),
                    "candidates": [],
                })),
            )
                .into_response(),
        };
    }
    let blob = state.probes.definitions_blob(&state.config).await;
    Json(discover_local_services(&blob).await).into_response()
}

async fn services_test_handler(
    State(state): State<AppState>,
    Query(q): Query<HostOnlyQuery>,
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
    let host_target = q.host.as_deref().or(def.host.as_deref());
    if let Some(node) = state.fleet.resolve_paired_node(&state.store, host_target) {
        let mut local_def = def;
        local_def.host = Some("local".to_string());
        let params = serde_json::to_value(&local_def).unwrap_or_else(|_| json!({}));
        return match state
            .fleet
            .call_node_rpc(&state.store, &node.id, "test_service", params, 15_000)
            .await
        {
            Ok(res) => Json(res).into_response(),
            Err(err) => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response(),
        };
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
    let host_target = q.host.as_deref().or(def.host.as_deref());
    if let Some(node) = state.fleet.resolve_paired_node(&state.store, host_target) {
        let mut local_def = def;
        local_def.host = Some("local".to_string());
        let params = serde_json::to_value(&local_def).unwrap_or_else(|_| json!({}));
        return match state
            .fleet
            .call_node_rpc(&state.store, &node.id, "upsert_service", params, 15_000)
            .await
        {
            Ok(res) => {
                if let Some(svcs_val) = res.get("services") {
                    if let Ok(svcs) = serde_json::from_value(svcs_val.clone()) {
                        state
                            .fleet
                            .ingest_telemetry(
                                &state.http,
                                &state.config,
                                &state.store,
                                &state.alerts,
                                &node,
                                NodeTelemetryPayload {
                                    services: Some(svcs),
                                    services_checked_at: Some(Utc::now().timestamp_millis()),
                                    ..Default::default()
                                },
                            )
                            .await;
                    }
                }
                let items = state
                    .fleet
                    .get_node_services_for_range(&state.store, &node, range)
                    .await;
                Json(json!({
                    "saved": res.get("saved").cloned().unwrap_or(Value::Null),
                    "range": range,
                    "services": items,
                }))
                .into_response()
            }
            Err(err) => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response(),
        };
    }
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
    if let Some(node) = state
        .fleet
        .resolve_paired_node(&state.store, q.host.as_deref())
    {
        return match state
            .fleet
            .call_node_rpc(
                &state.store,
                &node.id,
                "remove_service",
                json!({ "id": id }),
                15_000,
            )
            .await
        {
            Ok(res) => {
                if res.get("deleted").and_then(|v| v.as_bool()) != Some(true) {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({
                            "error": "仅支持删除子节点 services.d/ 中添加的服务"
                        })),
                    )
                        .into_response();
                }
                if let Some(svcs_val) = res.get("services") {
                    if let Ok(svcs) = serde_json::from_value(svcs_val.clone()) {
                        state
                            .fleet
                            .ingest_telemetry(
                                &state.http,
                                &state.config,
                                &state.store,
                                &state.alerts,
                                &node,
                                NodeTelemetryPayload {
                                    services: Some(svcs),
                                    services_checked_at: Some(Utc::now().timestamp_millis()),
                                    ..Default::default()
                                },
                            )
                            .await;
                    }
                }
                let items = state
                    .fleet
                    .get_node_services_for_range(&state.store, &node, range)
                    .await;
                Json(json!({
                    "deleted": true,
                    "range": range,
                    "services": items,
                }))
                .into_response()
            }
            Err(err) => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response(),
        };
    }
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

fn safe_token_equal(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() || a.len() != b.len() {
        return false;
    }
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

fn authenticate_mcp_bearer(headers: &HeaderMap, cfg: &McpHttpConfig) -> Option<McpScope> {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();
    let (scheme, tok) = auth.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let supplied = tok.trim();
    if safe_token_equal(supplied, &cfg.admin_token) {
        return Some(McpScope::Admin);
    }
    if safe_token_equal(supplied, &cfg.readonly_token) {
        return Some(McpScope::Readonly);
    }
    None
}

async fn mcp_get_handler(State(state): State<AppState>) -> Response {
    let cfg = state.config.load_mcp_http_config();
    if !cfg.enabled {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Remote Streamable HTTP MCP is disabled." })),
        )
            .into_response();
    }
    let mut resp = (
        StatusCode::METHOD_NOT_ALLOWED,
        "Method Not Allowed: use POST /mcp with JSON-RPC 2.0",
    )
        .into_response();
    resp.headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("POST, DELETE"));
    resp
}

async fn mcp_delete_handler(State(state): State<AppState>) -> Response {
    let cfg = state.config.load_mcp_http_config();
    if !cfg.enabled {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Remote Streamable HTTP MCP is disabled." })),
        )
            .into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn mcp_post_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let cfg = state.config.load_mcp_http_config();
    if !cfg.enabled {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": "Remote Streamable HTTP MCP is disabled. Enable it in ~/.config/macmini-monitor/mcp.env."
            })),
        )
            .into_response();
    }
    let Some(scope) = authenticate_mcp_bearer(&headers, &cfg) else {
        let mut resp = (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized: valid Bearer token required for /mcp" })),
        )
            .into_response();
        resp.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"mac-host-monitor-mcp\""),
        );
        return resp;
    };

    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": "Parse error: invalid JSON" }
            })),
        )
            .into_response();
    };

    let ctx = OpsContext {
        config: state.config.clone(),
        store: state.store.clone(),
        http: state.http.clone(),
        collector: Some(Arc::clone(&state.collector)),
        probes: Some(Arc::clone(&state.probes)),
        fleet: Some(Arc::clone(&state.fleet)),
        server_active: true,
    };

    if let Value::Array(items) = parsed {
        let futs = items
            .into_iter()
            .map(|item| process_jsonrpc_message(&ctx, item, scope, true));
        let responses: Vec<Value> = join_all(futs).await.into_iter().flatten().collect();
        if responses.is_empty() {
            return StatusCode::ACCEPTED.into_response();
        }
        return (StatusCode::OK, Json(Value::Array(responses))).into_response();
    }

    match process_jsonrpc_message(&ctx, parsed, scope, true).await {
        Some(resp) => (StatusCode::OK, Json(resp)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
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

    fn make_test_state(dir: &std::path::Path, cfg: AppConfig) -> AppState {
        let meta = BuildMeta {
            version: "2.0.1".into(),
            tag: "v2.0.1".into(),
            commit: "test".into(),
            built_at: "".into(),
            source: "local-build".into(),
        };
        let _ = ensure_hub_local_token(&cfg.data_dir);
        AppState {
            store: MonitorStore::open(&cfg.data_dir).unwrap(),
            collector: LocalCollector::new(),
            probes: ProbeScheduler::new(),
            alerts: AlertEngine::new(),
            fleet: NodeRegistry::new(),
            release_watcher: ReleaseWatcher::new(&cfg.data_dir, &meta),
            config: cfg,
            http: reqwest::Client::new(),
            auth: AuthState::default(),
            boot_meta: meta,
            started_at: Instant::now(),
            web_dir: dir.to_path_buf(),
            port: 8095,
            gateway_enabled: true,
            gateway_port: 8096,
        }
    }

    #[tokio::test]
    async fn node_gateway_isolates_non_node_routes() {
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
        let base = spawn_router(build_node_gateway_router(make_test_state(dir.path(), cfg))).await;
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

        let denied_nodes = client
            .get(format!("{base}/api/nodes"))
            .send()
            .await
            .unwrap();
        assert_eq!(denied_nodes.status(), 404);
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
        let state = make_test_state(dir.path(), cfg);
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

    #[tokio::test]
    async fn internal_ipc_enforces_token_and_readonly_rpc_allowlist() {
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
        let state = make_test_state(dir.path(), cfg.clone());
        let token = ensure_hub_local_token(&cfg.data_dir).unwrap();
        let base = spawn_router(build_management_router(state, &[])).await;
        let client = reqwest::Client::new();

        let no_tok = client
            .get(format!("{base}/api/internal/nodes"))
            .send()
            .await
            .unwrap();
        assert_eq!(no_tok.status(), 401);

        let cf_hdr = client
            .get(format!("{base}/api/internal/nodes"))
            .header("cf-ray", "xyz")
            .header("x-hub-local-token", &token)
            .send()
            .await
            .unwrap();
        assert_eq!(cf_hdr.status(), 403);

        let ok_nodes = client
            .get(format!("{base}/api/internal/nodes"))
            .header("x-hub-local-token", &token)
            .send()
            .await
            .unwrap();
        assert_eq!(ok_nodes.status(), 200);

        let forbidden_rpc = client
            .post(format!("{base}/api/internal/nodes/node-1/rpc"))
            .header("x-hub-local-token", &token)
            .json(&json!({ "method": "upsert_service", "params": {} }))
            .send()
            .await
            .unwrap();
        assert_eq!(forbidden_rpc.status(), 403);
    }

    #[tokio::test]
    async fn streamable_http_mcp_enforces_tokens_scopes_and_batch() {
        let dir = tempfile::tempdir().unwrap();
        let mcp_file = dir.path().join("mcp.env");
        let cfg = AppConfig {
            config_dir: dir.path().to_path_buf(),
            data_dir: dir.path().join("data"),
            node_env_file: dir.path().join("node.env"),
            access_env_file: dir.path().join("access.env"),
            mcp_env_file: mcp_file.clone(),
            alerts_env_file: dir.path().join("alerts.env"),
            services_config_file: None,
            services_d_dir: dir.path().join("services.d"),
            victoria_logs_url: "http://127.0.0.1:9".into(),
            beszel_db_path: dir.path().join("beszel.db"),
        };
        let state = make_test_state(dir.path(), cfg);
        let base = spawn_router(build_management_router(state, &[])).await;
        let client = reqwest::Client::new();

        // Disabled by default -> 404
        let off = client
            .post(format!("{base}/mcp"))
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
            .send()
            .await
            .unwrap();
        assert_eq!(off.status(), 404);

        // Enable admin & readonly tokens dynamically via mcp.env
        std::fs::write(
            &mcp_file,
            "MCP_HTTP_ENABLED=true\nMCP_API_TOKEN=adm_secret_123456\nMCP_READONLY_TOKEN=ro_secret_123456\n",
        )
        .unwrap();

        let get_res = client.get(format!("{base}/mcp")).send().await.unwrap();
        assert_eq!(get_res.status(), 405);
        assert_eq!(
            get_res.headers().get("allow").unwrap().to_str().unwrap(),
            "POST, DELETE"
        );

        let del_res = client.delete(format!("{base}/mcp")).send().await.unwrap();
        assert_eq!(del_res.status(), 204);

        let unauth = client
            .post(format!("{base}/mcp"))
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        let bad_json = client
            .post(format!("{base}/mcp"))
            .bearer_auth("ro_secret_123456")
            .body("{not-json")
            .send()
            .await
            .unwrap();
        assert_eq!(bad_json.status(), 400);
        let bj: Value = bad_json.json().await.unwrap();
        assert_eq!(bj["error"]["code"], -32700);

        // Notification -> 202
        let notif = client
            .post(format!("{base}/mcp"))
            .bearer_auth("ro_secret_123456")
            .json(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .send()
            .await
            .unwrap();
        assert_eq!(notif.status(), 202);

        // Readonly batch: tools/list (15) + blocked write (-32003) + notification omitted
        let batch = client
            .post(format!("{base}/mcp"))
            .bearer_auth("ro_secret_123456")
            .json(&json!([
                { "jsonrpc": "2.0", "id": 1, "method": "tools/list" },
                { "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "update_alert_rule", "arguments": { "id": "cpu_high" } } },
                { "jsonrpc": "2.0", "method": "notifications/initialized" }
            ]))
            .send()
            .await
            .unwrap();
        assert_eq!(batch.status(), 200);
        let b_arr: Vec<Value> = batch.json().await.unwrap();
        assert_eq!(b_arr.len(), 2);
        assert_eq!(b_arr[0]["result"]["tools"].as_array().unwrap().len(), 15);
        assert_eq!(b_arr[1]["error"]["code"], -32003);

        // Admin: 20 tools + remote mutation guardrail (-32003)
        let adm_tools = client
            .post(format!("{base}/mcp"))
            .bearer_auth("adm_secret_123456")
            .json(&json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }))
            .send()
            .await
            .unwrap();
        assert_eq!(adm_tools.status(), 200);
        let at: Value = adm_tools.json().await.unwrap();
        assert_eq!(at["result"]["tools"].as_array().unwrap().len(), 20);

        let adm_remote = client
            .post(format!("{base}/mcp"))
            .bearer_auth("adm_secret_123456")
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "remove_service", "arguments": { "id": "x", "host": "sub-mac" } }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(adm_remote.status(), 200);
        let ar: Value = adm_remote.json().await.unwrap();
        assert_eq!(ar["error"]["code"], -32003);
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
        let state = make_test_state(dir.path(), cfg);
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

    #[tokio::test]
    async fn node_update_status_route_handles_unknown_and_paired_nodes() {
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
        let state = make_test_state(dir.path(), cfg.clone());
        let issued = state
            .fleet
            .create_pairing_token(&state.store, "http://127.0.0.1:8096", Some(15))
            .unwrap();
        let paired = state
            .fleet
            .complete_pairing(
                &cfg,
                &state.store,
                CompletePairingInput {
                    token: issued.code,
                    name: Some("air-test".into()),
                    agent_version: Some("v1.3.1".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let base = spawn_router(build_management_router(state, &[])).await;
        let client = reqwest::Client::new();

        let missing = client
            .get(format!("{base}/api/nodes/nonexistent/update-status"))
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), 404);

        let ok_res = client
            .get(format!("{base}/api/nodes/{}/update-status", paired.node_id))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_res.status(), 200);
        let body: Value = ok_res.json().await.unwrap();
        assert_eq!(body["nodeId"], paired.node_id);
        assert_eq!(body["nodeName"], "air-test");
        assert_eq!(body["agentVersion"], "v1.3.1");
        assert_eq!(body["rpcConnected"], false);
        assert_eq!(body["legacyNode"], false);
        assert!(body["job"].is_null());
    }
}
