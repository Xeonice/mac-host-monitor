use anyhow::{anyhow, Result};
use chrono::Utc;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::{Notify, RwLock};

use crate::config::{
    detect_docker_socket, expand_home, should_skip_launchd, AppConfig, NodeRoleConfig,
};
use crate::discovery::discover_local_services;
use crate::fleet::{NodeTelemetryPayload, RpcRequest, RpcResponse};
use crate::models::ServiceStatusSnapshot;
use crate::probes::{
    delete_dropin_service, load_services_config, probe_all_read_only, save_dropin_service,
    test_service_definition, ServiceDef,
};
use crate::store::MonitorStore;
use crate::telemetry::{
    default_search_path, find_executable, sample_all_host_processes, sample_docker_containers,
    LocalCollector,
};
use crate::updater::{check_for_updates, read_update_job_state, start_background_web_update};
use crate::version::get_build_meta;

pub const NODE_AGENT_LABEL: &str = "local.monitor.node";

#[derive(Debug, Clone, Default)]
pub struct JoinHubOpts {
    pub hub_url: String,
    pub token: String,
    pub name: Option<String>,
    pub cf_client_id: Option<String>,
    pub cf_client_secret: Option<String>,
    pub keep_local_web: bool,
    pub skip_launchd: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinHubResult {
    pub joined: bool,
    pub hub_url: String,
    pub hub_name: String,
    pub node_id: String,
    pub node_name: String,
    pub node_env_file: String,
    pub node_plist: String,
    pub vector_configured: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaveHubResult {
    pub left: bool,
    pub previous_node: Option<String>,
}

fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn current_uid() -> u32 {
    unsafe { libc::getuid() }
}

pub fn save_node_config(cfg: &AppConfig, node: &NodeRoleConfig) -> Result<()> {
    if let Some(parent) = cfg.node_env_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut lines = vec![
        "# Managed by Mac Host Monitor Node Agent".to_string(),
        format!("MONITOR_HUB_URL={}", node.hub_url),
        format!("MONITOR_NODE_ID={}", node.node_id),
        format!("MONITOR_NODE_NAME={}", node.node_name),
        format!("MONITOR_NODE_TOKEN={}", node.node_token),
    ];
    if let Some(cid) = node.cf_client_id.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("MONITOR_CF_CLIENT_ID={cid}"));
    }
    if let Some(csec) = node.cf_client_secret.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("MONITOR_CF_CLIENT_SECRET={csec}"));
    }
    let mut content = lines.join("\n");
    content.push('\n');
    std::fs::write(&cfg.node_env_file, content)?;
    let _ = std::fs::set_permissions(&cfg.node_env_file, std::fs::Permissions::from_mode(0o600));
    Ok(())
}

fn build_hub_headers(
    node: &NodeRoleConfig,
    mut req: reqwest::RequestBuilder,
) -> reqwest::RequestBuilder {
    req = req.header("Authorization", format!("Bearer {}", node.node_token));
    if let (Some(cid), Some(csec)) = (&node.cf_client_id, &node.cf_client_secret) {
        if !cid.is_empty() && !csec.is_empty() {
            req = req
                .header("CF-Access-Client-Id", cid)
                .header("CF-Access-Client-Secret", csec);
        }
    }
    req
}

pub fn render_node_vector_yaml(cfg: &AppConfig, node: &NodeRoleConfig) -> String {
    let home = dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .to_string_lossy()
        .into_owned();
    let sock = detect_docker_socket();
    let ingest_uri = format!("{}/api/node/logs/ingest", node.hub_url);
    let node_name_json =
        serde_json::to_string(&node.node_name).unwrap_or_else(|_| "\"node\"".into());

    let (docker_block, docker_transform, sink_inputs) = match sock {
        Some(sock_path) => (
            format!(
                "  docker_logs:\n    type: docker_logs\n    docker_host: \"unix://{}\"\n    auto_partial_merge: true\n    exclude_containers:\n      - \"k8s_POD_\"\n",
                sock_path.display()
            ),
            format!(
                r#"  filter_docker:
    type: filter
    inputs:
      - docker_logs
    condition:
      type: vrl
      source: |
        name = string(.container_name) ?? ""
        !starts_with(name, "k8s_POD_")

  normalize_docker:
    type: remap
    inputs:
      - filter_docker
    source: |
      .source_type = "docker"
      .host = {node_name_json}
      cname = string(.container_name) ?? "unknown"
      labels = object(.label) ?? {{}}
      k8s_ns = string(labels."io.kubernetes.pod.namespace") ?? ""
      k8s_pod = string(labels."io.kubernetes.pod.name") ?? ""
      k8s_ctr = string(labels."io.kubernetes.container.name") ?? ""
      if k8s_ns != "" && k8s_ctr != "" {{
        .source_type = "k8s"
        .k8s_namespace = k8s_ns
        .k8s_pod = k8s_pod
        .k8s_container = k8s_ctr
        .service = k8s_ns + "/" + k8s_ctr
      }} else {{
        .service = replace(cname, r'^/', "")
      }}
      msg = string(.message) ?? ""
      if match(msg, r'(?i)\b(fatal|panic|crit|critical)\b') {{
        .level = "fatal"
      }} else if match(msg, r'(?i)\b(error|err|exception|traceback)\b') {{
        .level = "error"
      }} else if match(msg, r'(?i)\b(warn|warning)\b') {{
        .level = "warn"
      }} else if match(msg, r'(?i)\b(debug|trace)\b') {{
        .level = "debug"
      }} else {{
        .level = "info"
      }}
      del(.label)
"#
            ),
            "      - normalize_docker\n      - normalize_host",
        ),
        None => (String::new(), String::new(), "      - normalize_host"),
    };

    let auth_headers = match (&node.cf_client_id, &node.cf_client_secret) {
        (Some(cid), Some(csec)) if !cid.is_empty() && !csec.is_empty() => format!(
            "    headers:\n      CF-Access-Client-Id: {}\n      CF-Access-Client-Secret: {}\n",
            serde_json::to_string(cid).unwrap_or_default(),
            serde_json::to_string(csec).unwrap_or_default()
        ),
        _ => String::new(),
    };

    format!(
        r#"# Managed by Mac Host Monitor Node Agent
data_dir: "{}/vector"

sources:
{docker_block}  host_logs:
    type: file
    read_from: end
    include:
      - "{home}/Library/Logs/macmini-monitor/*.log"
      - "{home}/logs/**/*.log"
    exclude:
      - "{home}/Library/Logs/macmini-monitor/vector*.log"

transforms:
{docker_transform}  normalize_host:
    type: remap
    inputs:
      - host_logs
    source: |
      .source_type = "host"
      .host = {node_name_json}
      filepath = string(.file) ?? "unknown"
      fname = replace(filepath, r'^.*/', "")
      parsed_dir, dir_err = parse_regex(filepath, r'/logs/(?P<svc>[^/]+)/[^/]+\.log$')
      if dir_err == null && exists(parsed_dir.svc) && string!(parsed_dir.svc) != "" {{
        .service = string!(parsed_dir.svc)
      }} else {{
        .service = replace(fname, r'\.log$', "")
      }}
      msg = string(.message) ?? ""
      if match(msg, r'(?i)\b(fatal|panic|crit|critical)\b') {{
        .level = "fatal"
      }} else if match(msg, r'(?i)\b(error|err|exception|traceback)\b') {{
        .level = "error"
      }} else if match(msg, r'(?i)\b(warn|warning)\b') {{
        .level = "warn"
      }} else if match(msg, r'(?i)\b(debug|trace)\b') {{
        .level = "debug"
      }} else {{
        .level = "info"
      }}

sinks:
  hub_logs:
    type: http
    inputs:
{sink_inputs}
    uri: "{ingest_uri}"
    auth:
      strategy: bearer
      token: "{}"
{auth_headers}    compression: gzip
    encoding:
      codec: json
    framing:
      method: newline_delimited
    batch:
      max_events: 500
      timeout_secs: 2
    healthcheck:
      enabled: false
"#,
        cfg.data_dir.display(),
        node.node_token
    )
}

async fn bootout_label(label: &str) {
    let uid = current_uid();
    let _ = Command::new("launchctl")
        .args(["bootout", &format!("gui/{uid}/{label}")])
        .output()
        .await;
    for _ in 0..20 {
        let chk = Command::new("launchctl")
            .args(["print", &format!("gui/{uid}/{label}")])
            .output()
            .await;
        if !matches!(chk, Ok(o) if o.status.success()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn kickstart_plist(label: &str, plist_path: &Path) -> Result<()> {
    let uid = current_uid();
    bootout_label(label).await;
    let boot = Command::new("launchctl")
        .args([
            "bootstrap",
            &format!("gui/{uid}"),
            &plist_path.to_string_lossy(),
        ])
        .output()
        .await?;
    if !boot.status.success() {
        return Err(anyhow!(
            "launchctl bootstrap {label} failed: {}",
            String::from_utf8_lossy(&boot.stderr).trim()
        ));
    }
    let _ = Command::new("launchctl")
        .args(["kickstart", "-k", &format!("gui/{uid}/{label}")])
        .output()
        .await;
    Ok(())
}

pub async fn render_node_vector_config(
    cfg: &AppConfig,
    node: &NodeRoleConfig,
    reload: bool,
) -> Result<bool> {
    let Some(vector_bin) = find_executable(&["/opt/homebrew/bin/vector", "/usr/local/bin/vector"])
    else {
        return Ok(false);
    };
    std::fs::create_dir_all(&cfg.config_dir)?;
    std::fs::create_dir_all(cfg.config_dir.join("vector.d"))?;
    std::fs::create_dir_all(cfg.data_dir.join("vector"))?;

    let main_yaml = cfg.config_dir.join("vector.yaml");
    let backup_yaml = cfg.config_dir.join("vector.hub.yaml");
    if main_yaml.exists() && !backup_yaml.exists() {
        if let Ok(existing) = std::fs::read_to_string(&main_yaml) {
            if !existing.contains("/api/node/logs/ingest") {
                let _ = std::fs::write(&backup_yaml, existing);
            }
        }
    }
    std::fs::write(&main_yaml, render_node_vector_yaml(cfg, node))?;
    let _ = std::fs::set_permissions(&main_yaml, std::fs::Permissions::from_mode(0o600));

    if !reload || should_skip_launchd(false, &cfg.config_dir) {
        return Ok(true);
    }

    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let log_dir = home.join("Library/Logs/macmini-monitor");
    let la_dir = home.join("Library/LaunchAgents");
    std::fs::create_dir_all(&log_dir)?;
    std::fs::create_dir_all(&la_dir)?;

    let plist_path = la_dir.join("local.monitor.vector.plist");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.vector</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
    <string>--config-yaml</string>
    <string>{}</string>
    <string>--config-dir</string>
    <string>{}</string>
    <string>--watch-config</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>{}</string>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
        xml_escape(&vector_bin.to_string_lossy()),
        xml_escape(&main_yaml.to_string_lossy()),
        xml_escape(&cfg.config_dir.join("vector.d").to_string_lossy()),
        xml_escape(&log_dir.join("vector.log").to_string_lossy()),
        xml_escape(&log_dir.join("vector.err.log").to_string_lossy()),
    );
    std::fs::write(&plist_path, plist)?;
    kickstart_plist("local.monitor.vector", &plist_path).await?;
    Ok(true)
}

async fn install_node_launch_agent(cfg: &AppConfig) -> Result<String> {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let la_dir = home.join("Library/LaunchAgents");
    let log_dir = home.join("Library/Logs/macmini-monitor");
    std::fs::create_dir_all(&la_dir)?;
    std::fs::create_dir_all(&log_dir)?;

    let runtime_bin = cfg.data_dir.join("app/bin/mhm");
    let mhm_bin = if runtime_bin.exists() {
        runtime_bin
    } else {
        std::env::current_exe()?
    };
    let work_dir = mhm_bin
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| cfg.data_dir.clone());
    let plist_path = la_dir.join(format!("{NODE_AGENT_LABEL}.plist"));
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{NODE_AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
    <string>node-agent</string>
  </array>
  <key>WorkingDirectory</key>
  <string>{}</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>MONITOR_CONFIG_DIR</key>
    <string>{}</string>
    <key>MONITOR_DATA_DIR</key>
    <string>{}</string>
    <key>SERVICES_CONFIG</key>
    <string>{}</string>
    <key>PATH</key>
    <string>{}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>{}</string>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
        xml_escape(&mhm_bin.to_string_lossy()),
        xml_escape(&work_dir.to_string_lossy()),
        xml_escape(&cfg.config_dir.to_string_lossy()),
        xml_escape(&cfg.data_dir.to_string_lossy()),
        xml_escape(&cfg.config_dir.join("services.yaml").to_string_lossy()),
        xml_escape(&default_search_path()),
        xml_escape(&log_dir.join("node-agent.log").to_string_lossy()),
        xml_escape(&log_dir.join("node-agent.log").to_string_lossy()),
    );
    std::fs::write(&plist_path, plist)?;
    kickstart_plist(NODE_AGENT_LABEL, &plist_path).await?;
    Ok(plist_path.to_string_lossy().into_owned())
}

async fn cmd_out(bin: &Path, args: &[&str], timeout_ms: u64) -> String {
    let Ok(Ok(out)) = tokio::time::timeout(
        Duration::from_millis(timeout_ms),
        Command::new(bin).args(args).output(),
    )
    .await
    else {
        return String::new();
    };
    if out.status.success() {
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    } else {
        String::new()
    }
}

pub async fn join_hub(
    http: &reqwest::Client,
    cfg: &AppConfig,
    opts: JoinHubOpts,
) -> Result<JoinHubResult> {
    let hub_url = opts.hub_url.trim().trim_end_matches('/').to_string();
    let token = opts.token.trim().to_string();
    if hub_url.is_empty() {
        return Err(anyhow!("--hub <url> 不能为空"));
    }
    if token.is_empty() {
        return Err(anyhow!("--token <code> 不能为空"));
    }

    let (chip, os_ver, mem_bytes, ncpu, ts_ip) = tokio::join!(
        cmd_out(
            Path::new("sysctl"),
            &["-n", "machdep.cpu.brand_string"],
            2500
        ),
        cmd_out(Path::new("sw_vers"), &["-productVersion"], 2500),
        cmd_out(Path::new("sysctl"), &["-n", "hw.memsize"], 2500),
        cmd_out(Path::new("sysctl"), &["-n", "hw.ncpu"], 2500),
        async {
            let Some(ts) = find_executable(&[
                "/opt/homebrew/bin/tailscale",
                "/usr/local/bin/tailscale",
                "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
            ]) else {
                return String::new();
            };
            cmd_out(&ts, &["ip", "-4"], 4000).await
        }
    );
    let route_out = cmd_out(Path::new("route"), &["-n", "get", "default"], 2000).await;
    let lan_ip = if let Some(iface) = route_out
        .lines()
        .find_map(|l| l.trim().strip_prefix("interface:").map(str::trim))
    {
        let ip = cmd_out(Path::new("ipconfig"), &["getifaddr", iface], 2000).await;
        if ip.is_empty() {
            "127.0.0.1".to_string()
        } else {
            ip
        }
    } else {
        "127.0.0.1".to_string()
    };

    let core_count = ncpu.parse::<i64>().unwrap_or_else(|_| {
        std::thread::available_parallelism()
            .map(|n| n.get() as i64)
            .unwrap_or(1)
    });
    let memory_gb = mem_bytes
        .parse::<f64>()
        .map(|b| ((b / 1024_f64.powi(3)) * 10.0).round() / 10.0)
        .unwrap_or(0.0);
    let desired_name = opts
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| cfg.get_default_hostname());
    let build = get_build_meta(&cfg.data_dir);

    let mut req = http
        .post(format!("{hub_url}/api/nodes/pair/complete"))
        .timeout(Duration::from_secs(12))
        .header("Content-Type", "application/json")
        .json(&json!({
            "token": token,
            "name": desired_name,
            "chip": if chip.is_empty() { "Mac" } else { &chip },
            "osVersion": if os_ver.is_empty() { "macOS".to_string() } else { format!("macOS {os_ver}") },
            "arch": std::env::consts::ARCH,
            "coreCount": core_count,
            "memoryGb": memory_gb,
            "lanIp": lan_ip,
            "tailscaleIp": ts_ip,
            "agentVersion": build.tag,
            "agentCommit": build.commit,
            "agentBuiltAt": build.built_at,
        }));
    if let (Some(cid), Some(csec)) = (&opts.cf_client_id, &opts.cf_client_secret) {
        if !cid.is_empty() && !csec.is_empty() {
            req = req
                .header("CF-Access-Client-Id", cid)
                .header("CF-Access-Client-Secret", csec);
        }
    }

    let res = req.send().await?;
    let status = res.status();
    let data: Value = res.json().await.unwrap_or_else(|_| json!({}));
    if !status.is_success() {
        let msg = data
            .get("error")
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(|| format!("Hub pairing failed (HTTP {})", status.as_u16()));
        return Err(anyhow!(msg));
    }

    let node_cfg = NodeRoleConfig {
        hub_url: hub_url.clone(),
        node_id: data
            .get("nodeId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        node_name: data
            .get("nodeName")
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or(desired_name),
        node_token: data
            .get("nodeToken")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        cf_client_id: opts.cf_client_id.filter(|s| !s.is_empty()),
        cf_client_secret: opts.cf_client_secret.filter(|s| !s.is_empty()),
    };
    save_node_config(cfg, &node_cfg)?;

    let mut node_plist = String::new();
    let mut vector_configured = false;
    if !should_skip_launchd(opts.skip_launchd, &cfg.config_dir) {
        if !opts.keep_local_web {
            for lbl in [
                "local.monitor.web",
                "local.monitor.victorialogs",
                "local.monitor.beszel-hub",
                "local.monitor.beszel-agent",
                "local.monitor.watchdog",
            ] {
                bootout_label(lbl).await;
            }
        }
        node_plist = install_node_launch_agent(cfg).await?;
        vector_configured = render_node_vector_config(cfg, &node_cfg, true)
            .await
            .unwrap_or(false);
    }

    Ok(JoinHubResult {
        joined: true,
        hub_url: node_cfg.hub_url,
        hub_name: data
            .get("hubName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        node_id: node_cfg.node_id,
        node_name: node_cfg.node_name,
        node_env_file: cfg.node_env_file.to_string_lossy().into_owned(),
        node_plist,
        vector_configured,
    })
}

pub async fn leave_hub(cfg: &AppConfig, skip_launchd: bool) -> LeaveHubResult {
    let prev = cfg.load_node_config();
    let _ = std::fs::remove_file(&cfg.node_env_file);
    if !should_skip_launchd(skip_launchd, &cfg.config_dir) {
        if let Some(home) = dirs::home_dir() {
            let plist_path = home
                .join("Library/LaunchAgents")
                .join(format!("{NODE_AGENT_LABEL}.plist"));
            let _ = std::fs::remove_file(plist_path);
        }
        let main_yaml = cfg.config_dir.join("vector.yaml");
        let backup_yaml = cfg.config_dir.join("vector.hub.yaml");
        if backup_yaml.exists() {
            let _ = std::fs::copy(&backup_yaml, &main_yaml);
            let _ = std::fs::remove_file(&backup_yaml);
            let uid = current_uid();
            let _ = Command::new("launchctl")
                .args([
                    "kickstart",
                    "-k",
                    &format!("gui/{uid}/local.monitor.vector"),
                ])
                .output()
                .await;
        }
        bootout_label(NODE_AGENT_LABEL).await;
    }
    LeaveHubResult {
        left: true,
        previous_node: prev.map(|p| p.node_name),
    }
}

fn list_vector_dropins(cfg: &AppConfig) -> Vec<Value> {
    let dir = cfg.config_dir.join("vector.d");
    let Ok(rd) = std::fs::read_dir(dir) else {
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

fn safe_slug(raw: &str) -> String {
    raw.to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(40)
        .collect()
}

async fn manage_log_source_local(
    cfg: &AppConfig,
    node: &NodeRoleConfig,
    params: &Value,
) -> Result<Value> {
    let action = params
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("add");
    let service = params
        .get("service")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if service.is_empty() {
        return Err(anyhow!("service 名称不能为空"));
    }
    let slug = safe_slug(service);
    let vec_d = cfg.config_dir.join("vector.d");
    let target_file = vec_d.join(format!("cli-{slug}.yaml"));

    if action == "remove" {
        if !target_file.exists() {
            return Ok(json!({
                "deleted": false,
                "file": target_file.to_string_lossy(),
            }));
        }
        std::fs::remove_file(&target_file)?;
        let mut reloaded = false;
        if !should_skip_launchd(false, &cfg.config_dir) {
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
        return Ok(json!({
            "deleted": true,
            "file": target_file.to_string_lossy(),
            "reloaded": reloaded,
        }));
    }

    let raw_path = params
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if raw_path.is_empty() {
        return Err(anyhow!("日志文件路径不能为空"));
    }
    let expanded = expand_home(raw_path).to_string_lossy().into_owned();
    std::fs::create_dir_all(&vec_d)?;

    let mut sink = json!({
        "type": "http",
        "inputs": [format!("cli_norm_{slug}")],
        "uri": format!("{}/api/node/logs/ingest", node.hub_url),
        "encoding": { "codec": "json" },
        "framing": { "method": "newline_delimited" },
        "compression": "gzip",
        "batch": { "max_bytes": 524288, "timeout_secs": 2 },
        "auth": { "strategy": "bearer", "token": node.node_token },
    });
    if let (Some(cid), Some(csec)) = (&node.cf_client_id, &node.cf_client_secret) {
        if !cid.is_empty() && !csec.is_empty() {
            sink["request"] = json!({
                "headers": {
                    "CF-Access-Client-Id": cid,
                    "CF-Access-Client-Secret": csec,
                }
            });
        }
    }
    let svc_json = serde_json::to_string(service).unwrap_or_else(|_| "\"app\"".into());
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
                "source": format!(
                    ".service = {svc_json}\n.source_type = \"host\"\n.host = {}\n",
                    serde_json::to_string(&node.node_name).unwrap_or_else(|_| "\"node\"".into())
                ),
            }
        },
        "sinks": {
            format!("cli_sink_{slug}"): sink,
        }
    });
    std::fs::write(&target_file, serde_yaml::to_string(&doc)?)?;
    Ok(json!({
        "service": service,
        "path": expanded,
        "file": target_file.to_string_lossy(),
        "reloaded": false,
    }))
}

async fn build_telemetry_payload(
    cfg: &AppConfig,
    node: &NodeRoleConfig,
    collector: &LocalCollector,
    services: &[ServiceStatusSnapshot],
    services_checked_at: i64,
) -> NodeTelemetryPayload {
    let snap = collector.snapshot().await;
    let mut meta = snap.meta;
    meta.hostname = node.node_name.clone();
    NodeTelemetryPayload {
        meta: Some(meta),
        build_meta: Some(get_build_meta(&cfg.data_dir)),
        uptime_sec: snap.latest.as_ref().map(|m| m.uptime),
        load_avg: Some(snap.load_avg.to_vec()),
        cpu_breakdown_fallback: snap.cpu_breakdown_fallback,
        macmon: snap.latest,
        mem_breakdown: Some(snap.mem_breakdown),
        disk_stats: Some(snap.disk_stats),
        net_interfaces: Some(snap.net_interfaces),
        top_processes: Some(snap.top_processes),
        containers: Some(snap.containers),
        services: Some(services.to_vec()),
        services_checked_at: Some(services_checked_at),
    }
}

async fn push_telemetry(
    http: &reqwest::Client,
    cfg: &AppConfig,
    node: &NodeRoleConfig,
    collector: &LocalCollector,
    services_state: &RwLock<(Vec<ServiceStatusSnapshot>, i64)>,
) {
    let (svcs, checked_at) = services_state.read().await.clone();
    let payload = build_telemetry_payload(cfg, node, collector, &svcs, checked_at).await;
    let req = build_hub_headers(
        node,
        http.post(format!("{}/api/node/telemetry", node.hub_url))
            .timeout(Duration::from_secs(8))
            .json(&payload),
    );
    match req.send().await {
        Ok(res) if res.status().as_u16() == 401 => {
            tracing::warn!(
                "[node-agent] Hub rejected node credential (401); check if node was unpaired."
            );
        }
        _ => {}
    }
}

async fn refresh_local_services(
    http: &reqwest::Client,
    cfg: &AppConfig,
    store: &MonitorStore,
    node_name: &str,
    services_state: &RwLock<(Vec<ServiceStatusSnapshot>, i64)>,
) -> (Vec<ServiceStatusSnapshot>, i64) {
    let snaps = probe_all_read_only(http, cfg, store).await;
    let now = Utc::now().timestamp_millis();
    let normalized: Vec<ServiceStatusSnapshot> = snaps
        .into_iter()
        .map(|mut s| {
            s.host = node_name.to_string();
            s
        })
        .collect();
    *services_state.write().await = (normalized.clone(), now);
    (normalized, now)
}

async fn post_rpc_result(http: &reqwest::Client, node: &NodeRoleConfig, res: &RpcResponse) {
    let req = build_hub_headers(
        node,
        http.post(format!("{}/api/node/rpc/result", node.hub_url))
            .timeout(Duration::from_secs(10))
            .json(res),
    );
    let _ = req.send().await;
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_rpc(
    http: reqwest::Client,
    cfg: AppConfig,
    store: MonitorStore,
    collector: Arc<LocalCollector>,
    node_state: Arc<RwLock<NodeRoleConfig>>,
    services_state: Arc<RwLock<(Vec<ServiceStatusSnapshot>, i64)>>,
    stopped: Arc<AtomicBool>,
    reconnect_notify: Arc<Notify>,
    rpc_req: RpcRequest,
) {
    let cur_node = node_state.read().await.clone();
    let params = &rpc_req.params;
    let mut after_rotate: Option<NodeRoleConfig> = None;
    let mut trigger_unpair = false;

    let outcome: Result<Value> = match rpc_req.method.as_str() {
        "discover_services" => {
            let defs: Vec<ServiceDef> = load_services_config(&cfg)
                .services
                .into_iter()
                .map(|d| d.without_source_file())
                .collect();
            let blob = serde_json::to_string(&defs).unwrap_or_default();
            Ok(discover_local_services(&blob).await)
        }
        "list_services" => {
            let loaded = load_services_config(&cfg);
            let svcs: Vec<ServiceDef> = loaded
                .services
                .into_iter()
                .map(|d| d.without_source_file())
                .collect();
            Ok(json!({
                "interval_seconds": loaded.interval_seconds,
                "services": svcs,
            }))
        }
        "test_service" => {
            let def: ServiceDef = serde_json::from_value(params.clone()).unwrap_or_default();
            let out = test_service_definition(&http, &cfg, &def).await;
            Ok(serde_json::to_value(out).unwrap_or(Value::Null))
        }
        "upsert_service" => match serde_json::from_value::<ServiceDef>(params.clone()) {
            Ok(def) => match save_dropin_service(&cfg, &def) {
                Ok(saved) => {
                    let (svcs, _) = refresh_local_services(
                        &http,
                        &cfg,
                        &store,
                        &cur_node.node_name,
                        &services_state,
                    )
                    .await;
                    let h = http.clone();
                    let c = cfg.clone();
                    let n = cur_node.clone();
                    let col = Arc::clone(&collector);
                    let ss = Arc::clone(&services_state);
                    tokio::spawn(async move {
                        push_telemetry(&h, &c, &n, &col, &ss).await;
                    });
                    Ok(json!({
                        "saved": saved.without_source_file(),
                        "services": svcs,
                    }))
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(anyhow!("Invalid service definition: {e}")),
        },
        "remove_service" => {
            let id = params.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let del = delete_dropin_service(&cfg, id);
            let (svcs, _) =
                refresh_local_services(&http, &cfg, &store, &cur_node.node_name, &services_state)
                    .await;
            let h = http.clone();
            let c = cfg.clone();
            let n = cur_node.clone();
            let col = Arc::clone(&collector);
            let ss = Arc::clone(&services_state);
            tokio::spawn(async move {
                push_telemetry(&h, &c, &n, &col, &ss).await;
            });
            Ok(json!({
                "deleted": del.deleted,
                "file": del.file,
                "services": svcs,
            }))
        }
        "refresh_services" => {
            let (svcs, checked_at) =
                refresh_local_services(&http, &cfg, &store, &cur_node.node_name, &services_state)
                    .await;
            let h = http.clone();
            let c = cfg.clone();
            let n = cur_node.clone();
            let col = Arc::clone(&collector);
            let ss = Arc::clone(&services_state);
            tokio::spawn(async move {
                push_telemetry(&h, &c, &n, &col, &ss).await;
            });
            Ok(json!({
                "checkedAt": checked_at,
                "services": svcs,
            }))
        }
        "list_workloads" => {
            let kind = params.get("kind").and_then(|v| v.as_str()).unwrap_or("all");
            let sort_by = if params.get("sortBy").and_then(|v| v.as_str()) == Some("memory") {
                "memory"
            } else {
                "cpu"
            };
            let q = params
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            let limit = params
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(15)
                .clamp(1, 50) as usize;

            let mut containers = if kind == "all" || kind == "containers" {
                sample_docker_containers().await
            } else {
                Vec::new()
            };
            let mut processes = if kind == "all" || kind == "processes" {
                sample_all_host_processes().await
            } else {
                Vec::new()
            };
            if !q.is_empty() {
                containers.retain(|c| {
                    c.name.to_lowercase().contains(&q) || c.image.to_lowercase().contains(&q)
                });
                processes.retain(|p| {
                    p.name.to_lowercase().contains(&q)
                        || p.args.to_lowercase().contains(&q)
                        || p.pid.to_string() == q
                });
            }
            let c_total = containers.len();
            let p_total = processes.len();
            containers.sort_by(|a, b| {
                if sort_by == "memory" {
                    b.memory
                        .partial_cmp(&a.memory)
                        .unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    b.cpu
                        .partial_cmp(&a.cpu)
                        .unwrap_or(std::cmp::Ordering::Equal)
                }
            });
            containers.truncate(limit);
            processes.sort_by(|a, b| {
                if sort_by == "memory" {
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
            processes.truncate(limit);

            Ok(json!({
                "host": cur_node.node_name,
                "sortBy": sort_by,
                "containersTotal": c_total,
                "containers": containers,
                "processesTotal": p_total,
                "processes": processes,
            }))
        }
        "get_doctor" => {
            let ping_ok = build_hub_headers(
                &cur_node,
                http.get(format!("{}/api/node/ping", cur_node.hub_url))
                    .timeout(Duration::from_secs(3)),
            )
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false);
            Ok(json!({
                "ok": ping_ok,
                "role": "node",
                "version": get_build_meta(&cfg.data_dir),
                "host": cur_node.node_name,
                "platform": format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
                "hubUrl": cur_node.hub_url,
                "hubReachable": ping_ok,
                "configDir": cfg.config_dir.to_string_lossy(),
                "dataDir": cfg.data_dir.to_string_lossy(),
                "dockerSocket": detect_docker_socket().map(|p| p.to_string_lossy().into_owned()),
                "issues": if ping_ok { json!([]) } else { json!(["Hub gateway unreachable"]) },
            }))
        }
        "list_log_sources" => Ok(json!({ "sources": list_vector_dropins(&cfg) })),
        "manage_log_source" => manage_log_source_local(&cfg, &cur_node, params).await,
        "check_updates" => {
            let force = params
                .get("force")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let res = check_for_updates(&http, &cfg, force, None).await;
            Ok(serde_json::to_value(res).unwrap_or(Value::Null))
        }
        "get_update_status" => Ok(json!({
            "current": get_build_meta(&cfg.data_dir),
            "job": read_update_job_state(&cfg.data_dir),
        })),
        "trigger_update" => {
            let ver = params
                .get("version")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match start_background_web_update(&http, &cfg, ver).await {
                Ok(res) => Ok(serde_json::to_value(res).unwrap_or(Value::Null)),
                Err(e) => Err(e),
            }
        }
        "rotate_token" => {
            let new_tok = params
                .get("newToken")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if new_tok.is_empty() {
                Err(anyhow!("newToken required"))
            } else {
                let mut next = cur_node.clone();
                next.node_token = new_tok.to_string();
                after_rotate = Some(next);
                Ok(json!({ "rotated": true }))
            }
        }
        "unpair" => {
            trigger_unpair = true;
            Ok(json!({ "unpaired": true }))
        }
        other => Err(anyhow!("Unsupported RPC method: {other}")),
    };

    let rpc_res = match outcome {
        Ok(val) => RpcResponse {
            id: rpc_req.id,
            ok: true,
            result: Some(val),
            error: None,
        },
        Err(err) => RpcResponse {
            id: rpc_req.id,
            ok: false,
            result: None,
            error: Some(err.to_string()),
        },
    };
    post_rpc_result(&http, &cur_node, &rpc_res).await;

    if let Some(next_cfg) = after_rotate {
        let cfg_c = cfg.clone();
        let ns_c = Arc::clone(&node_state);
        let rn_c = Arc::clone(&reconnect_notify);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let reload_vec = !should_skip_launchd(false, &cfg_c.config_dir);
            let _ = save_node_config(&cfg_c, &next_cfg);
            let _ = render_node_vector_config(&cfg_c, &next_cfg, reload_vec).await;
            *ns_c.write().await = next_cfg;
            rn_c.notify_waiters();
        });
    } else if trigger_unpair {
        let skip = should_skip_launchd(false, &cfg.config_dir);
        let _ = leave_hub(&cfg, skip).await;
        stopped.store(true, Ordering::SeqCst);
        reconnect_notify.notify_one();
    }
}

pub async fn run_node_agent(
    http: reqwest::Client,
    cfg: AppConfig,
    store: MonitorStore,
) -> Result<()> {
    let initial = cfg.load_node_config().ok_or_else(|| {
        anyhow!(
            "Node mode is not configured ({} missing). Run `mhm join --hub <URL> --token <TOKEN>` first.",
            cfg.node_env_file.display()
        )
    })?;

    tracing::info!(
        "[mac-host-monitor][node-agent] started (node={}, hub={}, listeningPorts=none)",
        initial.node_name,
        initial.hub_url
    );

    let node_state = Arc::new(RwLock::new(initial));
    let services_state = Arc::new(RwLock::new((Vec::<ServiceStatusSnapshot>::new(), 0i64)));
    let stopped = Arc::new(AtomicBool::new(false));
    let reconnect_notify = Arc::new(Notify::new());
    let collector = LocalCollector::new();
    collector.start(cfg.clone(), store.clone());

    // Initial service probe & telemetry push
    let cur_name = node_state.read().await.node_name.clone();
    let _ = refresh_local_services(&http, &cfg, &store, &cur_name, &services_state).await;
    {
        let cur = node_state.read().await.clone();
        push_telemetry(&http, &cfg, &cur, &collector, &services_state).await;
    }

    // 30s local service probe loop
    let svc_task = {
        let h = http.clone();
        let c = cfg.clone();
        let st = store.clone();
        let ns = Arc::clone(&node_state);
        let ss = Arc::clone(&services_state);
        let stop_f = Arc::clone(&stopped);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(30));
            ticker.tick().await;
            while !stop_f.load(Ordering::SeqCst) {
                ticker.tick().await;
                if stop_f.load(Ordering::SeqCst) {
                    break;
                }
                let name = ns.read().await.node_name.clone();
                let _ = refresh_local_services(&h, &c, &st, &name, &ss).await;
            }
        })
    };

    // 3s telemetry push loop
    let tel_task = {
        let h = http.clone();
        let c = cfg.clone();
        let col = Arc::clone(&collector);
        let ns = Arc::clone(&node_state);
        let ss = Arc::clone(&services_state);
        let stop_f = Arc::clone(&stopped);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(3));
            ticker.tick().await;
            while !stop_f.load(Ordering::SeqCst) {
                ticker.tick().await;
                if stop_f.load(Ordering::SeqCst) {
                    break;
                }
                let cur = ns.read().await.clone();
                push_telemetry(&h, &c, &cur, &col, &ss).await;
            }
        })
    };

    // Signal shutdown watcher
    let sig_stop = Arc::clone(&stopped);
    let sig_notify = Arc::clone(&reconnect_notify);
    let sig_task = tokio::spawn(async move {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        #[cfg(unix)]
        let term = async {
            if let Ok(mut s) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                s.recv().await;
            }
        };
        #[cfg(not(unix))]
        let term = std::future::pending::<()>();
        tokio::select! {
            _ = ctrl_c => {},
            _ = term => {},
        }
        sig_stop.store(true, Ordering::SeqCst);
        sig_notify.notify_waiters();
    });

    // Resilient outbound SSE RPC stream loop
    let mut backoff_ms = 1500u64;
    while !stopped.load(Ordering::SeqCst) {
        let cur = node_state.read().await.clone();
        let req = build_hub_headers(
            &cur,
            http.get(format!("{}/api/node/rpc/stream", cur.hub_url))
                .header("Accept", "text/event-stream"),
        );

        let connect_res = tokio::select! {
            r = req.send() => Some(r),
            _ = reconnect_notify.notified() => None,
        };

        let mut rotated_early = false;
        if let Some(Ok(resp)) = connect_res {
            if resp.status().is_success() {
                backoff_ms = 1500;
                let mut stream = resp.bytes_stream();
                let mut buf = String::new();
                while !stopped.load(Ordering::SeqCst) {
                    let next = tokio::select! {
                        chunk = stream.next() => Some(chunk),
                        _ = reconnect_notify.notified() => {
                            rotated_early = true;
                            None
                        }
                    };
                    let Some(Some(Ok(bytes))) = next else {
                        break;
                    };
                    buf.push_str(&String::from_utf8_lossy(&bytes));
                    while let Some(sep) = buf.find("\n\n") {
                        let frame = buf[..sep].to_string();
                        buf.drain(..sep + 2);
                        if frame.starts_with(':') || !frame.contains("event: rpc") {
                            continue;
                        }
                        if let Some(data_line) = frame.lines().find(|l| l.starts_with("data:")) {
                            let raw_json = data_line[5..].trim();
                            if let Ok(rpc_req) = serde_json::from_str::<RpcRequest>(raw_json) {
                                if !rpc_req.id.is_empty() && !rpc_req.method.is_empty() {
                                    tokio::spawn(dispatch_rpc(
                                        http.clone(),
                                        cfg.clone(),
                                        store.clone(),
                                        Arc::clone(&collector),
                                        Arc::clone(&node_state),
                                        Arc::clone(&services_state),
                                        Arc::clone(&stopped),
                                        Arc::clone(&reconnect_notify),
                                        rpc_req,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }

        if stopped.load(Ordering::SeqCst) {
            break;
        }
        if rotated_early {
            backoff_ms = 200;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {},
            _ = reconnect_notify.notified() => {},
        }
        backoff_ms = ((backoff_ms as f64) * 1.5).round().min(15_000.0) as u64;
    }

    sig_task.abort();
    svc_task.abort();
    tel_task.abort();
    collector.stop();
    Ok(())
}
