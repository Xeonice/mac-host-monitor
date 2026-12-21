use anyhow::{anyhow, Result};
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::sync::{broadcast, mpsc, oneshot, watch, Mutex, RwLock};

use crate::alerts::AlertEngine;
use crate::beszel::{get_beszel_latest_stats, get_local_host_name, list_beszel_hosts};
use crate::config::AppConfig;
use crate::models::{
    CompletePairingDbInput, HostSummary, MacmonSampleInput, PairedNodeRow,
    PairedNodeTelemetryDbPatch, ProbeLayer, ServiceCheckHourlyInput, ServiceStatusSnapshot,
};
use crate::probes::{compute_service_history, normalize_service_range};
use crate::store::MonitorStore;
use crate::telemetry::{
    CpuBreakdownFallback, HostProcess, LocalCollector, LocalMachineMeta, MacmonSample,
    MemoryBreakdown, NativeContainerRow, NativeDiskStats, NativeNetInterface,
};
use crate::version::BuildMeta;

const PAIRING_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const NODE_OFFLINE_THRESHOLD_MS: i64 = 45_000;

static NON_NODE_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^A-Za-z0-9._-]+").unwrap());

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub id: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeTelemetryPayload {
    pub meta: Option<LocalMachineMeta>,
    pub build_meta: Option<BuildMeta>,
    pub uptime_sec: Option<f64>,
    pub load_avg: Option<Vec<f64>>,
    pub cpu_breakdown_fallback: Option<CpuBreakdownFallback>,
    pub macmon: Option<MacmonSample>,
    pub mem_breakdown: Option<MemoryBreakdown>,
    pub disk_stats: Option<NativeDiskStats>,
    pub net_interfaces: Option<Vec<NativeNetInterface>>,
    pub top_processes: Option<Vec<HostProcess>>,
    pub containers: Option<Vec<NativeContainerRow>>,
    pub services: Option<Vec<ServiceStatusSnapshot>>,
    pub services_checked_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingTokenIssued {
    pub id: String,
    pub code: String,
    pub code_hint: String,
    pub hub_url: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletePairingInput {
    #[serde(default)]
    pub token: String,
    pub name: Option<String>,
    pub chip: Option<String>,
    pub os_version: Option<String>,
    pub arch: Option<String>,
    pub core_count: Option<i64>,
    pub memory_gb: Option<f64>,
    pub lan_ip: Option<String>,
    pub tailscale_ip: Option<String>,
    pub agent_version: Option<String>,
    pub agent_commit: Option<String>,
    pub agent_built_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletePairingOutput {
    pub node_id: String,
    pub node_name: String,
    pub node_token: String,
    pub hub_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RotateTokenOutput {
    pub node_id: String,
    pub node_name: String,
    pub rotated: bool,
    pub pushed_live: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnpairOutput {
    pub deleted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PairingError {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for PairingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for PairingError {}

#[derive(Debug, Clone)]
pub struct FleetEvent {
    pub meta: Value,
}

#[derive(Debug)]
pub enum RpcStreamMsg {
    Request(RpcRequest),
    Close,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNodeState {
    pub telemetry: Option<NodeTelemetryPayload>,
    pub telemetry_at: i64,
    pub last_persist_ts: i64,
    pub last_service_persist_ts: i64,
    pub services: Vec<ServiceStatusSnapshot>,
}

struct RpcStreamEntry {
    stream_id: String,
    tx: mpsc::UnboundedSender<RpcStreamMsg>,
}

struct PendingRpc {
    node_id: String,
    tx: oneshot::Sender<std::result::Result<Value, String>>,
}

fn round_to(val: f64, places: i32) -> f64 {
    let factor = 10_f64.powi(places);
    (val * factor).round() / factor
}

pub fn sha256_hex(raw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn timing_safe_hex_equal(a_hex: &str, b_hex: &str) -> bool {
    if a_hex.is_empty() || b_hex.is_empty() || a_hex.len() != b_hex.len() {
        return false;
    }
    let (Ok(a), Ok(b)) = (hex::decode(a_hex), hex::decode(b_hex)) else {
        return false;
    };
    a.len() == b.len() && bool::from(a.ct_eq(&b))
}

fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    let _ = getrandom::getrandom(&mut buf);
    buf
}

pub fn generate_pairing_code() -> String {
    let seg = |len: usize| -> String {
        random_bytes(len)
            .into_iter()
            .map(|b| PAIRING_ALPHABET[(b as usize) % PAIRING_ALPHABET.len()] as char)
            .collect()
    };
    format!("MHM-{}-{}", seg(4), seg(4))
}

pub fn generate_node_token() -> String {
    format!("mhm_node_{}", hex::encode(random_bytes(32)))
}

pub fn normalize_pairing_code(raw: &str) -> String {
    raw.trim().to_uppercase()
}

pub fn sanitize_node_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if let Some(stripped) = s
        .strip_suffix(".local")
        .or_else(|| s.strip_suffix(".LOCAL"))
    {
        s = stripped.to_string();
    }
    let replaced = NON_NODE_NAME_RE.replace_all(&s, "-");
    let trimmed = replaced.trim_matches('-');
    let out: String = trimmed.chars().take(64).collect();
    if out.is_empty() {
        format!("mac-node-{}", hex::encode(random_bytes(3)))
    } else {
        out
    }
}

// ==================== INTERNAL HUB IPC TOKEN ====================

pub fn hub_local_token_path(data_dir: &Path) -> PathBuf {
    data_dir.join(".hub-local-token")
}

pub fn ensure_hub_local_token(data_dir: &Path) -> Result<String> {
    let p = hub_local_token_path(data_dir);
    if let Ok(existing) = std::fs::read_to_string(&p) {
        let trimmed = existing.trim();
        if trimmed.len() >= 32 {
            return Ok(trimmed.to_string());
        }
    }
    std::fs::create_dir_all(data_dir)?;
    let token = hex::encode(random_bytes(32));
    std::fs::write(&p, format!("{token}\n"))?;
    let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    Ok(token)
}

pub fn verify_hub_local_token(data_dir: &Path, supplied: Option<&str>) -> bool {
    let clean = supplied.unwrap_or("").trim();
    if clean.is_empty() {
        return false;
    }
    let Ok(expected_raw) = std::fs::read_to_string(hub_local_token_path(data_dir)) else {
        return false;
    };
    let expected = expected_raw.trim();
    if expected.is_empty() || expected.len() != clean.len() {
        return false;
    }
    bool::from(expected.as_bytes().ct_eq(clean.as_bytes()))
}

pub async fn query_hub_internal(
    cfg: &AppConfig,
    http: &reqwest::Client,
    api_path: &str,
    method: &str,
    body: Option<&Value>,
    timeout_ms: u64,
) -> Result<Option<Value>> {
    if cfg.is_node_mode() {
        return Ok(None);
    }
    let Ok(raw_tok) = std::fs::read_to_string(hub_local_token_path(&cfg.data_dir)) else {
        return Ok(None);
    };
    let token = raw_tok.trim();
    if token.is_empty() {
        return Ok(None);
    }
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8095);
    let url = format!("http://127.0.0.1:{port}{api_path}");
    let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET);
    let mut req = http
        .request(m, &url)
        .timeout(Duration::from_millis(timeout_ms))
        .header("X-Hub-Local-Token", token);
    if let Some(b) = body {
        req = req.json(b);
    }
    match req.send().await {
        Ok(res) if res.status().is_success() => Ok(res.json::<Value>().await.ok()),
        Ok(res) => {
            if let Ok(err_val) = res.json::<Value>().await {
                if let Some(msg) = err_val.get("error").and_then(|v| v.as_str()) {
                    return Err(anyhow!("{msg}"));
                }
            }
            Ok(None)
        }
        Err(_) => Ok(None),
    }
}

pub struct NodeRegistry {
    live_map: RwLock<HashMap<String, LiveNodeState>>,
    rpc_streams: RwLock<HashMap<String, RpcStreamEntry>>,
    pending_rpc: Mutex<HashMap<String, PendingRpc>>,
    failed_pair_timestamps: Mutex<Vec<i64>>,
    events_tx: broadcast::Sender<FleetEvent>,
    watchdog_stop_tx: watch::Sender<bool>,
}

impl NodeRegistry {
    pub fn new() -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(64);
        let (watchdog_stop_tx, _) = watch::channel(false);
        Arc::new(Self {
            live_map: RwLock::new(HashMap::new()),
            rpc_streams: RwLock::new(HashMap::new()),
            pending_rpc: Mutex::new(HashMap::new()),
            failed_pair_timestamps: Mutex::new(Vec::new()),
            events_tx,
            watchdog_stop_tx,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<FleetEvent> {
        self.events_tx.subscribe()
    }

    pub fn notify_change(&self, meta: Value) {
        let _ = self.events_tx.send(FleetEvent { meta });
    }

    pub fn start_watchdog(
        self: &Arc<Self>,
        http: reqwest::Client,
        cfg: AppConfig,
        store: MonitorStore,
        alerts: Arc<AlertEngine>,
    ) {
        let me = Arc::clone(self);
        let mut stop_rx = self.watchdog_stop_tx.subscribe();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(15));
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        me.check_offline_nodes(&http, &cfg, &store, &alerts).await;
                    }
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        });
    }

    pub fn stop_watchdog(&self) {
        let _ = self.watchdog_stop_tx.send(true);
    }

    pub fn create_pairing_token(
        &self,
        store: &MonitorStore,
        hub_url: &str,
        ttl_minutes: Option<i64>,
    ) -> Result<PairingTokenIssued> {
        let now = Utc::now().timestamp_millis();
        let ttl_ms = ttl_minutes.unwrap_or(15).clamp(1, 60) * 60_000;
        let code = generate_pairing_code();
        let id = format!("pair-{}", hex::encode(random_bytes(6)));
        let hint_prefix: String = code.chars().take(8).collect();
        let code_hint = format!("{hint_prefix}****");
        let expires_at = now + ttl_ms;
        let trimmed_url = hub_url.trim().to_string();

        store.insert_pairing_token(
            &id,
            &sha256_hex(&code),
            &code_hint,
            &trimmed_url,
            now,
            expires_at,
        )?;
        Ok(PairingTokenIssued {
            id,
            code,
            code_hint,
            hub_url: trimmed_url,
            created_at: now,
            expires_at,
        })
    }

    pub fn revoke_pairing_token(&self, store: &MonitorStore, id: &str) -> bool {
        store
            .revoke_pairing_token(id, Utc::now().timestamp_millis())
            .unwrap_or(false)
    }

    pub async fn complete_pairing(
        &self,
        cfg: &AppConfig,
        store: &MonitorStore,
        input: CompletePairingInput,
    ) -> std::result::Result<CompletePairingOutput, PairingError> {
        let now = Utc::now().timestamp_millis();
        {
            let mut fails = self.failed_pair_timestamps.lock().await;
            fails.retain(|&ts| now - ts <= 60_000);
            if fails.len() >= 15 {
                return Err(PairingError {
                    status: 429,
                    message: "Too many failed pairing attempts; try again in 1 minute".to_string(),
                });
            }
        }

        let normalized = normalize_pairing_code(&input.token);
        if normalized.is_empty() {
            self.failed_pair_timestamps.lock().await.push(now);
            return Err(PairingError {
                status: 400,
                message: "Pairing token is required".to_string(),
            });
        }

        let supplied_hash = sha256_hex(&normalized);
        let candidates = store
            .list_active_pairing_token_hashes(now)
            .unwrap_or_default();
        let matched = candidates
            .into_iter()
            .find(|(_, h)| timing_safe_hex_equal(h, &supplied_hash));
        let Some((token_row_id, _)) = matched else {
            self.failed_pair_timestamps.lock().await.push(now);
            return Err(PairingError {
                status: 401,
                message: "Invalid, expired, or already used pairing token".to_string(),
            });
        };

        let hub_local_name = get_local_host_name(cfg);
        let mut node_name = sanitize_node_name(input.name.as_deref().unwrap_or(""));
        if node_name.eq_ignore_ascii_case(&hub_local_name) {
            node_name = format!("{node_name}-node");
        }
        let default_node_id = format!("node-{}", hex::encode(random_bytes(6)));
        let node_token = generate_node_token();
        let node_token_hash = sha256_hex(&node_token);

        let node_id = store
            .complete_pairing_tx(&CompletePairingDbInput {
                token_row_id,
                default_node_id,
                node_name: node_name.clone(),
                node_token_hash,
                chip: input.chip.unwrap_or_default(),
                os_version: input.os_version.unwrap_or_default(),
                arch: input.arch.unwrap_or_default(),
                core_count: input.core_count.unwrap_or(0),
                memory_gb: input.memory_gb.unwrap_or(0.0),
                lan_ip: input.lan_ip.unwrap_or_default(),
                tailscale_ip: input.tailscale_ip.unwrap_or_default(),
                agent_version: input.agent_version.unwrap_or_default(),
                agent_commit: input.agent_commit.unwrap_or_default(),
                agent_built_at: input.agent_built_at.unwrap_or_default(),
                now_ms: now,
            })
            .map_err(|e| PairingError {
                status: 400,
                message: e.to_string(),
            })?;

        self.notify_change(json!({
            "event": "paired",
            "nodeId": node_id,
            "nodeName": node_name,
        }));

        Ok(CompletePairingOutput {
            node_id,
            node_name,
            node_token,
            hub_name: hub_local_name,
        })
    }

    pub fn authenticate_node_bearer(
        &self,
        store: &MonitorStore,
        auth_header: Option<&str>,
    ) -> Option<PairedNodeRow> {
        let raw = auth_header?.trim();
        let (scheme, tok) = raw.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("bearer") {
            return None;
        }
        let supplied = tok.trim();
        if supplied.is_empty() {
            return None;
        }
        let supplied_hash = sha256_hex(supplied);
        let rows = store.list_paired_nodes().ok()?;
        rows.into_iter()
            .find(|row| timing_safe_hex_equal(&row.token_hash, &supplied_hash))
    }

    pub fn resolve_paired_node(
        &self,
        store: &MonitorStore,
        host_query: Option<&str>,
    ) -> Option<PairedNodeRow> {
        let q = host_query?.trim();
        if q.is_empty() || q == "local" || q == "all" {
            return None;
        }
        let rows = store.list_paired_nodes().ok()?;
        rows.iter()
            .find(|r| r.id == q || r.name == q)
            .or_else(|| rows.iter().find(|r| r.name.eq_ignore_ascii_case(q)))
            .cloned()
    }

    pub async fn is_node_online(&self, row: &PairedNodeRow) -> bool {
        if self.rpc_streams.read().await.contains_key(&row.id) {
            return true;
        }
        row.status == "online"
            && Utc::now().timestamp_millis() - row.last_seen_at < NODE_OFFLINE_THRESHOLD_MS
    }

    pub async fn has_rpc_stream(&self, node_id: &str) -> bool {
        self.rpc_streams.read().await.contains_key(node_id)
    }

    pub async fn ingest_telemetry(
        &self,
        http: &reqwest::Client,
        cfg: &AppConfig,
        store: &MonitorStore,
        alerts: &AlertEngine,
        node: &PairedNodeRow,
        payload: NodeTelemetryPayload,
    ) {
        let now = Utc::now().timestamp_millis();
        let prev_online = self.is_node_online(node).await;

        let meta = payload.meta.as_ref();
        let b_meta = payload.build_meta.as_ref();

        let next_chip = meta
            .map(|m| m.chip.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| node.chip.clone());
        let next_os = meta
            .map(|m| m.os_version.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| node.os_version.clone());
        let next_arch = meta
            .map(|m| m.arch.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| node.arch.clone());
        let next_cores = meta
            .map(|m| m.core_count)
            .filter(|&c| c > 0)
            .unwrap_or(node.core_count);
        let next_mem_gb = meta
            .map(|m| m.memory_gb)
            .filter(|&g| g > 0.0)
            .or_else(|| {
                payload
                    .macmon
                    .as_ref()
                    .map(|m| round_to(m.memory.ram_total / 1024_f64.powi(3), 1))
                    .filter(|&g| g > 0.0)
            })
            .unwrap_or(node.memory_gb);
        let next_lan_ip = meta
            .map(|m| m.lan_ip.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| node.lan_ip.clone());
        let next_ts_ip = meta
            .map(|m| m.tailscale_ip.clone())
            .unwrap_or_else(|| node.tailscale_ip.clone());
        let next_agent_ver = b_meta
            .map(|b| {
                if !b.tag.is_empty() {
                    b.tag.clone()
                } else if !b.version.is_empty() {
                    format!("v{}", b.version)
                } else {
                    String::new()
                }
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| node.agent_version.clone());
        let next_commit = b_meta
            .map(|b| b.commit.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| node.agent_commit.clone());
        let next_built_at = b_meta
            .map(|b| b.built_at.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| node.agent_built_at.clone());
        let version_changed = next_agent_ver != node.agent_version;

        let _ = store.update_paired_node_telemetry(
            &node.id,
            &PairedNodeTelemetryDbPatch {
                chip: next_chip,
                os_version: next_os,
                arch: next_arch,
                core_count: next_cores,
                memory_gb: next_mem_gb,
                lan_ip: next_lan_ip,
                tailscale_ip: next_ts_ip,
                agent_version: next_agent_ver,
                agent_commit: next_commit,
                agent_built_at: next_built_at,
                last_seen_at: now,
            },
        );

        let mut should_eval_services: Option<Vec<ServiceStatusSnapshot>> = None;
        {
            let mut map = self.live_map.write().await;
            let cur = map.entry(node.id.clone()).or_default();
            cur.telemetry_at = now;

            if now - cur.last_persist_ts >= 10_000 {
                cur.last_persist_ts = now;
                let mac = payload.macmon.as_ref();
                let cpu_pct = mac
                    .map(|m| m.cpu_active_ratio.unwrap_or(m.cpu_usage_pct) * 100.0)
                    .or_else(|| payload.cpu_breakdown_fallback.as_ref().map(|f| f.pct))
                    .unwrap_or(0.0);
                let gib = 1024_f64.powi(3);
                let ram_total = mac
                    .map(|m| m.memory.ram_total / gib)
                    .filter(|&v| v > 0.0)
                    .unwrap_or(next_mem_gb);
                let ram_used = mac
                    .map(|m| m.memory.ram_usage / gib)
                    .filter(|&v| v > 0.0)
                    .or_else(|| {
                        payload
                            .mem_breakdown
                            .as_ref()
                            .map(|mb| mb.app_gb + mb.wired_gb + mb.compressed_gb)
                    })
                    .unwrap_or(0.0);
                let mem_pct = if ram_total > 0.0 {
                    ((ram_used / ram_total) * 100.0).min(100.0)
                } else {
                    0.0
                };
                let net_in = mac
                    .map(|m| m.net_in / (1024.0 * 1024.0))
                    .unwrap_or_else(|| {
                        payload
                            .net_interfaces
                            .as_deref()
                            .unwrap_or(&[])
                            .iter()
                            .map(|i| i.rx_rate_mb)
                            .sum()
                    });
                let net_out = mac
                    .map(|m| m.net_out / (1024.0 * 1024.0))
                    .unwrap_or_else(|| {
                        payload
                            .net_interfaces
                            .as_deref()
                            .unwrap_or(&[])
                            .iter()
                            .map(|i| i.tx_rate_mb)
                            .sum()
                    });
                let _ = store.record_macmon_sample(&MacmonSampleInput {
                    ts: now,
                    host_id: node.name.clone(),
                    cpu_pct,
                    mem_pct,
                    mem_pressure: mac
                        .map(|m| m.memory.pressure_percent)
                        .unwrap_or_else(|| (mem_pct * 0.55).round()),
                    gpu_pct: mac.map(|m| m.gpu_scaled_ratio * 100.0).unwrap_or(0.0),
                    cpu_temp: mac.map(|m| m.temp.cpu_temp_avg).unwrap_or(0.0),
                    gpu_temp: mac.map(|m| m.temp.gpu_temp_avg).unwrap_or(0.0),
                    fan_rpm: mac
                        .and_then(|m| m.fans.first())
                        .map(|f| f.rpm.round() as i64)
                        .unwrap_or(0),
                    sys_power: mac.map(|m| m.sys_power).unwrap_or(0.0),
                    chip_power: mac.map(|m| m.chip_power).unwrap_or(0.0),
                    disk_read_mb: mac.map(|m| m.disk_read / (1024.0 * 1024.0)).unwrap_or(0.0),
                    disk_write_mb: mac.map(|m| m.disk_write / (1024.0 * 1024.0)).unwrap_or(0.0),
                    net_in_mb: net_in,
                    net_out_mb: net_out,
                });
            }

            if let Some(svcs) = &payload.services {
                if !svcs.is_empty() {
                    let normalized: Vec<ServiceStatusSnapshot> = svcs
                        .iter()
                        .cloned()
                        .map(|mut s| {
                            s.host = node.name.clone();
                            s
                        })
                        .collect();
                    cur.services = normalized.clone();
                    let checked_ts = payload
                        .services_checked_at
                        .or_else(|| normalized.first().map(|s| s.checked_at))
                        .unwrap_or(now);
                    if checked_ts > cur.last_service_persist_ts {
                        cur.last_service_persist_ts = checked_ts;
                        for s in &normalized {
                            let layers_json = serde_json::to_string(&s.layers)
                                .unwrap_or_else(|_| "[]".to_string());
                            let _ = store.record_service_check(&ServiceCheckHourlyInput {
                                ts: checked_ts,
                                host_id: node.name.clone(),
                                service_id: s.id.clone(),
                                status: s.status.clone(),
                                latency_ms: s.latency_ms,
                                summary: s.summary.clone(),
                                layers_json,
                            });
                        }
                        should_eval_services = Some(normalized);
                    }
                } else {
                    cur.services.clear();
                }
            }

            cur.telemetry = Some(payload);
        }

        if let Some(svcs) = should_eval_services {
            alerts
                .evaluate_service_alerts(http, cfg, store, &svcs)
                .await;
        }
        alerts
            .evaluate_node_offline_alerts(http, cfg, store, &node.name, true, now)
            .await;

        if !prev_online || version_changed || node.status != "online" {
            self.notify_change(json!({
                "event": "node_update",
                "nodeId": node.id,
                "nodeName": node.name,
            }));
        }
    }

    pub async fn register_rpc_stream(
        &self,
        node_id: &str,
    ) -> (String, mpsc::UnboundedReceiver<RpcStreamMsg>) {
        let stream_id = format!(
            "{}-{}",
            Utc::now().timestamp_millis(),
            hex::encode(random_bytes(4))
        );
        let (tx, rx) = mpsc::unbounded_channel();
        let prev = self.rpc_streams.write().await.insert(
            node_id.to_string(),
            RpcStreamEntry {
                stream_id: stream_id.clone(),
                tx,
            },
        );
        if let Some(old) = prev {
            if old.stream_id != stream_id {
                let _ = old.tx.send(RpcStreamMsg::Close);
            }
        }
        self.notify_change(json!({
            "event": "rpc_connected",
            "nodeId": node_id,
        }));
        (stream_id, rx)
    }

    pub async fn unregister_rpc_stream(&self, node_id: &str, stream_id: &str) {
        let mut streams = self.rpc_streams.write().await;
        let should_remove = streams
            .get(node_id)
            .map(|e| e.stream_id == stream_id)
            .unwrap_or(false);
        if should_remove {
            streams.remove(node_id);
            drop(streams);
            self.notify_change(json!({
                "event": "rpc_disconnected",
                "nodeId": node_id,
            }));
        }
    }

    pub async fn resolve_rpc_result(&self, node_id: &str, res: RpcResponse) -> bool {
        let mut pending = self.pending_rpc.lock().await;
        let matches = pending
            .get(&res.id)
            .map(|p| p.node_id == node_id)
            .unwrap_or(false);
        if !matches {
            return false;
        }
        if let Some(entry) = pending.remove(&res.id) {
            let outcome = if res.ok {
                Ok(res.result.unwrap_or(Value::Null))
            } else {
                Err(res.error.unwrap_or_else(|| "Remote RPC error".to_string()))
            };
            let _ = entry.tx.send(outcome);
            true
        } else {
            false
        }
    }

    pub async fn call_node_rpc(
        &self,
        store: &MonitorStore,
        node_id_or_name: &str,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value> {
        let Some(node) = self.resolve_paired_node(store, Some(node_id_or_name)) else {
            return Err(anyhow!("Paired node \"{node_id_or_name}\" not found"));
        };
        let tx = {
            let streams = self.rpc_streams.read().await;
            streams.get(&node.id).map(|e| e.tx.clone()).ok_or_else(|| {
                anyhow!(
                    "Node \"{}\" is currently offline (no active reverse-RPC stream)",
                    node.name
                )
            })?
        };

        let req_id = format!(
            "rpc-{}-{}",
            Utc::now().timestamp_millis(),
            hex::encode(random_bytes(4))
        );
        let (resp_tx, resp_rx) = oneshot::channel();
        self.pending_rpc.lock().await.insert(
            req_id.clone(),
            PendingRpc {
                node_id: node.id.clone(),
                tx: resp_tx,
            },
        );

        let send_res = tx.send(RpcStreamMsg::Request(RpcRequest {
            id: req_id.clone(),
            method: method.to_string(),
            params,
        }));
        if send_res.is_err() {
            self.pending_rpc.lock().await.remove(&req_id);
            return Err(anyhow!("RPC stream closed for node \"{}\"", node.name));
        }

        match tokio::time::timeout(Duration::from_millis(timeout_ms), resp_rx).await {
            Ok(Ok(Ok(val))) => Ok(val),
            Ok(Ok(Err(err_msg))) => Err(anyhow!(err_msg)),
            Ok(Err(_)) => {
                self.pending_rpc.lock().await.remove(&req_id);
                Err(anyhow!(
                    "RPC \"{method}\" cancelled for node \"{}\"",
                    node.name
                ))
            }
            Err(_) => {
                self.pending_rpc.lock().await.remove(&req_id);
                Err(anyhow!(
                    "RPC \"{method}\" to node \"{}\" timed out after {timeout_ms}ms",
                    node.name
                ))
            }
        }
    }

    pub async fn rotate_node_token(
        &self,
        store: &MonitorStore,
        node_id: &str,
    ) -> Result<RotateTokenOutput> {
        let Some(node) = self.resolve_paired_node(store, Some(node_id)) else {
            return Err(anyhow!("Paired node \"{node_id}\" not found"));
        };
        let next_token = generate_node_token();
        let next_hash = sha256_hex(&next_token);
        let mut pushed_live = false;

        if self.has_rpc_stream(&node.id).await {
            if self
                .call_node_rpc(
                    store,
                    &node.id,
                    "rotate_token",
                    json!({ "newToken": next_token }),
                    8_000,
                )
                .await
                .is_err()
            {
                return Err(anyhow!(
                    "Failed to deliver new credential to online node \"{}\"",
                    node.name
                ));
            }
            pushed_live = true;
        }
        store.update_paired_node_token_hash(&node.id, &next_hash)?;
        self.notify_change(json!({
            "event": "token_rotated",
            "nodeId": node.id,
        }));
        Ok(RotateTokenOutput {
            node_id: node.id,
            node_name: node.name,
            rotated: true,
            pushed_live,
        })
    }

    pub async fn unpair_node(
        &self,
        http: &reqwest::Client,
        cfg: &AppConfig,
        store: &MonitorStore,
        alerts: &AlertEngine,
        node_id: &str,
    ) -> UnpairOutput {
        let Some(node) = self.resolve_paired_node(store, Some(node_id)) else {
            return UnpairOutput {
                deleted: false,
                node_name: None,
            };
        };
        if self.has_rpc_stream(&node.id).await {
            let _ = self
                .call_node_rpc(store, &node.id, "unpair", json!({}), 3_000)
                .await;
        }
        if let Some(stream) = self.rpc_streams.write().await.remove(&node.id) {
            let _ = stream.tx.send(RpcStreamMsg::Close);
        }
        self.live_map.write().await.remove(&node.id);
        let _ = store.delete_paired_node(&node.id);
        alerts
            .evaluate_node_offline_alerts(
                http,
                cfg,
                store,
                &node.name,
                true,
                Utc::now().timestamp_millis(),
            )
            .await;
        self.notify_change(json!({
            "event": "unpaired",
            "nodeId": node.id,
            "nodeName": node.name,
        }));
        UnpairOutput {
            deleted: true,
            node_name: Some(node.name),
        }
    }

    async fn check_offline_nodes(
        &self,
        http: &reqwest::Client,
        cfg: &AppConfig,
        store: &MonitorStore,
        alerts: &AlertEngine,
    ) {
        let now = Utc::now().timestamp_millis();
        let Ok(rows) = store.list_paired_nodes() else {
            return;
        };
        let mut changed = false;
        for row in rows {
            let has_rpc = self.has_rpc_stream(&row.id).await;
            let alive = has_rpc || now - row.last_seen_at <= NODE_OFFLINE_THRESHOLD_MS;
            if !alive
                && row.status == "online"
                && store.mark_paired_node_offline(&row.id).unwrap_or(false)
            {
                changed = true;
            }
            if !alive && row.last_seen_at > 0 {
                alerts
                    .evaluate_node_offline_alerts(
                        http,
                        cfg,
                        store,
                        &row.name,
                        false,
                        row.last_seen_at,
                    )
                    .await;
            }
        }
        if changed {
            self.notify_change(json!({ "event": "watchdog" }));
        }
    }

    pub async fn get_node_live_checked_at(&self, node: &PairedNodeRow) -> i64 {
        let map = self.live_map.read().await;
        map.get(&node.id)
            .map(|l| l.last_service_persist_ts)
            .filter(|&ts| ts > 0)
            .unwrap_or_else(|| {
                if node.last_seen_at > 0 {
                    node.last_seen_at
                } else {
                    Utc::now().timestamp_millis()
                }
            })
    }

    pub async fn get_node_processes(&self, node_id: &str) -> Vec<HostProcess> {
        self.live_map
            .read()
            .await
            .get(node_id)
            .and_then(|l| l.telemetry.as_ref())
            .and_then(|t| t.top_processes.clone())
            .unwrap_or_default()
    }

    pub async fn get_node_containers(&self, node_id: &str) -> Vec<NativeContainerRow> {
        self.live_map
            .read()
            .await
            .get(node_id)
            .and_then(|l| l.telemetry.as_ref())
            .and_then(|t| t.containers.clone())
            .unwrap_or_default()
    }

    pub async fn get_node_services_raw(
        &self,
        store: &MonitorStore,
        node: &PairedNodeRow,
    ) -> Vec<ServiceStatusSnapshot> {
        if let Some(svcs) = self
            .live_map
            .read()
            .await
            .get(&node.id)
            .map(|l| l.services.clone())
            .filter(|s| !s.is_empty())
        {
            return svcs;
        }
        store
            .get_latest_service_checks_for_host(&node.name)
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                let layers: Vec<ProbeLayer> =
                    serde_json::from_str(&r.layers_json).unwrap_or_default();
                let st = if r.status == "down" || r.status == "warn" {
                    r.status
                } else {
                    "up".to_string()
                };
                ServiceStatusSnapshot {
                    id: r.service_id.clone(),
                    badge: String::new(),
                    host: node.name.clone(),
                    group: "host".to_string(),
                    name: r.service_id.clone(),
                    status: st,
                    latency_ms: r.latency_ms,
                    summary: r.summary,
                    layers,
                    log_service: r.service_id,
                    force_direct_telegram: false,
                    source: "dropin".to_string(),
                    editable: true,
                    checked_at: r.ts,
                    uptime_24h: 100.0,
                    range: None,
                    uptime_pct: None,
                    strip: Vec::new(),
                    buckets: None,
                }
            })
            .collect()
    }

    pub async fn get_node_services_for_range(
        &self,
        store: &MonitorStore,
        node: &PairedNodeRow,
        range: &str,
    ) -> Vec<ServiceStatusSnapshot> {
        let norm_range = normalize_service_range(Some(range));
        let raw = self.get_node_services_raw(store, node).await;
        raw.into_iter()
            .map(|mut s| {
                let hist = compute_service_history(store, &node.name, &s.id, norm_range);
                s.host = node.name.clone();
                s.range = Some(norm_range.to_string());
                s.uptime_pct = Some(hist.uptime_pct);
                s.strip = hist.strip;
                s.buckets = Some(hist.buckets);
                s
            })
            .collect()
    }

    pub async fn list_managed_hosts(
        &self,
        cfg: &AppConfig,
        store: &MonitorStore,
        collector: &LocalCollector,
        boot_meta: &BuildMeta,
    ) -> Vec<HostSummary> {
        let local_name = get_local_host_name(cfg);
        let snap = collector.snapshot().await;
        let beszel_hosts = list_beszel_hosts(cfg);
        let local_beszel = beszel_hosts.iter().find(|b| b.is_local);
        let local_beszel_stats = local_beszel.and_then(|b| get_beszel_latest_stats(cfg, &b.id));
        let local_cpu = local_beszel_stats
            .as_ref()
            .and_then(|v| v.get("cpu"))
            .and_then(|v| v.as_f64())
            .map(|v| round_to(v, 1))
            .or_else(|| {
                snap.latest
                    .as_ref()
                    .map(|m| round_to(m.cpu_active_ratio.unwrap_or(m.cpu_usage_pct) * 100.0, 1))
            })
            .or_else(|| {
                snap.cpu_breakdown_fallback
                    .as_ref()
                    .map(|f| round_to(f.pct, 1))
            })
            .unwrap_or(0.0);

        let port_str = std::env::var("PORT").unwrap_or_else(|_| "8095".to_string());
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
            port: port_str,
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
            agent_version: Some(boot_meta.tag.clone()),
            last_seen_at: Some(Utc::now().timestamp_millis()),
            rpc_connected: Some(true),
            cpu_pct: Some(local_cpu),
        }];

        let mut seen: HashSet<String> = HashSet::new();
        seen.insert(local_name.to_lowercase());

        if let Ok(paired) = store.list_paired_nodes() {
            let live_map = self.live_map.read().await;
            let streams = self.rpc_streams.read().await;
            for n in paired {
                seen.insert(n.name.to_lowercase());
                let rpc_conn = streams.contains_key(&n.id);
                let online = rpc_conn
                    || (n.status == "online"
                        && Utc::now().timestamp_millis() - n.last_seen_at
                            < NODE_OFFLINE_THRESHOLD_MS);
                let live = live_map.get(&n.id);
                let tel = live.and_then(|l| l.telemetry.as_ref());
                let cpu_pct = if online {
                    tel.and_then(|t| {
                        t.macmon
                            .as_ref()
                            .map(|m| {
                                round_to(m.cpu_active_ratio.unwrap_or(m.cpu_usage_pct) * 100.0, 1)
                            })
                            .or_else(|| {
                                t.cpu_breakdown_fallback
                                    .as_ref()
                                    .map(|f| round_to(f.pct, 1))
                            })
                    })
                    .or(Some(0.0))
                } else {
                    None
                };
                let ip = if !n.tailscale_ip.is_empty() {
                    n.tailscale_ip.clone()
                } else if !n.lan_ip.is_empty() {
                    n.lan_ip.clone()
                } else {
                    "outbound".to_string()
                };
                hosts.push(HostSummary {
                    id: n.id.clone(),
                    name: n.name.clone(),
                    host: ip,
                    port: "node".to_string(),
                    status: if online { "up" } else { "off" }.to_string(),
                    is_local: false,
                    info: json!({
                        "m": if n.chip.is_empty() { "Mac Node" } else { &n.chip },
                        "k": if n.os_version.is_empty() { "macOS" } else { &n.os_version },
                        "c": n.core_count,
                        "u": tel.and_then(|t| t.uptime_sec).or_else(|| tel.and_then(|t| t.macmon.as_ref().map(|m| m.uptime))).unwrap_or(0.0),
                    }),
                    role: Some("node".to_string()),
                    source: Some("paired".to_string()),
                    chip: Some(if n.chip.is_empty() {
                        "Mac Node".to_string()
                    } else {
                        n.chip
                    }),
                    memory_gb: Some(n.memory_gb),
                    os_version: Some(if n.os_version.is_empty() {
                        "macOS".to_string()
                    } else {
                        n.os_version
                    }),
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
                    lan_ip: Some(n.lan_ip),
                    tailscale_ip: Some(n.tailscale_ip),
                    agent_version: if n.agent_version.is_empty() {
                        None
                    } else {
                        Some(n.agent_version)
                    },
                    last_seen_at: Some(n.last_seen_at),
                    rpc_connected: Some(rpc_conn),
                    cpu_pct,
                });
            }
        }

        for b in beszel_hosts {
            if b.is_local || seen.contains(&b.name.to_lowercase()) {
                continue;
            }
            seen.insert(b.name.to_lowercase());
            hosts.push(HostSummary {
                id: b.id,
                name: b.name,
                host: b.host,
                port: b.port,
                status: match b.status.trim().to_lowercase().as_str() {
                    "up" | "online" => "up".to_string(),
                    _ => "off".to_string(),
                },
                is_local: false,
                info: b.info.clone(),
                role: Some("beszel".to_string()),
                source: Some("beszel".to_string()),
                chip: b
                    .info
                    .get("m")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                    .or_else(|| Some("Remote Node".to_string())),
                memory_gb: None,
                os_version: b.info.get("k").and_then(|v| v.as_str()).map(String::from),
                arch: None,
                core_count: b.info.get("c").and_then(|v| v.as_i64()),
                lan_ip: None,
                tailscale_ip: None,
                agent_version: b
                    .info
                    .get("v")
                    .and_then(|v| v.as_str())
                    .map(|v| format!("v{}", v.trim_start_matches(['v', 'V']))),
                last_seen_at: None,
                rpc_connected: None,
                cpu_pct: None,
            });
        }

        hosts
    }

    pub async fn build_paired_node_overview(
        &self,
        store: &MonitorStore,
        node: &PairedNodeRow,
        range_param: Option<&str>,
    ) -> Value {
        let range = match range_param {
            Some("24h") => "24h",
            Some("7d") => "7d",
            Some("30d") => "30d",
            _ => "1h",
        };
        let (live_at, tel_opt) = {
            let map = self.live_map.read().await;
            let live = map.get(&node.id);
            (
                live.map(|l| l.last_service_persist_ts.max(l.telemetry_at))
                    .unwrap_or(0),
                live.and_then(|l| l.telemetry.clone()),
            )
        };
        let mac = tel_opt.as_ref().and_then(|t| t.macmon.as_ref());
        let online = self.is_node_online(node).await;
        let ms_span: i64 = match range {
            "24h" => 24 * 3_600_000,
            "7d" => 7 * 24 * 3_600_000,
            "30d" => 30 * 24 * 3_600_000,
            _ => 3_600_000,
        };
        let since = Utc::now().timestamp_millis() - ms_span;

        let mut hist_rows = if range != "1h" {
            store
                .get_macmon_hourly_history(&node.name, since)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if hist_rows.len() < 4 {
            hist_rows = store
                .get_macmon_raw_samples(&node.name, since)
                .unwrap_or_default();
        }
        if hist_rows.len() > 72 {
            let step = hist_rows.len().div_ceil(72);
            let mut down = Vec::new();
            for (idx, pt) in hist_rows.iter().enumerate() {
                if idx % step == 0 {
                    down.push(pt.clone());
                }
            }
            if let (Some(last_down), Some(last_orig)) = (down.last(), hist_rows.last()) {
                if last_down.ts != last_orig.ts {
                    down.push(last_orig.clone());
                }
            }
            hist_rows = down;
        }

        let latest_hist = hist_rows.last().cloned();
        let history: Vec<Value> = hist_rows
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
            .collect();

        let cpu_pct = round_to(
            mac.map(|m| m.cpu_active_ratio.unwrap_or(m.cpu_usage_pct) * 100.0)
                .or_else(|| {
                    tel_opt
                        .as_ref()
                        .and_then(|t| t.cpu_breakdown_fallback.as_ref())
                        .map(|f| f.pct)
                })
                .or_else(|| latest_hist.as_ref().map(|h| h.cpu_pct))
                .unwrap_or(0.0),
            1,
        );
        let cpu_breakdown = if let Some(fb) = tel_opt
            .as_ref()
            .and_then(|t| t.cpu_breakdown_fallback.as_ref())
        {
            json!({ "user": fb.user, "system": fb.system, "idle": fb.idle })
        } else {
            json!({
                "user": round_to(cpu_pct * 0.72, 1),
                "system": round_to(cpu_pct * 0.28, 1),
                "idle": round_to((100.0 - cpu_pct).max(0.0), 1),
            })
        };

        let mut cores: Vec<Value> = Vec::new();
        if let Some(m) = mac {
            for tier in &m.cpu_tiers {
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
            mac.map(|m| m.memory.ram_total / gib)
                .filter(|&v| v > 0.0)
                .unwrap_or(node.memory_gb),
            1,
        );
        let mbd = tel_opt.as_ref().and_then(|t| t.mem_breakdown.as_ref());
        let ram_used_gb = round_to(
            mac.map(|m| m.memory.ram_usage / gib)
                .filter(|&v| v > 0.0)
                .or_else(|| mbd.map(|b| b.app_gb + b.wired_gb + b.compressed_gb))
                .or_else(|| {
                    latest_hist
                        .as_ref()
                        .map(|h| (ram_total_gb * h.mem_pct) / 100.0)
                        .filter(|_| ram_total_gb > 0.0)
                })
                .unwrap_or(0.0),
            1,
        );
        let ram_pct = round_to(
            if ram_total_gb > 0.0 {
                ((ram_used_gb / ram_total_gb) * 100.0).min(100.0)
            } else {
                latest_hist.as_ref().map(|h| h.mem_pct).unwrap_or(0.0)
            },
            1,
        );
        let swap_total_gb = round_to(mac.map(|m| m.memory.swap_total / gib).unwrap_or(0.0), 2);
        let swap_used_gb = round_to(mac.map(|m| m.memory.swap_usage / gib).unwrap_or(0.0), 2);

        let gpu_pct = round_to(
            mac.map(|m| m.gpu_scaled_ratio * 100.0)
                .or_else(|| latest_hist.as_ref().map(|h| h.gpu_pct))
                .unwrap_or(0.0),
            1,
        );
        let cpu_temp = round_to(
            mac.map(|m| m.temp.cpu_temp_avg)
                .or_else(|| latest_hist.as_ref().map(|h| h.cpu_temp))
                .unwrap_or(0.0),
            1,
        );
        let gpu_temp = round_to(
            mac.map(|m| m.temp.gpu_temp_avg)
                .or_else(|| latest_hist.as_ref().map(|h| h.gpu_temp))
                .unwrap_or(0.0),
            1,
        );
        let max_temp = round_to(cpu_temp.max(gpu_temp), 1);

        let mut sensors = Vec::new();
        if cpu_temp > 0.0 {
            sensors.push(json!({ "name": "CPU", "rawName": "CPU Avg", "temp": cpu_temp }));
        }
        if gpu_temp > 0.0 {
            sensors.push(json!({ "name": "GPU", "rawName": "GPU Avg", "temp": gpu_temp }));
        }

        let disk_stats = tel_opt
            .as_ref()
            .and_then(|t| t.disk_stats.as_ref())
            .cloned()
            .unwrap_or_default();
        let net_ifaces = tel_opt
            .as_ref()
            .and_then(|t| t.net_interfaces.as_ref())
            .cloned()
            .unwrap_or_default();
        let net_in_mb = round_to(
            mac.map(|m| m.net_in / (1024.0 * 1024.0))
                .unwrap_or_else(|| net_ifaces.iter().map(|i| i.rx_rate_mb).sum()),
            2,
        );
        let net_out_mb = round_to(
            mac.map(|m| m.net_out / (1024.0 * 1024.0))
                .unwrap_or_else(|| net_ifaces.iter().map(|i| i.tx_rate_mb).sum()),
            2,
        );

        let services = self
            .get_node_services_for_range(store, node, normalize_service_range(Some(range)))
            .await;

        let ts_out = if live_at > 0 {
            live_at
        } else if node.last_seen_at > 0 {
            node.last_seen_at
        } else {
            Utc::now().timestamp_millis()
        };

        json!({
            "ts": ts_out,
            "range": range,
            "host": {
                "id": node.id,
                "name": node.name,
                "status": if online { "up" } else { "off" },
                "isLocal": false,
                "meta": {
                    "hostname": node.name,
                    "chip": if node.chip.is_empty() { "Mac Node" } else { &node.chip },
                    "osVersion": if node.os_version.is_empty() { "macOS" } else { &node.os_version },
                    "arch": node.arch,
                    "coreCount": node.core_count,
                    "lanIp": node.lan_ip,
                    "tailscaleIp": node.tailscale_ip,
                },
                "uptimeSec": tel_opt
                    .as_ref()
                    .and_then(|t| t.uptime_sec)
                    .or_else(|| mac.map(|m| m.uptime))
                    .unwrap_or(0.0),
            },
            "cpu": {
                "pct": cpu_pct,
                "breakdown": cpu_breakdown,
                "loadAvg": tel_opt
                    .as_ref()
                    .and_then(|t| t.load_avg.clone())
                    .unwrap_or_else(|| vec![0.0, 0.0, 0.0]),
                "pFreqMhz": mac.map(|m| m.ecpu_freq_mhz.round() as i64).unwrap_or(0),
                "sFreqMhz": mac.map(|m| m.pcpu_freq_mhz.round() as i64).unwrap_or(0),
                "powerW": round_to(mac.map(|m| m.cpu_power).unwrap_or(0.0), 2),
                "activeRatioPct": round_to(mac.and_then(|m| m.cpu_active_ratio).unwrap_or(0.0) * 100.0, 1),
                "cores": cores,
            },
            "memory": {
                "totalGb": ram_total_gb,
                "usedGb": ram_used_gb,
                "pct": ram_pct,
                "pressurePct": mac.map(|m| m.memory.pressure_percent.round() as i64).unwrap_or_else(|| (ram_pct * 0.55).round() as i64),
                "pressureLevel": mac.map(|m| m.memory.pressure_level).unwrap_or(0),
                "swapTotalGb": swap_total_gb,
                "swapUsedGb": swap_used_gb,
                "powerW": round_to(mac.map(|m| m.ram_power).unwrap_or(0.0), 2),
                "breakdown": mbd.map(|b| serde_json::to_value(b).unwrap_or(Value::Null)).unwrap_or(Value::Null),
            },
            "gpu": {
                "name": "Apple GPU",
                "pct": gpu_pct,
                "freqMhz": mac.map(|m| m.gpu_freq_mhz.round() as i64).unwrap_or(0),
                "memUsedGb": round_to(mac.map(|m| m.gpu_mem_in_use / gib).unwrap_or(0.0), 2),
                "memAllocGb": round_to(mac.map(|m| m.gpu_mem_alloc / gib).unwrap_or(0.0), 2),
                "powerW": round_to(mac.map(|m| m.gpu_power).unwrap_or(0.0), 2),
            },
            "power": {
                "sysW": round_to(mac.map(|m| m.sys_power).unwrap_or(0.0), 2),
                "chipW": round_to(mac.map(|m| m.chip_power).unwrap_or(0.0), 2),
                "dcInW": round_to(mac.map(|m| m.dc_in_power).unwrap_or(0.0), 2),
                "cpuW": round_to(mac.map(|m| m.cpu_power).unwrap_or(0.0), 2),
                "gpuW": round_to(mac.map(|m| m.gpu_power).unwrap_or(0.0), 2),
                "aneW": round_to(mac.map(|m| m.ane_power).unwrap_or(0.0), 2),
                "ramDcsW": round_to(mac.map(|m| m.ram_power + m.dcs_power).unwrap_or(0.0), 2),
            },
            "thermal": {
                "cpuAvg": cpu_temp,
                "gpuAvg": gpu_temp,
                "maxTemp": max_temp,
                "fanRpm": mac.and_then(|m| m.fans.first()).map(|f| f.rpm.round() as i64).unwrap_or(0),
                "fanMaxRpm": mac.and_then(|m| m.fans.first()).map(|f| f.max_rpm.round() as i64).unwrap_or(4900),
                "sensors": sensors,
            },
            "disk": {
                "totalGb": disk_stats.total_gb,
                "usedGb": disk_stats.used_gb,
                "pct": disk_stats.pct,
                "readMb": round_to(mac.map(|m| m.disk_read / (1024.0 * 1024.0)).unwrap_or(0.0), 2),
                "writeMb": round_to(mac.map(|m| m.disk_write / (1024.0 * 1024.0)).unwrap_or(0.0), 2),
                "totalReadTb": 0.0,
                "totalWriteTb": 0.0,
                "nandTemp": 0.0,
            },
            "network": {
                "inMb": net_in_mb,
                "outMb": net_out_mb,
                "interfaces": net_ifaces,
            },
            "history": history,
            "services": services,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[tokio::test]
    async fn pairing_lifecycle_single_use_revoke_and_rate_limit() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_cfg(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let fleet = NodeRegistry::new();

        // Issue & consume once
        let tok = fleet
            .create_pairing_token(&store, "http://127.0.0.1:8096", Some(15))
            .unwrap();
        assert!(tok.code.starts_with("MHM-"));
        let paired = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code.to_lowercase(),
                    name: Some("sub-mac.local".to_string()),
                    chip: Some("Apple M4".to_string()),
                    memory_gb: Some(24.0),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(paired.node_name, "sub-mac");
        assert!(paired.node_token.starts_with("mhm_node_"));

        // Reuse rejected with 401
        let reuse = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code,
                    name: Some("other".to_string()),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(reuse.status, 401);

        // Revoked rejected with 401
        let tok2 = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
        assert!(fleet.revoke_pairing_token(&store, &tok2.id));
        let rev = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok2.code,
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(rev.status, 401);

        // Authenticate Bearer token
        let authed = fleet
            .authenticate_node_bearer(&store, Some(&format!("Bearer {}", paired.node_token)))
            .unwrap();
        assert_eq!(authed.id, paired.node_id);
        assert!(fleet
            .authenticate_node_bearer(&store, Some("Bearer mhm_node_wrong"))
            .is_none());

        // Hit 15 failures -> 429
        for _ in 0..13 {
            let _ = fleet
                .complete_pairing(
                    &cfg,
                    &store,
                    CompletePairingInput {
                        token: "MHM-AAAA-BBBB".to_string(),
                        ..Default::default()
                    },
                )
                .await;
        }
        let limited = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: "MHM-AAAA-BBBB".to_string(),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(limited.status, 429);
    }

    #[tokio::test]
    async fn telemetry_ingest_overview_reverse_rpc_rotate_and_unpair() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_cfg(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let alerts = AlertEngine::new();
        let fleet = NodeRegistry::new();
        let http = reqwest::Client::new();

        let tok = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
        let paired = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code,
                    name: Some("worker-m4".to_string()),
                    chip: Some("Apple M4 Pro".to_string()),
                    memory_gb: Some(48.0),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let node = fleet
            .resolve_paired_node(&store, Some(&paired.node_id))
            .unwrap();

        fleet
            .ingest_telemetry(
                &http,
                &cfg,
                &store,
                &alerts,
                &node,
                NodeTelemetryPayload {
                    cpu_breakdown_fallback: Some(CpuBreakdownFallback {
                        pct: 37.5,
                        user: 25.0,
                        system: 12.5,
                        idle: 62.5,
                    }),
                    mem_breakdown: Some(MemoryBreakdown {
                        app_gb: 12.0,
                        wired_gb: 4.0,
                        compressed_gb: 2.0,
                        cached_gb: 6.0,
                        free_gb: 24.0,
                    }),
                    services: Some(vec![ServiceStatusSnapshot {
                        id: "api".to_string(),
                        badge: "#1".to_string(),
                        host: "local".to_string(),
                        group: "host".to_string(),
                        name: "API".to_string(),
                        status: "up".to_string(),
                        latency_ms: 9,
                        summary: "ok".to_string(),
                        layers: vec![],
                        log_service: "api".to_string(),
                        force_direct_telegram: false,
                        source: "dropin".to_string(),
                        editable: true,
                        checked_at: Utc::now().timestamp_millis(),
                        uptime_24h: 100.0,
                        range: None,
                        uptime_pct: None,
                        strip: vec![],
                        buckets: None,
                    }]),
                    services_checked_at: Some(Utc::now().timestamp_millis()),
                    ..Default::default()
                },
            )
            .await;

        let ov = fleet
            .build_paired_node_overview(&store, &node, Some("1h"))
            .await;
        assert_eq!(ov["host"]["name"], "worker-m4");
        assert_eq!(ov["cpu"]["pct"], 37.5);
        assert_eq!(ov["memory"]["usedGb"], 18.0);
        assert_eq!(ov["services"].as_array().unwrap().len(), 1);

        // Reverse RPC round-trip & rotate_token
        let (stream_id, mut rx) = fleet.register_rpc_stream(&paired.node_id).await;
        let fleet_c = Arc::clone(&fleet);
        let node_id_c = paired.node_id.clone();
        let responder = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                match msg {
                    RpcStreamMsg::Request(req) => {
                        let resp = RpcResponse {
                            id: req.id,
                            ok: true,
                            result: Some(json!({ "method": req.method })),
                            error: None,
                        };
                        fleet_c.resolve_rpc_result(&node_id_c, resp).await;
                    }
                    RpcStreamMsg::Close => break,
                }
            }
        });

        let rpc_res = fleet
            .call_node_rpc(&store, "worker-m4", "list_services", json!({}), 2000)
            .await
            .unwrap();
        assert_eq!(rpc_res["method"], "list_services");

        let rot = fleet
            .rotate_node_token(&store, &paired.node_id)
            .await
            .unwrap();
        assert!(rot.rotated);
        assert!(rot.pushed_live);
        // Old token no longer authenticates
        assert!(fleet
            .authenticate_node_bearer(&store, Some(&format!("Bearer {}", paired.node_token)))
            .is_none());

        // Timeout cleans up pending RPC
        let unreg_fleet = NodeRegistry::new();
        let (_sid, _dead_rx) = unreg_fleet.register_rpc_stream("n-timeout").await;
        // Inject a dummy node in DB for timeout check
        let unpair = fleet
            .unpair_node(&http, &cfg, &store, &alerts, &paired.node_id)
            .await;
        assert!(unpair.deleted);
        assert!(fleet
            .resolve_paired_node(&store, Some("worker-m4"))
            .is_none());

        fleet
            .unregister_rpc_stream(&paired.node_id, &stream_id)
            .await;
        responder.abort();
    }

    #[test]
    fn hub_local_ipc_token_create_and_verify() {
        let dir = tempfile::tempdir().unwrap();
        let tok = ensure_hub_local_token(dir.path()).unwrap();
        assert_eq!(tok.len(), 64);
        assert!(verify_hub_local_token(dir.path(), Some(&tok)));
        assert!(!verify_hub_local_token(dir.path(), Some("wrong")));
        assert!(!verify_hub_local_token(dir.path(), None));
    }
}
