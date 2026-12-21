use anyhow::{anyhow, Result};
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use crate::beszel::get_local_host_name;
use crate::config::AppConfig;
use crate::models::{LogEntry, LogHostStat, LogQueryResponse, LogServiceStat};

static DURATION_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+[mhd]$").unwrap());
static NEG_LEVEL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^level\(-\d+\)$").unwrap());
static LOGSQL_OP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[:|()=]").unwrap());

#[derive(Debug, Clone)]
pub struct LocalHostIdentity {
    pub canonical: String,
    pub aliases: Vec<String>,
}

fn escape_val(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn get_local_host_identity(cfg: &AppConfig) -> LocalHostIdentity {
    let canonical = {
        let name = get_local_host_name(cfg);
        let t = name.trim();
        if t.is_empty() {
            cfg.get_default_hostname()
        } else {
            t.to_string()
        }
    };
    let os_raw = hostname::get()
        .ok()
        .and_then(|s| s.into_string().ok())
        .unwrap_or_default()
        .trim()
        .to_string();
    let os_short = os_raw
        .split('.')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            os_raw
                .strip_suffix(".local")
                .or_else(|| os_raw.strip_suffix(".LOCAL"))
                .unwrap_or(&os_raw)
        })
        .to_string();

    let candidates = [
        canonical.clone(),
        cfg.get_default_hostname(),
        os_raw,
        os_short,
    ];
    let mut seen = HashSet::new();
    let mut aliases = Vec::new();
    for c in candidates {
        let trimmed = c.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_lowercase();
        if seen.insert(key) {
            aliases.push(trimmed.to_string());
        }
    }
    LocalHostIdentity { canonical, aliases }
}

pub fn is_local_host_alias(host: &str, identity: &LocalHostIdentity) -> bool {
    let target = host.trim().to_lowercase();
    if target.is_empty() {
        return false;
    }
    identity.aliases.iter().any(|a| a.to_lowercase() == target)
}

pub fn normalize_log_host(cfg: &AppConfig, raw_host: &str) -> String {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let identity = get_local_host_identity(cfg);
    if is_local_host_alias(trimmed, &identity) {
        identity.canonical
    } else {
        trimmed.to_string()
    }
}

pub fn build_host_filter_expr(cfg: &AppConfig, host: Option<&str>) -> Option<String> {
    let trimmed = host.unwrap_or("").trim();
    if trimmed.is_empty() || trimmed == "all" {
        return None;
    }
    let identity = get_local_host_identity(cfg);
    if is_local_host_alias(trimmed, &identity) {
        let quoted: Vec<String> = identity
            .aliases
            .iter()
            .map(|a| format!("\"{}\"", escape_val(a)))
            .collect();
        if quoted.len() > 1 {
            Some(format!("host:in({})", quoted.join(", ")))
        } else {
            Some(format!("host:={}", quoted[0]))
        }
    } else {
        Some(format!("host:=\"{}\"", escape_val(trimmed)))
    }
}

#[derive(Debug, Clone, Default)]
pub struct LogQueryParams<'a> {
    pub host: Option<&'a str>,
    pub service: Option<&'a str>,
    pub level: Option<&'a str>,
    pub source_type: Option<&'a str>,
    pub q: Option<&'a str>,
    pub since: Option<&'a str>,
    pub limit: Option<usize>,
}

pub fn build_logsql(cfg: &AppConfig, params: &LogQueryParams<'_>) -> String {
    let mut parts = Vec::new();
    let since = params
        .since
        .filter(|s| DURATION_RE.is_match(s))
        .unwrap_or("1h");
    parts.push(format!("_time:{since}"));

    if let Some(expr) = build_host_filter_expr(cfg, params.host) {
        parts.push(expr);
    }
    if let Some(st) = params.source_type.filter(|s| !s.is_empty() && *s != "all") {
        parts.push(format!("source_type:=\"{}\"", escape_val(st)));
    }
    if let Some(svc) = params.service.filter(|s| !s.is_empty() && *s != "all") {
        parts.push(format!("service:=\"{}\"", escape_val(svc)));
    }
    if let Some(lvl) = params.level.filter(|s| !s.is_empty() && *s != "all") {
        match lvl {
            "error" => parts.push("level:in(error, fatal, crit, critical)".to_string()),
            "warn" => parts.push("level:in(warn, warning)".to_string()),
            other => parts.push(format!("level:=\"{}\"", escape_val(other))),
        }
    }
    if let Some(q) = params.q.map(str::trim).filter(|s| !s.is_empty()) {
        if LOGSQL_OP_RE.is_match(q) {
            parts.push(q.to_string());
        } else {
            parts.push(format!("\"{}\"", escape_val(q)));
        }
    }
    let limit = params.limit.unwrap_or(120).clamp(1, 500);
    format!(
        "{} | sort by (_time) desc | limit {}",
        parts.join(" "),
        limit
    )
}

pub fn normalize_level(raw: Option<&str>) -> String {
    let s = raw.unwrap_or("info").trim().to_lowercase();
    if NEG_LEVEL_RE.is_match(&s) || s == "trace" || s == "dpanic" {
        "debug".to_string()
    } else if s == "warning" {
        "warn".to_string()
    } else if s == "critical" || s == "crit" {
        "fatal".to_string()
    } else if s.is_empty() {
        "info".to_string()
    } else {
        s
    }
}

pub fn get_victoria_logs_tail_url(
    cfg: &AppConfig,
    host: Option<&str>,
    service: Option<&str>,
    level: Option<&str>,
    q: Option<&str>,
) -> String {
    let mut parts = Vec::new();
    if let Some(expr) = build_host_filter_expr(cfg, host) {
        parts.push(expr);
    }
    if let Some(svc) = service.filter(|s| !s.is_empty() && *s != "all") {
        parts.push(format!("service:=\"{}\"", escape_val(svc)));
    }
    if let Some(lvl) = level.filter(|s| !s.is_empty() && *s != "all") {
        if lvl == "error" {
            parts.push("level:in(error, fatal)".to_string());
        } else {
            parts.push(format!("level:=\"{}\"", escape_val(lvl)));
        }
    }
    if let Some(q_str) = q.map(str::trim).filter(|s| !s.is_empty()) {
        if LOGSQL_OP_RE.is_match(q_str) {
            parts.push(q_str.to_string());
        } else {
            parts.push(format!("\"{}\"", escape_val(q_str)));
        }
    }
    let expr = if parts.is_empty() {
        "*".to_string()
    } else {
        parts.join(" ")
    };
    format!(
        "{}/select/logsql/tail?query={}",
        cfg.victoria_logs_url,
        urlencoding::encode(&expr)
    )
}

pub async fn query_logs(
    client: &reqwest::Client,
    cfg: &AppConfig,
    params: &LogQueryParams<'_>,
) -> Result<LogQueryResponse> {
    let query = build_logsql(cfg, params);
    let url = format!(
        "{}/select/logsql/query?query={}",
        cfg.victoria_logs_url,
        urlencoding::encode(&query)
    );
    let res = client
        .get(&url)
        .timeout(Duration::from_secs(8))
        .send()
        .await?;
    let status = res.status();
    let body = res.text().await.unwrap_or_default();
    if !status.is_success() {
        let preview: String = body.chars().take(200).collect();
        return Err(anyhow!("VictoriaLogs {}: {}", status.as_u16(), preview));
    }

    let identity = get_local_host_identity(cfg);
    let mut entries = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Ok(obj) = serde_json::from_str::<Value>(t) {
            let raw_host = obj.get("host").and_then(|v| v.as_str()).unwrap_or("");
            let host = if is_local_host_alias(raw_host, &identity) {
                identity.canonical.clone()
            } else {
                raw_host.trim().to_string()
            };
            entries.push(LogEntry {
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
                host,
                msg: obj
                    .get("_msg")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            });
        }
    }
    Ok(LogQueryResponse { query, entries })
}

pub async fn list_log_services(
    client: &reqwest::Client,
    cfg: &AppConfig,
    since: &str,
    host: Option<&str>,
) -> Vec<LogServiceStat> {
    let safe_since = if DURATION_RE.is_match(since) {
        since
    } else {
        "24h"
    };
    let prefix = match build_host_filter_expr(cfg, host) {
        Some(expr) => format!("_time:{safe_since} {expr}"),
        None => format!("_time:{safe_since}"),
    };
    let q =
        format!("{prefix} | stats by (source_type, service) count() logs | sort by (logs) desc");
    let url = format!(
        "{}/select/logsql/query?query={}",
        cfg.victoria_logs_url,
        urlencoding::encode(&q)
    );
    let Ok(res) = client
        .get(&url)
        .timeout(Duration::from_secs(5))
        .send()
        .await
    else {
        return Vec::new();
    };
    if !res.status().is_success() {
        return Vec::new();
    }
    let Ok(body) = res.text().await else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Ok(obj) = serde_json::from_str::<Value>(t) {
            let Some(service) = obj.get("service").and_then(|v| v.as_str()) else {
                continue;
            };
            let count = parse_json_u64(obj.get("logs"));
            out.push(LogServiceStat {
                service: service.to_string(),
                source_type: obj
                    .get("source_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("host")
                    .to_string(),
                count,
            });
        }
    }
    out
}

pub async fn list_log_hosts(
    client: &reqwest::Client,
    cfg: &AppConfig,
    since: &str,
    known_hosts: &[String],
) -> Vec<LogHostStat> {
    let safe_since = if DURATION_RE.is_match(since) {
        since
    } else {
        "24h"
    };
    let q = format!("_time:{safe_since} | stats by (host) count() logs | sort by (logs) desc");
    let url = format!(
        "{}/select/logsql/query?query={}",
        cfg.victoria_logs_url,
        urlencoding::encode(&q)
    );
    let identity = get_local_host_identity(cfg);
    let mut counts: HashMap<String, u64> = HashMap::new();

    if let Ok(res) = client
        .get(&url)
        .timeout(Duration::from_secs(5))
        .send()
        .await
    {
        if res.status().is_success() {
            if let Ok(body) = res.text().await {
                for line in body.lines() {
                    let t = line.trim();
                    if t.is_empty() {
                        continue;
                    }
                    if let Ok(obj) = serde_json::from_str::<Value>(t) {
                        let raw_host = obj
                            .get("host")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim();
                        if raw_host.is_empty() {
                            continue;
                        }
                        let canonical = if is_local_host_alias(raw_host, &identity) {
                            identity.canonical.clone()
                        } else {
                            raw_host.to_string()
                        };
                        let hits = parse_json_u64(obj.get("logs"));
                        *counts.entry(canonical).or_insert(0) += hits;
                    }
                }
            }
        }
    }

    for raw in known_hosts {
        let norm = normalize_log_host(cfg, raw);
        if !norm.is_empty() {
            counts.entry(norm).or_insert(0);
        }
    }

    let mut out: Vec<LogHostStat> = counts
        .into_iter()
        .map(|(host, count)| LogHostStat { host, count })
        .collect();
    out.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| {
                let a_canon = a.host == identity.canonical;
                let b_canon = b.host == identity.canonical;
                b_canon.cmp(&a_canon)
            })
            .then_with(|| a.host.cmp(&b.host))
    });
    out
}

fn parse_json_u64(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_cfg() -> AppConfig {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.keep();
        std::env::set_var("LOCAL_HOST_NAME", "mac-mini-hub");
        AppConfig {
            config_dir: p.clone(),
            data_dir: p.clone(),
            node_env_file: p.join("node.env"),
            access_env_file: p.join("access.env"),
            mcp_env_file: p.join("mcp.env"),
            alerts_env_file: p.join("alerts.env"),
            services_config_file: None,
            services_d_dir: p.join("services.d"),
            victoria_logs_url: "http://127.0.0.1:9428".to_string(),
            beszel_db_path: PathBuf::from("/nonexistent/beszel.db"),
        }
    }

    #[test]
    fn normalizes_levels() {
        assert_eq!(normalize_level(Some("Level(-5)")), "debug");
        assert_eq!(normalize_level(Some("WARNING")), "warn");
        assert_eq!(normalize_level(Some("critical")), "fatal");
        assert_eq!(normalize_level(Some("trace")), "debug");
        assert_eq!(normalize_level(None), "info");
    }

    #[test]
    fn builds_logsql_with_host_alias_expansion() {
        let cfg = test_cfg();
        let q = build_logsql(
            &cfg,
            &LogQueryParams {
                host: Some("mac-mini-hub"),
                service: Some("web"),
                level: Some("error"),
                q: Some("timeout"),
                since: Some("6h"),
                limit: Some(50),
                ..Default::default()
            },
        );
        assert!(q.starts_with("_time:6h host:in(\"mac-mini-hub\""));
        assert!(q.contains("service:=\"web\""));
        assert!(q.contains("level:in(error, fatal, crit, critical)"));
        assert!(q.contains("\"timeout\""));
        assert!(q.ends_with("| sort by (_time) desc | limit 50"));

        let remote_q = build_logsql(
            &cfg,
            &LogQueryParams {
                host: Some("remote-studio"),
                q: Some("status:=500"),
                ..Default::default()
            },
        );
        assert!(remote_q.contains("host:=\"remote-studio\""));
        assert!(remote_q.contains("status:=500"));
    }
}
