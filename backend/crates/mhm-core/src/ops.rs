use anyhow::{anyhow, Result};
use chrono::Utc;
use regex::Regex;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::process::Command;

use crate::alerts::{dispatch_notification, get_alert_channels_status, DispatchNotificationOpts};
use crate::beszel::{
    get_beszel_containers, get_beszel_history, get_beszel_latest_stats, get_local_host_name,
    list_beszel_hosts,
};
use crate::config::{detect_docker_socket, expand_home, should_skip_launchd, AppConfig};
use crate::fleet::{query_hub_internal, NodeRegistry};
use crate::logs::{list_log_hosts, list_log_services, query_logs, LogQueryParams};
use crate::models::{AlertRulePatch, HostSummary, ServiceStatusSnapshot};
use crate::probes::{
    format_service_overview_item, normalize_service_range, probe_all_read_only, ProbeScheduler,
};
use crate::store::MonitorStore;
use crate::telemetry::{
    find_executable, sample_all_host_processes, sample_docker_containers, sample_one_shot_basics,
    HostProcess, LocalCollector, NativeContainerRow,
};
use crate::version::get_build_meta;

pub const READONLY_NODE_RPC_METHODS: &[&str] = &[
    "discover_services",
    "list_services",
    "get_doctor",
    "list_log_sources",
    "check_updates",
    "list_workloads",
];

static LAUNCHCTL_PID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bpid\s*=\s*(\d+)").unwrap());
static NON_SLUG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9_]+").unwrap());

#[derive(Clone)]
pub struct OpsContext {
    pub config: AppConfig,
    pub store: MonitorStore,
    pub http: reqwest::Client,
    pub collector: Option<Arc<LocalCollector>>,
    pub probes: Option<Arc<ProbeScheduler>>,
    pub fleet: Option<Arc<NodeRegistry>>,
    pub server_active: bool,
}

impl OpsContext {
    pub fn standalone(config: AppConfig, store: MonitorStore) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_default();
        Self {
            config,
            store,
            http,
            collector: None,
            probes: None,
            fleet: None,
            server_active: false,
        }
    }
}

pub fn safe_slug(raw: &str) -> String {
    let lower = raw.to_lowercase();
    let replaced = NON_SLUG_RE.replace_all(&lower, "_");
    let trimmed = replaced.trim_matches('_');
    let out: String = trimmed.chars().take(40).collect();
    if out.is_empty() {
        "svc".to_string()
    } else {
        out
    }
}

fn round1(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    (v * 100.0).round() / 100.0
}

fn mask_tail(val: Option<&str>) -> Option<String> {
    let s = val?.trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with('*') {
        return Some(s.to_string());
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 4 {
        return Some("****".to_string());
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    Some(format!("***{tail}"))
}

fn platform_slug() -> String {
    let os = std::env::consts::OS;
    let os_norm = if os == "macos" { "darwin" } else { os };
    let arch = std::env::consts::ARCH;
    let arch_norm = match arch {
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os_norm}/{arch_norm}")
}

fn current_uid() -> u32 {
    unsafe { libc::getuid() }
}

// ==================== FLEET IPC HELPERS ====================

pub async fn get_managed_hosts(ctx: &OpsContext) -> Vec<HostSummary> {
    if ctx.server_active {
        if let (Some(fleet), Some(col)) = (&ctx.fleet, &ctx.collector) {
            let boot = get_build_meta(&ctx.config.data_dir);
            return fleet
                .list_managed_hosts(&ctx.config, &ctx.store, col, &boot)
                .await;
        }
    }
    if let Ok(Some(ipc)) = query_hub_internal(
        &ctx.config,
        &ctx.http,
        "/api/internal/nodes",
        "GET",
        None,
        4000,
    )
    .await
    {
        if let Some(arr) = ipc.get("hosts").cloned() {
            if let Ok(hosts) = serde_json::from_value::<Vec<HostSummary>>(arr) {
                return hosts;
            }
        }
    }
    let fleet = ctx.fleet.clone().unwrap_or_else(NodeRegistry::new);
    let col = match &ctx.collector {
        Some(c) => Arc::clone(c),
        None => {
            let c = LocalCollector::new();
            c.refresh_meta().await;
            c
        }
    };
    let boot = get_build_meta(&ctx.config.data_dir);
    fleet
        .list_managed_hosts(&ctx.config, &ctx.store, &col, &boot)
        .await
}

pub async fn resolve_paired_node(ctx: &OpsContext, host: Option<&str>) -> Option<HostSummary> {
    let q = host?.trim().to_lowercase();
    if q.is_empty() || q == "local" || q == "all" {
        return None;
    }
    let hosts = get_managed_hosts(ctx).await;
    hosts.into_iter().find(|h| {
        h.source.as_deref() == Some("paired")
            && (h.id.to_lowercase() == q || h.name.to_lowercase() == q)
    })
}

pub async fn call_readonly_node_rpc(
    ctx: &OpsContext,
    node_id: &str,
    method: &str,
    params: Value,
) -> Result<Value> {
    if !READONLY_NODE_RPC_METHODS.contains(&method) {
        return Err(anyhow!(
            "Forbidden: RPC method \"{method}\" is not allowed on read-only IPC"
        ));
    }
    if ctx.server_active {
        if let Some(fleet) = &ctx.fleet {
            return fleet
                .call_node_rpc(&ctx.store, node_id, method, params, 15_000)
                .await;
        }
    }
    let path = format!("/api/internal/nodes/{}/rpc", urlencoding::encode(node_id));
    let body = json!({ "method": method, "params": params });
    let resp = query_hub_internal(&ctx.config, &ctx.http, &path, "POST", Some(&body), 18_000)
        .await?
        .ok_or_else(|| {
            anyhow!("Hub internal IPC unavailable (ensure local.monitor.web is running on Hub)")
        })?;
    if resp.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let msg = resp
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Remote RPC failed");
        return Err(anyhow!("{msg}"));
    }
    Ok(resp.get("result").cloned().unwrap_or(Value::Null))
}

// ==================== HOST METRICS & TRENDS ====================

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

fn format_paired_overview_as_metrics(
    ov: &Value,
    all_hosts: &[HostSummary],
    range: &str,
    include_series: bool,
) -> Value {
    let chart = ov
        .get("history")
        .or_else(|| ov.get("chartSeries"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let cpus: Vec<f64> = chart
        .iter()
        .map(|p| p["cpu"].as_f64().unwrap_or(0.0))
        .collect();
    let mems: Vec<f64> = chart
        .iter()
        .map(|p| p["mem"].as_f64().unwrap_or(0.0))
        .collect();
    let gpus: Vec<f64> = chart
        .iter()
        .map(|p| p["gpu"].as_f64().unwrap_or(0.0))
        .collect();
    let temps: Vec<f64> = chart
        .iter()
        .map(|p| p["temp"].as_f64().unwrap_or(0.0))
        .filter(|&t| t > 0.0)
        .collect();
    let powers: Vec<f64> = chart
        .iter()
        .map(|p| p["sysPower"].as_f64().unwrap_or(0.0))
        .filter(|&w| w > 0.0)
        .collect();

    let mut trend = json!({
        "range": range,
        "samples": chart.len(),
        "avgCpuPct": round1(avg(&cpus)),
        "peakCpuPct": round1(max_val(&cpus)),
        "avgMemPct": round1(avg(&mems)),
        "peakMemPct": round1(max_val(&mems)),
        "avgGpuPct": round1(avg(&gpus)),
        "peakTempC": round1(max_val(&temps)),
    });
    if !powers.is_empty() {
        trend["avgSysPowerW"] = json!(round1(avg(&powers)));
        trend["peakSysPowerW"] = json!(round1(max_val(&powers)));
    }
    if include_series && !chart.is_empty() {
        let step = chart.len().div_ceil(24).max(1);
        let series: Vec<Value> = chart
            .iter()
            .enumerate()
            .filter(|(i, _)| i % step == 0 || *i == chart.len() - 1)
            .map(|(_, p)| {
                let ts_ms = p["ts"].as_i64().unwrap_or(0);
                let ts_iso = chrono::DateTime::from_timestamp_millis(ts_ms)
                    .map(|d| d.to_rfc3339())
                    .unwrap_or_default();
                json!({
                    "ts": ts_iso,
                    "cpu": round1(p["cpu"].as_f64().unwrap_or(0.0)),
                    "mem": round1(p["mem"].as_f64().unwrap_or(0.0)),
                    "gpu": round1(p["gpu"].as_f64().unwrap_or(0.0)),
                    "temp": round1(p["temp"].as_f64().unwrap_or(0.0)),
                })
            })
            .collect();
        trend["series"] = json!(series);
    }

    let now_ms = Utc::now().timestamp_millis();
    let ov_ts = ov["ts"].as_i64().unwrap_or(now_ms);
    let sys_w = ov["power"]["sysW"].as_f64().unwrap_or(0.0);
    let chip_w = ov["power"]["chipW"].as_f64().unwrap_or(0.0);
    let power_val = if sys_w > 0.0 || chip_w > 0.0 {
        json!({ "sysW": round2(sys_w), "chipW": round2(chip_w) })
    } else {
        Value::Null
    };
    let cpu_temp = ov["thermal"]["cpuAvg"].as_f64().unwrap_or(0.0);
    let gpu_temp = ov["thermal"]["gpuAvg"].as_f64().unwrap_or(0.0);
    let hottest: Vec<Value> = ov["thermal"]["sensors"]
        .as_array()
        .map(|a| a.iter().take(5).cloned().collect())
        .unwrap_or_default();
    let load_avg: Vec<f64> = ov["cpu"]["loadAvg"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|v| round2(v.as_f64().unwrap_or(0.0)))
                .collect()
        })
        .unwrap_or_else(|| vec![0.0, 0.0, 0.0]);

    json!({
        "ts": ov_ts,
        "availableHosts": host_summary_brief(all_hosts),
        "host": {
            "id": ov["host"]["id"].as_str().unwrap_or(""),
            "name": ov["host"]["name"].as_str().unwrap_or(""),
            "status": ov["host"]["status"].as_str().unwrap_or("off"),
            "isLocal": false,
            "cores": ov["host"]["meta"]["coreCount"].as_i64().unwrap_or(0),
            "uptimeSec": ov["host"]["uptimeSec"].as_f64().unwrap_or(0.0).round() as u64,
        },
        "current": {
            "cpuPct": round1(ov["cpu"]["pct"].as_f64().unwrap_or(0.0)),
            "loadAvg": load_avg,
            "memory": {
                "usedGb": round1(ov["memory"]["usedGb"].as_f64().unwrap_or(0.0)),
                "totalGb": round1(ov["memory"]["totalGb"].as_f64().unwrap_or(0.0)),
                "usedPct": round1(ov["memory"]["pct"].as_f64().unwrap_or(0.0)),
                "pressurePct": ov["memory"]["pressurePct"],
                "swapUsedGb": round2(ov["memory"]["swapUsedGb"].as_f64().unwrap_or(0.0)),
                "swapTotalGb": round2(ov["memory"]["swapTotalGb"].as_f64().unwrap_or(0.0)),
            },
            "gpu": {
                "pct": round1(ov["gpu"]["pct"].as_f64().unwrap_or(0.0)),
                "powerW": round2(ov["gpu"]["powerW"].as_f64().unwrap_or(0.0)),
            },
            "power": power_val,
            "thermal": {
                "cpuTempC": if cpu_temp > 0.0 { json!(round1(cpu_temp)) } else { Value::Null },
                "gpuTempC": if gpu_temp > 0.0 { json!(round1(gpu_temp)) } else { Value::Null },
                "maxTempC": round1(ov["thermal"]["maxTemp"].as_f64().unwrap_or(0.0)),
                "fanRpm": ov["thermal"]["fanRpm"],
                "hottestSensors": hottest,
            },
            "disk": {
                "usedGb": round1(ov["disk"]["usedGb"].as_f64().unwrap_or(0.0)),
                "totalGb": round1(ov["disk"]["totalGb"].as_f64().unwrap_or(0.0)),
                "usedPct": round1(ov["disk"]["pct"].as_f64().unwrap_or(0.0)),
                "readMBs": round2(ov["disk"]["readMb"].as_f64().unwrap_or(0.0)),
                "writeMBs": round2(ov["disk"]["writeMb"].as_f64().unwrap_or(0.0)),
            },
            "network": {
                "inMBs": round2(ov["network"]["inMb"].as_f64().unwrap_or(0.0)),
                "outMBs": round2(ov["network"]["outMb"].as_f64().unwrap_or(0.0)),
            },
            "sampleAgeSec": ((now_ms - ov_ts).max(0) / 1000),
        },
        "trend": trend,
    })
}

pub async fn get_host_metrics(
    ctx: &OpsContext,
    host: Option<&str>,
    range: &str,
    include_series: bool,
) -> Value {
    let norm_range = normalize_service_range(Some(range));
    let all_hosts = get_managed_hosts(ctx).await;
    if let Some(paired) = resolve_paired_node(ctx, host).await {
        let mut ov_opt: Option<Value> = None;
        if ctx.server_active {
            if let Some(fleet) = &ctx.fleet {
                if let Some(row) = fleet.resolve_paired_node(&ctx.store, Some(&paired.id)) {
                    ov_opt = Some(
                        fleet
                            .build_paired_node_overview(&ctx.store, &row, Some(norm_range))
                            .await,
                    );
                }
            }
        } else {
            let api_path = format!(
                "/api/internal/nodes/overview?host={}&range={}",
                urlencoding::encode(&paired.name),
                urlencoding::encode(norm_range)
            );
            ov_opt = query_hub_internal(&ctx.config, &ctx.http, &api_path, "GET", None, 4000)
                .await
                .ok()
                .flatten();
            if ov_opt.is_none() {
                let fleet = NodeRegistry::new();
                if let Some(row) = fleet.resolve_paired_node(&ctx.store, Some(&paired.id)) {
                    ov_opt = Some(
                        fleet
                            .build_paired_node_overview(&ctx.store, &row, Some(norm_range))
                            .await,
                    );
                }
            }
        }
        if let Some(ov) = ov_opt {
            return format_paired_overview_as_metrics(&ov, &all_hosts, norm_range, include_series);
        }
    }

    let beszel_hosts = list_beszel_hosts(&ctx.config);
    let fallback_local_name = get_local_host_name(&ctx.config);
    let selected = host
        .and_then(|hp| {
            beszel_hosts
                .iter()
                .find(|h| h.name == hp || h.id == hp)
                .cloned()
        })
        .or_else(|| beszel_hosts.iter().find(|h| h.is_local).cloned())
        .or_else(|| beszel_hosts.first().cloned());

    let (sel_id, sel_name, sel_status, sel_is_local, sel_info) = match selected {
        Some(b) => {
            let st = match b.status.trim().to_lowercase().as_str() {
                "up" | "online" => "up",
                _ => "off",
            };
            (b.id, b.name, st.to_string(), b.is_local, b.info)
        }
        None => (
            "local".to_string(),
            fallback_local_name,
            "up".to_string(),
            true,
            json!({}),
        ),
    };

    let beszel_latest = if sel_id != "local" {
        get_beszel_latest_stats(&ctx.config, &sel_id)
    } else {
        None
    };
    let beszel_history = if sel_id != "local" {
        get_beszel_history(&ctx.config, &sel_id, norm_range)
    } else {
        Vec::new()
    };
    let macmon_latest = if sel_is_local {
        ctx.store.get_latest_macmon_sample(&sel_name).ok().flatten()
    } else {
        None
    };

    let (snap_opt, one_shot_opt) = match &ctx.collector {
        Some(c) => (Some(c.snapshot().await), None),
        None => (
            None,
            if sel_is_local {
                Some(sample_one_shot_basics().await)
            } else {
                None
            },
        ),
    };

    let macmon_rows = if sel_is_local {
        let helper = LocalCollector::new();
        helper.get_macmon_history(&ctx.config, &ctx.store, norm_range, Some(&sel_name))
    } else {
        Vec::new()
    };

    let live_mac = if sel_is_local {
        snap_opt.as_ref().and_then(|s| s.latest.as_ref())
    } else {
        None
    };
    let cpu_fb = if sel_is_local {
        snap_opt
            .as_ref()
            .and_then(|s| s.cpu_breakdown_fallback.as_ref())
    } else {
        None
    };

    let cpu_pct = round1(
        live_mac
            .map(|m| m.cpu_active_ratio.unwrap_or(m.cpu_usage_pct) * 100.0)
            .or_else(|| cpu_fb.map(|f| f.pct))
            .or_else(|| macmon_latest.as_ref().map(|r| r.cpu_pct))
            .or_else(|| {
                beszel_latest
                    .as_ref()
                    .and_then(|v| v.get("cpu"))
                    .and_then(|v| v.as_f64())
            })
            .unwrap_or(0.0),
    );

    let gib = 1024_f64.powi(3);
    let local_mem_total_gb = snap_opt
        .as_ref()
        .map(|s| s.meta.memory_gb)
        .filter(|&g| g > 0.0)
        .unwrap_or_else(|| {
            // Query hw.memsize fallback synchronously via sysctl if standalone
            std::process::Command::new("sysctl")
                .args(["-n", "hw.memsize"])
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|s| s.trim().parse::<f64>().ok())
                .map(|b| round1(b / gib))
                .unwrap_or(0.0)
        });
    let ram_total_gb = round1(
        beszel_latest
            .as_ref()
            .and_then(|v| v.get("m"))
            .and_then(|v| v.as_f64())
            .unwrap_or(local_mem_total_gb),
    );

    let mem_bd = if sel_is_local {
        snap_opt
            .as_ref()
            .map(|s| &s.mem_breakdown)
            .or_else(|| one_shot_opt.as_ref().map(|(_, m, _, _)| m))
    } else {
        None
    };
    let ram_used_gb = round1(
        beszel_latest
            .as_ref()
            .and_then(|v| v.get("mu"))
            .and_then(|v| v.as_f64())
            .or_else(|| {
                live_mac
                    .map(|m| m.memory.ram_usage / gib)
                    .filter(|&v| v > 0.0)
            })
            .or_else(|| {
                mem_bd
                    .map(|b| b.app_gb + b.wired_gb + b.compressed_gb)
                    .filter(|&v| v > 0.0)
            })
            .or_else(|| {
                macmon_latest
                    .as_ref()
                    .map(|r| (ram_total_gb * r.mem_pct) / 100.0)
                    .filter(|_| ram_total_gb > 0.0)
            })
            .unwrap_or(0.0),
    );
    let ram_pct = round1(
        beszel_latest
            .as_ref()
            .and_then(|v| v.get("mp"))
            .and_then(|v| v.as_f64())
            .or_else(|| macmon_latest.as_ref().map(|r| r.mem_pct))
            .unwrap_or_else(|| {
                if ram_total_gb > 0.0 {
                    (ram_used_gb / ram_total_gb) * 100.0
                } else {
                    0.0
                }
            }),
    );

    let gpu_beszel = beszel_latest
        .as_ref()
        .and_then(|v| v.get("g"))
        .and_then(|v| v.as_object())
        .and_then(|m| m.values().next());
    let gpu_pct = round1(
        macmon_latest
            .as_ref()
            .map(|r| r.gpu_pct)
            .or_else(|| gpu_beszel.and_then(|g| g.get("u")).and_then(|v| v.as_f64()))
            .unwrap_or(0.0),
    );

    let mut sensor_entries: Vec<(String, f64)> = beszel_latest
        .as_ref()
        .and_then(|v| v.get("t"))
        .and_then(|v| v.as_object())
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| Some((k.clone(), round1(v.as_f64()?))))
                .collect()
        })
        .unwrap_or_default();
    sensor_entries.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let max_temp_c = round1(
        sensor_entries
            .iter()
            .map(|s| s.1)
            .chain(macmon_latest.as_ref().map(|r| r.cpu_temp))
            .chain(macmon_latest.as_ref().map(|r| r.gpu_temp))
            .fold(0.0_f64, f64::max),
    );

    let series_src: Vec<(i64, f64, f64, f64, f64, f64)> = if sel_is_local && macmon_rows.len() >= 2
    {
        macmon_rows
            .into_iter()
            .map(|r| {
                (
                    r.ts,
                    r.cpu_pct,
                    r.mem_pct,
                    r.gpu_pct,
                    r.cpu_temp.max(r.gpu_temp),
                    r.sys_power,
                )
            })
            .collect()
    } else {
        beszel_history
            .into_iter()
            .map(|p| (p.ts, p.cpu, p.mem, p.gpu, p.temp, 0.0))
            .collect()
    };

    let cpus: Vec<f64> = series_src.iter().map(|p| p.1).collect();
    let mems: Vec<f64> = series_src.iter().map(|p| p.2).collect();
    let gpus: Vec<f64> = series_src.iter().map(|p| p.3).collect();
    let temps: Vec<f64> = series_src
        .iter()
        .map(|p| p.4)
        .filter(|&t| t > 0.0)
        .collect();
    let powers: Vec<f64> = series_src
        .iter()
        .map(|p| p.5)
        .filter(|&w| w > 0.0)
        .collect();

    let mut trend = json!({
        "range": norm_range,
        "samples": series_src.len(),
        "avgCpuPct": round1(avg(&cpus)),
        "peakCpuPct": round1(max_val(&cpus)),
        "avgMemPct": round1(avg(&mems)),
        "peakMemPct": round1(max_val(&mems)),
        "avgGpuPct": round1(avg(&gpus)),
        "peakTempC": round1(max_val(&temps)),
    });
    if !powers.is_empty() {
        trend["avgSysPowerW"] = json!(round1(avg(&powers)));
        trend["peakSysPowerW"] = json!(round1(max_val(&powers)));
    }
    if include_series && !series_src.is_empty() {
        let step = series_src.len().div_ceil(24).max(1);
        let series: Vec<Value> = series_src
            .iter()
            .enumerate()
            .filter(|(i, _)| i % step == 0 || *i == series_src.len() - 1)
            .map(|(_, p)| {
                let ts_iso = chrono::DateTime::from_timestamp_millis(p.0)
                    .map(|d| d.to_rfc3339())
                    .unwrap_or_default();
                json!({
                    "ts": ts_iso,
                    "cpu": round1(p.1),
                    "mem": round1(p.2),
                    "gpu": round1(p.3),
                    "temp": round1(p.4),
                })
            })
            .collect();
        trend["series"] = json!(series);
    }

    let disk_native = snap_opt
        .as_ref()
        .map(|s| &s.disk_stats)
        .or_else(|| one_shot_opt.as_ref().map(|(d, _, _, _)| d));
    let (disk_used_gb, disk_total_gb, disk_pct) =
        if sel_is_local && disk_native.map(|d| d.total_gb > 0.0).unwrap_or(false) {
            let d = disk_native.unwrap();
            (d.used_gb, d.total_gb, d.pct)
        } else {
            (
                beszel_latest
                    .as_ref()
                    .and_then(|v| v.get("du"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0),
                beszel_latest
                    .as_ref()
                    .and_then(|v| v.get("d"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0),
                beszel_latest
                    .as_ref()
                    .and_then(|v| v.get("dp"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0),
            )
        };

    let (fallback_net_in, fallback_net_out): (f64, f64) = if sel_is_local {
        snap_opt
            .as_ref()
            .map(|s| {
                (
                    s.net_interfaces.iter().map(|i| i.rx_rate_mb).sum(),
                    s.net_interfaces.iter().map(|i| i.tx_rate_mb).sum(),
                )
            })
            .unwrap_or((0.0, 0.0))
    } else {
        (0.0, 0.0)
    };

    let load_avg: Vec<f64> = beszel_latest
        .as_ref()
        .and_then(|v| v.get("la"))
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .map(|v| round2(v.as_f64().unwrap_or(0.0)))
                .collect()
        })
        .unwrap_or_else(|| {
            if let Some(s) = &snap_opt {
                s.load_avg.iter().map(|&v| round2(v)).collect()
            } else if let Some((_, _, la, _)) = &one_shot_opt {
                la.iter().map(|&v| round2(v)).collect()
            } else {
                vec![0.0, 0.0, 0.0]
            }
        });

    let cores = sel_info
        .get("c")
        .and_then(|v| v.as_i64())
        .unwrap_or_else(|| {
            if sel_is_local {
                std::thread::available_parallelism()
                    .map(|n| n.get() as i64)
                    .unwrap_or(0)
            } else {
                0
            }
        });
    let uptime_sec = sel_info
        .get("u")
        .and_then(|v| v.as_u64())
        .or_else(|| live_mac.map(|m| m.uptime.round() as u64))
        .or_else(|| one_shot_opt.as_ref().map(|(_, _, _, u)| *u))
        .unwrap_or(0);

    let now_ms = Utc::now().timestamp_millis();
    let sample_age = macmon_latest
        .as_ref()
        .map(|r| json!(((now_ms - r.ts).max(0)) / 1000))
        .unwrap_or(Value::Null);

    let hottest: Vec<Value> = sensor_entries
        .into_iter()
        .take(5)
        .map(|(n, t)| json!({ "name": n, "temp": t }))
        .collect();

    json!({
        "ts": now_ms,
        "availableHosts": host_summary_brief(&all_hosts),
        "host": {
            "id": sel_id,
            "name": sel_name,
            "status": sel_status,
            "isLocal": sel_is_local,
            "cores": cores,
            "uptimeSec": uptime_sec,
        },
        "current": {
            "cpuPct": cpu_pct,
            "loadAvg": load_avg,
            "memory": {
                "usedGb": ram_used_gb,
                "totalGb": ram_total_gb,
                "usedPct": ram_pct,
                "pressurePct": macmon_latest.as_ref().map(|r| json!(r.mem_pressure)).unwrap_or(Value::Null),
                "swapUsedGb": round2(beszel_latest.as_ref().and_then(|v| v.get("su")).and_then(|v| v.as_f64()).unwrap_or(0.0)),
                "swapTotalGb": round2(beszel_latest.as_ref().and_then(|v| v.get("s")).and_then(|v| v.as_f64()).unwrap_or(0.0)),
            },
            "gpu": {
                "pct": gpu_pct,
                "powerW": round2(gpu_beszel.and_then(|g| g.get("p")).and_then(|v| v.as_f64()).unwrap_or(0.0)),
            },
            "power": macmon_latest.as_ref().map(|r| json!({
                "sysW": round2(r.sys_power),
                "chipW": round2(r.chip_power),
            })).unwrap_or(Value::Null),
            "thermal": {
                "cpuTempC": macmon_latest.as_ref().map(|r| json!(round1(r.cpu_temp))).unwrap_or(Value::Null),
                "gpuTempC": macmon_latest.as_ref().map(|r| json!(round1(r.gpu_temp))).unwrap_or(Value::Null),
                "maxTempC": max_temp_c,
                "fanRpm": macmon_latest.as_ref().map(|r| json!(r.fan_rpm)).unwrap_or(Value::Null),
                "hottestSensors": hottest,
            },
            "disk": {
                "usedGb": round1(disk_used_gb),
                "totalGb": round1(disk_total_gb),
                "usedPct": round1(disk_pct),
                "readMBs": round2(
                    macmon_latest
                        .as_ref()
                        .map(|r| r.disk_read_mb)
                        .or_else(|| beszel_latest.as_ref().and_then(|v| v.get("dios")).and_then(|a| a.get(0)).and_then(|v| v.as_f64()))
                        .unwrap_or(0.0)
                ),
                "writeMBs": round2(
                    macmon_latest
                        .as_ref()
                        .map(|r| r.disk_write_mb)
                        .or_else(|| beszel_latest.as_ref().and_then(|v| v.get("dios")).and_then(|a| a.get(1)).and_then(|v| v.as_f64()))
                        .unwrap_or(0.0)
                ),
            },
            "network": {
                "inMBs": round2(
                    macmon_latest
                        .as_ref()
                        .map(|r| r.net_in_mb)
                        .unwrap_or_else(|| {
                            if fallback_net_in > 0.0 {
                                fallback_net_in
                            } else {
                                beszel_latest.as_ref().and_then(|v| v.get("nr")).and_then(|v| v.as_f64()).unwrap_or(0.0)
                            }
                        })
                ),
                "outMBs": round2(
                    macmon_latest
                        .as_ref()
                        .map(|r| r.net_out_mb)
                        .unwrap_or_else(|| {
                            if fallback_net_out > 0.0 {
                                fallback_net_out
                            } else {
                                beszel_latest.as_ref().and_then(|v| v.get("ns")).and_then(|v| v.as_f64()).unwrap_or(0.0)
                            }
                        })
                ),
            },
            "sampleAgeSec": sample_age,
        },
        "trend": trend,
    })
}

// ==================== WORKLOADS ====================

pub async fn list_workloads(
    ctx: &OpsContext,
    host: Option<&str>,
    kind: &str,
    sort_by: &str,
    query: Option<&str>,
    limit: usize,
) -> Value {
    let norm_kind = match kind {
        "containers" | "processes" => kind,
        _ => "all",
    };
    let norm_sort = if sort_by == "memory" || sort_by == "mem" {
        "memory"
    } else {
        "cpu"
    };
    let lim = limit.clamp(1, 50);
    let q = query.unwrap_or("").trim().to_lowercase();

    let mut containers: Vec<NativeContainerRow> = Vec::new();
    let mut processes: Vec<HostProcess> = Vec::new();
    let target_name: String;

    if let Some(paired) = resolve_paired_node(ctx, host).await {
        target_name = paired.name.clone();
        if ctx.server_active {
            if let Some(fleet) = &ctx.fleet {
                if norm_kind == "all" || norm_kind == "containers" {
                    containers = fleet.get_node_containers(&paired.id).await;
                }
                if norm_kind == "all" || norm_kind == "processes" {
                    processes = fleet.get_node_processes(&paired.id).await;
                }
            }
        } else {
            let api_path = format!(
                "/api/internal/nodes/workloads?host={}",
                urlencoding::encode(&paired.name)
            );
            if let Ok(Some(ipc)) =
                query_hub_internal(&ctx.config, &ctx.http, &api_path, "GET", None, 4000).await
            {
                if norm_kind == "all" || norm_kind == "containers" {
                    if let Some(arr) = ipc.get("containers") {
                        containers = serde_json::from_value(arr.clone()).unwrap_or_default();
                    }
                }
                if norm_kind == "all" || norm_kind == "processes" {
                    if let Some(arr) = ipc.get("processes") {
                        processes = serde_json::from_value(arr.clone()).unwrap_or_default();
                    }
                }
            }
        }
    } else {
        let beszel_hosts = list_beszel_hosts(&ctx.config);
        let target = host
            .and_then(|hp| beszel_hosts.iter().find(|h| h.name == hp || h.id == hp))
            .or_else(|| beszel_hosts.iter().find(|h| h.is_local))
            .or_else(|| beszel_hosts.first());
        let is_local = target.map(|h| h.is_local).unwrap_or(true);
        target_name = target
            .map(|h| h.name.clone())
            .unwrap_or_else(|| get_local_host_name(&ctx.config));

        if norm_kind == "all" || norm_kind == "containers" {
            let b_ctrs = target
                .map(|h| get_beszel_containers(&ctx.config, &h.id))
                .unwrap_or_default();
            if !b_ctrs.is_empty() {
                containers = b_ctrs
                    .into_iter()
                    .map(|c| NativeContainerRow {
                        id: c.id,
                        name: c.name,
                        image: c.image,
                        status: c.status,
                        health: c.health,
                        cpu: c.cpu,
                        memory: c.memory,
                        net: c.net,
                        updated: c.updated,
                    })
                    .collect();
            } else if is_local {
                if let Some(col) = &ctx.collector {
                    let snap = col.snapshot().await;
                    if !snap.containers.is_empty() {
                        containers = snap.containers;
                    } else {
                        containers = sample_docker_containers().await;
                    }
                } else {
                    containers = sample_docker_containers().await;
                }
            }
        }
        if (norm_kind == "all" || norm_kind == "processes") && is_local {
            processes = sample_all_host_processes().await;
        }
    }

    if !q.is_empty() {
        containers
            .retain(|c| c.name.to_lowercase().contains(&q) || c.image.to_lowercase().contains(&q));
        processes.retain(|p| {
            p.name.to_lowercase().contains(&q)
                || p.args.to_lowercase().contains(&q)
                || p.pid.to_string() == q
        });
    }

    containers.sort_by(|a, b| {
        if norm_sort == "memory" {
            b.memory
                .partial_cmp(&a.memory)
                .unwrap_or(std::cmp::Ordering::Equal)
        } else {
            b.cpu
                .partial_cmp(&a.cpu)
                .unwrap_or(std::cmp::Ordering::Equal)
        }
    });
    processes.sort_by(|a, b| {
        if norm_sort == "memory" {
            b.rss_mb
                .partial_cmp(&a.rss_mb)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.cpu
                        .partial_cmp(&a.cpu)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        } else {
            b.cpu
                .partial_cmp(&a.cpu)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.rss_mb
                        .partial_cmp(&a.rss_mb)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        }
    });

    let mut out = json!({
        "host": target_name,
        "sortBy": norm_sort,
    });
    if norm_kind == "all" || norm_kind == "containers" {
        let total = containers.len();
        let items: Vec<Value> = containers
            .into_iter()
            .take(lim)
            .map(|c| {
                json!({
                    "name": c.name,
                    "image": c.image,
                    "status": c.status,
                    "cpuPct": round2(c.cpu),
                    "memoryMb": round1(c.memory),
                })
            })
            .collect();
        out["containersTotal"] = json!(total);
        out["containers"] = json!(items);
    }
    if norm_kind == "all" || norm_kind == "processes" {
        let total = processes.len();
        processes.truncate(lim);
        out["processesTotal"] = json!(total);
        out["processes"] = serde_json::to_value(processes).unwrap_or_else(|_| json!([]));
    }
    out
}

// ==================== SERVICES STATUS + MULTI-RANGE SLA ====================

async fn get_paired_node_services_list(
    ctx: &OpsContext,
    node: &HostSummary,
    range: &str,
) -> Vec<ServiceStatusSnapshot> {
    if ctx.server_active {
        if let Some(fleet) = &ctx.fleet {
            if let Some(row) = fleet.resolve_paired_node(&ctx.store, Some(&node.id)) {
                return fleet
                    .get_node_services_for_range(&ctx.store, &row, range)
                    .await;
            }
            return Vec::new();
        }
    }
    let api_path = format!(
        "/api/internal/nodes/services?host={}&range={}",
        urlencoding::encode(&node.name),
        urlencoding::encode(range)
    );
    if let Ok(Some(ipc)) =
        query_hub_internal(&ctx.config, &ctx.http, &api_path, "GET", None, 4000).await
    {
        if let Some(arr) = ipc.get("services") {
            if let Ok(list) = serde_json::from_value::<Vec<ServiceStatusSnapshot>>(arr.clone()) {
                return list;
            }
        }
    }
    let fleet = NodeRegistry::new();
    if let Some(row) = fleet.resolve_paired_node(&ctx.store, Some(&node.id)) {
        return fleet
            .get_node_services_for_range(&ctx.store, &row, range)
            .await;
    }
    Vec::new()
}

pub async fn get_services_overview(
    ctx: &OpsContext,
    host: Option<&str>,
    range: &str,
    incidents_only: bool,
    use_cached_snapshots: bool,
) -> Value {
    let norm_range = normalize_service_range(Some(range));
    let host_q = host.unwrap_or("").trim();
    let is_all = host_q.eq_ignore_ascii_case("all");
    let paired_target = if !is_all && !host_q.is_empty() {
        resolve_paired_node(ctx, Some(host_q)).await
    } else {
        None
    };

    let mut combined: Vec<ServiceStatusSnapshot> = Vec::new();
    if let Some(paired) = paired_target {
        combined = get_paired_node_services_list(ctx, &paired, norm_range).await;
    } else {
        let local_snaps = if use_cached_snapshots {
            if let Some(probes) = &ctx.probes {
                let cached = probes.snapshots().await;
                if !cached.is_empty() {
                    cached
                } else {
                    probe_all_read_only(&ctx.http, &ctx.config, &ctx.store).await
                }
            } else {
                probe_all_read_only(&ctx.http, &ctx.config, &ctx.store).await
            }
        } else {
            probe_all_read_only(&ctx.http, &ctx.config, &ctx.store).await
        };
        if !host_q.is_empty() && !is_all {
            combined.extend(local_snaps.into_iter().filter(|s| s.host == host_q));
        } else {
            combined.extend(local_snaps);
        }

        if is_all {
            let all_hosts = get_managed_hosts(ctx).await;
            for n in all_hosts
                .into_iter()
                .filter(|h| h.source.as_deref() == Some("paired"))
            {
                let mut arr = get_paired_node_services_list(ctx, &n, norm_range).await;
                combined.append(&mut arr);
            }
        }
    }

    let detailed: Vec<Value> = combined
        .iter()
        .map(|s| format_service_overview_item(&ctx.store, s, norm_range))
        .collect();
    let total = detailed.len();
    let up = detailed
        .iter()
        .filter(|d| d["status"].as_str() == Some("up"))
        .count();
    let warn = detailed
        .iter()
        .filter(|d| d["status"].as_str() == Some("warn"))
        .count();
    let down = detailed
        .iter()
        .filter(|d| d["status"].as_str() == Some("down"))
        .count();
    let with_incidents = detailed
        .iter()
        .filter(|d| {
            d["incidents"]
                .as_array()
                .map(|a| !a.is_empty())
                .unwrap_or(false)
        })
        .count();

    let out_services: Vec<Value> = if incidents_only {
        detailed
            .into_iter()
            .filter(|d| {
                d["status"].as_str() != Some("up")
                    || d["incidents"]
                        .as_array()
                        .map(|a| !a.is_empty())
                        .unwrap_or(false)
            })
            .collect()
    } else {
        detailed
    };

    json!({
        "range": norm_range,
        "summary": {
            "total": total,
            "up": up,
            "warn": warn,
            "down": down,
            "withIncidentsInRange": with_incidents,
        },
        "services": out_services,
    })
}

// ==================== LOG SOURCES (VECTOR.D) ====================

pub fn list_log_sources(cfg: &AppConfig) -> Vec<Value> {
    let dir = cfg.config_dir.join("vector.d");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let lower = name.to_lowercase();
            if name.starts_with('.') || (!lower.ends_with(".yaml") && !lower.ends_with(".yml")) {
                return None;
            }
            Some((name, e.path()))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));

    files
        .into_iter()
        .map(|(file, full)| {
            let mut paths = Vec::new();
            if let Ok(raw) = std::fs::read_to_string(&full) {
                if let Ok(parsed) = serde_yaml::from_str::<Value>(&raw) {
                    if let Some(sources) = parsed.get("sources").and_then(|v| v.as_object()) {
                        for s in sources.values() {
                            if let Some(inc) = s.get("include").and_then(|v| v.as_array()) {
                                for p in inc.iter().filter_map(|v| v.as_str()) {
                                    paths.push(p.to_string());
                                }
                            }
                        }
                    }
                }
            }
            json!({
                "file": file,
                "fullPath": full.to_string_lossy(),
                "paths": paths,
            })
        })
        .collect()
}

pub async fn add_log_source(
    cfg: &AppConfig,
    service: &str,
    log_path: &str,
    reload: bool,
) -> Result<Value> {
    let svc = service.trim();
    if svc.is_empty() {
        return Err(anyhow!("service 名称不能为空"));
    }
    let raw_path = log_path.trim();
    if raw_path.is_empty() {
        return Err(anyhow!("日志文件路径不能为空"));
    }
    let expanded = expand_home(raw_path).to_string_lossy().into_owned();
    let slug = safe_slug(svc);
    let vec_d = cfg.config_dir.join("vector.d");
    std::fs::create_dir_all(&vec_d)?;
    let target_file = vec_d.join(format!("cli-{slug}.yaml"));
    let prev_content = std::fs::read_to_string(&target_file).ok();

    let node_cfg = cfg.load_node_config();
    let sink_uri = match &node_cfg {
        Some(n) => format!("{}/api/node/logs/ingest", n.hub_url),
        None => format!(
            "{}/insert/jsonline?_stream_fields=service,source_type,host&_msg_field=message&_time_field=timestamp",
            cfg.victoria_logs_url
        ),
    };
    let mut sink = json!({
        "type": "http",
        "inputs": [format!("cli_norm_{slug}")],
        "uri": sink_uri,
        "encoding": { "codec": "json" },
        "framing": { "method": "newline_delimited" },
        "compression": "gzip",
        "batch": { "max_bytes": 524288, "timeout_secs": 2 },
    });
    if let Some(n) = &node_cfg {
        sink["auth"] = json!({ "strategy": "bearer", "token": n.node_token });
        if let (Some(cid), Some(csec)) = (&n.cf_client_id, &n.cf_client_secret) {
            if !cid.is_empty() && !csec.is_empty() {
                sink["request"] = json!({
                    "headers": {
                        "CF-Access-Client-Id": cid,
                        "CF-Access-Client-Secret": csec,
                    }
                });
            }
        }
    }

    let svc_json = serde_json::to_string(svc).unwrap_or_else(|_| "\"svc\"".into());
    let host_name = node_cfg
        .as_ref()
        .map(|n| n.node_name.clone())
        .unwrap_or_else(|| cfg.get_default_hostname());
    let host_json = serde_json::to_string(&host_name).unwrap_or_else(|_| "\"host\"".into());
    let remap_src = [
        ".source_type = \"host\"".to_string(),
        format!(".service = {svc_json}"),
        format!(".host = {host_json}"),
        "msg = string(.message) ?? \"\"".to_string(),
        "if match(msg, r'(?i)\\b(fatal|panic|crit|critical)\\b') {".to_string(),
        "  .level = \"fatal\"".to_string(),
        "} else if match(msg, r'(?i)\\b(error|err|exception|traceback)\\b') {".to_string(),
        "  .level = \"error\"".to_string(),
        "} else if match(msg, r'(?i)\\b(warn|warning)\\b') {".to_string(),
        "  .level = \"warn\"".to_string(),
        "} else if match(msg, r'(?i)\\b(debug|trace)\\b') {".to_string(),
        "  .level = \"debug\"".to_string(),
        "} else {".to_string(),
        "  .level = \"info\"".to_string(),
        "}".to_string(),
    ]
    .join("\n");

    let doc = json!({
        "sources": {
            format!("cli_src_{slug}"): {
                "type": "file",
                "read_from": "end",
                "include": [expanded],
            }
        },
        "transforms": {
            format!("cli_norm_{slug}"): {
                "type": "remap",
                "inputs": [format!("cli_src_{slug}")],
                "source": remap_src,
            }
        },
        "sinks": {
            format!("cli_vl_{slug}"): sink,
        }
    });

    let rendered = format!(
        "# Managed by mhm CLI/MCP ({})\n{}",
        Utc::now().to_rfc3339(),
        serde_yaml::to_string(&doc)?
    );
    std::fs::write(&target_file, rendered)?;
    let mode = if node_cfg.is_some() { 0o600 } else { 0o644 };
    let _ = std::fs::set_permissions(&target_file, std::fs::Permissions::from_mode(mode));

    let vector_bin = find_executable(&["/opt/homebrew/bin/vector", "/usr/local/bin/vector"]);
    let base_vector_yaml = cfg.config_dir.join("vector.yaml");
    let mut validated = false;
    if let Some(vbin) = vector_bin {
        if base_vector_yaml.exists() {
            let out = tokio::time::timeout(
                Duration::from_secs(10),
                Command::new(vbin)
                    .args([
                        "validate",
                        "--no-environment",
                        "--config-yaml",
                        &base_vector_yaml.to_string_lossy(),
                        "--config-dir",
                        &vec_d.to_string_lossy(),
                    ])
                    .output(),
            )
            .await;
            match out {
                Ok(Ok(o)) if o.status.success() => {
                    validated = true;
                }
                Ok(Ok(o)) => {
                    if let Some(prev) = prev_content {
                        let _ = std::fs::write(&target_file, prev);
                    } else {
                        let _ = std::fs::remove_file(&target_file);
                    }
                    let detail = String::from_utf8_lossy(&o.stderr);
                    let detail = if detail.trim().is_empty() {
                        String::from_utf8_lossy(&o.stdout).trim().to_string()
                    } else {
                        detail.trim().to_string()
                    };
                    return Err(anyhow!("vector validate 失败（已自动回滚）：{detail}"));
                }
                Ok(Err(e)) => {
                    if let Some(prev) = prev_content {
                        let _ = std::fs::write(&target_file, prev);
                    } else {
                        let _ = std::fs::remove_file(&target_file);
                    }
                    return Err(anyhow!("vector validate 执行失败（已自动回滚）：{e}"));
                }
                Err(_) => {
                    if let Some(prev) = prev_content {
                        let _ = std::fs::write(&target_file, prev);
                    } else {
                        let _ = std::fs::remove_file(&target_file);
                    }
                    return Err(anyhow!("vector validate 超时（已自动回滚）"));
                }
            }
        }
    }

    let mut reloaded = false;
    if reload && !should_skip_launchd(false, &cfg.config_dir) {
        let uid = current_uid();
        reloaded = Command::new("launchctl")
            .args([
                "kickstart",
                "-k",
                &format!("gui/{uid}/local.monitor.vector"),
            ])
            .output()
            .await
            .map(|o| o.status.success())
            .unwrap_or(false);
    }

    Ok(json!({
        "service": svc,
        "path": expanded,
        "file": target_file.to_string_lossy(),
        "validated": validated,
        "reloaded": reloaded,
    }))
}

pub async fn remove_log_source(
    cfg: &AppConfig,
    service_or_slug: &str,
    reload: bool,
) -> Result<Value> {
    let slug = safe_slug(service_or_slug);
    let target_file = cfg
        .config_dir
        .join("vector.d")
        .join(format!("cli-{slug}.yaml"));
    if !target_file.exists() {
        return Ok(json!({
            "deleted": false,
            "file": target_file.to_string_lossy(),
            "reason": "未找到该 CLI/MCP 管理的日志源配置文件",
        }));
    }
    std::fs::remove_file(&target_file)?;
    let mut reloaded = false;
    if reload && !should_skip_launchd(false, &cfg.config_dir) {
        let uid = current_uid();
        reloaded = Command::new("launchctl")
            .args([
                "kickstart",
                "-k",
                &format!("gui/{uid}/local.monitor.vector"),
            ])
            .output()
            .await
            .map(|o| o.status.success())
            .unwrap_or(false);
    }
    Ok(json!({
        "deleted": true,
        "file": target_file.to_string_lossy(),
        "reloaded": reloaded,
    }))
}

// ==================== ALERTS CENTER (REDACTED) ====================

pub async fn get_alerts_overview(ctx: &OpsContext, limit: i64) -> Value {
    let safe_limit = limit.clamp(1, 100);
    let channels = get_alert_channels_status(&ctx.http, &ctx.config).await;
    let rules = ctx.store.get_alert_rules().unwrap_or_default();
    let events = ctx
        .store
        .get_recent_alert_events(safe_limit)
        .unwrap_or_default();

    let rule_vals: Vec<Value> = rules
        .into_iter()
        .map(|r| {
            json!({
                "id": r.id,
                "name": r.name,
                "kind": r.kind,
                "threshold": r.threshold,
                "duration_mins": r.duration_mins,
                "channel": r.channel,
                "enabled": r.enabled != 0,
                "description": r.description,
            })
        })
        .collect();
    let event_vals: Vec<Value> = events
        .into_iter()
        .map(|e| {
            let ts_iso = chrono::DateTime::from_timestamp_millis(e.ts)
                .map(|d| d.to_rfc3339())
                .unwrap_or_default();
            json!({
                "id": e.id,
                "ts": ts_iso,
                "host": e.host_id,
                "ruleId": e.rule_id,
                "target": e.target,
                "severity": e.severity,
                "title": e.title,
                "message": e.message,
                "channel": e.channel_used,
                "delivered": e.delivered != 0,
            })
        })
        .collect();

    json!({
        "channels": {
            "webhook": channels.hermes,
            "telegramDirect": {
                "configured": channels.telegram_direct.configured,
                "chatIdMasked": mask_tail(channels.telegram_direct.chat_id.as_deref()),
            },
        },
        "rules": rule_vals,
        "events": event_vals,
    })
}

pub fn set_alert_rule(
    store: &MonitorStore,
    id: &str,
    patch: &AlertRulePatch,
) -> Result<Option<Value>> {
    let Some(updated) = store.update_alert_rule(id, patch)? else {
        return Ok(None);
    };
    Ok(Some(json!({
        "id": updated.id,
        "name": updated.name,
        "kind": updated.kind,
        "threshold": updated.threshold,
        "duration_mins": updated.duration_mins,
        "channel": updated.channel,
        "enabled": updated.enabled != 0,
        "description": updated.description,
    })))
}

pub async fn trigger_test_alert(ctx: &OpsContext, mode: &str) -> Value {
    let force_direct = mode == "direct";
    let host_id = get_local_host_name(&ctx.config);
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
        format!("这是一条来自 {host_id} 主机监控台的 Telegram 直发测试消息（via CLI/MCP）。")
    } else {
        format!("This is a test notification from {host_id} Host Monitor (via CLI/MCP).")
    };
    let res = dispatch_notification(
        &ctx.http,
        &ctx.config,
        &ctx.store,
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
    json!(res)
}

// ==================== DOCTOR DIAGNOSTICS ====================

async fn check_http_ok(http: &reqwest::Client, url: &str, timeout_ms: u64) -> Value {
    match http
        .get(url)
        .timeout(Duration::from_millis(timeout_ms))
        .send()
        .await
    {
        Ok(res) => {
            let ok = res.status().is_success();
            let status = res.status().as_u16();
            let body = res.json::<Value>().await.ok();
            let mut obj = json!({ "ok": ok, "status": status });
            if let Some(b) = body {
                obj["body"] = b;
            }
            obj
        }
        Err(_) => json!({ "ok": false, "status": 0 }),
    }
}

async fn check_launch_agent(label: &str) -> Value {
    let uid = current_uid();
    let out = tokio::time::timeout(
        Duration::from_millis(2500),
        Command::new("launchctl")
            .args(["print", &format!("gui/{uid}/{label}")])
            .output(),
    )
    .await;
    if let Ok(Ok(o)) = out {
        if o.status.success() {
            let stdout = String::from_utf8_lossy(&o.stdout);
            let pid = LAUNCHCTL_PID_RE
                .captures(&stdout)
                .and_then(|c| c[1].parse::<u32>().ok());
            return json!({ "label": label, "loaded": true, "pid": pid });
        }
    }
    json!({ "label": label, "loaded": false, "pid": Value::Null })
}

pub async fn run_doctor(ctx: &OpsContext) -> Value {
    let search_bin = |name: &str| {
        let b1 = format!("/opt/homebrew/bin/{name}");
        let b2 = format!("/usr/local/bin/{name}");
        let b3 = format!("/usr/bin/{name}");
        find_executable(&[&b1, &b2, &b3]).map(|p| p.to_string_lossy().into_owned())
    };
    let bins = json!({
        "beszel": search_bin("beszel"),
        "beszelAgent": search_bin("beszel-agent"),
        "victoriaLogs": search_bin("victoria-logs"),
        "vector": search_bin("vector"),
        "macmon": search_bin("macmon"),
        "cloudflared": search_bin("cloudflared"),
    });
    let docker_socket = detect_docker_socket().map(|p| p.to_string_lossy().into_owned());
    let has_vector = bins["vector"].is_string();
    let has_macmon = bins["macmon"].is_string();
    let has_vl = bins["victoriaLogs"].is_string();
    let has_beszel = bins["beszel"].is_string();
    let has_beszel_agent = bins["beszelAgent"].is_string();
    let arch = std::env::consts::ARCH;
    let is_arm = arch == "aarch64" || arch == "arm64";
    let version = get_build_meta(&ctx.config.data_dir);
    let services_d = ctx.config.services_d_dir.to_string_lossy().into_owned();
    let vector_d = ctx
        .config
        .config_dir
        .join("vector.d")
        .to_string_lossy()
        .into_owned();

    if ctx.config.is_node_mode() {
        let node_cfg = ctx.config.load_node_config();
        let (a_node, a_vec, hub_ping) = tokio::join!(
            check_launch_agent("local.monitor.node"),
            check_launch_agent("local.monitor.vector"),
            async {
                match &node_cfg {
                    Some(n) => {
                        check_http_ok(&ctx.http, &format!("{}/api/node/ping", n.hub_url), 3000)
                            .await
                    }
                    None => json!({ "ok": false, "status": 0 }),
                }
            }
        );
        let agents = vec![a_node.clone(), a_vec];
        let mut issues: Vec<String> = Vec::new();
        if node_cfg.is_none() {
            issues.push("Missing or incomplete node.env configuration".to_string());
        }
        if !has_vector {
            issues.push(
                "Recommended: brew install vectordotdev/brew/vector for log forwarding".to_string(),
            );
        }
        if is_arm && !has_macmon {
            issues.push(
                "Recommended: brew install macmon for Apple Silicon GPU/power/fan telemetry"
                    .to_string(),
            );
        }
        if a_node["loaded"].as_bool() != Some(true) || a_node["pid"].is_null() {
            issues.push("Sub-node daemon (local.monitor.node) is not running".to_string());
        }
        if let Some(n) = &node_cfg {
            if hub_ping["ok"].as_bool() != Some(true) {
                issues.push(format!(
                    "Hub Node Gateway unreachable ({}/api/node/ping)",
                    n.hub_url
                ));
            }
        }
        let ok = !issues.iter().any(|x| !x.starts_with("Recommended"));
        return json!({
            "ok": ok,
            "role": "node",
            "version": version,
            "host": node_cfg.as_ref().map(|n| n.node_name.clone()).unwrap_or_else(|| ctx.config.get_default_hostname()),
            "nodeId": node_cfg.as_ref().map(|n| n.node_id.clone()),
            "hubUrl": node_cfg.as_ref().map(|n| n.hub_url.clone()),
            "hubReachable": hub_ping["ok"].as_bool().unwrap_or(false),
            "platform": platform_slug(),
            "configDir": ctx.config.config_dir.to_string_lossy(),
            "servicesDDir": services_d,
            "vectorDDir": vector_d,
            "dataDir": ctx.config.data_dir.to_string_lossy(),
            "dockerSocket": docker_socket,
            "binaries": bins,
            "launchAgents": agents,
            "issues": issues,
        });
    }

    let mut labels = vec![
        "local.monitor.victorialogs",
        "local.monitor.vector",
        "local.monitor.web",
        "local.monitor.watchdog",
        "local.monitor.cloudflared",
    ];
    if has_beszel {
        labels.push("local.monitor.beszel-hub");
        labels.push("local.monitor.beszel-agent");
    }

    let web_port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8095);
    let gw_enabled = std::env::var("NODE_GATEWAY_ENABLED")
        .map(|v| !v.eq_ignore_ascii_case("false"))
        .unwrap_or(true);
    let gw_port: u16 = std::env::var("NODE_GATEWAY_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8096);

    let agent_fut = async {
        let mut out = Vec::with_capacity(labels.len());
        for lbl in labels {
            out.push(check_launch_agent(lbl).await);
        }
        out
    };
    let web_url = format!("http://127.0.0.1:{web_port}/api/health");
    let vl_url = format!("{}/health", ctx.config.victoria_logs_url);
    let gw_url = format!("http://127.0.0.1:{gw_port}/api/node/ping");

    let (agents, web_health, vl_health, beszel_health, gw_health, managed_hosts) = tokio::join!(
        agent_fut,
        check_http_ok(&ctx.http, &web_url, 2000),
        check_http_ok(&ctx.http, &vl_url, 2000),
        async {
            if has_beszel {
                check_http_ok(&ctx.http, "http://127.0.0.1:8090/api/health", 2000).await
            } else {
                json!({ "ok": false, "status": 0 })
            }
        },
        async {
            if gw_enabled {
                check_http_ok(&ctx.http, &gw_url, 2000).await
            } else {
                json!({ "ok": false, "status": 0 })
            }
        },
        get_managed_hosts(ctx),
    );

    let beszel_systems = list_beszel_hosts(&ctx.config).len();
    let paired: Vec<&HostSummary> = managed_hosts
        .iter()
        .filter(|h| h.source.as_deref() == Some("paired"))
        .collect();
    let online_count = paired.iter().filter(|h| h.status == "up").count();
    let paired_nodes_json: Vec<Value> = paired
        .iter()
        .map(|h| {
            json!({
                "id": h.id,
                "name": h.name,
                "status": h.status,
                "rpcConnected": h.rpc_connected.unwrap_or(false),
                "version": h.agent_version,
            })
        })
        .collect();

    let web_ok = web_health["ok"].as_bool().unwrap_or(false);
    let vl_ok = vl_health["ok"].as_bool().unwrap_or(false);
    let gw_ok = gw_health["ok"].as_bool().unwrap_or(false);
    let beszel_ok = beszel_health["ok"].as_bool().unwrap_or(false);

    let mut issues: Vec<String> = Vec::new();
    if !has_vl {
        issues.push("Missing victoria-logs (brew install victorialogs)".to_string());
    }
    if !has_vector {
        issues.push("Missing vector (brew install vectordotdev/brew/vector)".to_string());
    }
    if is_arm && !has_macmon {
        issues.push(
            "Recommended: brew install macmon for Apple Silicon GPU/power/fan telemetry"
                .to_string(),
        );
    }
    if !web_ok {
        issues.push(format!("Web UI (127.0.0.1:{web_port}) is not reachable"));
    }
    if !vl_ok {
        issues.push(format!(
            "VictoriaLogs ({}) is not reachable",
            ctx.config.victoria_logs_url
        ));
    }
    if gw_enabled && !gw_ok {
        issues.push(format!(
            "Hub Node Gateway (127.0.0.1:{gw_port}) is not reachable"
        ));
    }

    let ok = web_ok && vl_ok && !issues.iter().any(|x| !x.starts_with("Recommended"));

    json!({
        "ok": ok,
        "role": "hub",
        "version": version,
        "host": ctx.config.get_default_hostname(),
        "platform": platform_slug(),
        "configDir": ctx.config.config_dir.to_string_lossy(),
        "servicesDDir": services_d,
        "vectorDDir": vector_d,
        "dataDir": ctx.config.data_dir.to_string_lossy(),
        "dockerSocket": docker_socket,
        "beszelSystems": beszel_systems,
        "beszel": {
            "optional": true,
            "installed": has_beszel,
            "agentInstalled": has_beszel_agent,
            "running": beszel_ok,
            "systems": beszel_systems,
        },
        "nodeGateway": {
            "enabled": gw_enabled,
            "port": gw_port,
            "ok": gw_ok,
        },
        "pairedNodes": {
            "total": paired.len(),
            "online": online_count,
            "offline": paired.len() - online_count,
            "nodes": paired_nodes_json,
        },
        "mcpHttpEnabled": ctx.config.load_mcp_http_config().enabled,
        "binaries": bins,
        "launchAgents": agents,
        "endpoints": {
            "web": web_health,
            "nodeGateway": gw_health,
            "beszel": { "optional": true, "ok": beszel_ok, "status": beszel_health["status"] },
            "victorialogs": { "ok": vl_ok, "status": vl_health["status"] },
        },
        "issues": issues,
    })
}

// ==================== ONE-SHOT INCIDENT TRIAGE ====================

pub async fn triage_incident(
    ctx: &OpsContext,
    host: Option<&str>,
    service: Option<&str>,
    since: &str,
    use_cached_snapshots: bool,
) -> Value {
    let range = match since {
        "7d" => "7d",
        "24h" => "24h",
        _ => "1h",
    };

    let (metrics, workloads, services_all, alerts) = tokio::join!(
        get_host_metrics(ctx, host, range, false),
        list_workloads(ctx, host, "all", "cpu", None, 8),
        get_services_overview(ctx, host, range, false, use_cached_snapshots),
        get_alerts_overview(ctx, 10),
    );

    let target_q = service.unwrap_or("").trim().to_lowercase();
    let empty_svcs = Vec::new();
    let svcs_arr = services_all["services"].as_array().unwrap_or(&empty_svcs);
    let matched_service = if !target_q.is_empty() {
        svcs_arr
            .iter()
            .find(|s| {
                s["id"].as_str().unwrap_or("").to_lowercase() == target_q
                    || s["name"]
                        .as_str()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&target_q)
                    || s["logService"].as_str().unwrap_or("").to_lowercase() == target_q
            })
            .cloned()
    } else {
        None
    };

    let log_filter = matched_service
        .as_ref()
        .and_then(|s| s["logService"].as_str())
        .filter(|s| !s.is_empty() && *s != "all")
        .map(String::from)
        .unwrap_or_else(|| {
            if target_q.is_empty() {
                "all".to_string()
            } else {
                target_q.clone()
            }
        });

    let (error_entries, error_msg) = match query_logs(
        &ctx.http,
        &ctx.config,
        &LogQueryParams {
            host,
            service: Some(&log_filter),
            level: Some("error"),
            since: Some(since),
            limit: Some(25),
            ..Default::default()
        },
    )
    .await
    {
        Ok(res) => (
            res.entries
                .into_iter()
                .map(|e| serde_json::to_value(e).unwrap_or(Value::Null))
                .collect::<Vec<_>>(),
            None,
        ),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };

    let mut findings: Vec<String> = Vec::new();
    let cpu_pct = metrics["current"]["cpuPct"].as_f64().unwrap_or(0.0);
    let mem_pct = metrics["current"]["memory"]["usedPct"]
        .as_f64()
        .unwrap_or(0.0);
    let pressure = metrics["current"]["memory"]["pressurePct"]
        .as_f64()
        .unwrap_or(0.0);
    let max_temp = metrics["current"]["thermal"]["maxTempC"]
        .as_f64()
        .unwrap_or(0.0);
    let disk_pct = metrics["current"]["disk"]["usedPct"]
        .as_f64()
        .unwrap_or(0.0);

    if cpu_pct >= 80.0 {
        findings.push(format!("High CPU usage: {cpu_pct}%"));
    }
    if mem_pct >= 85.0 || pressure >= 75.0 {
        let p_note = if metrics["current"]["memory"]["pressurePct"].is_null() {
            "n/a".to_string()
        } else {
            format!("{pressure}%")
        };
        findings.push(format!(
            "Elevated memory usage: {mem_pct}% (pressure {p_note})"
        ));
    }
    if max_temp >= 85.0 {
        findings.push(format!("High temperature: {max_temp}°C"));
    }
    if disk_pct >= 85.0 {
        findings.push(format!("Disk usage high: {disk_pct}%"));
    }

    for s in svcs_arr {
        let st = s["status"].as_str().unwrap_or("up");
        let name = s["name"].as_str().unwrap_or("");
        let summary = s["summary"].as_str().unwrap_or("");
        let inc_len = s["incidents"].as_array().map(|a| a.len()).unwrap_or(0);
        if st != "up" {
            findings.push(format!(
                "Service {name} is {}: {summary}",
                st.to_uppercase()
            ));
        } else if inc_len > 0 {
            let up_pct = s["uptimePct"].as_f64().unwrap_or(100.0);
            findings.push(format!(
                "Service {name} had {inc_len} degraded/down bucket(s) in {range} (uptime {up_pct}%)"
            ));
        }
    }
    if !error_entries.is_empty() {
        findings.push(format!(
            "Found {} ERROR/FATAL log entries in last {since} (service={log_filter})",
            error_entries.len()
        ));
    }
    if findings.is_empty() {
        findings.push(
            "All hardware metrics, monitored services, and error logs look nominal.".to_string(),
        );
    }

    let unhealthy_or_inc: Vec<Value> = svcs_arr
        .iter()
        .filter(|s| {
            s["status"].as_str() != Some("up")
                || s["incidents"]
                    .as_array()
                    .map(|a| !a.is_empty())
                    .unwrap_or(false)
        })
        .cloned()
        .collect();

    let mut err_logs_obj = json!({
        "serviceFilter": log_filter,
        "count": error_entries.len(),
        "entries": error_entries,
    });
    if let Some(em) = error_msg {
        err_logs_obj["error"] = json!(em);
    }

    json!({
        "ts": Utc::now().to_rfc3339(),
        "since": since,
        "host": metrics["host"]["name"],
        "findings": findings,
        "hardware": {
            "current": metrics["current"],
            "trend": metrics["trend"],
        },
        "topWorkloads": workloads,
        "servicesSummary": services_all["summary"],
        "targetService": matched_service,
        "unhealthyOrIncidentServices": unhealthy_or_inc,
        "recentErrorLogs": err_logs_obj,
        "recentAlerts": alerts["events"],
    })
}

pub async fn list_log_hosts_and_services(
    ctx: &OpsContext,
    since: &str,
    host: Option<&str>,
) -> Value {
    let known: Vec<String> = get_managed_hosts(ctx)
        .await
        .into_iter()
        .map(|h| h.name)
        .collect();
    let (services, hosts) = tokio::join!(
        list_log_services(&ctx.http, &ctx.config, since, host),
        list_log_hosts(&ctx.http, &ctx.config, since, &known)
    );
    json!({
        "since": since,
        "host": host.unwrap_or("all"),
        "hosts": hosts,
        "services": services,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn test_cfg(dir: &Path) -> AppConfig {
        AppConfig {
            config_dir: dir.join("cfg"),
            data_dir: dir.join("data"),
            node_env_file: dir.join("cfg/node.env"),
            access_env_file: dir.join("cfg/access.env"),
            mcp_env_file: dir.join("cfg/mcp.env"),
            alerts_env_file: dir.join("cfg/alerts.env"),
            services_config_file: None,
            services_d_dir: dir.join("cfg/services.d"),
            victoria_logs_url: "http://127.0.0.1:9".to_string(),
            beszel_db_path: dir.join("beszel.db"),
        }
    }

    #[test]
    fn safe_slug_normalizes_and_bounds() {
        assert_eq!(safe_slug("My API / v2!"), "my_api_v2");
        assert_eq!(safe_slug("___"), "svc");
        assert_eq!(safe_slug(&"a".repeat(60)).len(), 40);
    }

    #[tokio::test]
    async fn log_source_add_list_remove_isolated() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_cfg(dir.path());
        std::fs::create_dir_all(&cfg.config_dir).unwrap();

        let added = add_log_source(&cfg, "demo-api", "~/logs/demo/*.log", false)
            .await
            .unwrap();
        assert_eq!(added["service"], "demo-api");
        assert_eq!(added["reloaded"], false);

        let list = list_log_sources(&cfg);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["file"], "cli-demo_api.yaml");

        let removed = remove_log_source(&cfg, "demo-api", false).await.unwrap();
        assert_eq!(removed["deleted"], true);
        assert!(list_log_sources(&cfg).is_empty());

        let missing = remove_log_source(&cfg, "nope", false).await.unwrap();
        assert_eq!(missing["deleted"], false);
    }

    #[tokio::test]
    async fn triage_incident_returns_nominal_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_cfg(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let ctx = OpsContext::standalone(cfg, store);
        let bundle = triage_incident(&ctx, None, None, "1h", false).await;
        assert!(bundle["findings"].as_array().is_some());
        assert!(bundle["hardware"]["current"].is_object());
        assert!(bundle["recentErrorLogs"].is_object());
    }
}
