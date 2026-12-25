use std::collections::HashMap;
use std::net::Ipv4Addr;

use crate::config::AppConfig;

pub const DEFAULT_PORT: u16 = 8095;
pub const DEFAULT_GATEWAY_PORT: u16 = 8096;
pub const DEFAULT_VICTORIA_LOGS_PORT: u16 = 9428;
pub const DEFAULT_BESZEL_HUB_PORT: u16 = 8090;
pub const DEFAULT_BESZEL_AGENT_PORT: u16 = 45876;
pub const DEFAULT_VICTORIA_LOGS_URL: &str = "http://127.0.0.1:9428";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    /// Free-form display host name (`LOCAL_HOST_NAME`); never strips trailing `#`.
    HostName,
    /// Bind host/IP (`WEB_HOST`, `NODE_GATEWAY_HOST`).
    Host,
    /// TCP port `1..=65535`.
    Port,
    /// Boolean (`true` / `false` / `1` / `0`).
    Bool,
    /// Listen address (`host:port`, `[ipv6]:port`, or `:port`).
    ListenAddr,
    /// HTTP/HTTPS base URL (`VICTORIALOGS_URL`).
    HttpUrl,
    /// Whitespace-free token (`14d`, `10GiB`).
    Token,
    /// Comma-separated list of CORS origins (`*` or `http(s)://...`).
    CorsOrigins,
}

#[derive(Debug, Clone, Copy)]
pub struct MonitorSettingSpec {
    pub key: &'static str,
    /// Runtime process env keys checked in priority order before `monitor.env`.
    /// Note: generic `HOST` is intentionally omitted here and only honored by `mhm serve`.
    pub proc_keys: &'static [&'static str],
    /// Default string value (empty for optional/derived settings).
    pub default_val: &'static str,
    pub kind: SettingKind,
}

/// Single authoritative table of all `monitor.env` settings and their defaults.
/// Runtime parsing, `AppConfig::with_dirs`, deploy persistence, and legacy plist migration all use this table.
pub const MONITOR_SETTINGS: &[MonitorSettingSpec] = &[
    MonitorSettingSpec {
        key: "LOCAL_HOST_NAME",
        proc_keys: &["LOCAL_HOST_NAME"],
        default_val: "",
        kind: SettingKind::HostName,
    },
    MonitorSettingSpec {
        key: "WEB_HOST",
        proc_keys: &["WEB_HOST"],
        default_val: "127.0.0.1",
        kind: SettingKind::Host,
    },
    MonitorSettingSpec {
        key: "WEB_PORT",
        proc_keys: &["PORT", "WEB_PORT"],
        default_val: "8095",
        kind: SettingKind::Port,
    },
    MonitorSettingSpec {
        key: "NODE_GATEWAY_HOST",
        proc_keys: &["NODE_GATEWAY_HOST"],
        default_val: "0.0.0.0",
        kind: SettingKind::Host,
    },
    MonitorSettingSpec {
        key: "NODE_GATEWAY_PORT",
        proc_keys: &["NODE_GATEWAY_PORT"],
        default_val: "8096",
        kind: SettingKind::Port,
    },
    MonitorSettingSpec {
        key: "NODE_GATEWAY_ENABLED",
        proc_keys: &["NODE_GATEWAY_ENABLED"],
        default_val: "true",
        kind: SettingKind::Bool,
    },
    MonitorSettingSpec {
        key: "VICTORIALOGS_HTTP",
        proc_keys: &["VICTORIALOGS_HTTP"],
        default_val: "127.0.0.1:9428",
        kind: SettingKind::ListenAddr,
    },
    MonitorSettingSpec {
        key: "VICTORIALOGS_URL",
        proc_keys: &["VICTORIALOGS_URL"],
        default_val: "",
        kind: SettingKind::HttpUrl,
    },
    MonitorSettingSpec {
        key: "VICTORIALOGS_RETENTION",
        proc_keys: &["VICTORIALOGS_RETENTION"],
        default_val: "14d",
        kind: SettingKind::Token,
    },
    MonitorSettingSpec {
        key: "VICTORIALOGS_MAX_DISK",
        proc_keys: &["VICTORIALOGS_MAX_DISK"],
        default_val: "10GiB",
        kind: SettingKind::Token,
    },
    MonitorSettingSpec {
        key: "BESZEL_HTTP",
        proc_keys: &["BESZEL_HTTP"],
        default_val: "127.0.0.1:8090",
        kind: SettingKind::ListenAddr,
    },
    MonitorSettingSpec {
        key: "CORS_ORIGINS",
        proc_keys: &["CORS_ORIGINS"],
        default_val: "",
        kind: SettingKind::CorsOrigins,
    },
];

/// Looks up the single authoritative default string value from `MONITOR_SETTINGS`.
pub fn setting_default(key: &str) -> &'static str {
    MONITOR_SETTINGS
        .iter()
        .find(|s| s.key == key)
        .map(|s| s.default_val)
        .unwrap_or("")
}

/// Returns true iff `raw` is a Tailscale CGNAT IPv4 (`100.64.0.0/10`) or a `.ts.net` MagicDNS host.
pub fn is_tailscale_host(raw: &str) -> bool {
    let trimmed = raw
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw.trim());
    if trimmed.is_empty() {
        return false;
    }
    if let Ok(ip) = trimmed.parse::<Ipv4Addr>() {
        let [a, b, _, _] = ip.octets();
        return a == 100 && (b & 0b1100_0000) == 64;
    }
    let host = trimmed.trim_end_matches('.').to_ascii_lowercase();
    host.len() > ".ts.net".len() && host.ends_with(".ts.net")
}

/// Maps a bind/listen host to the host address used for local loopback probes.
/// Only wildcard bind addresses (`""`, `0.0.0.0`, `::`, `*`) map to `127.0.0.1`;
/// `::1` becomes `[::1]`, `localhost` stays `localhost`, and specific IPs/hosts are preserved.
pub fn local_connect_host(bind_host: &str) -> String {
    let trimmed = bind_host.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if unbracketed.is_empty()
        || unbracketed == "0.0.0.0"
        || unbracketed == "::"
        || unbracketed == "*"
    {
        "127.0.0.1".to_string()
    } else if unbracketed.contains(':') {
        format!("[{unbracketed}]")
    } else {
        unbracketed.to_string()
    }
}

/// Parses a `host:port`, `[ipv6]:port`, or `:port` listen address into `(host, port)`.
pub fn parse_listen_addr_port(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (host, port_str) = if let Some(rest) = trimmed.strip_prefix('[') {
        let (h, p) = rest.split_once("]:")?;
        if h.trim().is_empty() || h.chars().any(char::is_whitespace) {
            return None;
        }
        (h.trim(), p.trim())
    } else {
        let (h, p) = trimmed.rsplit_once(':')?;
        if h.contains(':') || h.chars().any(char::is_whitespace) {
            return None;
        }
        (h.trim(), p.trim())
    };
    let port = port_str.parse::<u16>().ok().filter(|&p| p > 0)?;
    let normalized_host = if host.is_empty() {
        "0.0.0.0".to_string()
    } else {
        host.to_string()
    };
    Some((normalized_host, port))
}

/// Derives a local HTTP base URL from a `host:port` listen address, replacing wildcard
/// hosts with `127.0.0.1`.
pub fn listen_addr_to_local_url(listen_addr: &str) -> Option<String> {
    let (host, port) = parse_listen_addr_port(listen_addr)?;
    let connect = local_connect_host(&host);
    Some(format!("http://{connect}:{port}"))
}

/// Parses a comma-separated `CORS_ORIGINS` list, trimming whitespace and dropping empty items.
pub fn parse_cors_origins_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn strip_inline_comment(raw: &str) -> Option<&str> {
    let bytes = raw.as_bytes();
    for i in 1..bytes.len() {
        if bytes[i] == b'#' && bytes[i - 1].is_ascii_whitespace() {
            let prefix = raw[..i].trim();
            return (!prefix.is_empty()).then_some(prefix);
        }
    }
    None
}

fn validate_raw_by_kind(kind: SettingKind, s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    match kind {
        SettingKind::HostName => Some(trimmed.to_string()),
        SettingKind::Host | SettingKind::Token => {
            (!trimmed.chars().any(char::is_whitespace)).then(|| trimmed.to_string())
        }
        SettingKind::Port => trimmed
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .map(|p| p.to_string()),
        SettingKind::Bool => {
            if trimmed.eq_ignore_ascii_case("false") || trimmed == "0" {
                Some("false".to_string())
            } else if trimmed.eq_ignore_ascii_case("true") || trimmed == "1" {
                Some("true".to_string())
            } else {
                None
            }
        }
        SettingKind::ListenAddr => parse_listen_addr_port(trimmed).map(|_| trimmed.to_string()),
        SettingKind::HttpUrl => {
            let clean = trimmed.trim_end_matches('/');
            reqwest::Url::parse(clean)
                .ok()
                .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
                .map(|_| clean.to_string())
        }
        SettingKind::CorsOrigins => {
            let items = parse_cors_origins_list(trimmed);
            if items.is_empty() {
                return None;
            }
            let all_ok = items.iter().all(|o| {
                o == "*"
                    || reqwest::Url::parse(o).ok().is_some_and(|u| {
                        matches!(u.scheme(), "http" | "https") && u.host_str().is_some()
                    })
            });
            all_ok.then(|| items.join(","))
        }
    }
}

/// Validates a setting value according to `kind`.
/// For formatted settings (everything except `HostName`), if the raw value fails validation,
/// retries once after stripping a trailing `<whitespace>#...` inline comment.
pub fn validate_setting_value(kind: SettingKind, raw: &str) -> Option<String> {
    if let Some(valid) = validate_raw_by_kind(kind, raw) {
        return Some(valid);
    }
    if kind != SettingKind::HostName {
        if let Some(stripped) = strip_inline_comment(raw) {
            return validate_raw_by_kind(kind, stripped);
        }
    }
    None
}

fn resolve_setting(
    spec: &MonitorSettingSpec,
    proc_env: &HashMap<String, String>,
    file_env: &HashMap<String, String>,
    warnings: &mut Vec<String>,
) -> Option<String> {
    for &proc_key in spec.proc_keys {
        if let Some(raw) = proc_env
            .get(proc_key)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            if let Some(valid) = validate_setting_value(spec.kind, raw) {
                return Some(valid);
            }
            warnings.push(format!(
                "Invalid value for {proc_key} ({raw:?}); checking next source/default"
            ));
        }
    }
    if let Some(raw) = file_env
        .get(spec.key)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        if let Some(valid) = validate_setting_value(spec.kind, raw) {
            return Some(valid);
        }
        warnings.push(format!(
            "Invalid value for {} in monitor.env ({raw:?}); falling back to default",
            spec.key
        ));
    }
    None
}

pub(super) fn collect_process_setting_env() -> HashMap<String, String> {
    let mut map = HashMap::new();
    for spec in MONITOR_SETTINGS {
        for &key in spec.proc_keys {
            if let Ok(v) = std::env::var(key) {
                map.insert(key.to_string(), v);
            }
        }
    }
    map
}

/// Parses all settings in `MONITOR_SETTINGS` directly into `cfg`, returning validation warnings.
/// Invalid values warn naming the offending key and continue searching lower-priority sources
/// before falling back to the default.
pub fn apply_monitor_env_to_config(
    cfg: &mut AppConfig,
    proc_env: &HashMap<String, String>,
    file_env: &HashMap<String, String>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut resolved: HashMap<&'static str, String> = HashMap::new();

    for spec in MONITOR_SETTINGS {
        if let Some(val) = resolve_setting(spec, proc_env, file_env, &mut warnings) {
            resolved.insert(spec.key, val);
        } else if !spec.default_val.is_empty() {
            resolved.insert(spec.key, spec.default_val.to_string());
        }
    }

    let take = |map: &mut HashMap<&'static str, String>, key: &'static str| -> String {
        map.remove(key)
            .unwrap_or_else(|| setting_default(key).to_string())
    };
    let take_port = |map: &mut HashMap<&'static str, String>, key: &'static str| -> u16 {
        let s = take(map, key);
        s.parse::<u16>()
            .expect("MONITOR_SETTINGS port default must be a valid u16")
    };

    cfg.web_host = take(&mut resolved, "WEB_HOST");
    cfg.port = take_port(&mut resolved, "WEB_PORT");
    cfg.gateway_host = take(&mut resolved, "NODE_GATEWAY_HOST");
    cfg.gateway_port = take_port(&mut resolved, "NODE_GATEWAY_PORT");
    cfg.gateway_enabled = take(&mut resolved, "NODE_GATEWAY_ENABLED") != "false";
    cfg.victoria_logs_http = take(&mut resolved, "VICTORIALOGS_HTTP");
    let derived_vl_url = listen_addr_to_local_url(&cfg.victoria_logs_http)
        .unwrap_or_else(|| DEFAULT_VICTORIA_LOGS_URL.to_string());
    cfg.victoria_logs_url = resolved
        .remove("VICTORIALOGS_URL")
        .unwrap_or(derived_vl_url);
    cfg.victoria_logs_retention = take(&mut resolved, "VICTORIALOGS_RETENTION");
    cfg.victoria_logs_max_disk = take(&mut resolved, "VICTORIALOGS_MAX_DISK");
    cfg.beszel_http = take(&mut resolved, "BESZEL_HTTP");
    cfg.cors_origins = resolved
        .remove("CORS_ORIGINS")
        .map(|s| parse_cors_origins_list(&s))
        .unwrap_or_default();

    warnings
}
