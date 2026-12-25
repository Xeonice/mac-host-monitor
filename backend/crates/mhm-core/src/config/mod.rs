mod env_file;
mod settings;

use anyhow::Result;
use std::collections::HashMap;
use std::path::PathBuf;

use crate::util::write_file_atomic;

pub use env_file::{
    detect_docker_socket, env_non_empty, env_or_file, expand_home, read_env_file,
    set_env_file_value, should_skip_launchd,
};
pub use settings::{
    apply_monitor_env_to_config, is_tailscale_host, listen_addr_to_local_url, local_connect_host,
    parse_cors_origins_list, parse_listen_addr_port, setting_default, validate_setting_value,
    MonitorSettingSpec, SettingKind, DEFAULT_BESZEL_AGENT_PORT, DEFAULT_BESZEL_HUB_PORT,
    DEFAULT_GATEWAY_PORT, DEFAULT_PORT, DEFAULT_VICTORIA_LOGS_PORT, DEFAULT_VICTORIA_LOGS_URL,
    MONITOR_SETTINGS,
};

use env_file::{env_path, non_empty, override_path_from_env};
use settings::collect_process_setting_env;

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
    pub victoria_logs_http: String,
    pub victoria_logs_url: String,
    pub victoria_logs_retention: String,
    pub victoria_logs_max_disk: String,
    pub beszel_http: String,
    pub beszel_db_path: PathBuf,
    pub web_host: String,
    pub port: u16,
    pub gateway_host: String,
    pub gateway_port: u16,
    pub gateway_enabled: bool,
    pub cors_origins: Vec<String>,
}

impl AppConfig {
    /// Constructs an `AppConfig` with all setting defaults populated from `MONITOR_SETTINGS`.
    pub fn with_dirs(config_dir: PathBuf, data_dir: PathBuf) -> Self {
        let mut cfg = Self {
            node_env_file: config_dir.join("node.env"),
            access_env_file: config_dir.join("access.env"),
            mcp_env_file: config_dir.join("mcp.env"),
            alerts_env_file: config_dir.join("alerts.env"),
            services_config_file: None,
            services_d_dir: config_dir.join("services.d"),
            victoria_logs_http: String::new(),
            victoria_logs_url: String::new(),
            victoria_logs_retention: String::new(),
            victoria_logs_max_disk: String::new(),
            beszel_http: String::new(),
            beszel_db_path: data_dir.join("beszel/data.db"),
            web_host: String::new(),
            port: 0,
            gateway_host: String::new(),
            gateway_port: 0,
            gateway_enabled: true,
            cors_origins: Vec::new(),
            config_dir,
            data_dir,
        };
        let empty = HashMap::new();
        apply_monitor_env_to_config(&mut cfg, &empty, &empty);
        cfg
    }

    /// Loads paths from environment variables without reading `monitor.env` yet.
    /// Used by `mhm serve` so legacy plist migration runs before `monitor.env` warnings are emitted.
    pub fn from_env_paths() -> Self {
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
        cfg
    }

    pub fn from_env() -> Self {
        let mut cfg = Self::from_env_paths();
        cfg.reload_monitor_env();
        cfg
    }

    /// Re-parses network/port/CORS settings from process env + `monitor.env` and returns warnings.
    pub fn reload_monitor_env_collect_warnings(&mut self) -> Vec<String> {
        let proc_env = collect_process_setting_env();
        let file_env = self.monitor_env();
        apply_monitor_env_to_config(self, &proc_env, &file_env)
    }

    /// Re-parses network/port/CORS settings from process env + `monitor.env`.
    pub fn reload_monitor_env(&mut self) {
        for w in self.reload_monitor_env_collect_warnings() {
            tracing::warn!("{w}");
        }
    }

    pub fn vector_config_file(&self) -> PathBuf {
        self.config_dir.join("vector.yaml")
    }

    pub fn vector_d_dir(&self) -> PathBuf {
        self.config_dir.join("vector.d")
    }

    /// Small runtime file written by `mhm serve` containing line 1 = actual bound base URL,
    /// line 2 = server PID.
    pub fn web_endpoint_file(&self) -> PathBuf {
        self.data_dir.join(".web-endpoint")
    }

    pub fn write_runtime_web_endpoint(&self, base_url: &str, pid: u32) -> Result<()> {
        let content = format!("{}\n{pid}\n", base_url.trim_end_matches('/'));
        write_file_atomic(&self.web_endpoint_file(), content.as_bytes(), Some(0o644))
    }

    pub fn clear_runtime_web_endpoint(&self) {
        let _ = std::fs::remove_file(self.web_endpoint_file());
    }

    pub fn remove_runtime_web_endpoint_if_owned(&self, expected_pid: u32) {
        let path = self.web_endpoint_file();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return;
        };
        let pid_matches = raw
            .lines()
            .nth(1)
            .and_then(|s| s.trim().parse::<u32>().ok())
            == Some(expected_pid);
        if pid_matches {
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn read_runtime_web_endpoint(&self) -> Option<String> {
        let raw = std::fs::read_to_string(self.web_endpoint_file()).ok()?;
        let line1 = raw.lines().next()?.trim().trim_end_matches('/');
        let parsed = reqwest::Url::parse(line1).ok()?;
        if matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some() {
            Some(line1.to_string())
        } else {
            None
        }
    }

    /// Configured local management web base URL derived from `web_host` and `port`.
    pub fn local_web_base_url(&self) -> String {
        format!(
            "http://{}:{}",
            local_connect_host(&self.web_host),
            self.port
        )
    }

    /// Effective local management web base URL: prefers the live `.web-endpoint` written by the
    /// running `mhm serve` process, falling back to `local_web_base_url()`.
    pub fn effective_web_base_url(&self) -> String {
        self.read_runtime_web_endpoint()
            .unwrap_or_else(|| self.local_web_base_url())
    }

    /// Local probe base URL for the node gateway listener.
    pub fn local_gateway_base_url(&self) -> String {
        format!(
            "http://{}:{}",
            local_connect_host(&self.gateway_host),
            self.gateway_port
        )
    }

    /// Local HTTP base URL for the optional Beszel Hub service.
    pub fn beszel_url(&self) -> String {
        listen_addr_to_local_url(&self.beszel_http)
            .unwrap_or_else(|| format!("http://127.0.0.1:{DEFAULT_BESZEL_HUB_PORT}"))
    }

    pub fn victoria_logs_port(&self) -> u16 {
        reqwest::Url::parse(&self.victoria_logs_url)
            .ok()
            .and_then(|u| u.port_or_known_default())
            .or_else(|| parse_listen_addr_port(&self.victoria_logs_http).map(|(_, p)| p))
            .unwrap_or(DEFAULT_VICTORIA_LOGS_PORT)
    }

    pub fn beszel_port(&self) -> u16 {
        parse_listen_addr_port(&self.beszel_http)
            .map(|(_, p)| p)
            .unwrap_or(DEFAULT_BESZEL_HUB_PORT)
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
        host: Option<String>,
        port: Option<u16>,
        gateway_host: Option<String>,
        gateway_port: Option<u16>,
    ) {
        if let Some(h) = host.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            self.web_host = h;
        }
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

#[cfg(test)]
pub fn test_config(dir: &std::path::Path) -> AppConfig {
    let mut cfg = AppConfig::with_dirs(dir.to_path_buf(), dir.join("data"));
    cfg.victoria_logs_url = "http://127.0.0.1:9".to_string();
    cfg.beszel_db_path = dir.join("beszel/data.db");
    cfg
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    #[test]
    fn env_file_parses_comments_and_quotes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("test.env");
        std::fs::write(
            &p,
            "# comment\nFOO=bar\nQUOTED=\"hello world\"\nSINGLE='abc'\nWEB_PORT=\"18095\"  # 说明\nALT_PORT='18096'#tight\nHOST_NOTE=\"Lab #1\"  # comment \"quoted\"\nTRAILING=\"a\" extra\nINNER_DQ=\"a\"b\"\nINNER_SQ='a'b'\n\nINVALID\n",
        )
        .unwrap();
        let map = read_env_file(&p);
        assert_eq!(map.get("FOO").map(String::as_str), Some("bar"));
        assert_eq!(map.get("QUOTED").map(String::as_str), Some("hello world"));
        assert_eq!(map.get("SINGLE").map(String::as_str), Some("abc"));
        assert_eq!(map.get("WEB_PORT").map(String::as_str), Some("18095"));
        assert_eq!(map.get("ALT_PORT").map(String::as_str), Some("18096"));
        assert_eq!(map.get("HOST_NOTE").map(String::as_str), Some("Lab #1"));
        assert_eq!(map.get("TRAILING").map(String::as_str), Some("\"a\" extra"));
        assert_eq!(map.get("INNER_DQ").map(String::as_str), Some("a\"b"));
        assert_eq!(map.get("INNER_SQ").map(String::as_str), Some("a'b"));
        assert!(!map.contains_key("INVALID"));

        // Quoted port with trailing comment parses cleanly without warning
        let mut cfg = test_config(dir.path());
        let warns = apply_monitor_env_to_config(&mut cfg, &HashMap::new(), &map);
        assert!(warns.is_empty(), "unexpected warnings: {warns:?}");
        assert_eq!(cfg.port, 18095);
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
        set_env_file_value(&existing, "EXTRA_KEY", "extra-val").unwrap();
        assert!(set_env_file_value(&existing, "LOCAL_HOST_NAME", "bad\nname").is_err());
        assert!(set_env_file_value(&existing, "LOCAL_HOST_NAME", "bad\rname").is_err());
        assert!(set_env_file_value(&existing, "LOCAL_HOST_NAME", "bad\"name").is_err());
    }

    #[test]
    fn settings_table_covers_precedence_inline_comments_fallback_host_ignore_and_connect_host() {
        let dir = tempfile::tempdir().unwrap();
        let empty = HashMap::new();

        // 1. Defaults come from MONITOR_SETTINGS and stay locked with numeric port constants
        let mut cfg = test_config(dir.path());
        let warns = apply_monitor_env_to_config(&mut cfg, &empty, &empty);
        assert!(warns.is_empty());
        assert_eq!(cfg.web_host, setting_default("WEB_HOST"));
        assert_eq!(cfg.port, DEFAULT_PORT);
        assert_eq!(DEFAULT_PORT.to_string(), setting_default("WEB_PORT"));
        assert_eq!(cfg.gateway_host, setting_default("NODE_GATEWAY_HOST"));
        assert_eq!(cfg.gateway_port, DEFAULT_GATEWAY_PORT);
        assert_eq!(
            DEFAULT_GATEWAY_PORT.to_string(),
            setting_default("NODE_GATEWAY_PORT")
        );
        assert!(cfg.gateway_enabled);
        assert_eq!(cfg.victoria_logs_http, setting_default("VICTORIALOGS_HTTP"));
        assert_eq!(
            parse_listen_addr_port(setting_default("VICTORIALOGS_HTTP")).map(|(_, p)| p),
            Some(DEFAULT_VICTORIA_LOGS_PORT)
        );
        assert_eq!(cfg.victoria_logs_url, DEFAULT_VICTORIA_LOGS_URL);
        assert_eq!(
            listen_addr_to_local_url(setting_default("VICTORIALOGS_HTTP")).as_deref(),
            Some(DEFAULT_VICTORIA_LOGS_URL)
        );
        assert_eq!(cfg.beszel_http, setting_default("BESZEL_HTTP"));
        assert_eq!(
            parse_listen_addr_port(setting_default("BESZEL_HTTP")).map(|(_, p)| p),
            Some(DEFAULT_BESZEL_HUB_PORT)
        );

        // 2. Inline comments in monitor.env for formatted keys + hostname preserving " #"
        let file_env: HashMap<String, String> = [
            ("LOCAL_HOST_NAME", "Lab Mac #1"),
            ("WEB_HOST", "::1  # ipv6 loopback"),
            ("WEB_PORT", "18095  # custom port"),
            ("NODE_GATEWAY_ENABLED", "false  # off"),
            ("VICTORIALOGS_HTTP", "0.0.0.0:19428  # vl"),
            ("VICTORIALOGS_RETENTION", "30d # keep"),
            ("BESZEL_HTTP", "127.0.0.1:18090 # bz"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let mut cfg2 = test_config(dir.path());
        let warns2 = apply_monitor_env_to_config(&mut cfg2, &empty, &file_env);
        assert!(warns2.is_empty(), "unexpected warnings: {warns2:?}");
        assert_eq!(cfg2.web_host, "::1");
        assert_eq!(cfg2.port, 18095);
        assert!(!cfg2.gateway_enabled);
        assert_eq!(cfg2.victoria_logs_http, "0.0.0.0:19428");
        assert_eq!(cfg2.victoria_logs_url, "http://127.0.0.1:19428");
        assert_eq!(cfg2.victoria_logs_retention, "30d");
        assert_eq!(cfg2.beszel_http, "127.0.0.1:18090");
        assert_eq!(
            validate_setting_value(SettingKind::HostName, "Lab Mac #1").as_deref(),
            Some("Lab Mac #1")
        );

        // 3. Invalid higher-priority env falls through to next valid source instead of default
        //    and generic HOST env var is ignored by config parsing
        let proc_env: HashMap<String, String> =
            [("HOST", "conda-hostname.local"), ("PORT", "not-a-port")]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
        let mut cfg3 = test_config(dir.path());
        let warns3 = apply_monitor_env_to_config(&mut cfg3, &proc_env, &file_env);
        assert!(warns3.iter().any(|w| w.contains("PORT")));
        assert_eq!(cfg3.web_host, "::1", "generic HOST env must be ignored");
        assert_eq!(
            cfg3.port, 18095,
            "invalid PORT must fall back to monitor.env WEB_PORT before default"
        );

        // 4. local_connect_host preserves ::1 as [::1] and localhost as localhost
        assert_eq!(local_connect_host(""), "127.0.0.1");
        assert_eq!(local_connect_host("0.0.0.0"), "127.0.0.1");
        assert_eq!(local_connect_host("::"), "127.0.0.1");
        assert_eq!(local_connect_host("*"), "127.0.0.1");
        assert_eq!(local_connect_host("::1"), "[::1]");
        assert_eq!(local_connect_host("[::1]"), "[::1]");
        assert_eq!(local_connect_host("localhost"), "localhost");
        assert_eq!(local_connect_host("192.168.1.20"), "192.168.1.20");
        assert_eq!(local_connect_host("fd00::5"), "[fd00::5]");

        // 5. is_tailscale_host
        assert!(is_tailscale_host("100.64.0.1"));
        assert!(is_tailscale_host("100.127.255.254"));
        assert!(is_tailscale_host("my-nas.tail1234.ts.net"));
        assert!(is_tailscale_host("MY-NAS.TS.NET."));
        assert!(!is_tailscale_host("100.63.255.255"));
        assert!(!is_tailscale_host("100.128.0.1"));
        assert!(!is_tailscale_host("192.168.1.50"));
        assert!(!is_tailscale_host("10.0.0.5"));
        assert!(!is_tailscale_host(".ts.net"));

        // 6. Runtime web endpoint file
        cfg3.write_runtime_web_endpoint("http://[::1]:18195", 4242)
            .unwrap();
        assert_eq!(cfg3.effective_web_base_url(), "http://[::1]:18195");
        // Wrong PID does not remove the file
        cfg3.remove_runtime_web_endpoint_if_owned(9999);
        assert_eq!(cfg3.effective_web_base_url(), "http://[::1]:18195");
        // Matching PID removes the file and falls back to configured URL
        cfg3.remove_runtime_web_endpoint_if_owned(4242);
        assert_eq!(cfg3.effective_web_base_url(), "http://[::1]:18095");
    }
}
