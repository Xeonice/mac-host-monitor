use anyhow::{anyhow, Result};
use chrono::{Datelike, Local, TimeZone, Utc};
use regex::Regex;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::sync::{watch, RwLock};

use crate::alerts::AlertEngine;
use crate::beszel::get_local_host_name;
use crate::config::{detect_docker_socket, expand_home, read_env_file, AppConfig};
use crate::docker::{unix_socket_get_json, unix_socket_http_get};
use crate::models::{
    ProbeLayer, ServiceBucket, ServiceBucketIncident, ServiceCheckHourlyInput,
    ServiceStatusSnapshot,
};
use crate::store::MonitorStore;
use crate::telemetry::{default_search_path, find_executable};

static NON_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9-_]+").unwrap());
static K8S_POD_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-[a-z0-9]{5,10}(-[a-z0-9]{5})?$").unwrap());
static UNHEALTHY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\(unhealthy\)").unwrap());

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonAssertion {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub equals: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exists: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_empty: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AtomicCheckDef {
    #[serde(rename = "type", default, skip_serializing_if = "String::is_empty")]
    pub check_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assert_json: Option<Vec<JsonAssertion>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_path: Option<String>,
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exact: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launchd_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServiceDef {
    #[serde(default)]
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub svc_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<Vec<AtomicCheckDef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_service: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force_direct_telegram: Option<bool>,
    #[serde(rename = "_source", skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(rename = "_sourceFile", skip_serializing_if = "Option::is_none")]
    pub source_file: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl ServiceDef {
    pub fn without_source_file(&self) -> Self {
        let mut cloned = self.clone();
        cloned.source_file = None;
        cloned
    }

    fn extra_str(&self, key: &str) -> Option<&str> {
        self.extra.get(key).and_then(|v| v.as_str())
    }

    fn extra_u64(&self, key: &str) -> Option<u64> {
        self.extra.get(key).and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
    }

    fn extra_str_list(&self, key: &str) -> Option<Vec<String>> {
        self.extra.get(key).and_then(|v| {
            v.as_array().map(|arr| {
                arr.iter()
                    .filter_map(|item| item.as_str().map(String::from))
                    .collect()
            })
        })
    }
}

#[derive(Debug, Clone)]
pub struct ServicesConfig {
    pub interval_seconds: u64,
    pub failure_threshold: u64,
    pub services: Vec<ServiceDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteDropinResult {
    pub deleted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeOutcome {
    pub status: String, // "up" | "warn" | "down"
    pub latency_ms: i64,
    pub summary: String,
    pub layers: Vec<ProbeLayer>,
}

#[derive(Debug, Clone)]
struct K8sPodSummary {
    namespace: String,
    name: String,
    ready: bool,
    waiting_reason: Option<String>,
    labels: BTreeMap<String, String>,
    annotations: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
struct DockerContainerSummary {
    id: String,
    name: String,
    state: String,
    status: String,
    labels: BTreeMap<String, String>,
}

#[derive(Debug, Default)]
struct SharedBatchContext {
    k8s_ready: bool,
    k8s_node_count: usize,
    pods: Vec<K8sPodSummary>,
    docker_containers: Vec<DockerContainerSummary>,
    ts_backend_state: String,
    ts_online: bool,
    ts_ip: String,
    ts_serve_count: usize,
    launchctl_loaded: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceHistoryResult {
    pub uptime_pct: f64,
    pub strip: Vec<String>,
    pub buckets: Vec<ServiceBucket>,
}

pub fn sanitize_id(raw: &str) -> String {
    let lower = raw.to_lowercase();
    let replaced = NON_ID_RE.replace_all(&lower, "-");
    let trimmed = replaced.trim_matches('-');
    let out: String = trimmed.chars().take(48).collect();
    if out.is_empty() {
        format!("svc-{}", Utc::now().timestamp_millis())
    } else {
        out
    }
}

fn round_to(val: f64, places: i32) -> f64 {
    let factor = 10_f64.powi(places);
    (val * factor).round() / factor
}

fn normalize_group(raw: Option<&str>) -> String {
    match raw {
        Some("k8s") => "k8s".to_string(),
        Some("monitor") => "monitor".to_string(),
        _ => "host".to_string(),
    }
}

pub fn load_services_config(cfg: &AppConfig) -> ServicesConfig {
    let mut interval_seconds: u64 = 30;
    let mut failure_threshold: u64 = 2;
    let mut services: Vec<ServiceDef> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();

    let mut upsert = |mut def: ServiceDef, source: &str, file: &Path| {
        if def.id.trim().is_empty() || def.name.trim().is_empty() {
            return;
        }
        def.source = Some(source.to_string());
        def.source_file = Some(file.to_string_lossy().into_owned());
        if let Some(&idx) = index_by_id.get(&def.id) {
            services[idx] = def;
        } else {
            index_by_id.insert(def.id.clone(), services.len());
            services.push(def);
        }
    };

    // 1. Base services.yaml (first existing candidate wins)
    let mut candidates = Vec::new();
    if let Some(p) = &cfg.services_config_file {
        candidates.push(p.clone());
    }
    candidates.push(cfg.config_dir.join("services.yaml"));
    if let Ok(cwd) = std::env::current_dir() {
        if let Some(parent) = cwd.parent() {
            candidates.push(parent.join("config/services.yaml"));
        }
        candidates.push(cwd.join("config/services.yaml"));
    }

    for p in candidates {
        if p.exists() {
            if let Ok(raw) = std::fs::read_to_string(&p) {
                if let Ok(parsed) = serde_yaml::from_str::<Value>(&raw) {
                    if let Some(iv) = parsed.get("interval_seconds").and_then(|v| v.as_u64()) {
                        if iv > 0 {
                            interval_seconds = iv;
                        }
                    }
                    if let Some(ft) = parsed.get("failure_threshold").and_then(|v| v.as_u64()) {
                        if ft > 0 {
                            failure_threshold = ft;
                        }
                    }
                    if let Some(arr) = parsed.get("services").and_then(|v| v.as_array()) {
                        for item in arr {
                            if let Ok(def) = serde_json::from_value::<ServiceDef>(item.clone()) {
                                upsert(def, "config", &p);
                            }
                        }
                    }
                }
            }
            break;
        }
    }

    // 2. Drop-in services.d/*.yaml (hot-reloaded every probe cycle)
    if cfg.services_d_dir.exists() {
        if let Ok(rd) = std::fs::read_dir(&cfg.services_d_dir) {
            let mut files: Vec<_> = rd
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().into_string().ok()?;
                    let lower = name.to_lowercase();
                    if name.starts_with('.')
                        || (!lower.ends_with(".yaml") && !lower.ends_with(".yml"))
                    {
                        return None;
                    }
                    Some((name, e.path()))
                })
                .collect();
            files.sort_by(|a, b| a.0.cmp(&b.0));

            for (_, full) in files {
                let Ok(raw) = std::fs::read_to_string(&full) else {
                    continue;
                };
                let Ok(parsed) = serde_yaml::from_str::<Value>(&raw) else {
                    continue;
                };
                let items: Vec<ServiceDef> =
                    if let Some(arr) = parsed.get("services").and_then(|v| v.as_array()) {
                        arr.iter()
                            .filter_map(|v| serde_json::from_value::<ServiceDef>(v.clone()).ok())
                            .collect()
                    } else if let Some(arr) = parsed.as_array() {
                        arr.iter()
                            .filter_map(|v| serde_json::from_value::<ServiceDef>(v.clone()).ok())
                            .collect()
                    } else if parsed.is_object() {
                        serde_json::from_value::<ServiceDef>(parsed)
                            .ok()
                            .into_iter()
                            .collect()
                    } else {
                        Vec::new()
                    };
                for def in items {
                    upsert(def, "dropin", &full);
                }
            }
        }
    }

    ServicesConfig {
        interval_seconds,
        failure_threshold,
        services,
    }
}

pub fn save_dropin_service(cfg: &AppConfig, input: &ServiceDef) -> Result<ServiceDef> {
    let name = input.name.trim().to_string();
    if name.is_empty() {
        return Err(anyhow!("服务名称不能为空"));
    }
    let id_seed = if input.id.trim().is_empty() {
        &name
    } else {
        input.id.trim()
    };
    let id = sanitize_id(id_seed);
    let checks: Vec<AtomicCheckDef> = input
        .checks
        .clone()
        .unwrap_or_default()
        .into_iter()
        .filter(|c| !c.check_type.trim().is_empty())
        .collect();
    if checks.is_empty() && input.svc_type.as_deref().unwrap_or("").trim().is_empty() {
        return Err(anyhow!(
            "请至少配置一项探测检查（HTTP / TCP / 进程 / 容器等）"
        ));
    }

    std::fs::create_dir_all(&cfg.services_d_dir)?;
    let clean = ServiceDef {
        id: id.clone(),
        badge: input
            .badge
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        host: Some(
            input
                .host
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("local")
                .to_string(),
        ),
        group: Some(normalize_group(input.group.as_deref())),
        name,
        svc_type: if !checks.is_empty() {
            Some("composite".to_string())
        } else {
            input.svc_type.clone()
        },
        checks: if checks.is_empty() {
            None
        } else {
            Some(checks)
        },
        log_service: Some(
            input
                .log_service
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("all")
                .to_string(),
        ),
        force_direct_telegram: Some(input.force_direct_telegram.unwrap_or(false)),
        source: None,
        source_file: None,
        extra: BTreeMap::new(),
    };

    let file_path = cfg.services_d_dir.join(format!("ui-{id}.yaml"));
    let dumped = serde_yaml::to_string(&clean)?;
    let content = format!(
        "# Managed by Mac Host Monitor UI ({})\n{dumped}",
        Utc::now().to_rfc3339()
    );
    std::fs::write(&file_path, content)?;

    let mut saved = clean;
    saved.source = Some("dropin".to_string());
    saved.source_file = Some(file_path.to_string_lossy().into_owned());
    Ok(saved)
}

pub fn delete_dropin_service(cfg: &AppConfig, id: &str) -> DeleteDropinResult {
    if !cfg.services_d_dir.exists() {
        return DeleteDropinResult {
            deleted: false,
            file: None,
        };
    }
    let safe = sanitize_id(id);
    let direct = cfg.services_d_dir.join(format!("ui-{safe}.yaml"));
    if direct.exists() && std::fs::remove_file(&direct).is_ok() {
        return DeleteDropinResult {
            deleted: true,
            file: Some(direct.to_string_lossy().into_owned()),
        };
    }
    if let Ok(rd) = std::fs::read_dir(&cfg.services_d_dir) {
        for entry in rd.flatten() {
            let fname = entry.file_name().to_string_lossy().to_lowercase();
            if !fname.ends_with(".yaml") && !fname.ends_with(".yml") {
                continue;
            }
            let full = entry.path();
            let Ok(raw) = std::fs::read_to_string(&full) else {
                continue;
            };
            let Ok(parsed) = serde_yaml::from_str::<Value>(&raw) else {
                continue;
            };
            if parsed.is_object()
                && parsed.get("services").is_none()
                && parsed.get("id").and_then(|v| v.as_str()) == Some(id)
                && std::fs::remove_file(&full).is_ok()
            {
                return DeleteDropinResult {
                    deleted: true,
                    file: Some(full.to_string_lossy().into_owned()),
                };
            }
        }
    }
    DeleteDropinResult {
        deleted: false,
        file: None,
    }
}

async fn check_tcp(host: &str, port: u16, timeout_ms: u64) -> (bool, i64) {
    let t0 = Instant::now();
    if port == 0 {
        return (false, 0);
    }
    let addr = format!("{host}:{port}");
    let ok = matches!(
        tokio::time::timeout(Duration::from_millis(timeout_ms), TcpStream::connect(addr)).await,
        Ok(Ok(_))
    );
    (ok, t0.elapsed().as_millis() as i64)
}

async fn check_http(
    http: &reqwest::Client,
    url: &str,
    timeout_ms: u64,
    method: &str,
    auth_bearer: Option<&str>,
) -> (bool, u16, i64, String) {
    let t0 = Instant::now();
    if url.trim().is_empty() {
        return (false, 0, 0, String::new());
    }
    let m = reqwest::Method::from_bytes(method.trim().to_uppercase().as_bytes())
        .unwrap_or(reqwest::Method::GET);
    let mut req = http
        .request(m, url)
        .timeout(Duration::from_millis(timeout_ms));
    if let Some(tok) = auth_bearer {
        if !tok.is_empty() {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
    }
    match req.send().await {
        Ok(res) => {
            let ok = res.status().is_success();
            let status = res.status().as_u16();
            let text = res.text().await.unwrap_or_default();
            (ok, status, t0.elapsed().as_millis() as i64, text)
        }
        Err(_) => (false, 0, t0.elapsed().as_millis() as i64, String::new()),
    }
}

async fn check_unix_socket_http(sock_path: &Path, req_path: &str, timeout_ms: u64) -> (bool, i64) {
    let t0 = Instant::now();
    if !sock_path.exists() {
        return (false, 0);
    }
    match unix_socket_http_get(sock_path, req_path, Duration::from_millis(timeout_ms)).await {
        Ok((status, _)) => (status < 400, t0.elapsed().as_millis() as i64),
        Err(_) => (false, t0.elapsed().as_millis() as i64),
    }
}

pub fn resolve_json_path<'a>(obj: &'a Value, dot_path: &str) -> Option<Value> {
    let mut cur: std::borrow::Cow<'a, Value> = std::borrow::Cow::Borrowed(obj);
    for seg in dot_path.split('.').filter(|s| !s.is_empty()) {
        match cur.as_ref() {
            Value::Array(arr) if seg == "length" => {
                cur = std::borrow::Cow::Owned(Value::from(arr.len() as u64));
            }
            Value::String(s) if seg == "length" => {
                cur = std::borrow::Cow::Owned(Value::from(s.chars().count() as u64));
            }
            Value::Object(map) => {
                let next = map.get(seg)?;
                cur = std::borrow::Cow::Owned(next.clone());
            }
            _ => return None,
        }
    }
    Some(cur.into_owned())
}

fn value_as_js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

pub fn evaluate_json_assertion(obj: &Value, a: &JsonAssertion) -> (bool, String) {
    let val = resolve_json_path(obj, &a.path);
    let segs: Vec<&str> = a.path.split('.').filter(|s| !s.is_empty()).collect();
    let short_path = if segs.len() > 2 {
        segs[segs.len() - 2..].join(".")
    } else {
        segs.join(".")
    };

    if let Some(expected) = &a.equals {
        let actual_str = val.as_ref().map(value_as_js_string);
        let expected_str = value_as_js_string(expected);
        let ok = actual_str.as_deref() == Some(expected_str.as_str());
        let desc = if ok {
            format!(
                "{short_path}={}",
                actual_str.unwrap_or_else(|| "undefined".to_string())
            )
        } else {
            format!("{short_path}≠{expected_str}")
        };
        return (ok, desc);
    }

    if a.not_empty == Some(true) {
        let ok = match &val {
            Some(Value::Array(arr)) => !arr.is_empty(),
            Some(Value::String(s)) => !s.trim().is_empty(),
            Some(Value::Object(map)) => !map.is_empty(),
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
            Some(Value::Null) | None => false,
        };
        let desc = if ok {
            format!("{short_path} OK")
        } else {
            format!("{short_path} 为空")
        };
        return (ok, desc);
    }

    let ok = matches!(&val, Some(v) if !v.is_null());
    let desc = if ok {
        format!("{short_path} 存在")
    } else {
        format!("缺少 {short_path}")
    };
    (ok, desc)
}

fn json_string_map(v: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(Value::Object(map)) = v {
        for (k, val) in map {
            if let Some(s) = val.as_str() {
                out.insert(k.clone(), s.to_string());
            }
        }
    }
    out
}

fn parse_tcp_label(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (h, p_str) = if let Some((h, p)) = trimmed.rsplit_once(':') {
        (if h.is_empty() { "127.0.0.1" } else { h }, p)
    } else {
        ("127.0.0.1", trimmed)
    };
    let port = p_str.parse::<u16>().ok()?;
    if port == 0 {
        return None;
    }
    Some((h.to_string(), port))
}

fn discover_label_services(
    ctx: &SharedBatchContext,
    existing_ids: &HashSet<String>,
) -> Vec<ServiceDef> {
    let mut discovered = Vec::new();
    let mut seen_ids = existing_ids.clone();

    // 1. Docker containers with label monitor.enable=true
    for ctr in &ctx.docker_containers {
        if !ctr
            .labels
            .get("monitor.enable")
            .map(|v| v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
        {
            continue;
        }
        if ctr.name.starts_with("k8s_POD_") {
            continue;
        }
        let k8s_ns = ctr.labels.get("io.kubernetes.pod.namespace");
        let k8s_ctr = ctr.labels.get("io.kubernetes.container.name");
        let clean_name = match (k8s_ns, k8s_ctr) {
            (Some(ns), Some(c)) => format!("{ns}/{c}"),
            _ => ctr.name.trim_start_matches('/').to_string(),
        };
        let id = sanitize_id(
            ctr.labels
                .get("monitor.id")
                .map(String::as_str)
                .unwrap_or(&format!("auto-{clean_name}")),
        );
        if !seen_ids.insert(id.clone()) {
            continue;
        }

        let mut checks = vec![AtomicCheckDef {
            check_type: "docker".to_string(),
            container: Some(ctr.name.clone()),
            label: Some("容器运行中".to_string()),
            severity: Some("critical".to_string()),
            ..Default::default()
        }];
        if let Some(url) = ctr.labels.get("monitor.http").filter(|s| !s.is_empty()) {
            checks.push(AtomicCheckDef {
                check_type: "http".to_string(),
                url: Some(url.clone()),
                label: Some(
                    ctr.labels
                        .get("monitor.http_label")
                        .cloned()
                        .unwrap_or_else(|| "HTTP 健康".to_string()),
                ),
                severity: Some("critical".to_string()),
                ..Default::default()
            });
        } else if let Some(port_str) = ctr.labels.get("monitor.port") {
            if let Ok(port) = port_str.trim().parse::<u16>() {
                if port > 0 {
                    if let Some(hp) = ctr
                        .labels
                        .get("monitor.health_path")
                        .filter(|s| !s.trim().is_empty())
                    {
                        let p = if hp.starts_with('/') {
                            hp.clone()
                        } else {
                            format!("/{hp}")
                        };
                        checks.push(AtomicCheckDef {
                            check_type: "http".to_string(),
                            url: Some(format!("http://127.0.0.1:{port}{p}")),
                            label: Some(format!("HTTP :{port}")),
                            severity: Some("critical".to_string()),
                            ..Default::default()
                        });
                    } else if !ctr.labels.contains_key("monitor.tcp") {
                        checks.push(AtomicCheckDef {
                            check_type: "tcp".to_string(),
                            host: Some("127.0.0.1".to_string()),
                            port: Some(port),
                            label: Some(format!(":{port}")),
                            severity: Some("warn".to_string()),
                            ..Default::default()
                        });
                    }
                }
            }
        }
        if let Some(raw_tcp) = ctr.labels.get("monitor.tcp") {
            if let Some((host, port)) = parse_tcp_label(raw_tcp) {
                checks.push(AtomicCheckDef {
                    check_type: "tcp".to_string(),
                    host: Some(host),
                    port: Some(port),
                    label: Some(format!(":{port}")),
                    severity: Some("warn".to_string()),
                    ..Default::default()
                });
            }
        }

        let group = ctr
            .labels
            .get("monitor.group")
            .filter(|g| matches!(g.as_str(), "host" | "k8s" | "monitor"))
            .cloned()
            .unwrap_or_else(|| {
                if k8s_ns.is_some() {
                    "k8s".to_string()
                } else {
                    "host".to_string()
                }
            });

        discovered.push(ServiceDef {
            id,
            badge: Some("AUTO".to_string()),
            host: Some("local".to_string()),
            group: Some(group),
            name: ctr
                .labels
                .get("monitor.name")
                .cloned()
                .unwrap_or_else(|| clean_name.clone()),
            svc_type: Some("composite".to_string()),
            checks: Some(checks),
            log_service: Some(
                ctr.labels
                    .get("monitor.log_service")
                    .cloned()
                    .unwrap_or(clean_name),
            ),
            source: Some("discovered".to_string()),
            ..Default::default()
        });
    }

    // 2. K8s Pods with annotation/label monitor.enable=true
    for pod in &ctx.pods {
        let mut meta = pod.labels.clone();
        for (k, v) in &pod.annotations {
            meta.insert(k.clone(), v.clone());
        }
        if !meta
            .get("monitor.enable")
            .map(|v| v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
        {
            continue;
        }
        let stripped = K8S_POD_SUFFIX_RE.replace(&pod.name, "");
        let base_prefix = if stripped.is_empty() {
            pod.name.clone()
        } else {
            stripped.into_owned()
        };
        let id = sanitize_id(
            meta.get("monitor.id")
                .map(String::as_str)
                .unwrap_or(&format!("auto-k8s-{}-{base_prefix}", pod.namespace)),
        );
        if !seen_ids.insert(id.clone()) {
            continue;
        }

        let mut checks = vec![AtomicCheckDef {
            check_type: "k8s_pod".to_string(),
            namespace: Some(pod.namespace.clone()),
            prefix: Some(base_prefix.clone()),
            label: Some(format!("{base_prefix} Pod")),
            severity: Some("critical".to_string()),
            ..Default::default()
        }];
        if let Some(url) = meta.get("monitor.http").filter(|s| !s.is_empty()) {
            checks.push(AtomicCheckDef {
                check_type: "http".to_string(),
                url: Some(url.clone()),
                label: Some("HTTP 健康".to_string()),
                severity: Some("critical".to_string()),
                ..Default::default()
            });
        }
        if let Some(raw_tcp) = meta.get("monitor.tcp") {
            if let Some((host, port)) = parse_tcp_label(raw_tcp) {
                checks.push(AtomicCheckDef {
                    check_type: "tcp".to_string(),
                    host: Some(host),
                    port: Some(port),
                    label: Some(format!(":{port}")),
                    severity: Some("warn".to_string()),
                    ..Default::default()
                });
            }
        }

        let full_name = format!("{}/{base_prefix}", pod.namespace);
        discovered.push(ServiceDef {
            id,
            badge: Some("AUTO".to_string()),
            host: Some("local".to_string()),
            group: Some("k8s".to_string()),
            name: meta
                .get("monitor.name")
                .cloned()
                .unwrap_or_else(|| full_name.clone()),
            svc_type: Some("composite".to_string()),
            checks: Some(checks),
            log_service: Some(
                meta.get("monitor.log_service")
                    .cloned()
                    .unwrap_or(full_name),
            ),
            source: Some("discovered".to_string()),
            ..Default::default()
        });
    }

    discovered
}

async fn run_cmd_stdout(
    bin: &Path,
    args: &[&str],
    timeout_ms: u64,
    extra_env: &[(&str, &str)],
) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("PATH", default_search_path())
        .kill_on_drop(true);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let out = tokio::time::timeout(Duration::from_millis(timeout_ms), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn collect_shared_batch(services: &[ServiceDef]) -> SharedBatchContext {
    let docker_socket = detect_docker_socket();
    let needs_k8s = services.iter().any(|s| {
        matches!(
            s.svc_type.as_deref(),
            Some("colima" | "k8s_dual" | "k8s_pods" | "k8s_multi_port")
        ) || s
            .checks
            .as_ref()
            .map(|cs| cs.iter().any(|c| c.check_type == "k8s_pod"))
            .unwrap_or(false)
    }) || docker_socket.is_some();

    let needs_tailscale = services
        .iter()
        .any(|s| s.svc_type.as_deref() == Some("tailscale"));
    let needs_launchd = services.iter().any(|s| {
        s.extra_str("launchd_label")
            .map(|l| !l.is_empty())
            .unwrap_or(false)
            || s.checks
                .as_ref()
                .map(|cs| cs.iter().any(|c| c.check_type == "launchd"))
                .unwrap_or(false)
    });

    let docker_fut = async {
        let Some(sock) = docker_socket.as_deref() else {
            return Vec::new();
        };
        let Some(val) =
            unix_socket_get_json(sock, "/containers/json", Duration::from_secs(3)).await
        else {
            return Vec::new();
        };
        let Some(list) = val.as_array() else {
            return Vec::new();
        };
        list.iter()
            .map(|c| DockerContainerSummary {
                id: c
                    .get("Id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .chars()
                    .take(12)
                    .collect(),
                name: c
                    .get("Names")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim_start_matches('/')
                    .to_string(),
                state: c
                    .get("State")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                status: c
                    .get("Status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                labels: json_string_map(c.get("Labels")),
            })
            .collect::<Vec<_>>()
    };

    let k8s_fut = async {
        if !needs_k8s {
            return (false, 0usize, Vec::new());
        }
        let Some(kubectl_bin) = find_executable(&[
            "/opt/homebrew/bin/kubectl",
            "/usr/local/bin/kubectl",
            "/usr/bin/kubectl",
        ]) else {
            return (false, 0usize, Vec::new());
        };
        let (nodes_out, pods_out) = tokio::join!(
            run_cmd_stdout(&kubectl_bin, &["get", "nodes", "-o", "json"], 6000, &[]),
            run_cmd_stdout(
                &kubectl_bin,
                &["get", "pods", "-A", "-o", "json"],
                6000,
                &[]
            ),
        );
        let (Some(nodes_s), Some(pods_s)) = (nodes_out, pods_out) else {
            return (false, 0usize, Vec::new());
        };
        let nodes_val: Value = serde_json::from_str(&nodes_s).unwrap_or(Value::Null);
        let nodes = nodes_val
            .get("items")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let node_count = nodes.len();
        let k8s_ready = !nodes.is_empty()
            && nodes.iter().all(|n| {
                n.get("status")
                    .and_then(|s| s.get("conditions"))
                    .and_then(|c| c.as_array())
                    .map(|conds| {
                        conds.iter().any(|c| {
                            c.get("type").and_then(|v| v.as_str()) == Some("Ready")
                                && c.get("status").and_then(|v| v.as_str()) == Some("True")
                        })
                    })
                    .unwrap_or(false)
            });

        let pods_val: Value = serde_json::from_str(&pods_s).unwrap_or(Value::Null);
        let pods = pods_val
            .get("items")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .map(|p| {
                        let cs = p
                            .get("status")
                            .and_then(|s| s.get("containerStatuses"))
                            .and_then(|v| v.as_array());
                        let ready = cs
                            .map(|arr| {
                                !arr.is_empty()
                                    && arr.iter().all(|c| {
                                        c.get("ready").and_then(|v| v.as_bool()) == Some(true)
                                    })
                            })
                            .unwrap_or(false);
                        let waiting_reason = cs.and_then(|arr| {
                            arr.iter().find_map(|c| {
                                c.get("state")
                                    .and_then(|st| st.get("waiting"))
                                    .and_then(|w| w.get("reason"))
                                    .and_then(|v| v.as_str())
                                    .map(String::from)
                            })
                        });
                        K8sPodSummary {
                            namespace: p
                                .get("metadata")
                                .and_then(|m| m.get("namespace"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("default")
                                .to_string(),
                            name: p
                                .get("metadata")
                                .and_then(|m| m.get("name"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            ready,
                            waiting_reason,
                            labels: json_string_map(
                                p.get("metadata").and_then(|m| m.get("labels")),
                            ),
                            annotations: json_string_map(
                                p.get("metadata").and_then(|m| m.get("annotations")),
                            ),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        (k8s_ready, node_count, pods)
    };

    let ts_fut = async {
        if !needs_tailscale {
            return ("Unknown".to_string(), false, String::new(), 0usize);
        }
        let Some(ts_bin) = find_executable(&[
            "/opt/homebrew/bin/tailscale",
            "/usr/local/bin/tailscale",
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ]) else {
            return ("Unknown".to_string(), false, String::new(), 0usize);
        };
        let ts_env = [("TAILSCALE_BE_CLI", "1"), ("TERM", "xterm-256color")];
        let (st_out, srv_out) = tokio::join!(
            run_cmd_stdout(&ts_bin, &["status", "--json"], 5000, &ts_env),
            run_cmd_stdout(&ts_bin, &["serve", "status", "--json"], 5000, &ts_env),
        );
        let Some(st_s) = st_out else {
            return ("Error".to_string(), false, String::new(), 0usize);
        };
        let Ok(st) = serde_json::from_str::<Value>(&st_s) else {
            return ("Error".to_string(), false, String::new(), 0usize);
        };
        let backend_state = st
            .get("BackendState")
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown")
            .to_string();
        let online = st
            .get("Self")
            .and_then(|s| s.get("Online"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let ip = st
            .get("Self")
            .and_then(|s| s.get("TailscaleIPs"))
            .and_then(|a| a.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let serve_count = srv_out
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.get("Web").and_then(|w| w.as_object()).map(|m| m.len()))
            .unwrap_or(0);
        (backend_state, online, ip, serve_count)
    };

    let launchd_fut = async {
        let mut map = HashMap::new();
        if !needs_launchd {
            return map;
        }
        if let Some(stdout) = run_cmd_stdout(Path::new("launchctl"), &["list"], 3000, &[]).await {
            for line in stdout.lines().skip(1) {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 3 {
                    map.insert(parts[2].to_string(), parts[0].to_string());
                }
            }
        }
        map
    };

    let (
        docker_containers,
        (k8s_ready, k8s_node_count, pods),
        (ts_backend_state, ts_online, ts_ip, ts_serve_count),
        launchctl_loaded,
    ) = tokio::join!(docker_fut, k8s_fut, ts_fut, launchd_fut);

    SharedBatchContext {
        k8s_ready,
        k8s_node_count,
        pods,
        docker_containers,
        ts_backend_state,
        ts_online,
        ts_ip,
        ts_serve_count,
        launchctl_loaded,
    }
}

fn match_pods<'a>(pods: &'a [K8sPodSummary], ns: &str, prefix: &str) -> Vec<&'a K8sPodSummary> {
    pods.iter()
        .filter(|p| p.namespace == ns && p.name.starts_with(prefix))
        .collect()
}

async fn run_atomic_check(
    http: &reqwest::Client,
    chk: &AtomicCheckDef,
    ctx: &SharedBatchContext,
) -> (bool, i64, ProbeLayer) {
    let fail_state = if chk.severity.as_deref() == Some("warn") {
        "warn"
    } else {
        "down"
    };

    match chk.check_type.as_str() {
        "http" => {
            let url = chk.url.as_deref().unwrap_or("");
            let method = chk.method.as_deref().unwrap_or("GET");
            let (ok, status, ms, text) =
                check_http(http, url, chk.timeout_ms.unwrap_or(3500), method, None).await;
            let status_ok = match chk.expect_status {
                Some(expected) if expected > 0 => status == expected,
                _ => ok,
            };
            let lbl = chk.label.as_deref().unwrap_or("HTTP");
            if !status_ok {
                let status_str = if status == 0 {
                    "ERR".to_string()
                } else {
                    status.to_string()
                };
                return (
                    false,
                    ms,
                    ProbeLayer {
                        text: format!("{lbl} {status_str}"),
                        state: fail_state.to_string(),
                    },
                );
            }

            if let Some(assertions) = chk.assert_json.as_ref().filter(|a| !a.is_empty()) {
                let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
                    return (
                        false,
                        ms,
                        ProbeLayer {
                            text: format!("{lbl} 非 JSON"),
                            state: fail_state.to_string(),
                        },
                    );
                };
                for a in assertions {
                    let (a_ok, desc) = evaluate_json_assertion(&parsed, a);
                    if !a_ok {
                        let prefix = chk
                            .label
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .map(|l| format!("{l}: "))
                            .unwrap_or_default();
                        return (
                            false,
                            ms,
                            ProbeLayer {
                                text: format!("{prefix}{desc}"),
                                state: fail_state.to_string(),
                            },
                        );
                    }
                }
                let ok_text = chk
                    .label
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|l| format!("{l} OK"))
                    .unwrap_or_else(|| format!("HTTP {status} OK"));
                return (
                    true,
                    ms,
                    ProbeLayer {
                        text: ok_text,
                        state: "ok".to_string(),
                    },
                );
            }

            let ok_text = chk
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|l| format!("{l} {status}"))
                .unwrap_or_else(|| format!("HTTP {status}"));
            (
                true,
                ms,
                ProbeLayer {
                    text: ok_text,
                    state: "ok".to_string(),
                },
            )
        }
        "tcp" => {
            let host = chk.host.as_deref().unwrap_or("127.0.0.1");
            let port = chk.port.unwrap_or(0);
            let (ok, ms) = check_tcp(host, port, chk.timeout_ms.unwrap_or(2500)).await;
            let default_lbl = if host == "127.0.0.1" {
                format!(":{port}")
            } else {
                format!("{host}:{port}")
            };
            let lbl = chk
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&default_lbl);
            (
                ok,
                ms,
                ProbeLayer {
                    text: if ok {
                        format!("{lbl} OK")
                    } else {
                        format!("{lbl} 断开")
                    },
                    state: if ok { "ok" } else { fail_state }.to_string(),
                },
            )
        }
        "unix_socket" => {
            let raw_path = chk.path.as_deref().unwrap_or("");
            let sock_path = if raw_path.is_empty() {
                None
            } else {
                Some(expand_home(raw_path))
            };
            let (ok, ms) = match (
                &sock_path,
                chk.http_path.as_deref().filter(|s| !s.is_empty()),
            ) {
                (Some(sp), Some(hp)) => {
                    check_unix_socket_http(sp, hp, chk.timeout_ms.unwrap_or(2500)).await
                }
                (Some(sp), None) => (sp.exists(), 1),
                (None, _) => (false, 0),
            };
            let fallback_lbl = sock_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "socket".to_string());
            let lbl = chk
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&fallback_lbl);
            (
                ok,
                ms,
                ProbeLayer {
                    text: if ok {
                        format!("{lbl} OK")
                    } else {
                        format!("{lbl} 不可达")
                    },
                    state: if ok { "ok" } else { fail_state }.to_string(),
                },
            )
        }
        "process" => {
            let pattern = chk.match_pattern.as_deref().unwrap_or("").trim();
            let ok = if !pattern.is_empty() {
                let flag = if chk.exact == Some(true) { "-x" } else { "-f" };
                run_cmd_stdout(Path::new("pgrep"), &[flag, pattern], 2500, &[])
                    .await
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false)
            } else {
                false
            };
            let lbl =
                chk.label
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(if pattern.is_empty() {
                        "进程"
                    } else {
                        pattern
                    });
            (
                ok,
                2,
                ProbeLayer {
                    text: if ok {
                        format!("{lbl} 运行中")
                    } else {
                        format!("{lbl} 未运行")
                    },
                    state: if ok { "ok" } else { fail_state }.to_string(),
                },
            )
        }
        "launchd" => {
            let target = chk
                .launchd_label
                .as_deref()
                .or(chk.match_pattern.as_deref())
                .unwrap_or("")
                .trim();
            let pid = ctx.launchctl_loaded.get(target).map(String::as_str);
            let ok = matches!(pid, Some(p) if !p.is_empty() && p != "-");
            let lbl = chk
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(target);
            (
                ok,
                1,
                ProbeLayer {
                    text: if ok {
                        format!("{lbl} PID {}", pid.unwrap_or(""))
                    } else {
                        format!("{lbl} 未运行")
                    },
                    state: if ok { "ok" } else { fail_state }.to_string(),
                },
            )
        }
        "docker" => {
            let target = chk.container.as_deref().unwrap_or("").trim();
            let matched = ctx
                .docker_containers
                .iter()
                .find(|c| c.name == target || c.name.contains(target) || c.id == target);
            let running = matched.map(|c| c.state == "running").unwrap_or(false);
            let unhealthy = matched
                .map(|c| UNHEALTHY_RE.is_match(&c.status))
                .unwrap_or(false);
            let final_ok = running && !unhealthy;
            let lbl = chk
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(if target.is_empty() { "容器" } else { target });
            let text = if final_ok {
                format!("{lbl} Running")
            } else if unhealthy {
                format!("{lbl} Unhealthy")
            } else {
                format!("{lbl} 未运行")
            };
            (
                final_ok,
                2,
                ProbeLayer {
                    text,
                    state: if final_ok { "ok" } else { fail_state }.to_string(),
                },
            )
        }
        "k8s_pod" => {
            let ns = chk.namespace.as_deref().unwrap_or("default");
            let prefix = chk.prefix.as_deref().unwrap_or("").trim();
            let matched = match_pods(&ctx.pods, ns, prefix);
            let rdy = matched.iter().filter(|p| p.ready).count();
            let ok = !matched.is_empty() && rdy == matched.len();
            let crash = matched.iter().find_map(|p| p.waiting_reason.as_deref());
            let lbl = chk
                .label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(if prefix.is_empty() { "Pod" } else { prefix });
            let text = if let Some(reason) = crash {
                format!("{lbl}: {reason}")
            } else if !matched.is_empty() {
                format!("{lbl} {rdy}/{}", matched.len())
            } else {
                format!("{lbl} 未找到")
            };
            (
                ok,
                1,
                ProbeLayer {
                    text,
                    state: if ok { "ok" } else { fail_state }.to_string(),
                },
            )
        }
        other => (
            false,
            0,
            ProbeLayer {
                text: format!("未知检查: {other}"),
                state: "warn".to_string(),
            },
        ),
    }
}

async fn run_single_probe(
    http: &reqwest::Client,
    cfg: &AppConfig,
    def: &ServiceDef,
    ctx: &SharedBatchContext,
) -> ProbeOutcome {
    // 1. Universal composable checks
    if let Some(checks) = def.checks.as_ref().filter(|c| !c.is_empty()) {
        if def.svc_type.is_none() || def.svc_type.as_deref() == Some("composite") {
            let futs = checks.iter().map(|chk| run_atomic_check(http, chk, ctx));
            let outcomes = futures_util_join_all(futs).await;
            let mut layers = Vec::with_capacity(outcomes.len());
            let mut max_ms = 0i64;
            for (_, ms, layer) in outcomes {
                max_ms = max_ms.max(ms);
                layers.push(layer);
            }
            let has_down = layers.iter().any(|l| l.state == "down");
            let has_warn = layers.iter().any(|l| l.state == "warn");
            let status = if has_down {
                "down"
            } else if has_warn {
                "warn"
            } else {
                "up"
            };
            let first_bad = layers
                .iter()
                .find(|l| l.state != "ok")
                .map(|l| l.text.as_str());
            let summary = if status == "up" {
                if max_ms > 0 {
                    format!("正常 ({max_ms} ms)")
                } else {
                    "全部检查正常".to_string()
                }
            } else {
                first_bad
                    .unwrap_or(if status == "down" {
                        "探测异常"
                    } else {
                        "部分检查降级"
                    })
                    .to_string()
            };
            return ProbeOutcome {
                status: status.to_string(),
                latency_ms: max_ms,
                summary,
                layers,
            };
        }
    }

    // 2. Legacy specialized probe types
    let svc_type = def.svc_type.as_deref().unwrap_or("");
    match svc_type {
        "http_json" | "http" => {
            let url = def.extra_str("url").unwrap_or("");
            let (ok, status, ms, _) = check_http(http, url, 3500, "GET", None).await;
            let status_str = if status == 0 {
                "ERR".to_string()
            } else {
                status.to_string()
            };
            let mut layers = vec![ProbeLayer {
                text: format!("HTTP {status_str}"),
                state: if ok { "ok" } else { "down" }.to_string(),
            }];
            if ok {
                if let Some(extra_url) = def.extra_str("extra_url").filter(|s| !s.is_empty()) {
                    let (ex_ok, _, _, ex_text) =
                        check_http(http, extra_url, 3500, "GET", None).await;
                    if ex_ok {
                        let cnt = serde_json::from_str::<Value>(&ex_text).ok().and_then(|j| {
                            j.get("data").and_then(|d| d.as_array()).map(|a| a.len())
                        });
                        layers.push(ProbeLayer {
                            text: match cnt {
                                Some(n) => format!("{n} 模型就绪"),
                                None => "API 正常".to_string(),
                            },
                            state: "ok".to_string(),
                        });
                    } else {
                        layers.push(ProbeLayer {
                            text: "模型接口异常".to_string(),
                            state: "warn".to_string(),
                        });
                    }
                }
            }
            ProbeOutcome {
                status: if ok { "up" } else { "down" }.to_string(),
                latency_ms: ms,
                summary: if ok {
                    format!("正常 ({ms} ms)")
                } else {
                    "HTTP 探测失败".to_string()
                },
                layers,
            }
        }
        "hermes_health" => run_hermes_health_probe(http, def, ctx).await,
        "http_plus_tcp" => {
            let url = def.extra_str("url").unwrap_or("");
            let tcp_host = def.extra_str("tcp_host").unwrap_or("127.0.0.1");
            let tcp_port = def.extra_u64("tcp_port").unwrap_or(0) as u16;
            let tcp_label = def.extra_str("tcp_label").unwrap_or("TCP");
            let ((h_ok, _, h_ms, _), (t_ok, _)) = tokio::join!(
                check_http(http, url, 3500, "GET", None),
                check_tcp(tcp_host, tcp_port, 2500),
            );
            let layers = vec![
                ProbeLayer {
                    text: if h_ok {
                        "API :1234 OK"
                    } else {
                        "API :1234 异常"
                    }
                    .to_string(),
                    state: if h_ok { "ok" } else { "down" }.to_string(),
                },
                ProbeLayer {
                    text: if t_ok {
                        format!("{tcp_label} OK")
                    } else {
                        format!("{tcp_label} 断开")
                    },
                    state: if t_ok { "ok" } else { "warn" }.to_string(),
                },
            ];
            let status = if h_ok && t_ok {
                "up"
            } else if h_ok || t_ok {
                "warn"
            } else {
                "down"
            };
            let summary = if status == "up" {
                format!("正常 ({h_ms} ms)")
            } else if h_ok {
                "lmlink 端口异常".to_string()
            } else {
                "LM Studio API 不可达".to_string()
            };
            ProbeOutcome {
                status: status.to_string(),
                latency_ms: h_ms,
                summary,
                layers,
            }
        }
        "colima" => {
            let sock = def
                .extra_str("docker_socket")
                .map(expand_home)
                .unwrap_or_default();
            let (sock_ok, sock_ms) = if sock.as_os_str().is_empty() {
                (false, 0)
            } else {
                check_unix_socket_http(&sock, "/_ping", 3000).await
            };
            let layers = vec![
                ProbeLayer {
                    text: if sock_ok {
                        "docker.sock OK"
                    } else {
                        "docker.sock 不可达"
                    }
                    .to_string(),
                    state: if sock_ok { "ok" } else { "down" }.to_string(),
                },
                ProbeLayer {
                    text: if ctx.k8s_ready {
                        format!("K8s Node Ready ({})", ctx.k8s_node_count)
                    } else {
                        "K8s Node 未就绪".to_string()
                    },
                    state: if ctx.k8s_ready { "ok" } else { "down" }.to_string(),
                },
            ];
            let status = if sock_ok && ctx.k8s_ready {
                "up"
            } else if sock_ok || ctx.k8s_ready {
                "warn"
            } else {
                "down"
            };
            ProbeOutcome {
                status: status.to_string(),
                latency_ms: sock_ms,
                summary: if status == "up" {
                    "Docker 与 k3s 均正常"
                } else {
                    "Colima/k3s 异常"
                }
                .to_string(),
                layers,
            }
        }
        "tailscale" => {
            let ok = ctx.ts_backend_state == "Running" && ctx.ts_online;
            let layers = vec![
                ProbeLayer {
                    text: format!(
                        "{}{}",
                        ctx.ts_backend_state,
                        if ctx.ts_online { " · Online" } else { "" }
                    ),
                    state: if ok { "ok" } else { "down" }.to_string(),
                },
                ProbeLayer {
                    text: if ctx.ts_serve_count > 0 {
                        format!("Serve 规则 {} 条", ctx.ts_serve_count)
                    } else {
                        "Tailnet 组网模式".to_string()
                    },
                    state: "ok".to_string(),
                },
            ];
            ProbeOutcome {
                status: if ok { "up" } else { "down" }.to_string(),
                latency_ms: 2,
                summary: if ok {
                    format!("{} 在线", ctx.ts_ip)
                } else {
                    format!("Tailscale {}", ctx.ts_backend_state)
                },
                layers,
            }
        }
        "k8s_dual" => {
            let ns = def.extra_str("namespace").unwrap_or("default");
            let prefixes = def.extra_str_list("pod_prefixes").unwrap_or_default();
            let mut matched = Vec::new();
            for pf in &prefixes {
                matched.extend(match_pods(&ctx.pods, ns, pf));
            }
            let ready_count = matched.iter().filter(|p| p.ready).count();
            let pod_ok = !matched.is_empty() && ready_count == matched.len();
            let local_port = def.extra_u64("local_port").unwrap_or(0) as u16;
            let (tcp_ok, tcp_ms) = check_tcp("127.0.0.1", local_port, 2500).await;
            let default_lbl = format!(":{local_port}");
            let local_lbl = def.extra_str("local_label").unwrap_or(&default_lbl);

            let layers = vec![
                ProbeLayer {
                    text: if !matched.is_empty() {
                        format!("Pod {ready_count}/{} Ready", matched.len())
                    } else {
                        "Pod 未找到".to_string()
                    },
                    state: if pod_ok { "ok" } else { "down" }.to_string(),
                },
                ProbeLayer {
                    text: if tcp_ok {
                        format!("{local_lbl} OK")
                    } else {
                        format!("仅 {local_lbl} 断开")
                    },
                    state: if tcp_ok {
                        "ok"
                    } else if pod_ok {
                        "warn"
                    } else {
                        "down"
                    }
                    .to_string(),
                },
            ];
            let (status, summary) = if !pod_ok {
                let bad_reason = matched
                    .iter()
                    .find(|p| !p.ready)
                    .and_then(|p| p.waiting_reason.as_deref());
                (
                    "down",
                    match bad_reason {
                        Some(r) => format!("Pod {r}"),
                        None => "Pod 未就绪".to_string(),
                    },
                )
            } else if !tcp_ok {
                (
                    "warn",
                    format!("Pod 正常，仅 port-forward :{local_port} 断开"),
                )
            } else {
                ("up", format!("正常 ({tcp_ms} ms)"))
            };
            ProbeOutcome {
                status: status.to_string(),
                latency_ms: tcp_ms,
                summary,
                layers,
            }
        }
        "k8s_pods" => {
            let mut layers = Vec::new();
            let mut all_ok = true;
            if let Some(checks) = def.checks.as_ref().filter(|c| !c.is_empty()) {
                for c in checks {
                    let ns = c.namespace.as_deref().unwrap_or("default");
                    let pf = c.prefix.as_deref().unwrap_or("");
                    let m = match_pods(&ctx.pods, ns, pf);
                    let rdy = m.iter().filter(|p| p.ready).count();
                    let ok = !m.is_empty() && rdy == m.len();
                    if !ok {
                        all_ok = false;
                    }
                    let crash = m.iter().find_map(|p| p.waiting_reason.as_deref());
                    let lbl = c.label.as_deref().unwrap_or(pf);
                    layers.push(ProbeLayer {
                        text: match crash {
                            Some(reason) => format!("{lbl}: {reason}"),
                            None => format!("{lbl} {rdy}/{}", m.len()),
                        },
                        state: if ok { "ok" } else { "down" }.to_string(),
                    });
                }
            } else {
                let ns = def.extra_str("namespace").unwrap_or("default");
                for pf in def.extra_str_list("pod_prefixes").unwrap_or_default() {
                    let m = match_pods(&ctx.pods, ns, &pf);
                    let rdy = m.iter().filter(|p| p.ready).count();
                    let ok = !m.is_empty() && rdy == m.len();
                    if !ok {
                        all_ok = false;
                    }
                    let short = pf.strip_prefix("agent-platform-").unwrap_or(&pf);
                    layers.push(ProbeLayer {
                        text: format!("{short} {rdy}/{}", m.len()),
                        state: if ok { "ok" } else { "down" }.to_string(),
                    });
                }
            }
            ProbeOutcome {
                status: if all_ok { "up" } else { "down" }.to_string(),
                latency_ms: 0,
                summary: if all_ok {
                    "全部 Pod Ready"
                } else {
                    "存在未就绪 Pod"
                }
                .to_string(),
                layers,
            }
        }
        "k8s_multi_port" => {
            let mut layers = Vec::new();
            let mut any_down = false;
            let mut any_warn = false;
            let mut max_ms = 0i64;
            for c in def.checks.as_deref().unwrap_or(&[]) {
                let ns = c.namespace.as_deref().unwrap_or("default");
                let pf = c.prefix.as_deref().unwrap_or("");
                let lbl = c.label.as_deref().unwrap_or(pf);
                let m = match_pods(&ctx.pods, ns, pf);
                let rdy = m.iter().filter(|p| p.ready).count();
                let pod_ok = !m.is_empty() && rdy == m.len();
                if let Some(port) = c.port.filter(|p| *p > 0) {
                    let (tcp_ok, tcp_ms) = check_tcp("127.0.0.1", port, 2500).await;
                    max_ms = max_ms.max(tcp_ms);
                    if !pod_ok {
                        any_down = true;
                        layers.push(ProbeLayer {
                            text: format!("{lbl} Pod 异常"),
                            state: "down".to_string(),
                        });
                    } else if !tcp_ok {
                        any_warn = true;
                        layers.push(ProbeLayer {
                            text: format!("{lbl} :{port} 转发断"),
                            state: "warn".to_string(),
                        });
                    } else {
                        layers.push(ProbeLayer {
                            text: format!("{lbl} :{port}"),
                            state: "ok".to_string(),
                        });
                    }
                } else {
                    if !pod_ok {
                        any_down = true;
                    }
                    layers.push(ProbeLayer {
                        text: format!("{lbl} {rdy}/{}", m.len()),
                        state: if pod_ok { "ok" } else { "down" }.to_string(),
                    });
                }
            }
            let status = if any_down {
                "down"
            } else if any_warn {
                "warn"
            } else {
                "up"
            };
            ProbeOutcome {
                status: status.to_string(),
                latency_ms: max_ms,
                summary: if status == "up" {
                    "面板与 CoreDNS 均正常"
                } else if any_down {
                    "存在 Pod 异常"
                } else {
                    "部分端口转发断开"
                }
                .to_string(),
                layers,
            }
        }
        "monitor_stack" => run_monitor_stack_probe(http, cfg, def).await,
        "tcp" => {
            let host = def.extra_str("tcp_host").unwrap_or("127.0.0.1");
            let port = def.extra_u64("tcp_port").unwrap_or(0) as u16;
            let (ok, ms) = check_tcp(host, port, 2500).await;
            ProbeOutcome {
                status: if ok { "up" } else { "down" }.to_string(),
                latency_ms: ms,
                summary: if ok {
                    format!("TCP 连通 ({ms} ms)")
                } else {
                    "TCP 不可达".to_string()
                },
                layers: vec![ProbeLayer {
                    text: format!("{host}:{port}"),
                    state: if ok { "ok" } else { "down" }.to_string(),
                }],
            }
        }
        other => ProbeOutcome {
            status: "warn".to_string(),
            latency_ms: 0,
            summary: format!("未知探针类型: {other}"),
            layers: Vec::new(),
        },
    }
}

async fn run_hermes_health_probe(
    http: &reqwest::Client,
    def: &ServiceDef,
    ctx: &SharedBatchContext,
) -> ProbeOutcome {
    let mut layers = Vec::new();

    // 1. Optional LaunchAgent supervision check
    let mut launchd_ok = true;
    if let Some(label) = def.extra_str("launchd_label").filter(|s| !s.is_empty()) {
        match ctx.launchctl_loaded.get(label).map(String::as_str) {
            Some(pid) if !pid.is_empty() && pid != "-" => {
                layers.push(ProbeLayer {
                    text: format!("Launchd PID {pid}"),
                    state: "ok".to_string(),
                });
            }
            Some("-") => {
                launchd_ok = false;
                layers.push(ProbeLayer {
                    text: "Launchd 未运行".to_string(),
                    state: "down".to_string(),
                });
            }
            _ => {
                launchd_ok = false;
                layers.push(ProbeLayer {
                    text: "Launchd 未加载".to_string(),
                    state: "down".to_string(),
                });
            }
        }
    }

    // 2. Load Bearer key from env or file
    let mut api_key = std::env::var("HERMES_API_SERVER_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if api_key.is_empty() {
        let env_path = expand_home(
            def.extra_str("api_key_env_file")
                .unwrap_or("~/.hermes/.env"),
        );
        if env_path.exists() {
            let map = read_env_file(&env_path);
            if let Some(k) = map.get("API_SERVER_KEY") {
                api_key = k.trim().to_string();
            }
        }
    }
    let url = def.extra_str("url").unwrap_or("");
    let auth_opt = if api_key.is_empty() {
        None
    } else {
        Some(api_key.as_str())
    };
    let (det_ok, det_status, det_ms, det_text) = check_http(http, url, 3000, "GET", auth_opt).await;

    let mut runtime: Option<Value> = None;
    let mut version = String::new();
    let mut endpoint_ok = false;
    let mut latency_ms = det_ms;

    if det_ok {
        endpoint_ok = true;
        match serde_json::from_str::<Value>(&det_text) {
            Ok(parsed) => {
                version = parsed
                    .get("version")
                    .or_else(|| parsed.get("code_version"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                layers.push(ProbeLayer {
                    text: if version.is_empty() {
                        "/health/detailed 200".to_string()
                    } else {
                        format!("API /health/detailed v{version}")
                    },
                    state: "ok".to_string(),
                });
                runtime = Some(parsed);
            }
            Err(_) => {
                layers.push(ProbeLayer {
                    text: "/health/detailed 解析失败".to_string(),
                    state: "warn".to_string(),
                });
            }
        }
    } else {
        let base_health_url = if det_status == 401 {
            Url::parse(url)
                .ok()
                .map(|u| format!("{}/health", u.origin().ascii_serialization()))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let fallback_wh_url = def.extra_str("fallback_webhook_url").unwrap_or("");

        let (pub_res, wh_res) = tokio::join!(
            async {
                if base_health_url.is_empty() {
                    (false, 0u16, 0i64, String::new())
                } else {
                    check_http(http, &base_health_url, 2500, "GET", None).await
                }
            },
            async {
                if fallback_wh_url.is_empty() {
                    (false, 0u16, 0i64, String::new())
                } else {
                    check_http(http, fallback_wh_url, 2500, "GET", None).await
                }
            }
        );

        if pub_res.0 {
            endpoint_ok = true;
            latency_ms = pub_res.2;
            if let Ok(pj) = serde_json::from_str::<Value>(&pub_res.3) {
                version = pj
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
            }
            layers.push(ProbeLayer {
                text: if version.is_empty() {
                    "API /health 200 (detailed 401)".to_string()
                } else {
                    format!("API /health v{version} (detailed 401)")
                },
                state: "warn".to_string(),
            });
        }
        if wh_res.0 {
            endpoint_ok = true;
            if !pub_res.0 {
                latency_ms = wh_res.2;
            }
            layers.push(ProbeLayer {
                text: "Webhook :8644 OK".to_string(),
                state: "ok".to_string(),
            });
        } else if !pub_res.0 {
            layers.push(ProbeLayer {
                text: if det_status == 401 {
                    "/health/detailed 401"
                } else {
                    "Hermes 端口无响应"
                }
                .to_string(),
                state: "down".to_string(),
            });
        }

        if let Some(sf) = def.extra_str("state_file").filter(|s| !s.is_empty()) {
            let state_path = expand_home(sf);
            if let Ok(raw) = std::fs::read_to_string(state_path) {
                if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                    if version.is_empty() {
                        version = parsed
                            .get("code_version")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                    }
                    runtime = Some(parsed);
                }
            }
        }
    }

    let mut status = if endpoint_ok && launchd_ok {
        "up"
    } else {
        "down"
    };
    let mut summary = if !launchd_ok {
        "LaunchAgent 未运行".to_string()
    } else if !endpoint_ok {
        "Hermes 端口无响应".to_string()
    } else {
        "正常".to_string()
    };

    if let Some(rt) = &runtime {
        // 3. Gateway runtime state
        if let Some(gw_state) = rt
            .get("gateway_state")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty() && *s != "running")
        {
            status = if gw_state == "starting" {
                "warn"
            } else {
                "down"
            };
            summary = format!("gateway_state: {gw_state}");
            layers.push(ProbeLayer {
                text: format!("Gateway: {gw_state}"),
                state: if status == "warn" { "warn" } else { "down" }.to_string(),
            });
        }

        // 4. readiness.checks
        if let Some(checks) = rt
            .get("readiness")
            .and_then(|r| r.get("checks"))
            .and_then(|c| c.as_object())
        {
            let bad: Vec<(&String, &Value)> = checks
                .iter()
                .filter(|(_, v)| {
                    !v.get("status")
                        .and_then(|s| s.as_str())
                        .unwrap_or("ok")
                        .eq_ignore_ascii_case("ok")
                })
                .collect();
            if bad.is_empty() && !checks.is_empty() {
                layers.push(ProbeLayer {
                    text: format!("Readiness {}/{}", checks.len(), checks.len()),
                    state: "ok".to_string(),
                });
            } else {
                for (k, v) in bad {
                    let st_val = v.get("status").and_then(|s| s.as_str()).unwrap_or("error");
                    let is_warn = matches!(k.as_str(), "disk" | "background_queues")
                        || matches!(st_val, "warn" | "degraded");
                    layers.push(ProbeLayer {
                        text: format!("{k}: {st_val}"),
                        state: if is_warn { "warn" } else { "down" }.to_string(),
                    });
                    if is_warn {
                        if status == "up" {
                            status = "warn";
                            summary = format!("自检降级: {k} ({st_val})");
                        }
                    } else {
                        status = "down";
                        summary = format!("自检异常: {k} ({st_val})");
                    }
                }
            }
        }

        // 5. Required platform channels
        let req_platforms = def.extra_str_list("require_platforms").unwrap_or_else(|| {
            vec![
                "telegram".to_string(),
                "webhook".to_string(),
                "api_server".to_string(),
            ]
        });
        let plats = rt.get("platforms").and_then(|v| v.as_object());
        for p in req_platforms {
            let p_obj = plats.and_then(|m| m.get(&p));
            let st = p_obj
                .and_then(|o| o.get("state"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let needs_attn = p_obj
                .and_then(|o| o.get("needs_attention"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let retrying = p_obj
                .and_then(|o| o.get("retrying_since"))
                .map(|v| !v.is_null() && v.as_str().map(|s| !s.is_empty()).unwrap_or(true))
                .unwrap_or(false);
            let err_msg: String = p_obj
                .and_then(|o| o.get("error_message"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .chars()
                .take(60)
                .collect();

            if st == "connected" && !needs_attn && !retrying {
                layers.push(ProbeLayer {
                    text: format!("{p}: connected"),
                    state: "ok".to_string(),
                });
            } else if st == "connected" {
                if status == "up" {
                    status = "warn";
                    summary = if !err_msg.is_empty() {
                        format!("{p}: {err_msg}")
                    } else {
                        format!("{p} 需要关注")
                    };
                }
                layers.push(ProbeLayer {
                    text: format!("{p}: attention"),
                    state: "warn".to_string(),
                });
            } else if st == "connecting" || retrying {
                if status == "up" {
                    status = "warn";
                    summary = format!("{p} 连接中");
                }
                layers.push(ProbeLayer {
                    text: format!("{p}: connecting"),
                    state: "warn".to_string(),
                });
            } else {
                status = "down";
                summary = if !err_msg.is_empty() {
                    format!("{p}: {st} ({err_msg})")
                } else {
                    format!("{p}: {st}")
                };
                layers.push(ProbeLayer {
                    text: format!("{p}: {st}"),
                    state: "down".to_string(),
                });
            }
        }

        // 6. Heartbeat staleness detection
        let stale_sec = def.extra_u64("heartbeat_stale_sec").unwrap_or(180) as i64;
        if let Some(hb_raw) = rt
            .get("last_heartbeat")
            .or_else(|| rt.get("updated_at"))
            .and_then(|v| v.as_str())
        {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(hb_raw) {
                let age_sec = Utc::now().timestamp() - dt.timestamp();
                if age_sec > stale_sec {
                    if status == "up" {
                        status = "warn";
                        summary = format!("心跳超时 ({age_sec}s)");
                    }
                    layers.push(ProbeLayer {
                        text: format!("心跳停滞 {age_sec}s"),
                        state: "warn".to_string(),
                    });
                }
            }
        }
    }

    let final_summary = if status == "up" {
        let ver_prefix = if version.is_empty() {
            String::new()
        } else {
            format!("v{version} · ")
        };
        format!("{ver_prefix}全部通道已连接 ({latency_ms} ms)")
    } else {
        summary
    };

    ProbeOutcome {
        status: status.to_string(),
        latency_ms,
        summary: final_summary,
        layers,
    }
}

async fn run_monitor_stack_probe(
    http: &reqwest::Client,
    cfg: &AppConfig,
    def: &ServiceDef,
) -> ProbeOutcome {
    let vector_ok = run_cmd_stdout(Path::new("pgrep"), &["-x", "vector"], 2500, &[])
        .await
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);

    if cfg.is_node_mode() {
        let node_cfg = cfg.load_node_config();
        let vector_installed =
            find_executable(&["/opt/homebrew/bin/vector", "/usr/local/bin/vector"]).is_some();
        let (hub_ok, hub_ms) = if let Some(nc) = &node_cfg {
            let mut req = http
                .get(format!("{}/api/node/ping", nc.hub_url))
                .timeout(Duration::from_millis(3500));
            if let (Some(cid), Some(csec)) = (&nc.cf_client_id, &nc.cf_client_secret) {
                req = req
                    .header("CF-Access-Client-Id", cid)
                    .header("CF-Access-Client-Secret", csec);
            }
            let t0 = Instant::now();
            let ok = req
                .send()
                .await
                .map(|r| r.status().is_success())
                .unwrap_or(false);
            (ok, t0.elapsed().as_millis() as i64)
        } else {
            (false, 0)
        };

        let mut agent_ok = std::env::args().any(|a| a == "node-agent");
        if !agent_ok {
            agent_ok = run_cmd_stdout(
                Path::new("pgrep"),
                &["-f", r"(mhm|mhm\.mjs) node-agent"],
                2500,
                &[],
            )
            .await
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        }

        let layers = vec![
            ProbeLayer {
                text: if agent_ok {
                    "Node Agent 运行中"
                } else {
                    "Node Agent 离线"
                }
                .to_string(),
                state: if agent_ok { "ok" } else { "down" }.to_string(),
            },
            ProbeLayer {
                text: if hub_ok {
                    "Hub 网关在线"
                } else {
                    "Hub 网关不可达"
                }
                .to_string(),
                state: if hub_ok { "ok" } else { "down" }.to_string(),
            },
            ProbeLayer {
                text: if vector_ok {
                    "Vector 转发中"
                } else if vector_installed {
                    "Vector 停止"
                } else {
                    "Vector 未安装"
                }
                .to_string(),
                state: if vector_ok {
                    "ok"
                } else if vector_installed {
                    "down"
                } else {
                    "warn"
                }
                .to_string(),
            },
        ];
        let critical_down = !agent_ok || !hub_ok || (vector_installed && !vector_ok);
        let has_warn = !vector_installed && !vector_ok;
        let status = if critical_down {
            "down"
        } else if has_warn {
            "warn"
        } else {
            "up"
        };
        return ProbeOutcome {
            status: status.to_string(),
            latency_ms: hub_ms,
            summary: if status == "up" {
                "子节点采集与转发正常"
            } else if status == "warn" {
                "子节点运行中（未启用日志转发）"
            } else {
                "子节点底座组件异常"
            }
            .to_string(),
            layers,
        };
    }

    let gw_enabled = !std::env::var("NODE_GATEWAY_ENABLED")
        .ok()
        .map(|s| s.trim().eq_ignore_ascii_case("false"))
        .unwrap_or(false);
    let gw_port: u16 = std::env::var("NODE_GATEWAY_PORT")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(8096);
    let beszel_enabled = find_executable(&["/opt/homebrew/bin/beszel", "/usr/local/bin/beszel"])
        .is_some()
        || dirs::home_dir()
            .map(|h| {
                h.join("Library/LaunchAgents/local.monitor.beszel-hub.plist")
                    .exists()
            })
            .unwrap_or(false);

    let vl_url = std::env::var("VICTORIALOGS_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .map(|b| format!("{b}/health"))
        .or_else(|| def.extra_str("victorialogs_url").map(String::from))
        .unwrap_or_else(|| "http://127.0.0.1:9428/health".to_string());
    let beszel_url = def
        .extra_str("beszel_url")
        .unwrap_or("http://127.0.0.1:8090/api/health");
    let beszel_agent_port = def.extra_u64("beszel_agent_port").unwrap_or(45876) as u16;

    let (vl_res, gw_res, bz_res, ag_res) = tokio::join!(
        check_http(http, &vl_url, 3500, "GET", None),
        async {
            if gw_enabled {
                check_http(
                    http,
                    &format!("http://127.0.0.1:{gw_port}/api/node/ping"),
                    3500,
                    "GET",
                    None,
                )
                .await
            } else {
                (true, 200u16, 0i64, String::new())
            }
        },
        async {
            if beszel_enabled {
                check_http(http, beszel_url, 3500, "GET", None).await
            } else {
                (true, 200u16, 0i64, String::new())
            }
        },
        async {
            if beszel_enabled {
                check_tcp("127.0.0.1", beszel_agent_port, 2500).await
            } else {
                (true, 0i64)
            }
        }
    );

    let mut layers = Vec::new();
    if beszel_enabled {
        layers.push(ProbeLayer {
            text: if bz_res.0 {
                "Beszel :8090"
            } else {
                "Beszel 离线"
            }
            .to_string(),
            state: if bz_res.0 { "ok" } else { "down" }.to_string(),
        });
        layers.push(ProbeLayer {
            text: if ag_res.0 {
                "Agent :45876"
            } else {
                "Agent 离线"
            }
            .to_string(),
            state: if ag_res.0 { "ok" } else { "down" }.to_string(),
        });
    }
    layers.push(ProbeLayer {
        text: if vl_res.0 {
            "VictoriaLogs :9428"
        } else {
            "VictoriaLogs 离线"
        }
        .to_string(),
        state: if vl_res.0 { "ok" } else { "down" }.to_string(),
    });
    layers.push(ProbeLayer {
        text: if vector_ok {
            "Vector 采集中"
        } else {
            "Vector 停止"
        }
        .to_string(),
        state: if vector_ok { "ok" } else { "down" }.to_string(),
    });
    if gw_enabled {
        layers.push(ProbeLayer {
            text: if gw_res.0 {
                format!("节点网关 :{gw_port}")
            } else {
                "节点网关离线".to_string()
            },
            state: if gw_res.0 { "ok" } else { "down" }.to_string(),
        });
    }

    let has_cf_tunnel = cfg.config_dir.join("cloudflared.env").exists();
    let cf_ok = if has_cf_tunnel {
        let ok = run_cmd_stdout(
            Path::new("pgrep"),
            &["-f", "cloudflared.*--token"],
            2500,
            &[],
        )
        .await
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
        layers.push(ProbeLayer {
            text: if ok {
                "CF Tunnel 在线"
            } else {
                "CF Tunnel 离线"
            }
            .to_string(),
            state: if ok { "ok" } else { "down" }.to_string(),
        });
        ok
    } else {
        true
    };

    let all_ok = vl_res.0
        && vector_ok
        && (!gw_enabled || gw_res.0)
        && (!beszel_enabled || (bz_res.0 && ag_res.0))
        && cf_ok;
    ProbeOutcome {
        status: if all_ok { "up" } else { "down" }.to_string(),
        latency_ms: vl_res.2.max(gw_res.2).max(bz_res.2),
        summary: if all_ok {
            "采集与日志底座正常"
        } else {
            "监控底座组件异常"
        }
        .to_string(),
        layers,
    }
}

pub fn normalize_service_range(raw: Option<&str>) -> &'static str {
    match raw {
        Some("1h") => "1h",
        Some("7d") => "7d",
        Some("30d") => "30d",
        _ => "24h",
    }
}

fn range_spec(range: &str) -> (usize, i64) {
    match range {
        "1h" => (30, 2 * 60_000),
        "7d" => (42, 4 * 3_600_000),
        "30d" => (30, 24 * 3_600_000),
        _ => (48, 30 * 60_000),
    }
}

fn get_aligned_window(now_ms: i64, range: &str) -> (i64, i64, usize, i64) {
    let (bucket_count, bucket_ms) = range_spec(range);
    if range == "30d" {
        let end_ms = Local
            .timestamp_millis_opt(now_ms)
            .single()
            .and_then(|dt| {
                let next_day = dt.date_naive().succ_opt()?;
                let ndt = next_day.and_hms_opt(0, 0, 0)?;
                let resolved = Local.from_local_datetime(&ndt).earliest()?;
                let _ = resolved.year();
                Some(resolved.timestamp_millis())
            })
            .unwrap_or_else(|| ((now_ms / 86_400_000) + 1) * 86_400_000);
        return (
            end_ms - bucket_count as i64 * bucket_ms,
            end_ms,
            bucket_count,
            bucket_ms,
        );
    }

    let local_minus_utc_ms = Local::now().offset().local_minus_utc() as i64 * 1000;
    let tz_offset_ms = -local_minus_utc_ms; // matches JS getTimezoneOffset() * 60_000
    let local_now = now_ms - tz_offset_ms;
    let local_end = (local_now.div_euclid(bucket_ms) + 1) * bucket_ms;
    let window_end = local_end + tz_offset_ms;
    (
        window_end - bucket_count as i64 * bucket_ms,
        window_end,
        bucket_count,
        bucket_ms,
    )
}

fn extract_failed_layers(layers_json: Option<&str>) -> Vec<String> {
    let Some(raw) = layers_json else {
        return Vec::new();
    };
    let Ok(arr) = serde_json::from_str::<Vec<ProbeLayer>>(raw) else {
        return Vec::new();
    };
    arr.into_iter()
        .filter(|l| l.state != "ok" && !l.text.is_empty())
        .map(|l| l.text)
        .collect()
}

fn should_replace_incident(
    cur: Option<&ServiceBucketIncident>,
    cand_status: &str,
    cand_ts: i64,
) -> bool {
    let Some(c) = cur else {
        return true;
    };
    if c.status != "down" && cand_status == "down" {
        return true;
    }
    if c.status == "down" && cand_status != "down" {
        return false;
    }
    cand_ts >= c.ts
}

#[derive(Default)]
struct BucketAcc {
    start_ts: i64,
    end_ts: i64,
    total: i64,
    up_count: i64,
    warn_count: i64,
    down_count: i64,
    lat_sum: i64,
    lat_cnt: i64,
    lat_max: i64,
    incident: Option<ServiceBucketIncident>,
}

pub fn compute_service_history(
    store: &MonitorStore,
    host_id: &str,
    service_id: &str,
    range: &str,
) -> ServiceHistoryResult {
    compute_service_history_at(
        store,
        host_id,
        service_id,
        range,
        Utc::now().timestamp_millis(),
    )
}

pub fn compute_service_history_at(
    store: &MonitorStore,
    host_id: &str,
    service_id: &str,
    range: &str,
    now_ms: i64,
) -> ServiceHistoryResult {
    let range = normalize_service_range(Some(range));
    let (window_start, window_end, bucket_count, bucket_ms) = get_aligned_window(now_ms, range);

    let mut accs: Vec<BucketAcc> = (0..bucket_count)
        .map(|i| BucketAcc {
            start_ts: window_start + i as i64 * bucket_ms,
            end_ts: window_start + (i as i64 + 1) * bucket_ms,
            ..Default::default()
        })
        .collect();

    if range == "30d" {
        if let Ok(rows) = store.query_service_checks_hourly(
            host_id,
            service_id,
            window_start - 3_600_000,
            window_end,
        ) {
            for r in rows {
                if r.hour_ts + 3_600_000 <= window_start || r.hour_ts >= window_end {
                    continue;
                }
                let idx = ((r.hour_ts - window_start).div_euclid(bucket_ms))
                    .clamp(0, bucket_count as i64 - 1) as usize;
                let a = &mut accs[idx];
                a.total += r.total_count;
                a.up_count += r.up_count;
                a.warn_count += r.warn_count;
                a.down_count += r.down_count;
                a.lat_sum += r.latency_sum;
                a.lat_cnt += r.latency_count;
                if r.latency_max > a.lat_max {
                    a.lat_max = r.latency_max;
                }
                if let (Some(inc_ts), Some(inc_st)) =
                    (r.last_incident_ts, r.last_incident_status.as_deref())
                {
                    if (inc_st == "warn" || inc_st == "down")
                        && should_replace_incident(a.incident.as_ref(), inc_st, inc_ts)
                    {
                        a.incident = Some(ServiceBucketIncident {
                            ts: inc_ts,
                            status: inc_st.to_string(),
                            summary: r.last_incident_summary.unwrap_or_default(),
                            failed_layers: extract_failed_layers(
                                r.last_incident_layers_json.as_deref(),
                            ),
                        });
                    }
                }
            }
        }
    } else if let Ok(rows) =
        store.query_service_checks(host_id, service_id, window_start, window_end)
    {
        for r in rows {
            let idx = ((r.ts - window_start).div_euclid(bucket_ms))
                .clamp(0, bucket_count as i64 - 1) as usize;
            let a = &mut accs[idx];
            a.total += 1;
            match r.status.as_str() {
                "down" => a.down_count += 1,
                "warn" => a.warn_count += 1,
                _ => a.up_count += 1,
            }
            if r.latency_ms > 0 {
                a.lat_sum += r.latency_ms;
                a.lat_cnt += 1;
                if r.latency_ms > a.lat_max {
                    a.lat_max = r.latency_ms;
                }
            }
            if (r.status == "warn" || r.status == "down")
                && should_replace_incident(a.incident.as_ref(), &r.status, r.ts)
            {
                a.incident = Some(ServiceBucketIncident {
                    ts: r.ts,
                    status: r.status,
                    summary: r.summary,
                    failed_layers: extract_failed_layers(Some(&r.layers_json)),
                });
            }
        }
    }

    let mut grand_total = 0i64;
    let mut grand_up = 0i64;
    let mut buckets = Vec::with_capacity(bucket_count);
    let mut strip = Vec::with_capacity(bucket_count);

    for a in accs {
        grand_total += a.total;
        grand_up += a.up_count;
        let status = if a.total == 0 {
            "empty"
        } else if a.down_count > 0 {
            "down"
        } else if a.warn_count > 0 {
            "warn"
        } else {
            "up"
        };
        strip.push(status.to_string());
        buckets.push(ServiceBucket {
            start_ts: a.start_ts,
            end_ts: a.end_ts,
            status: status.to_string(),
            total: a.total,
            up_count: a.up_count,
            warn_count: a.warn_count,
            down_count: a.down_count,
            uptime_pct: if a.total == 0 {
                None
            } else {
                Some(round_to((a.up_count as f64 / a.total as f64) * 100.0, 2))
            },
            avg_latency_ms: if a.lat_cnt > 0 {
                (a.lat_sum as f64 / a.lat_cnt as f64).round() as i64
            } else {
                0
            },
            max_latency_ms: a.lat_max,
            incident: a.incident,
        });
    }

    let uptime_pct = if grand_total > 0 {
        round_to((grand_up as f64 / grand_total as f64) * 100.0, 2)
    } else {
        100.0
    };

    ServiceHistoryResult {
        uptime_pct,
        strip,
        buckets,
    }
}

fn resolve_service_log_name(cfg: &AppConfig, def: &ServiceDef) -> String {
    let configured = def
        .log_service
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all");
    if def.svc_type.as_deref() == Some("monitor_stack")
        && configured == "beszel-agent"
        && (cfg.is_node_mode()
            || find_executable(&["/opt/homebrew/bin/beszel", "/usr/local/bin/beszel"]).is_none())
    {
        return "all".to_string();
    }
    configured.to_string()
}

pub async fn test_service_definition(
    http: &reqwest::Client,
    cfg: &AppConfig,
    def: &ServiceDef,
) -> ProbeOutcome {
    let ctx = collect_shared_batch(std::slice::from_ref(def)).await;
    run_single_probe(http, cfg, def, &ctx).await
}

/// Read-only live probe pass for CLI/MCP (does not write SQLite or trigger alerts).
pub async fn probe_all_read_only(
    http: &reqwest::Client,
    cfg: &AppConfig,
    store: &MonitorStore,
) -> Vec<ServiceStatusSnapshot> {
    let scfg = load_services_config(cfg);
    let ctx = collect_shared_batch(&scfg.services).await;
    let existing_ids: HashSet<String> = scfg.services.iter().map(|s| s.id.clone()).collect();
    let auto = discover_label_services(&ctx, &existing_ids);
    let mut all_defs = scfg.services;
    all_defs.extend(auto);
    let local_host = get_local_host_name(cfg);
    let now = Utc::now().timestamp_millis();

    let futs = all_defs.iter().map(|def| async {
        let res = run_single_probe(http, cfg, def, &ctx).await;
        let host_id = match def.host.as_deref() {
            None | Some("") | Some("local") => local_host.clone(),
            Some(h) => h.to_string(),
        };
        let hist = compute_service_history(store, &host_id, &def.id, "24h");
        let source = def.source.clone().unwrap_or_else(|| "config".to_string());
        ServiceStatusSnapshot {
            id: def.id.clone(),
            badge: def.badge.clone().unwrap_or_default(),
            host: host_id,
            group: normalize_group(def.group.as_deref()),
            name: def.name.clone(),
            status: res.status,
            latency_ms: res.latency_ms,
            summary: res.summary,
            layers: res.layers,
            log_service: resolve_service_log_name(cfg, def),
            force_direct_telegram: def.force_direct_telegram.unwrap_or(false),
            editable: source == "dropin",
            source,
            checked_at: now,
            uptime_24h: hist.uptime_pct,
            range: None,
            uptime_pct: None,
            strip: hist.strip,
            buckets: None,
        }
    });

    futures_util_join_all(futs).await
}

async fn futures_util_join_all<I, F>(iter: I) -> Vec<F::Output>
where
    I: IntoIterator<Item = F>,
    F: std::future::Future,
{
    let mut handles = Vec::new();
    for fut in iter {
        handles.push(fut);
    }
    futures_util::future::join_all(handles).await
}

#[derive(Default)]
struct ProbeSchedulerState {
    snapshots: Vec<ServiceStatusSnapshot>,
    definitions: Vec<ServiceDef>,
    last_cycle_at: i64,
}

pub struct ProbeScheduler {
    state: RwLock<ProbeSchedulerState>,
    running: AtomicBool,
    stop_tx: watch::Sender<bool>,
}

struct RunningGuard<'a>(&'a AtomicBool);
impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl ProbeScheduler {
    pub fn new() -> Arc<Self> {
        let (stop_tx, _) = watch::channel(false);
        Arc::new(Self {
            state: RwLock::new(ProbeSchedulerState::default()),
            running: AtomicBool::new(false),
            stop_tx,
        })
    }

    pub fn start(
        self: &Arc<Self>,
        http: reqwest::Client,
        cfg: AppConfig,
        store: MonitorStore,
        alerts: Arc<AlertEngine>,
    ) {
        let me = Arc::clone(self);
        let mut stop_rx = self.stop_tx.subscribe();
        let initial_interval = load_services_config(&cfg).interval_seconds.max(15);
        tokio::spawn(async move {
            let _ = me.run_cycle(&http, &cfg, &store, &alerts).await;
            let mut ticker = tokio::time::interval(Duration::from_secs(initial_interval));
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        let _ = me.run_cycle(&http, &cfg, &store, &alerts).await;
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

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }

    pub async fn snapshots(&self) -> Vec<ServiceStatusSnapshot> {
        self.state.read().await.snapshots.clone()
    }

    pub async fn meta(&self) -> (usize, i64) {
        let st = self.state.read().await;
        (st.snapshots.len(), st.last_cycle_at)
    }

    pub async fn definitions_without_source_file(&self, cfg: &AppConfig) -> Vec<ServiceDef> {
        let cached = self.state.read().await.definitions.clone();
        let defs = if cached.is_empty() {
            load_services_config(cfg).services
        } else {
            cached
        };
        defs.into_iter().map(|d| d.without_source_file()).collect()
    }

    pub async fn definitions_blob(&self, cfg: &AppConfig) -> String {
        let defs = self.definitions_without_source_file(cfg).await;
        serde_json::to_string(&defs).unwrap_or_default()
    }

    pub async fn get_snapshots_for_range(
        &self,
        store: &MonitorStore,
        range: &str,
        host_filter: Option<&str>,
    ) -> (i64, Vec<ServiceStatusSnapshot>) {
        let norm_range = normalize_service_range(Some(range));
        let st = self.state.read().await;
        let mut out = Vec::new();
        for s in &st.snapshots {
            if let Some(h) = host_filter.filter(|h| !h.trim().is_empty()) {
                if s.host != h {
                    continue;
                }
            }
            let hist = compute_service_history(store, &s.host, &s.id, norm_range);
            let mut item = s.clone();
            item.range = Some(norm_range.to_string());
            item.uptime_pct = Some(hist.uptime_pct);
            item.strip = hist.strip;
            item.buckets = Some(hist.buckets);
            out.push(item);
        }
        (st.last_cycle_at, out)
    }

    pub async fn run_cycle(
        &self,
        http: &reqwest::Client,
        cfg: &AppConfig,
        store: &MonitorStore,
        alerts: &AlertEngine,
    ) -> Vec<ServiceStatusSnapshot> {
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return self.state.read().await.snapshots.clone();
        }
        let _guard = RunningGuard(&self.running);

        let scfg = load_services_config(cfg);
        let ctx = collect_shared_batch(&scfg.services).await;
        let existing_ids: HashSet<String> = scfg.services.iter().map(|s| s.id.clone()).collect();
        let auto = discover_label_services(&ctx, &existing_ids);
        let mut all_defs = scfg.services;
        all_defs.extend(auto);

        let local_host = get_local_host_name(cfg);
        let now = Utc::now().timestamp_millis();

        let futs = all_defs.iter().map(|def| async {
            let res = run_single_probe(http, cfg, def, &ctx).await;
            let host_id = match def.host.as_deref() {
                None | Some("") | Some("local") => local_host.clone(),
                Some(h) => h.to_string(),
            };
            let layers_json =
                serde_json::to_string(&res.layers).unwrap_or_else(|_| "[]".to_string());
            if let Err(err) = store.record_service_check(&ServiceCheckHourlyInput {
                ts: now,
                host_id: host_id.clone(),
                service_id: def.id.clone(),
                status: res.status.clone(),
                latency_ms: res.latency_ms,
                summary: res.summary.clone(),
                layers_json,
            }) {
                tracing::warn!("failed to record service check {}: {err}", def.id);
            }
            let hist = compute_service_history(store, &host_id, &def.id, "24h");
            let source = def.source.clone().unwrap_or_else(|| "config".to_string());
            ServiceStatusSnapshot {
                id: def.id.clone(),
                badge: def.badge.clone().unwrap_or_default(),
                host: host_id,
                group: normalize_group(def.group.as_deref()),
                name: def.name.clone(),
                status: res.status,
                latency_ms: res.latency_ms,
                summary: res.summary,
                layers: res.layers,
                log_service: resolve_service_log_name(cfg, def),
                force_direct_telegram: def.force_direct_telegram.unwrap_or(false),
                editable: source == "dropin",
                source,
                checked_at: now,
                uptime_24h: hist.uptime_pct,
                range: None,
                uptime_pct: None,
                strip: hist.strip,
                buckets: None,
            }
        });

        let results = futures_util_join_all(futs).await;
        {
            let mut st = self.state.write().await;
            st.definitions = all_defs;
            st.snapshots = results.clone();
            st.last_cycle_at = now;
        }
        alerts
            .evaluate_service_alerts(http, cfg, store, &results)
            .await;
        results
    }
}

pub fn format_service_overview_item(
    store: &MonitorStore,
    snap: &ServiceStatusSnapshot,
    range: &str,
) -> Value {
    let norm_range = normalize_service_range(Some(range));
    let hist = compute_service_history(store, &snap.host, &snap.id, norm_range);
    let buckets = snap.buckets.as_deref().unwrap_or(&hist.buckets);
    let uptime_pct = snap.uptime_pct.unwrap_or(hist.uptime_pct);
    let total_probes: i64 = buckets.iter().map(|b| b.total).sum();
    let warn_probes: i64 = buckets.iter().map(|b| b.warn_count).sum();
    let down_probes: i64 = buckets.iter().map(|b| b.down_count).sum();

    let incidents: Vec<Value> = buckets
        .iter()
        .filter(|b| b.status == "warn" || b.status == "down")
        .map(|b| {
            let start_iso = chrono::DateTime::from_timestamp_millis(b.start_ts)
                .map(|d| d.to_rfc3339())
                .unwrap_or_default();
            let end_iso = chrono::DateTime::from_timestamp_millis(b.end_ts)
                .map(|d| d.to_rfc3339())
                .unwrap_or_default();
            let inc = b.incident.as_ref().map(|i| {
                let inc_iso = chrono::DateTime::from_timestamp_millis(i.ts)
                    .map(|d| d.to_rfc3339())
                    .unwrap_or_default();
                json!({
                    "ts": inc_iso,
                    "status": i.status,
                    "summary": i.summary,
                    "failedLayers": i.failed_layers,
                })
            });
            let mut obj = json!({
                "startTs": start_iso,
                "endTs": end_iso,
                "status": b.status,
                "uptimePct": b.uptime_pct,
                "probes": {
                    "total": b.total,
                    "up": b.up_count,
                    "warn": b.warn_count,
                    "down": b.down_count,
                },
                "avgLatencyMs": b.avg_latency_ms,
                "maxLatencyMs": b.max_latency_ms,
            });
            if let Some(inc_val) = inc {
                obj["incident"] = inc_val;
            }
            obj
        })
        .collect();

    let mut val = json!({
        "id": snap.id,
        "name": snap.name,
        "host": snap.host,
        "group": snap.group,
        "source": snap.source,
        "status": snap.status,
        "latencyMs": snap.latency_ms,
        "summary": snap.summary,
        "layers": snap.layers,
        "logService": snap.log_service,
        "range": norm_range,
        "uptimePct": uptime_pct,
        "probesInRange": {
            "total": total_probes,
            "warn": warn_probes,
            "down": down_probes,
        },
        "incidents": incidents,
    });
    if !snap.badge.is_empty() {
        val["badge"] = json!(snap.badge);
    }
    val
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, UnixListener};

    fn test_cfg(dir: &Path) -> AppConfig {
        AppConfig {
            config_dir: dir.to_path_buf(),
            data_dir: dir.join("data"),
            node_env_file: dir.join("node.env"),
            access_env_file: dir.join("access.env"),
            mcp_env_file: dir.join("mcp.env"),
            alerts_env_file: dir.join("alerts.env"),
            services_config_file: None,
            services_d_dir: dir.join("services.d"),
            victoria_logs_url: "http://127.0.0.1:9".to_string(),
            beszel_db_path: dir.join("beszel/data.db"),
        }
    }

    #[test]
    fn loads_multitype_yaml_dropin_override_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_cfg(dir.path());
        std::fs::write(
            dir.path().join("services.yaml"),
            r#"
interval_seconds: 25
failure_threshold: 3
services:
  - id: gw
    name: Gateway
    type: composite
    checks:
      - type: http
        url: http://127.0.0.1:15021/healthz
        assert_json:
          - path: status
            equals: ok
  - id: k8s-pods-test
    name: Storage Pods
    type: k8s_pods
    checks:
      - namespace: default
        prefix: pg
        label: Postgres
  - id: k8s-mp
    name: Multi Port
    type: k8s_multi_port
    checks:
      - namespace: default
        prefix: grafana
        label: Grafana
        port: 3000
  - id: hermes
    name: Hermes
    type: hermes_health
    url: http://127.0.0.1:8642/health/detailed
    require_platforms: [telegram]
  - id: monitor-stack
    name: Monitor Stack
    type: monitor_stack
    beszel_url: http://127.0.0.1:8090/api/health
"#,
        )
        .unwrap();

        let loaded = load_services_config(&cfg);
        assert_eq!(loaded.interval_seconds, 25);
        assert_eq!(loaded.failure_threshold, 3);
        assert_eq!(loaded.services.len(), 5);
        assert_eq!(
            loaded.services[1].checks.as_ref().unwrap()[0].check_type,
            ""
        );

        // Drop-in save overrides base id & creates ui- file
        let saved = save_dropin_service(
            &cfg,
            &ServiceDef {
                id: "my-custom".to_string(),
                name: "My Custom".to_string(),
                group: Some("host".to_string()),
                checks: Some(vec![AtomicCheckDef {
                    check_type: "tcp".to_string(),
                    host: Some("127.0.0.1".to_string()),
                    port: Some(6379),
                    ..Default::default()
                }]),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(saved.source.as_deref(), Some("dropin"));
        let reloaded = load_services_config(&cfg);
        assert_eq!(reloaded.services.len(), 6);
        assert_eq!(reloaded.services[5].source.as_deref(), Some("dropin"));

        // Non-dropin delete returns false
        assert!(!delete_dropin_service(&cfg, "monitor-stack").deleted);
        // Drop-in delete removes file
        let del = delete_dropin_service(&cfg, "my-custom");
        assert!(del.deleted);
        assert_eq!(load_services_config(&cfg).services.len(), 5);
    }

    #[test]
    fn evaluates_json_paths_and_assertions() {
        let val = json!({
            "status": "ok",
            "ready": true,
            "data": [{ "id": "m1" }, { "id": "m2" }],
            "empty": "",
            "nested": { "state": "connected" }
        });
        assert_eq!(resolve_json_path(&val, "data.length"), Some(json!(2)));
        assert_eq!(
            resolve_json_path(&val, "nested.state"),
            Some(json!("connected"))
        );
        assert!(
            evaluate_json_assertion(
                &val,
                &JsonAssertion {
                    path: "status".to_string(),
                    equals: Some(json!("ok")),
                    exists: None,
                    not_empty: None
                }
            )
            .0
        );
        assert!(
            evaluate_json_assertion(
                &val,
                &JsonAssertion {
                    path: "ready".to_string(),
                    equals: Some(json!("true")),
                    exists: None,
                    not_empty: None
                }
            )
            .0
        );
        assert!(
            !evaluate_json_assertion(
                &val,
                &JsonAssertion {
                    path: "empty".to_string(),
                    equals: None,
                    exists: None,
                    not_empty: Some(true)
                }
            )
            .0
        );
        assert!(
            evaluate_json_assertion(
                &val,
                &JsonAssertion {
                    path: "data".to_string(),
                    equals: None,
                    exists: None,
                    not_empty: Some(true)
                }
            )
            .0
        );
        assert!(
            !evaluate_json_assertion(
                &val,
                &JsonAssertion {
                    path: "missing.key".to_string(),
                    equals: None,
                    exists: Some(true),
                    not_empty: None
                }
            )
            .0
        );
    }

    #[test]
    fn discovers_docker_and_k8s_label_services() {
        let mut docker_labels = BTreeMap::new();
        docker_labels.insert("monitor.enable".to_string(), "true".to_string());
        docker_labels.insert("monitor.name".to_string(), "Redis Cache".to_string());
        docker_labels.insert("monitor.port".to_string(), "6379".to_string());

        let mut pod_ann = BTreeMap::new();
        pod_ann.insert("monitor.enable".to_string(), "true".to_string());
        pod_ann.insert(
            "monitor.http".to_string(),
            "http://127.0.0.1:8080/health".to_string(),
        );

        let ctx = SharedBatchContext {
            docker_containers: vec![
                DockerContainerSummary {
                    id: "abc".to_string(),
                    name: "redis-1".to_string(),
                    state: "running".to_string(),
                    status: "Up 2 hours".to_string(),
                    labels: docker_labels,
                },
                DockerContainerSummary {
                    id: "pause".to_string(),
                    name: "k8s_POD_skip".to_string(),
                    state: "running".to_string(),
                    status: "Up".to_string(),
                    labels: BTreeMap::new(),
                },
            ],
            pods: vec![K8sPodSummary {
                namespace: "default".to_string(),
                name: "web-api-6d49f87c9b-xk2z4".to_string(),
                ready: true,
                waiting_reason: None,
                labels: BTreeMap::new(),
                annotations: pod_ann,
            }],
            ..Default::default()
        };

        let found = discover_label_services(&ctx, &HashSet::new());
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, "auto-redis-1");
        assert_eq!(found[0].checks.as_ref().unwrap().len(), 2);
        assert_eq!(found[1].id, "auto-k8s-default-web-api");
        assert_eq!(found[1].group.as_deref(), Some("k8s"));
    }

    #[tokio::test]
    async fn executes_http_tcp_and_unix_socket_atomic_checks() {
        // Mock HTTP + TCP listener
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let http_srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n > 0 {
                    let body = r#"{"status":"ok"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            }
        });

        // Mock Unix socket HTTP listener
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("mock.sock");
        let u_listener = UnixListener::bind(&sock_path).unwrap();
        let u_srv = tokio::spawn(async move {
            let (mut s, _) = u_listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
                .await;
        });

        let http = reqwest::Client::new();
        let cfg = test_cfg(dir.path());
        let def = ServiceDef {
            id: "mock".to_string(),
            name: "Mock".to_string(),
            svc_type: Some("composite".to_string()),
            checks: Some(vec![
                AtomicCheckDef {
                    check_type: "http".to_string(),
                    url: Some(format!("http://127.0.0.1:{port}/health")),
                    label: Some("API".to_string()),
                    assert_json: Some(vec![JsonAssertion {
                        path: "status".to_string(),
                        equals: Some(json!("ok")),
                        exists: None,
                        not_empty: None,
                    }]),
                    ..Default::default()
                },
                AtomicCheckDef {
                    check_type: "tcp".to_string(),
                    host: Some("127.0.0.1".to_string()),
                    port: Some(port),
                    label: Some("Port".to_string()),
                    ..Default::default()
                },
                AtomicCheckDef {
                    check_type: "unix_socket".to_string(),
                    path: Some(sock_path.to_string_lossy().into_owned()),
                    http_path: Some("/_ping".to_string()),
                    label: Some("Sock".to_string()),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        };

        let out = test_service_definition(&http, &cfg, &def).await;
        assert_eq!(out.status, "up");
        assert_eq!(out.layers.len(), 3);
        assert!(out.layers.iter().all(|l| l.state == "ok"));

        http_srv.abort();
        u_srv.abort();
    }

    #[test]
    fn computes_multirange_sla_buckets_and_incident_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let store = MonitorStore::open(&dir.path().join("data")).unwrap();
        let now = Utc::now().timestamp_millis();

        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: now - 30_000,
                host_id: "mac-a".to_string(),
                service_id: "svc-1".to_string(),
                status: "warn".to_string(),
                latency_ms: 80,
                summary: "slow".to_string(),
                layers_json: r#"[{"text":"API slow","state":"warn"}]"#.to_string(),
            })
            .unwrap();
        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: now - 20_000,
                host_id: "mac-a".to_string(),
                service_id: "svc-1".to_string(),
                status: "down".to_string(),
                latency_ms: 0,
                summary: "conn refused".to_string(),
                layers_json: r#"[{"text":"API ERR","state":"down"}]"#.to_string(),
            })
            .unwrap();
        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: now - 10_000,
                host_id: "mac-a".to_string(),
                service_id: "svc-1".to_string(),
                status: "up".to_string(),
                latency_ms: 20,
                summary: "ok".to_string(),
                layers_json: r#"[{"text":"API 200","state":"ok"}]"#.to_string(),
            })
            .unwrap();
        // Follow-up warn must NOT overwrite down incident
        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: now - 5_000,
                host_id: "mac-a".to_string(),
                service_id: "svc-1".to_string(),
                status: "warn".to_string(),
                latency_ms: 40,
                summary: "later warn".to_string(),
                layers_json: r#"[{"text":"API warn","state":"warn"}]"#.to_string(),
            })
            .unwrap();

        let h1 = compute_service_history_at(&store, "mac-a", "svc-1", "1h", now);
        assert_eq!(h1.buckets.len(), 30);
        assert_eq!(h1.uptime_pct, 25.0);
        let inc_b = h1.buckets.iter().find(|b| b.incident.is_some()).unwrap();
        assert_eq!(inc_b.status, "down");
        assert_eq!(inc_b.incident.as_ref().unwrap().summary, "conn refused");
        assert_eq!(
            inc_b.incident.as_ref().unwrap().failed_layers,
            vec!["API ERR"]
        );

        assert_eq!(
            compute_service_history_at(&store, "mac-a", "svc-1", "24h", now)
                .buckets
                .len(),
            48
        );
        assert_eq!(
            compute_service_history_at(&store, "mac-a", "svc-1", "7d", now)
                .buckets
                .len(),
            42
        );
        let d30 = compute_service_history_at(&store, "mac-a", "svc-1", "30d", now);
        assert_eq!(d30.buckets.len(), 30);
        assert_eq!(d30.uptime_pct, 25.0);
        let d30_inc = d30.buckets.iter().find(|b| b.incident.is_some()).unwrap();
        assert_eq!(d30_inc.incident.as_ref().unwrap().status, "down");
    }
}
