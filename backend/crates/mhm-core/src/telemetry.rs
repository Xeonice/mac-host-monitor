use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{broadcast, Mutex, RwLock};

use crate::beszel::get_local_host_name;
use crate::config::{detect_docker_socket, AppConfig};
use crate::docker::unix_socket_get_json;
use crate::models::{MacmonHourlyPoint, MacmonSampleInput};
use crate::store::MonitorStore;

static MACOS_APP_BIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/Contents/MacOS/([^/\n]+?)(?:\s+--|\s+-\S|\s+/|$)").unwrap());
static PS_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+)\s+([\d.]+)\s+([\d.]+)\s+(\d+)\s+(.*)$").unwrap());
static MEM_USAGE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^([\d.]+)\s*([KMGTP]?i?B)$").unwrap());
static PAGE_SIZE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"page size of (\d+) bytes").unwrap());
static IFACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(en|utun|bridge|eth)\d+").unwrap());
static ROUTE_IFACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"interface:\s+(\S+)").unwrap());
static TOP_CPU_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)CPU usage:\s+([\d.]+)%\s+user,\s+([\d.]+)%\s+sys,\s+([\d.]+)%\s+idle").unwrap()
});
static LOADAVG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([\d.]+)\s+([\d.]+)\s+([\d.]+)").unwrap());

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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostProcess {
    pub pid: u32,
    pub cpu: f64,
    pub mem_pct: f64,
    pub rss_mb: f64,
    pub name: String,
    pub args: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryBreakdown {
    pub app_gb: f64,
    pub wired_gb: f64,
    pub compressed_gb: f64,
    pub cached_gb: f64,
    pub free_gb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalMachineMeta {
    pub hostname: String,
    pub chip: String,
    pub os_version: String,
    pub arch: String,
    pub core_count: i64,
    pub memory_gb: f64,
    pub lan_ip: String,
    pub tailscale_ip: String,
}

impl Default for LocalMachineMeta {
    fn default() -> Self {
        Self {
            hostname: hostname::get()
                .ok()
                .and_then(|s| s.into_string().ok())
                .unwrap_or_else(|| "local-mac".to_string()),
            chip: "Apple Silicon".to_string(),
            os_version: "macOS".to_string(),
            arch: std::env::consts::ARCH.to_string(),
            core_count: std::thread::available_parallelism()
                .map(|n| n.get() as i64)
                .unwrap_or(1),
            memory_gb: 0.0,
            lan_ip: "127.0.0.1".to_string(),
            tailscale_ip: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeDiskStats {
    pub total_gb: f64,
    pub used_gb: f64,
    pub pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeNetInterface {
    pub name: String,
    pub tx_rate_mb: f64,
    pub rx_rate_mb: f64,
    pub tx_total_gb: f64,
    pub rx_total_gb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeContainerRow {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
    pub health: i64,
    pub cpu: f64,
    pub memory: f64,
    pub net: f64,
    pub updated: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpuBreakdownFallback {
    pub pct: f64,
    pub user: f64,
    pub system: f64,
    pub idle: f64,
}

#[derive(Debug, Clone, Default)]
pub struct CollectorSnapshot {
    pub latest: Option<MacmonSample>,
    pub top_processes: Vec<HostProcess>,
    pub mem_breakdown: MemoryBreakdown,
    pub disk_stats: NativeDiskStats,
    pub net_interfaces: Vec<NativeNetInterface>,
    pub containers: Vec<NativeContainerRow>,
    pub cpu_breakdown_fallback: Option<CpuBreakdownFallback>,
    pub load_avg: [f64; 3],
    pub meta: LocalMachineMeta,
}

fn round_to(val: f64, places: i32) -> f64 {
    let factor = 10_f64.powi(places);
    (val * factor).round() / factor
}

pub fn default_search_path() -> String {
    let current = std::env::var("PATH").unwrap_or_default();
    let mut parts = vec![
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ];
    if !current.is_empty() {
        parts.push(&current);
    }
    parts.join(":")
}

pub fn find_executable(candidates: &[&str]) -> Option<PathBuf> {
    for raw in candidates {
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        let p = Path::new(s);
        if let Ok(meta) = std::fs::metadata(p) {
            if meta.is_file() && (meta.permissions().mode() & 0o111 != 0) {
                return Some(p.to_path_buf());
            }
        }
    }
    None
}

pub fn extract_process_name(args: &str) -> String {
    if let Some(caps) = MACOS_APP_BIN_RE.captures(args) {
        if let Some(m) = caps.get(1) {
            let trimmed = m.as_str().trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(48).collect();
            }
        }
    }
    let first_tok = args.split_whitespace().next().unwrap_or(args);
    let base = first_tok.rsplit('/').next().unwrap_or(first_tok);
    base.chars().take(48).collect()
}

pub fn parse_ps_output(stdout: &str, min_filter: bool, max_args_len: usize) -> Vec<HostProcess> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let Some(caps) = PS_LINE_RE.captures(t) else {
            continue;
        };
        let Ok(pid) = caps[1].parse::<u32>() else {
            continue;
        };
        let cpu = caps[2].parse::<f64>().unwrap_or(0.0);
        let mem_pct = caps[3].parse::<f64>().unwrap_or(0.0);
        let rss_kb = caps[4].parse::<f64>().unwrap_or(0.0);
        let rss_mb = round_to(rss_kb / 1024.0, 1);
        let args = caps[5].trim();
        if args.is_empty() {
            continue;
        }
        if min_filter && rss_mb < 10.0 && cpu < 0.2 {
            continue;
        }
        out.push(HostProcess {
            pid,
            cpu: round_to(cpu, 1),
            mem_pct: round_to(mem_pct, 1),
            rss_mb,
            name: extract_process_name(args),
            args: args.chars().take(max_args_len).collect(),
        });
    }
    out
}

pub fn parse_mem_usage_to_mb(raw: &str) -> f64 {
    let first = raw.split('/').next().unwrap_or("").trim();
    let Some(caps) = MEM_USAGE_RE.captures(first) else {
        return 0.0;
    };
    let val = caps[1].parse::<f64>().unwrap_or(0.0);
    let unit = caps[2].to_uppercase();
    if unit.starts_with('G') {
        round_to(val * 1024.0, 1)
    } else if unit.starts_with('K') {
        round_to(val / 1024.0, 1)
    } else if unit.starts_with('T') {
        round_to(val * 1024.0 * 1024.0, 1)
    } else if unit == "B" {
        round_to(val / (1024.0 * 1024.0), 2)
    } else {
        round_to(val, 1)
    }
}

pub fn parse_vm_stat_output(stdout: &str) -> Option<MemoryBreakdown> {
    if stdout.trim().is_empty() {
        return None;
    }
    let page_size: f64 = PAGE_SIZE_RE
        .captures(stdout)
        .and_then(|c| c[1].parse::<f64>().ok())
        .unwrap_or(16384.0);
    let grab = |key: &str| -> f64 {
        let needle = format!("{key}:");
        for line in stdout.lines() {
            if let Some(rest) = line.trim().strip_prefix(&needle) {
                let num_str = rest.trim().trim_end_matches('.');
                if let Ok(v) = num_str.parse::<f64>() {
                    return v * page_size;
                }
            }
        }
        0.0
    };
    let gb = |b: f64| round_to(b / 1024_f64.powi(3), 2);
    let wired = grab("Pages wired down");
    let compressed = grab("Pages occupied by compressor");
    let anonymous = grab("Anonymous pages");
    let purgeable = grab("Pages purgeable");
    let file_backed = grab("File-backed pages");
    let free = grab("Pages free") + grab("Pages speculative");
    let app_bytes = (anonymous - purgeable).max(0.0);

    Some(MemoryBreakdown {
        app_gb: gb(app_bytes),
        wired_gb: gb(wired),
        compressed_gb: gb(compressed),
        cached_gb: gb(file_backed + purgeable),
        free_gb: gb(free),
    })
}

pub fn parse_df_root_output(stdout: &str) -> Option<NativeDiskStats> {
    let last = stdout.lines().rev().find(|l| !l.trim().is_empty())?;
    let cols: Vec<&str> = last.split_whitespace().collect();
    if cols.len() < 4 {
        return None;
    }
    let total_kb = cols[1].parse::<f64>().ok()?;
    let avail_kb = cols[3].parse::<f64>().ok()?;
    if total_kb <= 0.0 {
        return None;
    }
    // Use total - available so APFS reported usage matches statfs(blocks - bavail).
    let used_kb = (total_kb - avail_kb).max(0.0);
    let denom = 1024.0 * 1024.0;
    Some(NativeDiskStats {
        total_gb: round_to(total_kb / denom, 1),
        used_gb: round_to(used_kb / denom, 1),
        pct: round_to((used_kb / total_kb) * 100.0, 1),
    })
}

pub fn parse_netstat_ibn(stdout: &str) -> HashMap<String, (u64, u64)> {
    let mut by_iface: HashMap<String, (u64, u64)> = HashMap::new();
    for line in stdout.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        let name = cols[0];
        if !IFACE_RE.is_match(name) {
            continue;
        }
        let Some(link_idx) = cols.iter().position(|c| c.starts_with("<Link#")) else {
            continue;
        };
        let nums: Vec<u64> = cols[link_idx + 1..]
            .iter()
            .filter_map(|v| {
                if !v.is_empty() && v.chars().all(|ch| ch.is_ascii_digit()) {
                    v.parse::<u64>().ok()
                } else {
                    None
                }
            })
            .collect();
        if nums.len() < 6 {
            continue;
        }
        let ibytes = nums[2];
        let obytes = nums[5];
        match by_iface.get(name) {
            Some(&(prev_rx, prev_tx)) if ibytes + obytes <= prev_rx + prev_tx => {}
            _ => {
                by_iface.insert(name.to_string(), (ibytes, obytes));
            }
        }
    }
    by_iface
}

pub fn parse_sysctl_loadavg(stdout: &str) -> [f64; 3] {
    if let Some(caps) = LOADAVG_RE.captures(stdout) {
        let a = caps[1].parse::<f64>().unwrap_or(0.0);
        let b = caps[2].parse::<f64>().unwrap_or(0.0);
        let c = caps[3].parse::<f64>().unwrap_or(0.0);
        [round_to(a, 2), round_to(b, 2), round_to(c, 2)]
    } else {
        [0.0, 0.0, 0.0]
    }
}

async fn run_cmd_stdout(bin: &str, args: &[&str], timeout_ms: u64) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("PATH", default_search_path())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_millis(timeout_ms), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Samples ALL running host processes (no low-PID truncation!) for accurate CPU/memory ranking.
pub async fn sample_all_host_processes() -> Vec<HostProcess> {
    let Some(stdout) = run_cmd_stdout("ps", &["-axo", "pid=,pcpu=,pmem=,rss=,args="], 4000).await
    else {
        return Vec::new();
    };
    parse_ps_output(&stdout, false, 180)
}

pub async fn sample_docker_containers() -> Vec<NativeContainerRow> {
    let Some(sock) = detect_docker_socket() else {
        return Vec::new();
    };
    let Some(val) =
        unix_socket_get_json(&sock, "/containers/json", Duration::from_millis(2500)).await
    else {
        return Vec::new();
    };
    let Some(list) = val.as_array() else {
        return Vec::new();
    };

    let mut stats_by_id: HashMap<String, (f64, f64)> = HashMap::new();
    let docker_bin = find_executable(&[
        "/opt/homebrew/bin/docker",
        "/usr/local/bin/docker",
        "/usr/bin/docker",
    ]);
    if let (Some(bin), false) = (docker_bin, list.is_empty()) {
        if let Some(stdout) = run_cmd_stdout(
            &bin.to_string_lossy(),
            &[
                "stats",
                "--no-stream",
                "--format",
                "{{.ID}}\t{{.CPUPerc}}\t{{.MemUsage}}",
            ],
            3500,
        )
        .await
        {
            for line in stdout.lines() {
                let mut parts = line.split('\t');
                let Some(cid) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let cpu_raw = parts.next().unwrap_or("0").trim().trim_end_matches('%');
                let mem_raw = parts.next().unwrap_or("");
                let cpu = cpu_raw.parse::<f64>().unwrap_or(0.0);
                let mem_mb = parse_mem_usage_to_mb(mem_raw);
                let short: String = cid.chars().take(12).collect();
                stats_by_id.insert(short, (cpu, mem_mb));
            }
        }
    }

    let now_iso = Utc::now().to_rfc3339();
    let mut rows = Vec::new();
    for c in list {
        let raw_name = c
            .get("Names")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim_start_matches('/');
        if raw_name.is_empty() || raw_name.starts_with("k8s_POD_") {
            continue;
        }
        let short_id: String = c
            .get("Id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .chars()
            .take(12)
            .collect();
        let (cpu, mem_mb) = stats_by_id.get(&short_id).copied().unwrap_or((0.0, 0.0));
        let state_str = c
            .get("State")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        let status_str = c
            .get("Status")
            .and_then(|v| v.as_str())
            .or_else(|| c.get("State").and_then(|v| v.as_str()))
            .unwrap_or("running");
        rows.push(NativeContainerRow {
            id: if short_id.is_empty() {
                raw_name.to_string()
            } else {
                short_id
            },
            name: raw_name.to_string(),
            image: c
                .get("Image")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            status: status_str.to_string(),
            health: i64::from(state_str == "running"),
            cpu: round_to(cpu, 2),
            memory: round_to(mem_mb, 1),
            net: 0.0,
            updated: now_iso.clone(),
        });
    }
    rows.sort_by(|a, b| {
        b.cpu
            .partial_cmp(&a.cpu)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.memory
                    .partial_cmp(&a.memory)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    rows
}

pub struct LocalCollector {
    state: RwLock<CollectorSnapshot>,
    prev_net: Mutex<HashMap<String, (u64, u64, Instant)>>,
    last_persist: Mutex<Option<Instant>>,
    macmon_pid: Mutex<Option<u32>>,
    stopped: AtomicBool,
    tx: broadcast::Sender<MacmonSample>,
}

impl LocalCollector {
    pub fn new() -> Arc<Self> {
        let (tx, _) = broadcast::channel(32);
        Arc::new(Self {
            state: RwLock::new(CollectorSnapshot::default()),
            prev_net: Mutex::new(HashMap::new()),
            last_persist: Mutex::new(None),
            macmon_pid: Mutex::new(None),
            stopped: AtomicBool::new(false),
            tx,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<MacmonSample> {
        self.tx.subscribe()
    }

    pub async fn snapshot(&self) -> CollectorSnapshot {
        self.state.read().await.clone()
    }

    pub async fn is_macmon_live(&self) -> bool {
        self.state.read().await.latest.is_some()
    }

    pub fn start(self: &Arc<Self>, cfg: AppConfig, store: MonitorStore) {
        self.stopped.store(false, Ordering::SeqCst);

        let meta_self = Arc::clone(self);
        tokio::spawn(async move {
            meta_self.refresh_meta().await;
        });

        let aux_self = Arc::clone(self);
        let aux_cfg = cfg.clone();
        let aux_store = store.clone();
        tokio::spawn(async move {
            aux_self.refresh_aux(&aux_cfg, &aux_store).await;
            let mut ticker = tokio::time::interval(Duration::from_secs(10));
            ticker.tick().await;
            while !aux_self.stopped.load(Ordering::SeqCst) {
                ticker.tick().await;
                if aux_self.stopped.load(Ordering::SeqCst) {
                    break;
                }
                aux_self.refresh_aux(&aux_cfg, &aux_store).await;
            }
        });

        let mm_self = Arc::clone(self);
        tokio::spawn(async move {
            mm_self.macmon_loop(cfg, store).await;
        });
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.macmon_pid.try_lock() {
            if let Some(pid) = guard.take() {
                let _ = std::process::Command::new("kill")
                    .args(["-TERM", &pid.to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }

    pub fn get_macmon_history(
        &self,
        cfg: &AppConfig,
        store: &MonitorStore,
        range: &str,
        host_id: Option<&str>,
    ) -> Vec<MacmonHourlyPoint> {
        let secs: i64 = match range {
            "24h" => 24 * 3600,
            "7d" => 7 * 24 * 3600,
            "30d" => 30 * 24 * 3600,
            _ => 3600,
        };
        let since = Utc::now().timestamp_millis() - secs * 1000;
        let target = host_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| get_local_host_name(cfg));

        let mut rows = if range != "1h" {
            store
                .get_macmon_hourly_history(&target, since)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if rows.len() < 4 {
            rows = store
                .get_macmon_raw_samples(&target, since)
                .unwrap_or_default();
        }
        if rows.len() <= 72 {
            return rows;
        }
        let step = rows.len().div_ceil(72);
        let mut out = Vec::with_capacity(74);
        for (i, row) in rows.iter().enumerate() {
            if i % step == 0 {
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

    async fn macmon_loop(&self, cfg: AppConfig, store: MonitorStore) {
        while !self.stopped.load(Ordering::SeqCst) {
            let env_bin = std::env::var("MACMON_BIN").unwrap_or_default();
            let Some(bin) = find_executable(&[
                env_bin.as_str(),
                "/opt/homebrew/bin/macmon",
                "/usr/local/bin/macmon",
            ]) else {
                // Intel Macs or hosts without macmon gracefully use sysctl/vm_stat/top fallback.
                return;
            };

            let mut cmd = Command::new(&bin);
            cmd.args(["pipe", "-i", "2000"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .env("PATH", default_search_path())
                .kill_on_drop(true);

            let Ok(mut child) = cmd.spawn() else {
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            };
            {
                let mut pid_guard = self.macmon_pid.lock().await;
                *pid_guard = child.id();
            }

            if let Some(stdout) = child.stdout.take() {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if self.stopped.load(Ordering::SeqCst) {
                        let _ = child.kill().await;
                        break;
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(sample) = serde_json::from_str::<MacmonSample>(trimmed) {
                        {
                            let mut st = self.state.write().await;
                            st.latest = Some(sample.clone());
                        }
                        self.maybe_persist(&cfg, &store, &sample).await;
                        let _ = self.tx.send(sample);
                    }
                }
            }

            {
                let mut pid_guard = self.macmon_pid.lock().await;
                *pid_guard = None;
            }
            let _ = child.wait().await;
            if !self.stopped.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }
    }

    async fn maybe_persist(&self, cfg: &AppConfig, store: &MonitorStore, s: &MacmonSample) {
        if cfg.is_node_mode() {
            return;
        }
        let mut last = self.last_persist.lock().await;
        if let Some(at) = *last {
            if at.elapsed() < Duration::from_secs(10) {
                return;
            }
        }
        *last = Some(Instant::now());
        drop(last);

        let mem_pct = if s.memory.ram_total > 0.0 {
            (s.memory.ram_usage / s.memory.ram_total) * 100.0
        } else {
            0.0
        };
        let cpu_pct = s.cpu_active_ratio.unwrap_or(s.cpu_usage_pct) * 100.0;
        let gpu_pct = s.gpu_scaled_ratio * 100.0;
        let fan_rpm = s.fans.first().map(|f| f.rpm.round() as i64).unwrap_or(0);
        let _ = store.record_macmon_sample(&MacmonSampleInput {
            ts: Utc::now().timestamp_millis(),
            host_id: get_local_host_name(cfg),
            cpu_pct,
            mem_pct,
            mem_pressure: s.memory.pressure_percent,
            gpu_pct,
            cpu_temp: s.temp.cpu_temp_avg,
            gpu_temp: s.temp.gpu_temp_avg,
            fan_rpm,
            sys_power: s.sys_power,
            chip_power: s.chip_power,
            disk_read_mb: s.disk_read / (1024.0 * 1024.0),
            disk_write_mb: s.disk_write / (1024.0 * 1024.0),
            net_in_mb: s.net_in / (1024.0 * 1024.0),
            net_out_mb: s.net_out / (1024.0 * 1024.0),
        });
    }

    async fn maybe_persist_fallback(&self, cfg: &AppConfig, store: &MonitorStore) {
        if cfg.is_node_mode() {
            return;
        }
        let snap = self.state.read().await.clone();
        if snap.latest.is_some() {
            return;
        }
        let mut last = self.last_persist.lock().await;
        if let Some(at) = *last {
            if at.elapsed() < Duration::from_secs(15) {
                return;
            }
        }
        *last = Some(Instant::now());
        drop(last);

        let total_gb = snap.meta.memory_gb;
        let used_gb = snap.mem_breakdown.app_gb
            + snap.mem_breakdown.wired_gb
            + snap.mem_breakdown.compressed_gb;
        let mem_pct = if total_gb > 0.0 {
            ((used_gb / total_gb) * 100.0).min(100.0)
        } else {
            0.0
        };
        let net_in: f64 = snap.net_interfaces.iter().map(|i| i.rx_rate_mb).sum();
        let net_out: f64 = snap.net_interfaces.iter().map(|i| i.tx_rate_mb).sum();
        let cpu_pct = snap
            .cpu_breakdown_fallback
            .as_ref()
            .map(|c| c.pct)
            .unwrap_or(0.0);

        let _ = store.record_macmon_sample(&MacmonSampleInput {
            ts: Utc::now().timestamp_millis(),
            host_id: get_local_host_name(cfg),
            cpu_pct,
            mem_pct,
            mem_pressure: (mem_pct * 0.55).round(),
            gpu_pct: 0.0,
            cpu_temp: 0.0,
            gpu_temp: 0.0,
            fan_rpm: 0,
            sys_power: 0.0,
            chip_power: 0.0,
            disk_read_mb: 0.0,
            disk_write_mb: 0.0,
            net_in_mb: net_in,
            net_out_mb: net_out,
        });
    }

    pub async fn refresh_meta(&self) {
        let ts_bin = find_executable(&[
            "/opt/homebrew/bin/tailscale",
            "/usr/local/bin/tailscale",
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ]);
        let (chip_out, os_out, mem_out, ncpu_out, lan_ip, ts_ip) = tokio::join!(
            run_cmd_stdout("sysctl", &["-n", "machdep.cpu.brand_string"], 2500),
            run_cmd_stdout("sw_vers", &["-productVersion"], 2500),
            run_cmd_stdout("sysctl", &["-n", "hw.memsize"], 2500),
            run_cmd_stdout("sysctl", &["-n", "hw.ncpu"], 2500),
            detect_lan_ip(),
            async {
                let Some(bin) = ts_bin else {
                    return String::new();
                };
                let mut cmd = Command::new(bin);
                cmd.args(["ip", "-4"])
                    .env("TAILSCALE_BE_CLI", "1")
                    .env("TERM", "xterm-256color")
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                match tokio::time::timeout(Duration::from_secs(4), cmd.output()).await {
                    Ok(Ok(out)) if out.status.success() => {
                        String::from_utf8_lossy(&out.stdout).trim().to_string()
                    }
                    _ => String::new(),
                }
            }
        );

        let memory_gb = mem_out
            .and_then(|s| s.trim().parse::<f64>().ok())
            .map(|bytes| round_to(bytes / 1024_f64.powi(3), 1))
            .unwrap_or(0.0);
        let core_count = ncpu_out
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|n| n.get() as i64)
                    .unwrap_or(1)
            });

        let mut st = self.state.write().await;
        st.meta = LocalMachineMeta {
            hostname: hostname::get()
                .ok()
                .and_then(|s| s.into_string().ok())
                .unwrap_or_else(|| "local-mac".to_string()),
            chip: chip_out
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Mac".to_string()),
            os_version: os_out
                .map(|s| format!("macOS {}", s.trim()))
                .unwrap_or_else(|| "macOS".to_string()),
            arch: std::env::consts::ARCH.to_string(),
            core_count,
            memory_gb,
            lan_ip,
            tailscale_ip: ts_ip,
        };
    }

    async fn refresh_aux(&self, cfg: &AppConfig, store: &MonitorStore) {
        let has_macmon = self.is_macmon_live().await;
        let (procs, vm, disk, net_raw, ctrs, cpu_fb, load_out) = tokio::join!(
            refresh_top_processes(),
            run_cmd_stdout("vm_stat", &[], 2500),
            run_cmd_stdout("df", &["-k", "/"], 2500),
            run_cmd_stdout("netstat", &["-ibn"], 3000),
            sample_docker_containers(),
            async {
                if has_macmon {
                    return None;
                }
                let stdout = run_cmd_stdout("top", &["-l", "1", "-n", "0"], 3500).await?;
                let caps = TOP_CPU_RE.captures(&stdout)?;
                let user = caps[1].parse::<f64>().ok()?;
                let system = caps[2].parse::<f64>().ok()?;
                let idle = caps[3].parse::<f64>().ok()?;
                Some(CpuBreakdownFallback {
                    pct: round_to(user + system, 1),
                    user: round_to(user, 1),
                    system: round_to(system, 1),
                    idle: round_to(idle, 1),
                })
            },
            run_cmd_stdout("sysctl", &["-n", "vm.loadavg"], 2000),
        );

        let net_interfaces = match net_raw {
            Some(stdout) => self.compute_net_interfaces(&stdout).await,
            None => Vec::new(),
        };

        {
            let mut st = self.state.write().await;
            if let Some(p) = procs {
                st.top_processes = p;
            }
            if let Some(v) = vm.as_deref().and_then(parse_vm_stat_output) {
                st.mem_breakdown = v;
            }
            if let Some(d) = disk.as_deref().and_then(parse_df_root_output) {
                st.disk_stats = d;
            }
            if !net_interfaces.is_empty() {
                st.net_interfaces = net_interfaces;
            }
            st.containers = ctrs;
            st.cpu_breakdown_fallback = if has_macmon { None } else { cpu_fb };
            if let Some(la) = load_out.as_deref() {
                st.load_avg = parse_sysctl_loadavg(la);
            }
        }

        self.maybe_persist_fallback(cfg, store).await;
    }

    async fn compute_net_interfaces(&self, stdout: &str) -> Vec<NativeNetInterface> {
        let by_iface = parse_netstat_ibn(stdout);
        let now = Instant::now();
        let mut prev_map = self.prev_net.lock().await;
        let mut list = Vec::new();
        for (name, (rx, tx)) in by_iface {
            let (mut rx_rate, mut tx_rate) = (0.0, 0.0);
            if let Some(&(prev_rx, prev_tx, prev_at)) = prev_map.get(&name) {
                let dt = now.duration_since(prev_at).as_secs_f64();
                if dt > 0.0 {
                    if rx >= prev_rx {
                        rx_rate = round_to(((rx - prev_rx) as f64 / (1024.0 * 1024.0)) / dt, 2);
                    }
                    if tx >= prev_tx {
                        tx_rate = round_to(((tx - prev_tx) as f64 / (1024.0 * 1024.0)) / dt, 2);
                    }
                }
            }
            prev_map.insert(name.clone(), (rx, tx, now));
            let rx_total_gb = round_to(rx as f64 / 1024_f64.powi(3), 2);
            let tx_total_gb = round_to(tx as f64 / 1024_f64.powi(3), 2);
            if rx_total_gb > 0.01 || tx_total_gb > 0.01 || rx_rate > 0.0 || tx_rate > 0.0 {
                list.push(NativeNetInterface {
                    name,
                    tx_rate_mb: tx_rate,
                    rx_rate_mb: rx_rate,
                    tx_total_gb,
                    rx_total_gb,
                });
            }
        }
        list.sort_by(|a, b| {
            (b.tx_total_gb + b.rx_total_gb)
                .partial_cmp(&(a.tx_total_gb + a.rx_total_gb))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        list.truncate(6);
        list
    }
}

pub async fn sample_one_shot_basics() -> (NativeDiskStats, MemoryBreakdown, [f64; 3], u64) {
    let (df_out, vm_out, load_out, boot_out) = tokio::join!(
        run_cmd_stdout("df", &["-k", "/"], 2500),
        run_cmd_stdout("vm_stat", &[], 2500),
        run_cmd_stdout("sysctl", &["-n", "vm.loadavg"], 2000),
        run_cmd_stdout("sysctl", &["-n", "kern.boottime"], 2000),
    );
    let disk = df_out
        .as_deref()
        .and_then(parse_df_root_output)
        .unwrap_or_default();
    let mem = vm_out
        .as_deref()
        .and_then(parse_vm_stat_output)
        .unwrap_or_default();
    let load = load_out
        .as_deref()
        .map(parse_sysctl_loadavg)
        .unwrap_or([0.0, 0.0, 0.0]);
    let uptime_sec = boot_out
        .as_deref()
        .and_then(|s| s.split("sec = ").nth(1))
        .and_then(|rest| {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<i64>().ok()
        })
        .map(|boot_sec| (Utc::now().timestamp() - boot_sec).max(0) as u64)
        .unwrap_or(0);
    (disk, mem, load, uptime_sec)
}

async fn detect_lan_ip() -> String {
    if let Some(stdout) = run_cmd_stdout("route", &["-n", "get", "default"], 2000).await {
        if let Some(caps) = ROUTE_IFACE_RE.captures(&stdout) {
            let iface = caps[1].trim();
            if let Some(ip) = run_cmd_stdout("ipconfig", &["getifaddr", iface], 2000).await {
                let t = ip.trim();
                if !t.is_empty() {
                    return t.to_string();
                }
            }
        }
    }
    for iface in ["en0", "en1"] {
        if let Some(ip) = run_cmd_stdout("ipconfig", &["getifaddr", iface], 2000).await {
            let t = ip.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    "127.0.0.1".to_string()
}

async fn refresh_top_processes() -> Option<Vec<HostProcess>> {
    let stdout = run_cmd_stdout("ps", &["-axo", "pid=,pcpu=,pmem=,rss=,args=", "-r"], 4000).await?;
    let all = parse_ps_output(&stdout, true, 140);

    let mut top_cpu = all.clone();
    top_cpu.sort_by(|a, b| {
        b.cpu
            .partial_cmp(&a.cpu)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.rss_mb
                    .partial_cmp(&a.rss_mb)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    top_cpu.truncate(40);

    let mut top_mem = all;
    top_mem.sort_by(|a, b| {
        b.rss_mb
            .partial_cmp(&a.rss_mb)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.cpu
                    .partial_cmp(&a.cpu)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    top_mem.truncate(40);

    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for p in top_cpu.into_iter().chain(top_mem) {
        if seen.insert(p.pid) {
            merged.push(p);
        }
    }
    Some(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ps_without_low_pid_truncation() {
        let sample = "\
  100  0.5  0.2  25600 /System/Library/Frameworks/CoreServices.framework/mds_stores\n\
98432 14.2 12.8 8388608 /Applications/LM Studio.app/Contents/MacOS/LM Studio --headless\n\
54321  0.0  0.0   2048 /usr/sbin/tiny-daemon\n";
        let all = parse_ps_output(sample, false, 180);
        assert_eq!(all.len(), 3);
        assert_eq!(all[1].pid, 98432);
        assert_eq!(all[1].name, "LM Studio");
        assert_eq!(all[1].rss_mb, 8192.0);

        let filtered = parse_ps_output(sample, true, 140);
        assert_eq!(filtered.len(), 2);
        assert!(filtered.iter().any(|p| p.pid == 98432));
    }

    #[test]
    fn parses_vm_stat_df_mem_and_loadavg() {
        let vm = "\
Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                               10240.
Pages speculative:                         2048.
Pages wired down:                        131072.
Pages occupied by compressor:             65536.
Pages purgeable:                          16384.
File-backed pages:                       131072.
Anonymous pages:                         262144.
";
        let mb = parse_vm_stat_output(vm).unwrap();
        assert_eq!(mb.wired_gb, 2.0);
        assert_eq!(mb.compressed_gb, 1.0);
        assert_eq!(mb.app_gb, 3.75);
        assert_eq!(mb.cached_gb, 2.25);

        let df = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s1s1 971350180 10240000 300000000 4% /\n";
        let disk = parse_df_root_output(df).unwrap();
        assert!(disk.total_gb > 900.0);
        assert!(disk.used_gb > 600.0);

        assert_eq!(parse_mem_usage_to_mb("1.5GiB / 8GiB"), 1536.0);
        assert_eq!(parse_mem_usage_to_mb("512MiB / 2GiB"), 512.0);
        assert_eq!(
            parse_sysctl_loadavg("{ 2.41 2.18 1.94 }"),
            [2.41, 2.18, 1.94]
        );
    }

    #[test]
    fn parses_netstat_ibn_link_rows() {
        let sample = "\
Name       Mtu   Network       Address            Ipkts Ierrs     Ibytes    Opkts Oerrs     Obytes  Coll
en0        1500  <Link#14>     aa:bb:cc:dd:ee:ff   1000     0   10485760      800     0    5242880     0
lo0        16384 <Link#1>      127.0.0.1           5000     0    9999999     5000     0    9999999     0
utun4      1280  <Link#20>                         100      0    2097152      90      0    1048576     0
";
        let parsed = parse_netstat_ibn(sample);
        assert_eq!(parsed.get("en0"), Some(&(10_485_760, 5_242_880)));
        assert_eq!(parsed.get("utun4"), Some(&(2_097_152, 1_048_576)));
        assert!(!parsed.contains_key("lo0"));
    }
}
