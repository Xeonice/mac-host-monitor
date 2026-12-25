use anyhow::{anyhow, Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::util::write_file_atomic;

pub const DEFAULT_PORT: u16 = 8095;
pub const DEFAULT_GATEWAY_HOST: &str = "0.0.0.0";
pub const DEFAULT_GATEWAY_PORT: u16 = 8096;
pub const DEFAULT_VICTORIA_LOGS_PORT: u16 = 9428;
pub const DEFAULT_BESZEL_HUB_PORT: u16 = 8090;
pub const DEFAULT_BESZEL_AGENT_PORT: u16 = 45876;
pub const DEFAULT_VICTORIA_LOGS_URL: &str = "http://127.0.0.1:9428";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkEnvConfig {
    pub port: u16,
    pub gateway_host: String,
    pub gateway_port: u16,
    pub gateway_enabled: bool,
    pub victoria_logs_url: String,
}

/// Pure parser for port / gateway / VictoriaLogs environment variables.
/// Trims whitespace and falls back to defaults on empty or invalid values.
pub fn parse_network_env(
    port_raw: Option<&str>,
    gw_host_raw: Option<&str>,
    gw_port_raw: Option<&str>,
    gw_enabled_raw: Option<&str>,
    vl_url_raw: Option<&str>,
) -> NetworkEnvConfig {
    let port = port_raw
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(DEFAULT_PORT);
    let gateway_host = gw_host_raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_GATEWAY_HOST)
        .to_string();
    let gateway_port = gw_port_raw
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(DEFAULT_GATEWAY_PORT);
    let gateway_enabled = gw_enabled_raw
        .map(|s| !s.trim().eq_ignore_ascii_case("false"))
        .unwrap_or(true);
    let victoria_logs_url = vl_url_raw
        .map(|s| s.trim().trim_end_matches('/'))
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_VICTORIA_LOGS_URL)
        .to_string();
    NetworkEnvConfig {
        port,
        gateway_host,
        gateway_port,
        gateway_enabled,
        victoria_logs_url,
    }
}

#[derive(Debug, Clone)]
pub struct NodeRoleConfig {
    pub hub_url: String,
    pub node_id: String,
    pub node_name: String,
    pub node_token: String,
    pub cf_client_id: Option<String>,
    pub cf_client_secret: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AccessConfig {
    pub enabled: bool,
    pub enforce_all: bool,
    pub team_domain: String,
    pub aud: String,
    pub allowed_emails: Vec<String>,
    pub certs_url_override: Option<String>,
}

#[derive(Debug, Clone)]
pub struct McpHttpConfig {
    pub enabled: bool,
    pub admin_token: String,
    pub readonly_token: String,
    pub require_cf_access: bool,
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub node_env_file: PathBuf,
    pub access_env_file: PathBuf,
    pub mcp_env_file: PathBuf,
    pub alerts_env_file: PathBuf,
    pub services_config_file: Option<PathBuf>,
    pub services_d_dir: PathBuf,
    pub victoria_logs_url: String,
    pub beszel_db_path: PathBuf,
    pub port: u16,
    pub gateway_host: String,
    pub gateway_port: u16,
    pub gateway_enabled: bool,
}

/// Reads an environment variable, trimming whitespace and treating blank values as unset.
pub fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn env_path(key: &str) -> Option<PathBuf> {
    env_non_empty(key).map(PathBuf::from)
}

fn override_path_from_env(slot: &mut PathBuf, key: &str) {
    if let Some(p) = env_path(key) {
        *slot = p;
    }
}

impl AppConfig {
    /// Constructs an `AppConfig` with all default values derived from `config_dir` and `data_dir`.
    pub fn with_dirs(config_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            node_env_file: config_dir.join("node.env"),
            access_env_file: config_dir.join("access.env"),
            mcp_env_file: config_dir.join("mcp.env"),
            alerts_env_file: config_dir.join("alerts.env"),
            services_config_file: None,
            services_d_dir: config_dir.join("services.d"),
            victoria_logs_url: DEFAULT_VICTORIA_LOGS_URL.to_string(),
            beszel_db_path: data_dir.join("beszel/data.db"),
            port: DEFAULT_PORT,
            gateway_host: DEFAULT_GATEWAY_HOST.to_string(),
            gateway_port: DEFAULT_GATEWAY_PORT,
            gateway_enabled: true,
            config_dir,
            data_dir,
        }
    }

    pub fn from_env() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let config_dir =
            env_path("MONITOR_CONFIG_DIR").unwrap_or_else(|| home.join(".config/macmini-monitor"));
        let data_dir = env_path("MONITOR_DATA_DIR")
            .unwrap_or_else(|| home.join(".local/share/macmini-monitor"));

        let mut cfg = Self::with_dirs(config_dir, data_dir);
        override_path_from_env(&mut cfg.node_env_file, "MONITOR_NODE_ENV_FILE");
        override_path_from_env(&mut cfg.access_env_file, "CF_ACCESS_ENV_FILE");
        override_path_from_env(&mut cfg.mcp_env_file, "MCP_ENV_FILE");
        override_path_from_env(&mut cfg.alerts_env_file, "ALERTS_ENV_FILE");
        cfg.services_config_file = env_path("SERVICES_CONFIG");
        override_path_from_env(&mut cfg.beszel_db_path, "BESZEL_DB_PATH");

        let port_raw = std::env::var("PORT").ok();
        let gw_host_raw = std::env::var("NODE_GATEWAY_HOST").ok();
        let gw_port_raw = std::env::var("NODE_GATEWAY_PORT").ok();
        let gw_enabled_raw = std::env::var("NODE_GATEWAY_ENABLED").ok();
        let vl_url_raw = std::env::var("VICTORIALOGS_URL").ok();
        let net = parse_network_env(
            port_raw.as_deref(),
            gw_host_raw.as_deref(),
            gw_port_raw.as_deref(),
            gw_enabled_raw.as_deref(),
            vl_url_raw.as_deref(),
        );
        cfg.victoria_logs_url = net.victoria_logs_url;
        cfg.port = net.port;
        cfg.gateway_host = net.gateway_host;
        cfg.gateway_port = net.gateway_port;
        cfg.gateway_enabled = net.gateway_enabled;
        cfg
    }

    pub fn vector_config_file(&self) -> PathBuf {
        self.config_dir.join("vector.yaml")
    }

    pub fn vector_d_dir(&self) -> PathBuf {
        self.config_dir.join("vector.d")
    }

    /// Whether a separate node-gateway listener should be bound on `gateway_port`.
    /// When `gateway_port == port`, node routes are already served on the management port.
    pub fn has_dedicated_gateway_port(&self) -> bool {
        self.gateway_enabled && self.gateway_port != self.port
    }

    pub fn recommended_gateway_port(&self) -> u16 {
        if self.has_dedicated_gateway_port() {
            self.gateway_port
        } else {
            self.port
        }
    }

    pub fn apply_server_overrides(
        &mut self,
        port: Option<u16>,
        gateway_host: Option<String>,
        gateway_port: Option<u16>,
    ) {
        if let Some(p) = port {
            self.port = p;
        }
        if let Some(h) = gateway_host
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            self.gateway_host = h;
        }
        if let Some(gp) = gateway_port {
            self.gateway_port = gp;
        }
    }

    /// Returns the optional Hermes config directory only when explicitly overridden or running
    /// against the live default monitor config directory (prevents isolated tests from touching `~/.hermes`).
    pub fn hermes_dir(&self) -> Option<PathBuf> {
        if let Some(dir) = env_non_empty("HERMES_CONFIG_DIR") {
            return Some(PathBuf::from(dir));
        }
        if should_skip_launchd(false, &self.config_dir) {
            return None;
        }
        dirs::home_dir().map(|h| h.join(".hermes"))
    }

    pub fn monitor_env(&self) -> HashMap<String, String> {
        read_env_file(&self.config_dir.join("monitor.env"))
    }

    pub fn configured_host_name(&self) -> Option<String> {
        non_empty(env_or_file("LOCAL_HOST_NAME", &self.monitor_env()))
    }

    pub fn local_host_name(&self) -> String {
        if let Some(configured) = self.configured_host_name() {
            return configured;
        }
        let raw = hostname::get()
            .ok()
            .and_then(|s| s.into_string().ok())
            .unwrap_or_default();
        let trimmed = raw.trim();
        let short = trimmed
            .split('.')
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                trimmed
                    .strip_suffix(".local")
                    .or_else(|| trimmed.strip_suffix(".LOCAL"))
                    .unwrap_or(trimmed)
            });
        if short.is_empty() {
            "local-mac".to_string()
        } else {
            short.to_string()
        }
    }

    pub fn load_node_config(&self) -> Option<NodeRoleConfig> {
        let env = read_env_file(&self.node_env_file);
        let hub_url = env_or_file("MONITOR_HUB_URL", &env)
            .trim_end_matches('/')
            .to_string();
        let node_token = env_or_file("MONITOR_NODE_TOKEN", &env);
        let node_id = env_or_file("MONITOR_NODE_ID", &env);
        let node_name = env_or_file("MONITOR_NODE_NAME", &env);
        if hub_url.is_empty() || node_token.is_empty() || node_id.is_empty() {
            return None;
        }
        let cf_client_id = non_empty(env_or_file("MONITOR_CF_CLIENT_ID", &env));
        let cf_client_secret = non_empty(env_or_file("MONITOR_CF_CLIENT_SECRET", &env));
        Some(NodeRoleConfig {
            hub_url,
            node_id,
            node_name: if node_name.is_empty() {
                self.local_host_name()
            } else {
                node_name
            },
            node_token,
            cf_client_id,
            cf_client_secret,
        })
    }

    pub fn is_node_mode(&self) -> bool {
        self.load_node_config().is_some()
    }

    pub fn load_access_config(&self) -> AccessConfig {
        let file_env = read_env_file(&self.access_env_file);
        let raw_domain = env_or_file("CF_ACCESS_TEAM_DOMAIN", &file_env);
        let team_domain = raw_domain
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_start_matches("HTTPS://")
            .trim_start_matches("HTTP://")
            .trim_end_matches('/')
            .to_string();
        let aud = env_or_file("CF_ACCESS_AUD", &file_env);
        let allowed_raw = env_or_file("CF_ACCESS_ALLOWED_EMAILS", &file_env);
        let allowed_emails = allowed_raw
            .split(',')
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let enforce_raw = env_or_file("CF_ACCESS_ENFORCE", &file_env);
        let enforce_all = enforce_raw.to_lowercase() != "false";
        let certs_url_override = non_empty(env_or_file("CF_ACCESS_CERTS_URL", &file_env));

        AccessConfig {
            enabled: !team_domain.is_empty() && !aud.is_empty(),
            enforce_all,
            team_domain,
            aud,
            allowed_emails,
            certs_url_override,
        }
    }

    pub fn load_mcp_http_config(&self) -> McpHttpConfig {
        let file_env = read_env_file(&self.mcp_env_file);
        let enabled_raw = env_or_file("MCP_HTTP_ENABLED", &file_env).to_lowercase();
        let admin_token = env_or_file("MCP_API_TOKEN", &file_env);
        let readonly_token = env_or_file("MCP_READONLY_TOKEN", &file_env);
        let require_cf_access =
            env_or_file("MCP_REQUIRE_CF_ACCESS", &file_env).to_lowercase() == "true";

        McpHttpConfig {
            enabled: enabled_raw == "true"
                && (!admin_token.is_empty() || !readonly_token.is_empty()),
            admin_token,
            readonly_token,
            require_cf_access,
        }
    }
}

pub fn env_or_file(key: &str, file_env: &HashMap<String, String>) -> String {
    if let Some(v) = env_non_empty(key) {
        return v;
    }
    file_env
        .get(key)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn non_empty(s: String) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

pub fn read_env_file(path: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(raw) = std::fs::read_to_string(path) else {
        return out;
    };
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let Some((k, v)) = t.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let mut val = v.trim();
        if ((val.starts_with('"') && val.ends_with('"'))
            || (val.starts_with('\'') && val.ends_with('\'')))
            && val.len() >= 2
        {
            val = &val[1..val.len() - 1];
        }
        if !key.is_empty() {
            out.insert(key.to_string(), val.to_string());
        }
    }
    out
}

fn format_env_value(value: &str) -> Result<String> {
    if value.contains('\n') || value.contains('\r') || value.contains('"') {
        return Err(anyhow!(
            "env file value must not contain newlines or double quotes"
        ));
    }
    if value.is_empty() {
        return Ok(String::new());
    }
    let needs_quotes = !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '@' | '+'));
    if needs_quotes {
        Ok(format!("\"{value}\""))
    } else {
        Ok(value.to_string())
    }
}

pub fn set_env_file_value(path: &Path, key: &str, value: &str) -> Result<()> {
    let key = key.trim();
    if key.is_empty()
        || key.contains('=')
        || key.contains('\n')
        || key.contains('\r')
        || key.chars().any(char::is_whitespace)
    {
        return Err(anyhow!("invalid env key: {key:?}"));
    }
    let formatted_value = format_env_value(value)?;
    let new_line = format!("{key}={formatted_value}");

    let (existing_content, create_mode) = match std::fs::metadata(path) {
        Ok(_) => {
            let raw = std::fs::read_to_string(path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            (Some(raw), None)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (None, Some(0o600)),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to stat {}", path.display()));
        }
    };

    let output = if let Some(raw) = existing_content {
        let mut lines: Vec<String> = Vec::new();
        let mut replaced = false;
        for line in raw.lines() {
            let trimmed = line.trim();
            let matches_key = if !trimmed.is_empty() && !trimmed.starts_with('#') {
                trimmed
                    .split_once('=')
                    .map(|(k, _)| k.trim() == key)
                    .unwrap_or(false)
            } else {
                false
            };
            if matches_key {
                if !replaced {
                    lines.push(new_line.clone());
                    replaced = true;
                }
            } else {
                lines.push(line.to_string());
            }
        }
        if !replaced {
            lines.push(new_line);
        }
        format!("{}\n", lines.join("\n"))
    } else {
        format!("{new_line}\n")
    };

    write_file_atomic(path, output.as_bytes(), create_mode)
}

pub fn detect_docker_socket() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(raw) = std::env::var("DOCKER_HOST") {
        let stripped = raw.trim().trim_start_matches("unix://");
        if !stripped.is_empty() {
            candidates.push(PathBuf::from(stripped));
        }
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".colima/default/docker.sock"));
        candidates.push(home.join(".orbstack/run/docker.sock"));
        candidates.push(home.join(".docker/run/docker.sock"));
    }
    candidates.push(PathBuf::from("/var/run/docker.sock"));
    candidates.into_iter().find(|p| p.exists())
}

pub fn expand_home(input: &str) -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    if input == "~" {
        return home;
    }
    if let Some(rest) = input.strip_prefix("~/") {
        return home.join(rest);
    }
    PathBuf::from(input.replace("${HOME}", &home.to_string_lossy()))
}

/// Guards host LaunchAgent plist mutations when running tests or isolated config dirs.
pub fn should_skip_launchd(explicit_skip: bool, config_dir: &Path) -> bool {
    if explicit_skip {
        return true;
    }
    if let Ok(flag) = std::env::var("MHM_SKIP_LAUNCHD") {
        let f = flag.trim().to_lowercase();
        if f == "1" || f == "true" {
            return true;
        }
    }
    let Some(home) = dirs::home_dir() else {
        return true;
    };
    let default_dir = home.join(".config/macmini-monitor");
    let resolved_cfg =
        std::fs::canonicalize(config_dir).unwrap_or_else(|_| config_dir.to_path_buf());
    let resolved_def = std::fs::canonicalize(&default_dir).unwrap_or(default_dir);
    resolved_cfg != resolved_def
}

#[cfg(test)]
pub fn test_config(dir: &Path) -> AppConfig {
    let mut cfg = AppConfig::with_dirs(dir.to_path_buf(), dir.join("data"));
    cfg.victoria_logs_url = "http://127.0.0.1:9".to_string();
    cfg.beszel_db_path = dir.join("beszel/data.db");
    cfg
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn env_file_parses_comments_and_quotes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("test.env");
        std::fs::write(
            &p,
            "# comment\nFOO=bar\nQUOTED=\"hello world\"\nSINGLE='abc'\n\nINVALID\n",
        )
        .unwrap();
        let map = read_env_file(&p);
        assert_eq!(map.get("FOO").map(String::as_str), Some("bar"));
        assert_eq!(map.get("QUOTED").map(String::as_str), Some("hello world"));
        assert_eq!(map.get("SINGLE").map(String::as_str), Some("abc"));
        assert!(!map.contains_key("INVALID"));
    }

    #[test]
    fn launchd_guard_blocks_isolated_config_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(should_skip_launchd(false, tmp.path()));
        assert!(should_skip_launchd(true, Path::new("/tmp")));
    }

    #[test]
    fn set_env_file_value_creates_updates_preserves_and_validates() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Creates new file with 0600 permissions
        let created = dir.path().join("sub/new.env");
        set_env_file_value(&created, "LOCAL_HOST_NAME", "mac-studio").unwrap();
        let mode = std::fs::metadata(&created).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(
            read_env_file(&created)
                .get("LOCAL_HOST_NAME")
                .map(String::as_str),
            Some("mac-studio")
        );

        // 2. Replaces empty KEY= line while preserving comments, other keys, order, and permissions
        let existing = dir.path().join("monitor.env");
        std::fs::write(
            &existing,
            "# header comment\nFOO=bar\n# host comment\nLOCAL_HOST_NAME=\nBAZ=qux\n",
        )
        .unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o640)).unwrap();

        set_env_file_value(&existing, "LOCAL_HOST_NAME", "Mac Mini Pro").unwrap();
        let kept_mode = std::fs::metadata(&existing).unwrap().permissions().mode() & 0o777;
        assert_eq!(kept_mode, 0o640);
        let raw = std::fs::read_to_string(&existing).unwrap();
        assert_eq!(
            raw,
            "# header comment\nFOO=bar\n# host comment\nLOCAL_HOST_NAME=\"Mac Mini Pro\"\nBAZ=qux\n"
        );
        let parsed = read_env_file(&existing);
        assert_eq!(
            parsed.get("LOCAL_HOST_NAME").map(String::as_str),
            Some("Mac Mini Pro")
        );
        assert_eq!(parsed.get("FOO").map(String::as_str), Some("bar"));
        assert_eq!(parsed.get("BAZ").map(String::as_str), Some("qux"));

        // 3. Appends when key is not present
        set_env_file_value(&existing, "EXTRA_KEY", "extra-val").unwrap();
        let raw2 = std::fs::read_to_string(&existing).unwrap();
        assert_eq!(
            raw2,
            "# header comment\nFOO=bar\n# host comment\nLOCAL_HOST_NAME=\"Mac Mini Pro\"\nBAZ=qux\nEXTRA_KEY=extra-val\n"
        );

        // 4. Rejects newlines and double quotes
        assert!(set_env_file_value(&existing, "LOCAL_HOST_NAME", "bad\nname").is_err());
        assert!(set_env_file_value(&existing, "LOCAL_HOST_NAME", "bad\rname").is_err());
        assert!(set_env_file_value(&existing, "LOCAL_HOST_NAME", "bad\"name").is_err());
    }

    #[test]
    fn parse_network_env_handles_defaults_whitespace_invalid_disabled_and_same_ports() {
        // Defaults
        let def = parse_network_env(None, None, None, None, None);
        assert_eq!(def.port, DEFAULT_PORT);
        assert_eq!(def.gateway_host, DEFAULT_GATEWAY_HOST);
        assert_eq!(def.gateway_port, DEFAULT_GATEWAY_PORT);
        assert!(def.gateway_enabled);
        assert_eq!(def.victoria_logs_url, DEFAULT_VICTORIA_LOGS_URL);

        // Whitespace trimmed
        let trimmed = parse_network_env(
            Some("  18105 \n"),
            Some("  127.0.0.1  "),
            Some("\t18106 "),
            Some("  TRUE "),
            Some("  http://127.0.0.1:9999/  "),
        );
        assert_eq!(trimmed.port, 18105);
        assert_eq!(trimmed.gateway_host, "127.0.0.1");
        assert_eq!(trimmed.gateway_port, 18106);
        assert!(trimmed.gateway_enabled);
        assert_eq!(trimmed.victoria_logs_url, "http://127.0.0.1:9999");

        // Invalid values fall back to defaults
        let invalid = parse_network_env(
            Some("not-a-port"),
            Some("   "),
            Some("0"),
            Some("maybe"),
            Some("   "),
        );
        assert_eq!(invalid.port, DEFAULT_PORT);
        assert_eq!(invalid.gateway_host, DEFAULT_GATEWAY_HOST);
        assert_eq!(invalid.gateway_port, DEFAULT_GATEWAY_PORT);
        assert!(invalid.gateway_enabled);
        assert_eq!(invalid.victoria_logs_url, DEFAULT_VICTORIA_LOGS_URL);

        // Gateway explicitly disabled (case-insensitive, with whitespace)
        let disabled = parse_network_env(None, None, None, Some("  FaLsE "), None);
        assert!(!disabled.gateway_enabled);

        // Same ports: gateway_enabled remains true (routes live on web port),
        // but dedicated gateway port is false and recommended port is web port.
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = test_config(dir.path());
        cfg.port = 18110;
        cfg.gateway_port = 18110;
        cfg.gateway_enabled = true;
        assert!(cfg.gateway_enabled);
        assert!(!cfg.has_dedicated_gateway_port());
        assert_eq!(cfg.recommended_gateway_port(), 18110);

        cfg.gateway_port = 18111;
        assert!(cfg.has_dedicated_gateway_port());
        assert_eq!(cfg.recommended_gateway_port(), 18111);

        cfg.gateway_enabled = false;
        assert!(!cfg.has_dedicated_gateway_port());
        assert_eq!(cfg.recommended_gateway_port(), 18110);
    }
}
