use anyhow::{anyhow, Result};
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;
use tokio::process::Command;

use crate::app::context::AppContext;
use crate::app::hosts::{try_resolve_host, HostTarget};
use crate::app::nodes::{call_readonly_node_rpc, list_managed_hosts};
use crate::config::{expand_home, should_skip_launchd, AppConfig};
use crate::deploy::launchd;
use crate::deploy::plist::LABEL_VECTOR;
use crate::deploy::vector::{
    build_http_sink_config, LEVEL_CLASSIFY_VRL, MANAGED_DROPIN_HEADER_PREFIX,
};
use crate::logs::{list_log_hosts, list_log_services};
use crate::models::{LogHostStat, LogServiceStat};
use crate::util::{find_binary, list_yaml_files, slugify, write_file_atomic};

static NON_SLUG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9_]+").unwrap());

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogSourceDropin {
    pub file: String,
    pub full_path: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddLogSourceResult {
    pub service: String,
    pub path: String,
    pub file: String,
    pub validated: bool,
    pub reloaded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoveLogSourceResult {
    pub deleted: bool,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reloaded: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogHostsAndServices {
    pub since: String,
    pub host: String,
    pub hosts: Vec<LogHostStat>,
    pub services: Vec<LogServiceStat>,
}

pub fn safe_slug(raw: &str) -> String {
    slugify(&raw.to_lowercase(), &NON_SLUG_RE, '_', 40).unwrap_or_else(|| "svc".to_string())
}

async fn reload_vector_if_needed(cfg: &AppConfig, reload: bool) -> bool {
    if reload && !should_skip_launchd(false, &cfg.config_dir) {
        launchd::kickstart_ok(LABEL_VECTOR).await
    } else {
        false
    }
}

fn rollback_log_source_file(path: &Path, prev: Option<&str>, prev_mode: Option<u32>) {
    if let Some(content) = prev {
        let _ = write_file_atomic(path, content.as_bytes(), prev_mode);
    } else {
        let _ = std::fs::remove_file(path);
    }
}

pub async fn list_log_sources_for_host(ctx: &AppContext, host: Option<&str>) -> Result<Value> {
    if let Some(HostTarget::Paired(paired)) = try_resolve_host(ctx, host) {
        return call_readonly_node_rpc(ctx, &paired.id, "list_log_sources", json!({})).await;
    }
    Ok(json!({
        "host": ctx.config.local_host_name(),
        "sources": list_log_sources(&ctx.config),
    }))
}

pub fn list_log_sources(cfg: &AppConfig) -> Vec<LogSourceDropin> {
    let dir = cfg.vector_d_dir();
    list_yaml_files(&dir)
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
            LogSourceDropin {
                file,
                full_path: full.to_string_lossy().into_owned(),
                paths,
            }
        })
        .collect()
}

pub async fn add_log_source(
    cfg: &AppConfig,
    service: &str,
    log_path: &str,
    reload: bool,
) -> Result<AddLogSourceResult> {
    add_log_source_with_vector_bin(cfg, service, log_path, reload, find_binary("vector")).await
}

async fn add_log_source_with_vector_bin(
    cfg: &AppConfig,
    service: &str,
    log_path: &str,
    reload: bool,
    vector_bin: Option<PathBuf>,
) -> Result<AddLogSourceResult> {
    let svc = service.trim();
    if svc.is_empty() {
        return Err(anyhow!("service 名称不能为空"));
    }
    let raw_path = log_path.trim();
    if raw_path.is_empty() {
        return Err(anyhow!("日志文件路径不能为空"));
    }
    let expanded = expand_home(raw_path).to_string_lossy().into_owned();
    let slug = safe_slug(svc);
    let vec_d = cfg.vector_d_dir();
    std::fs::create_dir_all(&vec_d)?;
    let target_file = vec_d.join(format!("cli-{slug}.yaml"));
    let prev_content = std::fs::read_to_string(&target_file).ok();
    let prev_mode = std::fs::metadata(&target_file)
        .ok()
        .map(|m| m.permissions().mode() & 0o777);

    let node_cfg = cfg.load_node_config();
    let sink = build_http_sink_config(cfg, node_cfg.as_ref(), vec![format!("cli_norm_{slug}")]);

    let svc_json = serde_json::to_string(svc).unwrap_or_else(|_| "\"svc\"".into());
    let host_name = node_cfg
        .as_ref()
        .map(|n| n.node_name.clone())
        .unwrap_or_else(|| cfg.local_host_name());
    let host_json = serde_json::to_string(&host_name).unwrap_or_else(|_| "\"host\"".into());
    let remap_src = format!(
        ".source_type = \"host\"\n.service = {svc_json}\n.host = {host_json}\n{LEVEL_CLASSIFY_VRL}"
    );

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
                "source": remap_src,
            }
        },
        "sinks": {
            format!("cli_vl_{slug}"): sink,
        }
    });

    let rendered = format!(
        "{MANAGED_DROPIN_HEADER_PREFIX} ({})\n{}",
        Utc::now().to_rfc3339(),
        serde_yaml::to_string(&doc)?
    );
    let mode = if node_cfg.is_some() { 0o600 } else { 0o644 };
    write_file_atomic(&target_file, rendered.as_bytes(), Some(mode))?;

    let base_vector_yaml = cfg.vector_config_file();
    let mut validated = false;
    if let Some(vbin) = vector_bin {
        if base_vector_yaml.exists() {
            let out = tokio::time::timeout(
                Duration::from_secs(10),
                Command::new(vbin)
                    .args([
                        "validate",
                        "--no-environment",
                        "--config-yaml",
                        &base_vector_yaml.to_string_lossy(),
                        "--config-dir",
                        &vec_d.to_string_lossy(),
                    ])
                    .output(),
            )
            .await;
            let err_msg = match out {
                Ok(Ok(o)) if o.status.success() => {
                    validated = true;
                    None
                }
                Ok(Ok(o)) => {
                    let detail = String::from_utf8_lossy(&o.stderr);
                    let detail = if detail.trim().is_empty() {
                        String::from_utf8_lossy(&o.stdout).trim().to_string()
                    } else {
                        detail.trim().to_string()
                    };
                    Some(format!("vector validate 失败（已自动回滚）：{detail}"))
                }
                Ok(Err(e)) => Some(format!("vector validate 执行失败（已自动回滚）：{e}")),
                Err(_) => Some("vector validate 超时（已自动回滚）".to_string()),
            };
            if let Some(msg) = err_msg {
                rollback_log_source_file(&target_file, prev_content.as_deref(), prev_mode);
                return Err(anyhow!(msg));
            }
        }
    }

    let reloaded = reload_vector_if_needed(cfg, reload).await;

    Ok(AddLogSourceResult {
        service: svc.to_string(),
        path: expanded,
        file: target_file.to_string_lossy().into_owned(),
        validated,
        reloaded,
    })
}

pub async fn remove_log_source(
    cfg: &AppConfig,
    service_or_slug: &str,
    reload: bool,
) -> Result<RemoveLogSourceResult> {
    let slug = safe_slug(service_or_slug);
    let target_file = cfg.vector_d_dir().join(format!("cli-{slug}.yaml"));
    if !target_file.exists() {
        return Ok(RemoveLogSourceResult {
            deleted: false,
            file: target_file.to_string_lossy().into_owned(),
            reloaded: None,
            reason: Some("未找到该 CLI/MCP 管理的日志源配置文件".to_string()),
        });
    }
    std::fs::remove_file(&target_file)?;
    let reloaded = reload_vector_if_needed(cfg, reload).await;
    Ok(RemoveLogSourceResult {
        deleted: true,
        file: target_file.to_string_lossy().into_owned(),
        reloaded: Some(reloaded),
        reason: None,
    })
}

pub async fn list_log_hosts_and_services(
    ctx: &AppContext,
    since: &str,
    host: Option<&str>,
) -> LogHostsAndServices {
    let known: Vec<String> = list_managed_hosts(ctx)
        .await
        .into_iter()
        .map(|h| h.name)
        .collect();
    let (services, hosts) = tokio::join!(
        list_log_services(&ctx.http, &ctx.config, since, host),
        list_log_hosts(&ctx.http, &ctx.config, since, &known)
    );
    LogHostsAndServices {
        since: since.to_string(),
        host: host.unwrap_or("all").to_string(),
        hosts,
        services,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;

    #[test]
    fn safe_slug_normalizes_and_bounds() {
        assert_eq!(safe_slug("My API / v2!"), "my_api_v2");
        assert_eq!(safe_slug("___"), "svc");
        assert_eq!(safe_slug(&"a".repeat(60)).len(), 40);
    }

    #[tokio::test]
    async fn log_source_add_list_remove_isolated() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::create_dir_all(&cfg.config_dir).unwrap();

        let added = add_log_source(&cfg, "demo-api", "~/logs/demo/*.log", false)
            .await
            .unwrap();
        assert_eq!(added.service, "demo-api");
        assert!(!added.reloaded);
        let added_json = serde_json::to_value(&added).unwrap();
        assert_eq!(added_json["service"], "demo-api");
        assert!(added_json.get("path").is_some());
        assert!(added_json.get("file").is_some());
        assert!(added_json.get("validated").is_some());
        assert_eq!(added_json["reloaded"], false);

        let list = list_log_sources(&cfg);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].file, "cli-demo_api.yaml");
        let item_json = serde_json::to_value(&list[0]).unwrap();
        assert!(item_json.get("fullPath").is_some());
        assert!(item_json.get("paths").is_some());

        let removed = remove_log_source(&cfg, "demo-api", false).await.unwrap();
        assert!(removed.deleted);
        let removed_json = serde_json::to_value(&removed).unwrap();
        assert_eq!(removed_json["deleted"], true);
        assert!(removed_json.get("reloaded").is_some());
        assert!(
            removed_json.get("reason").is_none(),
            "reason must be omitted when deleted=true"
        );
        assert!(list_log_sources(&cfg).is_empty());

        let missing = remove_log_source(&cfg, "nope", false).await.unwrap();
        assert!(!missing.deleted);
        let missing_json = serde_json::to_value(&missing).unwrap();
        assert_eq!(missing_json["deleted"], false);
        assert!(
            missing_json.get("reloaded").is_none(),
            "reloaded must be omitted when deleted=false"
        );
        assert!(missing_json.get("reason").is_some());
    }

    #[test]
    fn log_hosts_and_services_serializes_exact_field_names() {
        let payload = LogHostsAndServices {
            since: "24h".into(),
            host: "all".into(),
            hosts: vec![LogHostStat {
                host: "mac-mini".into(),
                count: 42,
            }],
            services: vec![LogServiceStat {
                service: "ingress".into(),
                source_type: "k8s".into(),
                count: 15,
            }],
        };
        let v = serde_json::to_value(&payload).unwrap();
        assert_eq!(v["since"], "24h");
        assert_eq!(v["host"], "all");
        assert_eq!(v["hosts"][0]["host"], "mac-mini");
        assert_eq!(v["services"][0]["source_type"], "k8s");
        assert!(v["services"][0].get("sourceType").is_none());
    }

    #[tokio::test]
    async fn log_source_node_mode_sets_0600_and_rolls_back_on_validation_failures() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::create_dir_all(cfg.config_dir.join("vector.d")).unwrap();
        std::fs::write(cfg.config_dir.join("vector.yaml"), "sources: {}\n").unwrap();
        std::fs::write(
            &cfg.node_env_file,
            "MONITOR_HUB_URL=http://127.0.0.1:8096\nMONITOR_NODE_ID=n1\nMONITOR_NODE_NAME=sub-mac\nMONITOR_NODE_TOKEN=secret-tok\n",
        )
        .unwrap();

        // 1. Node mode creates file with 0600 permissions
        let added =
            add_log_source_with_vector_bin(&cfg, "worker-api", "/tmp/worker.log", false, None)
                .await
                .unwrap();
        let file_path = PathBuf::from(&added.file);
        let mode = std::fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let original_content = std::fs::read_to_string(&file_path).unwrap();

        // 2. Failing fake vector script rolls back to original content
        let fail_script = dir.path().join("fake-vector-fail.sh");
        std::fs::write(
            &fail_script,
            "#!/bin/sh\necho 'invalid yaml config' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&fail_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let err = add_log_source_with_vector_bin(
            &cfg,
            "worker-api",
            "/tmp/changed.log",
            false,
            Some(fail_script),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("vector validate 失败"));
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            original_content
        );

        // 3. Unstartable vector binary also rolls back to original content
        let missing_bin = dir.path().join("does-not-exist-vector");
        let err2 = add_log_source_with_vector_bin(
            &cfg,
            "worker-api",
            "/tmp/changed-again.log",
            false,
            Some(missing_bin),
        )
        .await
        .unwrap_err();
        assert!(err2.to_string().contains("vector validate 执行失败"));
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            original_content
        );
    }

    #[tokio::test]
    async fn rotate_managed_dropin_tokens_updates_managed_and_preserves_user_files() {
        use crate::deploy::vector::rotate_managed_dropin_tokens;

        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::create_dir_all(cfg.config_dir.join("vector.d")).unwrap();
        std::fs::write(
            &cfg.node_env_file,
            "MONITOR_HUB_URL=https://hub.example.com\nMONITOR_NODE_ID=n1\nMONITOR_NODE_NAME=sub-mac\nMONITOR_NODE_TOKEN=old_tok_abc\n",
        )
        .unwrap();

        // Create a managed drop-in via add_log_source
        let added = add_log_source(&cfg, "worker-api", "/tmp/worker.log", false)
            .await
            .unwrap();
        let managed_path = PathBuf::from(&added.file);

        // Create two user-authored files (one even named cli-*.yaml without managed header)
        let user_custom_path = cfg.config_dir.join("vector.d/custom.yaml");
        let user_custom_bytes =
            b"# User custom sink\nsinks:\n  my_sink:\n    auth:\n      strategy: bearer\n      token: old_tok_abc\n";
        std::fs::write(&user_custom_path, user_custom_bytes).unwrap();

        let user_cli_named_path = cfg.config_dir.join("vector.d/cli-manual.yaml");
        let user_cli_named_bytes =
            b"# Hand-written by user\nsinks:\n  my_sink:\n    auth:\n      strategy: bearer\n      token: old_tok_abc\n";
        std::fs::write(&user_cli_named_path, user_cli_named_bytes).unwrap();

        let updated = rotate_managed_dropin_tokens(&cfg, "new_tok_xyz").unwrap();
        assert_eq!(updated, 1);

        // Managed file has updated token and 0600 permissions
        let raw_managed = std::fs::read_to_string(&managed_path).unwrap();
        assert!(raw_managed.starts_with(MANAGED_DROPIN_HEADER_PREFIX));
        let parsed: serde_yaml::Value = serde_yaml::from_str(&raw_managed).unwrap();
        assert_eq!(
            parsed["sinks"]["cli_vl_worker_api"]["auth"]["token"].as_str(),
            Some("new_tok_xyz")
        );
        let mode = std::fs::metadata(&managed_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        // Both user files remain byte-for-byte identical
        assert_eq!(std::fs::read(&user_custom_path).unwrap(), user_custom_bytes);
        assert_eq!(
            std::fs::read(&user_cli_named_path).unwrap(),
            user_cli_named_bytes
        );
    }
}
