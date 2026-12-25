use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use crate::config::AppConfig;
use crate::models::{LogEntry, LogHostStat, LogQueryResponse, LogServiceStat};

static DURATION_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+[mhd]$").unwrap());
static NEG_LEVEL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^level\(-\d+\)$").unwrap());
static LOGSQL_OP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[:|()=]").unwrap());

/// Single mapping table from canonical log level to all accepted raw spellings.
/// Shared by both `normalize_level` and LogSQL level filter construction.
const LEVEL_ALIASES: &[(&str, &[&str])] = &[
    ("fatal", &["fatal", "panic", "crit", "critical"]),
    ("error", &["error", "err"]),
    ("warn", &["warn", "warning"]),
    ("info", &["info"]),
    ("debug", &["debug", "trace", "dpanic"]),
];

fn canonical_level_from_table(lower: &str) -> Option<&'static str> {
    LEVEL_ALIASES
        .iter()
        .find(|(_, aliases)| aliases.contains(&lower))
        .map(|(canon, _)| *canon)
}

fn aliases_for_canonical(canon: &str) -> &'static [&'static str] {
    LEVEL_ALIASES
        .iter()
        .find(|(c, _)| *c == canon)
        .map(|(_, aliases)| *aliases)
        .unwrap_or(&[])
}

/// Builds the VictoriaLogs JSON-lines ingest endpoint with canonical stream fields.
pub fn victoria_logs_ingest_url(base_url: &str) -> String {
    format!(
        "{}/insert/jsonline?_stream_fields=host,source_type,service&_msg_field=message&_time_field=timestamp",
        base_url.trim_end_matches('/')
    )
}

#[derive(Debug, Clone)]
pub struct LocalHostIdentity {
    pub canonical: String,
    pub aliases: Vec<String>,
}

fn escape_val(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn get_local_host_identity(cfg: &AppConfig) -> LocalHostIdentity {
    let canonical = cfg.local_host_name();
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

    let candidates = [canonical.clone(), os_raw, os_short];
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

fn level_filter_expr(raw_level: &str) -> String {
    let lower = raw_level.trim().to_lowercase();
    match canonical_level_from_table(&lower) {
        Some("error") => {
            let mut combined: Vec<&str> = Vec::new();
            combined.extend_from_slice(aliases_for_canonical("error"));
            combined.extend_from_slice(aliases_for_canonical("fatal"));
            format!("level:in({})", combined.join(", "))
        }
        Some(canon) => {
            let aliases = aliases_for_canonical(canon);
            if aliases.len() > 1 {
                format!("level:in({})", aliases.join(", "))
            } else {
                format!("level:=\"{}\"", aliases[0])
            }
        }
        None => format!("level:=\"{}\"", escape_val(raw_level.trim())),
    }
}

fn build_filter_clauses(cfg: &AppConfig, params: &LogQueryParams<'_>) -> Vec<String> {
    let mut parts = Vec::new();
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
        parts.push(level_filter_expr(lvl));
    }
    if let Some(q) = params.q.map(str::trim).filter(|s| !s.is_empty()) {
        if LOGSQL_OP_RE.is_match(q) {
            parts.push(q.to_string());
        } else {
            parts.push(format!("\"{}\"", escape_val(q)));
        }
    }
    parts
}

pub fn build_logsql(cfg: &AppConfig, params: &LogQueryParams<'_>) -> String {
    let since = params
        .since
        .filter(|s| DURATION_RE.is_match(s))
        .unwrap_or("1h");
    let mut parts = vec![format!("_time:{since}")];
    parts.extend(build_filter_clauses(cfg, params));
    let limit = params.limit.unwrap_or(120).clamp(1, 500);
    format!(
        "{} | sort by (_time) desc | limit {}",
        parts.join(" "),
        limit
    )
}

pub fn normalize_level(raw: Option<&str>) -> String {
    let s = raw.unwrap_or("info").trim().to_lowercase();
    if s.is_empty() {
        "info".to_string()
    } else if NEG_LEVEL_RE.is_match(&s) {
        "debug".to_string()
    } else if let Some(canon) = canonical_level_from_table(&s) {
        canon.to_string()
    } else {
        s
    }
}

pub fn get_victoria_logs_tail_url(cfg: &AppConfig, params: &LogQueryParams<'_>) -> String {
    let parts = build_filter_clauses(cfg, params);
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

#[derive(Debug, Clone)]
pub enum LogTailEvent {
    Entry(LogEntry),
    Error(String),
}

pub fn parse_log_entry(obj: &Value, identity: &LocalHostIdentity) -> LogEntry {
    let raw_host = obj.get("host").and_then(|v| v.as_str()).unwrap_or("");
    let host = if is_local_host_alias(raw_host, identity) {
        identity.canonical.clone()
    } else {
        raw_host.trim().to_string()
    };
    LogEntry {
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
    }
}

pub fn parse_log_entry_line(line: &str, identity: &LocalHostIdentity) -> Option<LogEntry> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let obj = serde_json::from_str::<Value>(trimmed).ok()?;
    Some(parse_log_entry(&obj, identity))
}

/// Buffers raw bytes until newline (`\n`) before UTF-8 decoding so multi-byte
/// characters split across chunks do not become replacement characters.
pub fn drain_ndjson_entries(
    buf: &mut Vec<u8>,
    chunk: &[u8],
    identity: &LocalHostIdentity,
) -> Vec<LogEntry> {
    buf.extend_from_slice(chunk);
    let mut entries = Vec::new();
    while let Some(idx) = buf.iter().position(|&b| b == b'\n') {
        let line_bytes: Vec<u8> = buf.drain(..=idx).collect();
        let line = String::from_utf8_lossy(&line_bytes);
        if let Some(entry) = parse_log_entry_line(&line, identity) {
            entries.push(entry);
        }
    }
    entries
}

pub fn stream_log_tail(
    client: reqwest::Client,
    cfg: AppConfig,
    params: &LogQueryParams<'_>,
) -> impl futures_util::Stream<Item = LogTailEvent> {
    let tail_url = get_victoria_logs_tail_url(&cfg, params);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<LogTailEvent>();
    tokio::spawn(async move {
        let identity = get_local_host_identity(&cfg);
        let resp = tokio::select! {
            _ = tx.closed() => return,
            res = client.get(&tail_url).send() => match res {
                Ok(resp) => resp,
                Err(_) => {
                    let _ = tx.send(LogTailEvent::Error(
                        "VictoriaLogs tail unreachable".to_string(),
                    ));
                    return;
                }
            }
        };
        if !resp.status().is_success() {
            let _ = tx.send(LogTailEvent::Error(format!(
                "VictoriaLogs tail failed ({})",
                resp.status().as_u16()
            )));
            return;
        }
        let mut stream = resp.bytes_stream();
        let mut buf: Vec<u8> = Vec::new();
        loop {
            let chunk = tokio::select! {
                _ = tx.closed() => break,
                next = stream.next() => match next {
                    Some(Ok(bytes)) => bytes,
                    _ => break,
                }
            };
            for entry in drain_ndjson_entries(&mut buf, &chunk, &identity) {
                if tx.send(LogTailEvent::Entry(entry)).is_err() {
                    return;
                }
            }
        }
    });
    futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    })
}

async fn query_victoria_lines(
    client: &reqwest::Client,
    cfg: &AppConfig,
    query: &str,
    timeout: Duration,
) -> Result<Vec<Value>> {
    let url = format!(
        "{}/select/logsql/query?query={}",
        cfg.victoria_logs_url,
        urlencoding::encode(query)
    );
    let res = client
        .get(&url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|e| anyhow!("无法连接日志库 VictoriaLogs：{e}"))?;
    let status = res.status();
    let body = res.text().await.unwrap_or_default();
    if !status.is_success() {
        let preview: String = body.chars().take(200).collect();
        return Err(anyhow!(
            "日志库 VictoriaLogs 返回错误（HTTP {}）：{}",
            status.as_u16(),
            preview
        ));
    }
    Ok(body
        .lines()
        .filter_map(|line| {
            let t = line.trim();
            if t.is_empty() {
                None
            } else {
                serde_json::from_str::<Value>(t).ok()
            }
        })
        .collect())
}

pub async fn query_logs(
    client: &reqwest::Client,
    cfg: &AppConfig,
    params: &LogQueryParams<'_>,
) -> Result<LogQueryResponse> {
    let query = build_logsql(cfg, params);
    let rows = query_victoria_lines(client, cfg, &query, Duration::from_secs(8)).await?;
    let identity = get_local_host_identity(cfg);
    let entries = rows
        .iter()
        .map(|obj| parse_log_entry(obj, &identity))
        .collect();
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
    let rows = query_victoria_lines(client, cfg, &q, Duration::from_secs(5))
        .await
        .unwrap_or_default();

    let mut out = Vec::new();
    for obj in rows {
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
    let identity = get_local_host_identity(cfg);
    let mut counts: HashMap<String, u64> = HashMap::new();

    for obj in query_victoria_lines(client, cfg, &q, Duration::from_secs(5))
        .await
        .unwrap_or_default()
    {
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

    fn test_cfg() -> AppConfig {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.keep();
        let mut cfg = crate::config::test_config(&p);
        std::fs::create_dir_all(&cfg.config_dir).unwrap();
        std::fs::write(
            cfg.config_dir.join("monitor.env"),
            "LOCAL_HOST_NAME=mac-mini-hub\n",
        )
        .unwrap();
        cfg.victoria_logs_url = "http://127.0.0.1:9428".to_string();
        cfg
    }

    #[test]
    fn normalizes_levels() {
        assert_eq!(normalize_level(Some("Level(-5)")), "debug");
        assert_eq!(normalize_level(Some("WARNING")), "warn");
        assert_eq!(normalize_level(Some("critical")), "fatal");
        assert_eq!(normalize_level(Some("panic")), "fatal");
        assert_eq!(normalize_level(Some("err")), "error");
        assert_eq!(normalize_level(Some("trace")), "debug");
        assert_eq!(normalize_level(Some("dpanic")), "debug");
        assert_eq!(normalize_level(Some("custom_lvl")), "custom_lvl");
        assert_eq!(normalize_level(Some("  ")), "info");
        assert_eq!(normalize_level(None), "info");
    }

    #[test]
    fn builds_logsql_and_tail_url_with_identical_filters() {
        let cfg = test_cfg();
        let params = LogQueryParams {
            host: Some("mac-mini-hub"),
            service: Some("web"),
            level: Some("error"),
            q: Some("timeout"),
            since: Some("6h"),
            limit: Some(50),
            ..Default::default()
        };
        let q = build_logsql(&cfg, &params);
        assert!(q.starts_with("_time:6h host:in(\"mac-mini-hub\""));
        assert!(q.contains("service:=\"web\""));
        assert!(q.contains("level:in(error, err, fatal, panic, crit, critical)"));
        assert!(q.contains("\"timeout\""));
        assert!(q.ends_with("| sort by (_time) desc | limit 50"));

        // Tail URL carries the exact same filter portion as build_logsql
        let query_filters = q
            .strip_prefix("_time:6h ")
            .unwrap()
            .strip_suffix(" | sort by (_time) desc | limit 50")
            .unwrap();
        let tail_url = get_victoria_logs_tail_url(&cfg, &params);
        assert_eq!(
            tail_url,
            format!(
                "http://127.0.0.1:9428/select/logsql/tail?query={}",
                urlencoding::encode(query_filters)
            )
        );

        // Alias filter values resolve via canonical level
        let warn_q = build_logsql(
            &cfg,
            &LogQueryParams {
                level: Some("warning"),
                ..Default::default()
            },
        );
        assert!(warn_q.contains("level:in(warn, warning)"));
        let crit_q = build_logsql(
            &cfg,
            &LogQueryParams {
                level: Some("critical"),
                ..Default::default()
            },
        );
        assert!(crit_q.contains("level:in(fatal, panic, crit, critical)"));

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

    #[test]
    fn parses_missing_fields_normalizes_host_and_handles_split_utf8_chunks() {
        let cfg = test_cfg();
        let identity = get_local_host_identity(&cfg);

        // Missing optional fields + local alias normalization
        let alias = identity
            .aliases
            .last()
            .cloned()
            .unwrap_or_else(|| identity.canonical.clone());
        let raw_line = format!(r#"{{"host":"{alias}"}}"#);
        let parsed = parse_log_entry_line(&raw_line, &identity).unwrap();
        assert_eq!(parsed.host, "mac-mini-hub");
        assert_eq!(parsed.level, "info");
        assert_eq!(parsed.service, "unknown");
        assert_eq!(parsed.source_type, "host");
        assert_eq!(parsed.ts, "");
        assert_eq!(parsed.msg, "");

        // Split a 3-byte UTF-8 Chinese character ("数" = E6 95 B0) right across two chunks
        let full_line = format!(
            "{}\n",
            serde_json::json!({
                "_time": "2026-01-01T00:00:00Z",
                "level": "error",
                "service": "db",
                "host": alias,
                "_msg": "数据库连接异常"
            })
        );
        let bytes = full_line.as_bytes();
        let zh_pos = bytes
            .windows(3)
            .position(|w| w == "数".as_bytes())
            .expect("UTF-8 marker");
        // Cut inside the 3-byte sequence for '数'
        let split_at = zh_pos + 1;

        let mut buf = Vec::new();
        let part1 = drain_ndjson_entries(&mut buf, &bytes[..split_at], &identity);
        assert!(part1.is_empty());
        let part2 = drain_ndjson_entries(&mut buf, &bytes[split_at..], &identity);
        assert_eq!(part2.len(), 1);
        assert_eq!(part2[0].msg, "数据库连接异常");
        assert!(!part2[0].msg.contains('\u{FFFD}'));
        assert_eq!(part2[0].host, "mac-mini-hub");
    }
}
