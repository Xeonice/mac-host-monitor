use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

use crate::config::{detect_docker_socket, should_skip_launchd, AppConfig, NodeRoleConfig};
use crate::deploy::launchd;
use crate::deploy::paths::DeployPaths;
use crate::deploy::plist::{
    vector_plist, write_node_plist, write_plist, LABEL_BESZEL_AGENT, LABEL_BESZEL_HUB, LABEL_NODE,
    LABEL_VECTOR, LABEL_VICTORIALOGS, LABEL_WATCHDOG, LABEL_WEB,
};
use crate::deploy::vector::write_vector_config;
use crate::host::system::collect_local_machine_meta;
use crate::hub_client::apply_cf_access_headers;
use crate::util::{find_binary, write_file_atomic};
use crate::version::{get_build_meta, get_runtime_mhm_bin};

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

pub fn save_node_config(cfg: &AppConfig, node: &NodeRoleConfig) -> Result<()> {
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
    write_file_atomic(&cfg.node_env_file, content.as_bytes(), Some(0o600))
}

pub async fn render_node_vector_config(
    cfg: &AppConfig,
    node: &NodeRoleConfig,
    reload: bool,
) -> Result<bool> {
    let Some(vector_bin) = find_binary("vector") else {
        return Ok(false);
    };
    let paths = DeployPaths::from_home();
    let main_yaml = cfg.vector_config_file();
    let backup_yaml = cfg.config_dir.join("vector.hub.yaml");
    if main_yaml.exists() && !backup_yaml.exists() {
        if let Ok(existing) = std::fs::read_to_string(&main_yaml) {
            if !existing.contains("/api/node/logs/ingest") {
                let _ = write_file_atomic(&backup_yaml, existing.as_bytes(), Some(0o644));
            }
        }
    }
    let sock = detect_docker_socket();
    write_vector_config(cfg, &paths, sock.as_deref(), Some(node), true)?;

    if !reload || should_skip_launchd(false, &cfg.config_dir) {
        return Ok(true);
    }

    std::fs::create_dir_all(&paths.log_dir)?;
    std::fs::create_dir_all(&paths.launch_agents_dir)?;
    let plist_path = paths.plist_path(LABEL_VECTOR);
    write_plist(&plist_path, &vector_plist(cfg, &paths, &vector_bin))?;
    launchd::reload_plist(LABEL_VECTOR, &plist_path).await?;
    Ok(true)
}

async fn install_node_launch_agent(cfg: &AppConfig) -> Result<String> {
    let paths = DeployPaths::from_home();
    let runtime_bin = get_runtime_mhm_bin(&cfg.data_dir);
    let mhm_bin = if runtime_bin.exists() {
        runtime_bin
    } else {
        std::env::current_exe()?
    };
    let plist_path = write_node_plist(cfg, &paths, &mhm_bin)?;
    launchd::reload_plist(LABEL_NODE, &plist_path).await?;
    Ok(plist_path.to_string_lossy().into_owned())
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

    let meta = collect_local_machine_meta().await;
    let desired_name = opts
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| cfg.local_host_name());
    let build = get_build_meta(&cfg.data_dir);

    let req = apply_cf_access_headers(
        http.post(format!("{hub_url}/api/nodes/pair/complete"))
            .timeout(Duration::from_secs(12))
            .header("Content-Type", "application/json")
            .json(&json!({
                "token": token,
                "name": desired_name,
                "chip": meta.chip,
                "osVersion": meta.os_version,
                "arch": meta.arch,
                "coreCount": meta.core_count,
                "memoryGb": meta.memory_gb,
                "lanIp": meta.lan_ip,
                "tailscaleIp": meta.tailscale_ip,
                "agentVersion": build.tag,
                "agentCommit": build.commit,
                "agentBuiltAt": build.built_at,
            })),
        opts.cf_client_id.as_deref(),
        opts.cf_client_secret.as_deref(),
    );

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
                LABEL_WEB,
                LABEL_VICTORIALOGS,
                LABEL_BESZEL_HUB,
                LABEL_BESZEL_AGENT,
                LABEL_WATCHDOG,
            ] {
                launchd::bootout_and_wait(lbl, 20, Duration::from_millis(150)).await;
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
        let plist_path = DeployPaths::from_home().plist_path(LABEL_NODE);
        let _ = std::fs::remove_file(plist_path);
        let main_yaml = cfg.vector_config_file();
        let backup_yaml = cfg.config_dir.join("vector.hub.yaml");
        if backup_yaml.exists() {
            let _ = std::fs::copy(&backup_yaml, &main_yaml);
            let _ = std::fs::remove_file(&backup_yaml);
            let _ = launchd::kickstart_ok(LABEL_VECTOR).await;
        }
        launchd::bootout_and_wait(LABEL_NODE, 20, Duration::from_millis(150)).await;
    }
    LeaveHubResult {
        left: true,
        previous_node: prev.map(|p| p.node_name),
    }
}
