use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

use crate::config::{should_skip_launchd, AppConfig, NodeRoleConfig};
use crate::deploy::job::remove_updater_job;
use crate::deploy::launchd;
use crate::deploy::paths::DeployPaths;
use crate::deploy::plist::{
    write_node_plist, LABEL_BESZEL_AGENT, LABEL_BESZEL_HUB, LABEL_NODE, LABEL_VICTORIALOGS,
    LABEL_WATCHDOG, LABEL_WEB,
};
use crate::deploy::vector::{
    classify_join_vector_status, retarget_managed_vector_configs, VectorFileError,
    VectorRetargetIntent, VectorSetupStatus,
};
use crate::host::system::collect_local_machine_meta;
use crate::hub_client::apply_cf_access_headers;
use crate::util::write_file_atomic;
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
    pub vector_status: VectorSetupStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vector_errors: Vec<VectorFileError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaveHubResult {
    pub left: bool,
    pub previous_node: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmanaged_warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vector_errors: Vec<VectorFileError>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_hub_services_stopped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_hint: Option<String>,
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

    let paths = DeployPaths::from_home();
    let mut node_plist = String::new();
    let skip_ld = should_skip_launchd(opts.skip_launchd, &cfg.config_dir);
    let vec_report = retarget_managed_vector_configs(
        cfg,
        &paths,
        VectorRetargetIntent::JoinHub(&node_cfg),
        &[],
        opts.skip_launchd,
    )
    .await;
    let vec_status = classify_join_vector_status(&vec_report, skip_ld);
    let vector_configured = matches!(vec_status, VectorSetupStatus::Configured);
    if !skip_ld {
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
        vector_status: vec_status,
        vector_errors: vec_report.errors,
    })
}

pub async fn leave_hub(cfg: &AppConfig, skip_launchd: bool) -> Result<LeaveHubResult> {
    leave_hub_with_paths(cfg, &DeployPaths::from_home(), skip_launchd).await
}

pub(crate) async fn leave_hub_with_paths(
    cfg: &AppConfig,
    paths: &DeployPaths,
    skip_launchd: bool,
) -> Result<LeaveHubResult> {
    let prev = cfg.load_node_config();
    let old_hub_url = prev.as_ref().map(|p| p.hub_url.clone());

    // Delete node.env FIRST; if removal fails (other than NotFound), abort cleanly before
    // mutating Vector or launchd so the user can fix permissions and retry.
    match std::fs::remove_file(&cfg.node_env_file) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(anyhow!("删除 {} 失败：{err}", cfg.node_env_file.display()));
        }
    }

    let hints: Vec<&str> = old_hub_url.as_deref().into_iter().collect();
    let skip_ld = should_skip_launchd(skip_launchd, &cfg.config_dir);
    let mut vec_report = retarget_managed_vector_configs(
        cfg,
        paths,
        VectorRetargetIntent::LeaveToLocal,
        &hints,
        skip_launchd,
    )
    .await;
    let mut local_hub_services_stopped = false;
    if !skip_ld {
        // Unload any lingering updater job before unloading local.monitor.node, because on
        // remote unpair this runs inside the node-agent process itself.
        remove_updater_job(&cfg.data_dir).await;
        let plist_path = paths.plist_path(LABEL_NODE);
        match std::fs::remove_file(&plist_path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => vec_report.errors.push(VectorFileError {
                file: format!("{LABEL_NODE}.plist"),
                error: err.to_string(),
            }),
        }
        launchd::bootout_and_wait(LABEL_NODE, 20, Duration::from_millis(150)).await;
        if vec_report.has_local_vl && paths.plist_path(LABEL_VICTORIALOGS).exists() {
            let st = launchd::print_status(LABEL_VICTORIALOGS, Duration::from_millis(2000)).await;
            if st.pid.is_none() {
                local_hub_services_stopped = true;
            }
        }
    }
    let restart_hint = local_hub_services_stopped.then(|| "./scripts/manage.sh start".to_string());
    Ok(LeaveHubResult {
        left: true,
        previous_node: prev.map(|p| p.node_name),
        unmanaged_warnings: vec_report.unmanaged_with_old_url,
        vector_errors: vec_report.errors,
        local_hub_services_stopped,
        restart_hint,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use crate::deploy::vector::NODE_VECTOR_HEADER;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn leave_aborts_before_touching_vector_when_node_env_cannot_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let paths = DeployPaths::for_test(dir.path());
        std::fs::create_dir_all(&cfg.config_dir).unwrap();
        std::fs::write(
            &cfg.node_env_file,
            "MONITOR_HUB_URL=https://hub.example.com\nMONITOR_NODE_ID=n1\nMONITOR_NODE_NAME=sub\nMONITOR_NODE_TOKEN=tok\n",
        )
        .unwrap();
        let vec_content = format!("{NODE_VECTOR_HEADER}\nsinks: {{}}\n");
        std::fs::write(cfg.vector_config_file(), &vec_content).unwrap();

        // Make config dir read-only so deleting node.env fails
        std::fs::set_permissions(&cfg.config_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let res = leave_hub_with_paths(&cfg, &paths, true).await;
        std::fs::set_permissions(&cfg.config_dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        let err = res.expect_err("leave must fail when node.env cannot be removed");
        assert!(err.to_string().contains("node.env"));
        assert!(cfg.node_env_file.exists());
        assert_eq!(
            std::fs::read_to_string(cfg.vector_config_file()).unwrap(),
            vec_content
        );
    }
}
