use std::collections::HashMap;
use std::path::{Path, PathBuf};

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
}

impl AppConfig {
    pub fn from_env() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let config_dir = std::env::var("MONITOR_CONFIG_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config/macmini-monitor"));
        let data_dir = std::env::var("MONITOR_DATA_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share/macmini-monitor"));
        let node_env_file = std::env::var("MONITOR_NODE_ENV_FILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| config_dir.join("node.env"));
        let access_env_file = std::env::var("CF_ACCESS_ENV_FILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| config_dir.join("access.env"));
        let mcp_env_file = std::env::var("MCP_ENV_FILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| config_dir.join("mcp.env"));
        let alerts_env_file = std::env::var("ALERTS_ENV_FILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| config_dir.join("alerts.env"));
        let services_config_file = std::env::var("SERVICES_CONFIG")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let services_d_dir = config_dir.join("services.d");
        let victoria_logs_url = std::env::var("VICTORIALOGS_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "http://127.0.0.1:9428".to_string());
        let beszel_db_path = std::env::var("BESZEL_DB_PATH")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("beszel/data.db"));

        Self {
            config_dir,
            data_dir,
            node_env_file,
            access_env_file,
            mcp_env_file,
            alerts_env_file,
            services_config_file,
            services_d_dir,
            victoria_logs_url,
            beszel_db_path,
        }
    }

    /// Returns the optional Hermes config directory only when explicitly overridden or running
    /// against the live default monitor config directory (prevents isolated tests from touching `~/.hermes`).
    pub fn hermes_dir(&self) -> Option<PathBuf> {
        if let Ok(raw) = std::env::var("HERMES_CONFIG_DIR") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed));
            }
        }
        if should_skip_launchd(false, &self.config_dir) {
            return None;
        }
        dirs::home_dir().map(|h| h.join(".hermes"))
    }

    pub fn monitor_env(&self) -> HashMap<String, String> {
        read_env_file(&self.config_dir.join("monitor.env"))
    }

    pub fn get_default_hostname(&self) -> String {
        let from_env = std::env::var("LOCAL_HOST_NAME").ok().unwrap_or_default();
        if !from_env.trim().is_empty() {
            return from_env.trim().to_string();
        }
        let file_env = self.monitor_env();
        if let Some(v) = file_env.get("LOCAL_HOST_NAME") {
            if !v.trim().is_empty() {
                return v.trim().to_string();
            }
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
                self.get_default_hostname()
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

fn env_or_file(key: &str, file_env: &HashMap<String, String>) -> String {
    if let Ok(v) = std::env::var(key) {
        let trimmed = v.trim().to_string();
        if !trimmed.is_empty() {
            return trimmed;
        }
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
mod tests {
    use super::*;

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
}
