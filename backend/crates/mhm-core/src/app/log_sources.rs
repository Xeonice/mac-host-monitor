use anyhow::{anyhow, Result};
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;
use tokio::process::Command;

use crate::app::context::AppContext;
use crate::app::error::{AppError, AppResult};
use crate::app::hosts::{resolve_host, HostTarget};
use crate::app::nodes::{call_readonly_node_rpc, list_managed_hosts};
use crate::config::{expand_home, should_skip_launchd, AppConfig};
use crate::deploy::launchd;
use crate::deploy::plist::LABEL_VECTOR;
use crate::deploy::vector::{
    build_http_sink_config, is_managed_dropin_file, resolve_vector_target, LEVEL_CLASSIFY_VRL,
    MANAGED_DROPIN_HEADER_PREFIX,
};
use crate::logs::{list_log_hosts, list_log_services};
use crate::models::{LogHostStat, LogServiceStat};
use crate::util::{
    allocate_stable_id, find_binary, list_yaml_files, slugify_alnum, write_file_atomic,
    StableIdSpec,
};

static NON_SLUG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9_]+").unwrap());

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogSourceDropin {
    pub file: String,
    pub full_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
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

fn sanitize_log_slug_opt(raw: &str, max_len: usize) -> Option<String> {
    slugify_alnum(&raw.to_lowercase(), &NON_SLUG_RE, '_', max_len)
}

fn parse_vrl_service_assignment(vrl: &str) -> Option<String> {
    for line in vrl.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix(".service") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rhs) = rest.strip_prefix('=') else {
            continue;
        };
        let rhs = rhs.trim();
        if let Ok(decoded) = serde_json::from_str::<String>(rhs) {
            let clean = decoded.trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
        if let Some(inner) = rhs.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
            let clean = inner.trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

/// Identifies the owning service name of a `vector.d/*.yaml` file from its content.
/// Checks VRL `.service = "..."` assignments first (compatible with all managed and user files),
/// then falls back to the managed `cli-<slug>.yaml` filename stem for legacy files.
fn extract_service_from_dropin(raw: &str, parsed: &Value, file_name: &str) -> Option<String> {
    if let Some(transforms) = parsed.get("transforms").and_then(|v| v.as_object()) {
        for tr in transforms.values() {
            if let Some(src) = tr.get("source").and_then(|v| v.as_str()) {
                if let Some(svc) = parse_vrl_service_assignment(src) {
                    return Some(svc);
                }
            }
        }
    }
    if is_managed_dropin_file(file_name, raw) {
        return managed_slug_from_filename(file_name);
    }
    None
}

fn managed_slug_from_filename(file_name: &str) -> Option<String> {
    file_name
        .strip_prefix("cli-")
        .and_then(|s| s.strip_suffix(".yaml").or_else(|| s.strip_suffix(".yml")))
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn collect_yaml_component_names(parsed: &Value, out: &mut HashSet<String>) {
    for section in ["sources", "transforms", "sinks"] {
        if let Some(obj) = parsed.get(section).and_then(|v| v.as_object()) {
            for k in obj.keys() {
                out.insert(k.clone());
            }
        }
    }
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

pub async fn list_log_sources_for_host(ctx: &AppContext, host: Option<&str>) -> AppResult<Value> {
    match resolve_host(ctx, host)? {
        HostTarget::Local => Ok(json!({
            "host": ctx.config.local_host_name(),
            "sources": list_log_sources(&ctx.config),
        })),
        HostTarget::Paired(paired) => {
            let mut res =
                call_readonly_node_rpc(ctx, &paired.id, "list_log_sources", json!({})).await?;
            if let Some(obj) = res.as_object_mut() {
                obj.entry("host".to_string())
                    .or_insert_with(|| json!(paired.name));
            }
            Ok(res)
        }
        HostTarget::Beszel(b) => Err(AppError::beszel_unsupported(&b.name, "日志源管理")),
    }
}

pub fn list_log_sources(cfg: &AppConfig) -> Vec<LogSourceDropin> {
    let dir = cfg.vector_d_dir();
    list_yaml_files(&dir)
        .into_iter()
        .map(|(file, full)| {
            let mut paths = Vec::new();
            let mut service = None;
            if let Ok(raw) = std::fs::read_to_string(&full) {
                if let Ok(parsed) = serde_yaml::from_str::<Value>(&raw) {
                    service = extract_service_from_dropin(&raw, &parsed, &file);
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
                service,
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
    let vec_d = cfg.vector_d_dir();
    std::fs::create_dir_all(&vec_d)?;

    // Scan existing vector.d files to reuse the slug if this service already exists,
    // and avoid colliding with any other file slug or Vector component name.
    let mut existing_slug: Option<String> = None;
    let mut taken_slugs: HashSet<String> = HashSet::new();
    let mut taken_components: HashSet<String> = HashSet::new();

    for (file_name, full_path) in list_yaml_files(&vec_d) {
        let Ok(raw) = std::fs::read_to_string(&full_path) else {
            continue;
        };
        let parsed = serde_yaml::from_str::<Value>(&raw).unwrap_or(Value::Null);
        let file_service = extract_service_from_dropin(&raw, &parsed, &file_name);
        let managed = is_managed_dropin_file(&file_name, &raw);
        let slug_opt = managed_slug_from_filename(&file_name);

        if managed && file_service.as_deref() == Some(svc) {
            if existing_slug.is_none() {
                existing_slug = slug_opt.clone();
            }
            continue;
        }
        if let Some(s) = slug_opt {
            taken_slugs.insert(s);
        }
        collect_yaml_component_names(&parsed, &mut taken_components);
    }

    let identity_key = format!("log_source\0{svc}");
    let id_spec = StableIdSpec {
        sep: '_',
        empty_prefix: "svc",
        max_len: 40,
        sanitize: sanitize_log_slug_opt,
    };
    let slug = allocate_stable_id(
        &id_spec,
        None,
        svc,
        &identity_key,
        existing_slug.as_deref(),
        |cand| {
            taken_slugs.contains(cand)
                || taken_components.contains(&format!("cli_src_{cand}"))
                || taken_components.contains(&format!("cli_norm_{cand}"))
                || taken_components.contains(&format!("cli_vl_{cand}"))
        },
    );

    let target_file = vec_d.join(format!("cli-{slug}.yaml"));
    let prev_content = std::fs::read_to_string(&target_file).ok();
    let prev_mode = std::fs::metadata(&target_file)
        .ok()
        .map(|m| m.permissions().mode() & 0o777);

    let resolved_target = resolve_vector_target(cfg);
    let node_cfg = resolved_target.node_config();
    let sink = build_http_sink_config(cfg, node_cfg, vec![format!("cli_norm_{slug}")]);

    let svc_json = serde_json::to_string(svc).unwrap_or_else(|_| "\"svc\"".into());
    let host_name = node_cfg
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
    let query = service_or_slug.trim();
    let vec_d = cfg.vector_d_dir();

    // 1. Primary lookup: match by `.service` declared inside managed `cli-*.yaml` content.
    let mut matched_file: Option<PathBuf> = None;
    let mut legacy_slug_match: Option<PathBuf> = None;
    let fallback_slug = sanitize_log_slug_opt(query, 40);

    for (file_name, full_path) in list_yaml_files(&vec_d) {
        let Ok(raw) = std::fs::read_to_string(&full_path) else {
            continue;
        };
        if !is_managed_dropin_file(&file_name, &raw) {
            continue;
        }
        let parsed = serde_yaml::from_str::<Value>(&raw).unwrap_or(Value::Null);
        let content_svc = extract_service_from_dropin(&raw, &parsed, &file_name);
        if content_svc.as_deref() == Some(query) {
            matched_file = Some(full_path);
            break;
        }
        if legacy_slug_match.is_none() {
            if let Some(slug) = managed_slug_from_filename(&file_name) {
                if slug == query {
                    legacy_slug_match = Some(full_path);
                }
            }
        }
    }

    let Some(target_file) = matched_file.or(legacy_slug_match) else {
        let hint_slug = fallback_slug.unwrap_or_else(|| "svc".to_string());
        return Ok(RemoveLogSourceResult {
            deleted: false,
            file: vec_d
                .join(format!("cli-{hint_slug}.yaml"))
                .to_string_lossy()
                .into_owned(),
            reloaded: None,
            reason: Some("未找到该 CLI/MCP 管理的日志源配置文件".to_string()),
        });
    };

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
    fn sanitize_log_slug_opt_normalizes_and_bounds() {
        assert_eq!(
            sanitize_log_slug_opt("My API / v2!", 40).as_deref(),
            Some("my_api_v2")
        );
        assert_eq!(sanitize_log_slug_opt("___", 40), None);
        assert_eq!(
            sanitize_log_slug_opt(&"a".repeat(60), 40).unwrap().len(),
            40
        );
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
        assert_eq!(list[0].service.as_deref(), Some("demo-api"));
        let item_json = serde_json::to_value(&list[0]).unwrap();
        assert_eq!(item_json["service"], "demo-api");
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

    #[tokio::test]
    async fn chinese_and_similar_log_source_names_never_collide_and_delete_by_service() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::create_dir_all(&cfg.config_dir).unwrap();

        // 1. Two pure-Chinese service names get distinct deterministic files & components
        let zh1 = add_log_source_with_vector_bin(&cfg, "订单服务", "/tmp/order/*.log", false, None)
            .await
            .unwrap();
        let zh2 = add_log_source_with_vector_bin(&cfg, "支付服务", "/tmp/pay/*.log", false, None)
            .await
            .unwrap();
        assert_ne!(zh1.file, zh2.file);

        // Updating "订单服务" reuses the exact same file (idempotent update)
        let zh1_upd =
            add_log_source_with_vector_bin(&cfg, "订单服务", "/tmp/order-v2/*.log", false, None)
                .await
                .unwrap();
        assert_eq!(zh1_upd.file, zh1.file);

        // 2. Similar names `my-api` and `my_api` do NOT overwrite each other
        let dash = add_log_source_with_vector_bin(&cfg, "my-api", "/tmp/dash/*.log", false, None)
            .await
            .unwrap();
        let under = add_log_source_with_vector_bin(&cfg, "my_api", "/tmp/under/*.log", false, None)
            .await
            .unwrap();
        assert_ne!(dash.file, under.file);

        // List returns all 4 with their exact `service` names
        let listed = list_log_sources(&cfg);
        assert_eq!(listed.len(), 4);
        let listed_svcs: HashSet<&str> = listed
            .iter()
            .filter_map(|item| item.service.as_deref())
            .collect();
        assert_eq!(
            listed_svcs,
            HashSet::from(["订单服务", "支付服务", "my-api", "my_api"])
        );

        // Deleting `my_api` removes ONLY `my_api`'s file, leaving `my-api` intact!
        let rm_under = remove_log_source(&cfg, "my_api", false).await.unwrap();
        assert!(rm_under.deleted);
        assert_eq!(rm_under.file, under.file);
        assert!(PathBuf::from(&dash.file).exists());
        assert!(!PathBuf::from(&under.file).exists());

        // Deleting "支付服务" removes ONLY "支付服务", leaving "订单服务" intact!
        let rm_zh2 = remove_log_source(&cfg, "支付服务", false).await.unwrap();
        assert!(rm_zh2.deleted);
        assert_eq!(rm_zh2.file, zh2.file);
        assert!(PathBuf::from(&zh1.file).exists());
        assert!(!PathBuf::from(&zh2.file).exists());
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
    async fn retarget_managed_vector_configs_updates_managed_and_preserves_user_files() {
        use crate::deploy::paths::DeployPaths;
        use crate::deploy::vector::{retarget_managed_vector_configs, VectorRetargetIntent};

        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let paths = DeployPaths::for_test(dir.path());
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
            b"# User custom sink\nsinks:\n  my_sink:\n    uri: https://hub.example.com/api/node/logs/ingest\n    auth:\n      strategy: bearer\n      token: old_tok_abc\n";
        std::fs::write(&user_custom_path, user_custom_bytes).unwrap();

        let user_cli_named_path = cfg.config_dir.join("vector.d/cli-manual.yaml");
        let user_cli_named_bytes =
            b"# Hand-written by user\nsinks:\n  my_sink:\n    auth:\n      strategy: bearer\n      token: old_tok_abc\n";
        std::fs::write(&user_cli_named_path, user_cli_named_bytes).unwrap();

        let mut next_node = cfg.load_node_config().unwrap();
        next_node.node_token = "new_tok_xyz".to_string();
        let report = retarget_managed_vector_configs(
            &cfg,
            &paths,
            VectorRetargetIntent::SyncHub(&next_node),
            &["https://hub.example.com"],
            true,
        )
        .await;
        assert_eq!(report.dropins_updated, 1);
        assert_eq!(
            report.unmanaged_with_old_url,
            vec!["vector.d/custom.yaml".to_string()]
        );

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
