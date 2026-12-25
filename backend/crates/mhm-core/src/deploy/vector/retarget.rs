use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::config::{detect_docker_socket, should_skip_launchd, AppConfig, NodeRoleConfig};
use crate::deploy::launchd;
use crate::deploy::paths::DeployPaths;
use crate::deploy::plist::{vector_plist, write_plist, LABEL_VECTOR, LABEL_VICTORIALOGS};
use crate::deploy::vector::hub_uri::{
    apply_hub_main_vector_uri, collect_old_local_vl_origins, sync_hub_main_vector_uri,
};
use crate::deploy::vector::{
    extract_docker_socket_from_yaml, is_managed_dropin_file, is_managed_node_vector_raw,
    replace_managed_sinks_section, resolve_vector_target, write_vector_config,
    ResolvedVectorTarget,
};
use crate::util::{find_binary, list_yaml_files, write_file_atomic};

/// Single retarget intent combining operation + destination so invalid combinations
/// (such as `Join` + Local or `Leave` + Hub) are unrepresentable at compile time:
/// - `JoinHub`: fresh pair (`mhm join`), regenerates managed node config and loads Vector plist.
/// - `SyncHub`: `mhm deploy sync-vector-sinks`, `manage.sh restart`, or `rotate_token` while paired.
/// - `SyncLocal`: `mhm deploy sync-vector-sinks` or `manage.sh restart` while unpaired;
///   NEVER deletes `vector.yaml`, stops Vector, or removes `local.monitor.vector.plist`.
/// - `LeaveToLocal`: `mhm leave` or remote `unpair`; restores Hub backup or removes managed node
///   `vector.yaml`, stopping Vector ONLY when no local VL exists and `vector.yaml` was managed-node or missing.
#[derive(Debug, Clone)]
pub enum VectorRetargetIntent<'a> {
    JoinHub(&'a NodeRoleConfig),
    SyncHub(&'a NodeRoleConfig),
    SyncLocal,
    LeaveToLocal,
}

impl<'a> VectorRetargetIntent<'a> {
    fn node_config(&self) -> Option<&'a NodeRoleConfig> {
        match self {
            Self::JoinHub(n) | Self::SyncHub(n) => Some(n),
            Self::SyncLocal | Self::LeaveToLocal => None,
        }
    }

    fn is_hub(&self) -> bool {
        self.node_config().is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VectorFileError {
    pub file: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VectorSetupStatus {
    Configured,
    VectorMissing,
    LaunchdFailed { reason: String },
    UserManaged { file: String },
    Error { file: String, reason: String },
}

#[derive(Debug, Clone, Default)]
pub struct VectorRetargetReport {
    pub target_is_hub: bool,
    pub main_updated: bool,
    pub main_removed: bool,
    pub main_points_to_target: bool,
    pub main_user_managed: bool,
    pub dropins_updated: usize,
    pub unmanaged_with_old_url: Vec<String>,
    pub warnings: Vec<String>,
    pub errors: Vec<VectorFileError>,
    pub vector_installed: bool,
    pub vector_reloaded: bool,
    pub vector_stopped: bool,
    pub has_local_vl: bool,
}

enum MainVectorKind {
    Missing,
    Unreadable(String),
    ManagedNode(String),
    HubToBackup(String),
    UserAuthored(String),
}

fn classify_main_vector(main_yaml: &Path, backup_yaml: &Path) -> MainVectorKind {
    match std::fs::read_to_string(main_yaml) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => MainVectorKind::Missing,
        Err(err) => MainVectorKind::Unreadable(err.to_string()),
        Ok(raw) => {
            if is_managed_node_vector_raw(&raw) {
                MainVectorKind::ManagedNode(raw)
            } else if !backup_yaml.exists() && !raw.contains("/api/node/logs/ingest") {
                MainVectorKind::HubToBackup(raw)
            } else {
                MainVectorKind::UserAuthored(raw)
            }
        }
    }
}

fn record_unmanaged_if_matches(
    rel_name: &str,
    raw: &str,
    old_hints: &[&str],
    out: &mut Vec<String>,
) {
    if old_hints.iter().any(|h| !h.is_empty() && raw.contains(*h))
        && !out.iter().any(|existing| existing == rel_name)
    {
        out.push(rel_name.to_string());
    }
}

fn record_vector_err(errors: &mut Vec<VectorFileError>, file: &str, err: impl std::fmt::Display) {
    errors.push(VectorFileError {
        file: file.to_string(),
        error: err.to_string(),
    });
}

fn sinks_contain_hub_ingest(raw: &str, hub_url: &str) -> bool {
    let expected = format!("{}/api/node/logs/ingest", hub_url.trim_end_matches('/'));
    let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(raw) else {
        return false;
    };
    let Some(sinks) = doc.get("sinks").and_then(|v| v.as_mapping()) else {
        return false;
    };
    sinks.values().any(|sink| {
        sink.get("uri")
            .and_then(|v| v.as_str())
            .map(|u| u.trim().trim_end_matches('/'))
            == Some(expected.as_str())
    })
}

fn has_local_victorialogs(paths: &DeployPaths, backup_yaml: &Path) -> bool {
    paths.plist_path(LABEL_VICTORIALOGS).exists() || backup_yaml.exists()
}

pub fn user_managed_hub_warning(hub_url: &str) -> String {
    format!(
        "vector.yaml 为用户自定义配置，未自动修改，日志不会自动发往当前 Hub（{}）；可手动将其中的地址和令牌改为新 Hub，或移走该文件后执行 mhm deploy sync-vector-sinks",
        hub_url.trim_end_matches('/')
    )
}

fn resolve_docker_socket_for_regen(
    detected: Option<std::path::PathBuf>,
    existing_raw: Option<&str>,
) -> Option<std::path::PathBuf> {
    detected.or_else(|| existing_raw.and_then(extract_docker_socket_from_yaml))
}

fn write_main_vector_preserving_docker(
    cfg: &AppConfig,
    paths: &DeployPaths,
    node: Option<&NodeRoleConfig>,
    existing_raw: Option<&str>,
    report: &mut VectorRetargetReport,
) {
    let sock = resolve_docker_socket_for_regen(detect_docker_socket(), existing_raw);
    match write_vector_config(cfg, paths, sock.as_deref(), node, true) {
        Ok(_) => {
            report.main_updated = true;
            report.main_points_to_target = true;
        }
        Err(err) => {
            record_vector_err(&mut report.errors, "vector.yaml", err);
        }
    }
}

/// Handles `vector.yaml` when retargeting to a parent Hub:
/// - Missing -> generate.
/// - ManagedNode -> full regen on `JoinHub` (preserving existing `docker_host`), sinks-only replace on `SyncHub`
///   (falling back to full regen only if the managed file is unparseable or fails post-splice validation).
/// - HubToBackup -> write `vector.hub.yaml` first; ONLY generate `vector.yaml` if backup succeeded.
/// - UserAuthored -> never modify; warn on `SyncHub` if sinks don't include this Hub's ingest URL.
/// - Unreadable -> never modify; record error.
fn retarget_main_to_hub(
    cfg: &AppConfig,
    paths: &DeployPaths,
    node: &NodeRoleConfig,
    is_join: bool,
    active_hints: &[&str],
    report: &mut VectorRetargetReport,
) {
    let main_yaml = cfg.vector_config_file();
    let backup_yaml = cfg.config_dir.join("vector.hub.yaml");

    match classify_main_vector(&main_yaml, &backup_yaml) {
        MainVectorKind::Missing => {
            write_main_vector_preserving_docker(cfg, paths, Some(node), None, report);
        }
        MainVectorKind::Unreadable(err) => {
            record_vector_err(&mut report.errors, "vector.yaml", err);
        }
        MainVectorKind::ManagedNode(raw) => {
            if is_join {
                write_main_vector_preserving_docker(cfg, paths, Some(node), Some(&raw), report);
            } else {
                match replace_managed_sinks_section(cfg, &main_yaml, Some(node)) {
                    Ok(changed) => {
                        report.main_updated = changed;
                        report.main_points_to_target = true;
                    }
                    Err(_) => {
                        write_main_vector_preserving_docker(
                            cfg,
                            paths,
                            Some(node),
                            Some(&raw),
                            report,
                        );
                    }
                }
            }
        }
        MainVectorKind::HubToBackup(raw) => {
            if let Err(err) = write_file_atomic(&backup_yaml, raw.as_bytes(), Some(0o644)) {
                record_vector_err(&mut report.errors, "vector.hub.yaml", err);
                return;
            }
            write_main_vector_preserving_docker(cfg, paths, Some(node), Some(&raw), report);
        }
        MainVectorKind::UserAuthored(raw) => {
            report.main_user_managed = true;
            record_unmanaged_if_matches(
                "vector.yaml",
                &raw,
                active_hints,
                &mut report.unmanaged_with_old_url,
            );
            if !is_join && !sinks_contain_hub_ingest(&raw, &node.hub_url) {
                report
                    .warnings
                    .push(user_managed_hub_warning(&node.hub_url));
            }
        }
    }
}

/// Handles `vector.yaml` when synchronizing an unpaired machine (`SyncLocal`):
/// - Missing: restore backup or regenerate if local VL exists; no-op otherwise.
/// - Residual ManagedNode: restore backup or regenerate (preserving `docker_host`) if local VL exists;
///   otherwise leave untouched and warn user to run `mhm leave`.
/// - HubToBackup / UserAuthored: surgically update loopback `victorialogs` URI (or warn).
/// - Unreadable: leave untouched and record error.
///
/// NEVER stops Vector or deletes `local.monitor.vector.plist`.
fn retarget_main_to_local_on_sync(
    cfg: &AppConfig,
    paths: &DeployPaths,
    report: &mut VectorRetargetReport,
) {
    let main_yaml = cfg.vector_config_file();
    let backup_yaml = cfg.config_dir.join("vector.hub.yaml");
    let has_local_vl = has_local_victorialogs(paths, &backup_yaml);
    report.has_local_vl = has_local_vl;

    match classify_main_vector(&main_yaml, &backup_yaml) {
        MainVectorKind::Unreadable(err) => {
            record_vector_err(&mut report.errors, "vector.yaml", err);
        }
        MainVectorKind::Missing => {
            if has_local_vl {
                restore_or_regen_hub_main(cfg, paths, &main_yaml, &backup_yaml, None, report);
            }
        }
        MainVectorKind::ManagedNode(raw) => {
            if has_local_vl {
                restore_or_regen_hub_main(cfg, paths, &main_yaml, &backup_yaml, Some(&raw), report);
            } else {
                report.warnings.push(
                    "vector.yaml 仍是残留的子节点配置（仍指向旧 Hub），未自动修改；可执行 mhm leave 清理"
                        .to_string(),
                );
            }
        }
        MainVectorKind::HubToBackup(raw) | MainVectorKind::UserAuthored(raw) => {
            let sync_out = apply_hub_main_vector_uri(cfg, &raw);
            report.main_updated = sync_out.updated;
            report.warnings.extend(sync_out.warnings);
            report.errors.extend(sync_out.errors);
        }
    }
}

/// Handles `vector.yaml` when leaving a Hub (`LeaveToLocal`).
/// Returns `true` iff Vector should be stopped and `local.monitor.vector.plist` removed
/// (ONLY when there is no local VL and `vector.yaml` was managed-node or already absent).
fn retarget_main_to_local_on_leave(
    cfg: &AppConfig,
    paths: &DeployPaths,
    active_hints: &[&str],
    report: &mut VectorRetargetReport,
) -> bool {
    let main_yaml = cfg.vector_config_file();
    let backup_yaml = cfg.config_dir.join("vector.hub.yaml");
    let has_local_vl = has_local_victorialogs(paths, &backup_yaml);
    report.has_local_vl = has_local_vl;

    match classify_main_vector(&main_yaml, &backup_yaml) {
        MainVectorKind::Unreadable(err) => {
            record_vector_err(&mut report.errors, "vector.yaml", err);
            false
        }
        MainVectorKind::Missing => {
            if has_local_vl {
                restore_or_regen_hub_main(cfg, paths, &main_yaml, &backup_yaml, None, report);
                false
            } else {
                true
            }
        }
        MainVectorKind::ManagedNode(raw) => {
            if has_local_vl {
                restore_or_regen_hub_main(cfg, paths, &main_yaml, &backup_yaml, Some(&raw), report);
                false
            } else {
                match std::fs::remove_file(&main_yaml) {
                    Ok(()) => report.main_removed = true,
                    Err(err) => record_vector_err(&mut report.errors, "vector.yaml", err),
                }
                true
            }
        }
        MainVectorKind::HubToBackup(raw) | MainVectorKind::UserAuthored(raw) => {
            report.main_user_managed = true;
            record_unmanaged_if_matches(
                "vector.yaml",
                &raw,
                active_hints,
                &mut report.unmanaged_with_old_url,
            );
            false
        }
    }
}

fn restore_or_regen_hub_main(
    cfg: &AppConfig,
    paths: &DeployPaths,
    main_yaml: &Path,
    backup_yaml: &Path,
    existing_raw: Option<&str>,
    report: &mut VectorRetargetReport,
) {
    if backup_yaml.exists() {
        match std::fs::read(backup_yaml).and_then(|bytes| {
            write_file_atomic(main_yaml, &bytes, Some(0o644)).map_err(std::io::Error::other)
        }) {
            Ok(()) => {
                let _ = std::fs::remove_file(backup_yaml);
                report.main_updated = true;
                report.main_points_to_target = true;
                let sync_out = sync_hub_main_vector_uri(cfg);
                report.warnings.extend(sync_out.warnings);
                report.errors.extend(sync_out.errors);
            }
            Err(err) => record_vector_err(&mut report.errors, "vector.yaml", err),
        }
    } else {
        write_main_vector_preserving_docker(cfg, paths, None, existing_raw, report);
    }
}

fn retarget_dropins(
    cfg: &AppConfig,
    node_opt: Option<&NodeRoleConfig>,
    active_hints: &[&str],
    report: &mut VectorRetargetReport,
) {
    for (name, path) in list_yaml_files(&cfg.vector_d_dir()) {
        let rel = format!("vector.d/{name}");
        let raw = match std::fs::read_to_string(&path) {
            Ok(r) => r,
            Err(err) => {
                if name.starts_with("cli-") {
                    record_vector_err(&mut report.errors, &rel, err);
                }
                continue;
            }
        };
        if is_managed_dropin_file(&name, &raw) {
            match replace_managed_sinks_section(cfg, &path, node_opt) {
                Ok(true) => report.dropins_updated += 1,
                Ok(false) => {}
                Err(err) => record_vector_err(&mut report.errors, &rel, err),
            }
        } else {
            record_unmanaged_if_matches(
                &rel,
                &raw,
                active_hints,
                &mut report.unmanaged_with_old_url,
            );
        }
    }
}

async fn apply_vector_launchd(
    cfg: &AppConfig,
    paths: &DeployPaths,
    target_is_hub: bool,
    stop_vector_on_leave: bool,
    vector_bin: Option<&Path>,
    report: &mut VectorRetargetReport,
) {
    if target_is_hub {
        let has_main_error = report
            .errors
            .iter()
            .any(|e| e.file == "vector.yaml" || e.file == "vector.hub.yaml");
        if report.main_user_managed || has_main_error {
            return;
        }
        let Some(vbin) = vector_bin else {
            return;
        };
        let reload_res: Result<()> = async {
            std::fs::create_dir_all(&paths.log_dir)?;
            std::fs::create_dir_all(&paths.launch_agents_dir)?;
            let plist_path = paths.plist_path(LABEL_VECTOR);
            write_plist(&plist_path, &vector_plist(cfg, paths, vbin))?;
            launchd::reload_plist(LABEL_VECTOR, &plist_path).await?;
            Ok(())
        }
        .await;
        match reload_res {
            Ok(()) => report.vector_reloaded = true,
            Err(err) => {
                record_vector_err(&mut report.errors, &format!("{LABEL_VECTOR}.plist"), err)
            }
        }
    } else if stop_vector_on_leave {
        launchd::bootout_and_wait(LABEL_VECTOR, 20, std::time::Duration::from_millis(150)).await;
        let plist_path = paths.plist_path(LABEL_VECTOR);
        if plist_path.exists() {
            if let Err(err) = std::fs::remove_file(&plist_path) {
                record_vector_err(&mut report.errors, &format!("{LABEL_VECTOR}.plist"), err);
            }
        }
        report.vector_stopped = true;
    } else if report.main_updated || report.dropins_updated > 0 {
        report.vector_reloaded = launchd::kickstart_ok(LABEL_VECTOR).await;
    }
}

/// Classifies the final Vector setup outcome for `mhm join` from a `VectorRetargetReport`.
pub fn classify_join_vector_status(
    report: &VectorRetargetReport,
    skip_ld: bool,
) -> VectorSetupStatus {
    if let Some(err) = report
        .errors
        .iter()
        .find(|e| e.file == "vector.yaml" || e.file == "vector.hub.yaml")
    {
        return VectorSetupStatus::Error {
            file: err.file.clone(),
            reason: err.error.clone(),
        };
    }
    if report.main_user_managed {
        return VectorSetupStatus::UserManaged {
            file: "vector.yaml".to_string(),
        };
    }
    if !report.vector_installed {
        return VectorSetupStatus::VectorMissing;
    }
    if !skip_ld && !report.vector_reloaded {
        let reason = report
            .errors
            .iter()
            .find(|e| e.file == format!("{LABEL_VECTOR}.plist"))
            .map(|e| e.error.clone())
            .unwrap_or_else(|| "launchctl 加载失败".to_string());
        return VectorSetupStatus::LaunchdFailed { reason };
    }
    if report.main_points_to_target {
        VectorSetupStatus::Configured
    } else {
        VectorSetupStatus::Error {
            file: "vector.yaml".to_string(),
            reason: "未能确认 vector.yaml 已指向当前 Hub".to_string(),
        }
    }
}

/// Unified retargeter for all managed Vector configs (`vector.yaml` + `vector.d/cli-*.yaml`).
///
/// Shared by `mhm join`, `mhm leave`, remote unpair, token rotation, and `mhm deploy sync-vector-sinks`:
/// - Never aborts remaining files if one file fails; records every failure in `report.errors`.
/// - Only modifies files carrying our managed headers (or backs up a Hub `vector.yaml` before rewriting).
/// - Leaves all user-authored files untouched and lists any containing `old_url_hints` in
///   `report.unmanaged_with_old_url`.
/// - Only `VectorRetargetIntent::LeaveToLocal` ever deletes `vector.yaml`, stops Vector, or removes
///   its plist, and only when no local VictoriaLogs exists and `vector.yaml` was managed-node or missing.
pub async fn retarget_managed_vector_configs(
    cfg: &AppConfig,
    paths: &DeployPaths,
    intent: VectorRetargetIntent<'_>,
    old_url_hints: &[&str],
    skip_launchd: bool,
) -> VectorRetargetReport {
    let mut report = VectorRetargetReport {
        target_is_hub: intent.is_hub(),
        ..Default::default()
    };
    let active_hints: Vec<&str> = old_url_hints
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let skip_ld = should_skip_launchd(skip_launchd, &cfg.config_dir);
    let vector_bin = find_binary("vector");
    report.vector_installed = vector_bin.is_some();

    let mut stop_vector_on_leave = false;
    match &intent {
        VectorRetargetIntent::JoinHub(node) => {
            retarget_main_to_hub(cfg, paths, node, true, &active_hints, &mut report);
        }
        VectorRetargetIntent::SyncHub(node) => {
            retarget_main_to_hub(cfg, paths, node, false, &active_hints, &mut report);
        }
        VectorRetargetIntent::SyncLocal => {
            retarget_main_to_local_on_sync(cfg, paths, &mut report);
        }
        VectorRetargetIntent::LeaveToLocal => {
            stop_vector_on_leave =
                retarget_main_to_local_on_leave(cfg, paths, &active_hints, &mut report);
        }
    }

    retarget_dropins(cfg, intent.node_config(), &active_hints, &mut report);

    if !skip_ld {
        apply_vector_launchd(
            cfg,
            paths,
            intent.is_hub(),
            stop_vector_on_leave,
            vector_bin.as_deref(),
            &mut report,
        )
        .await;
    }

    report
}

/// Synchronizes Vector sinks according to the single `resolve_vector_target(cfg)` decision,
/// preparing old-URL hints and delegating once to `retarget_managed_vector_configs`.
pub async fn sync_vector_sinks(
    cfg: &AppConfig,
    paths: &DeployPaths,
    skip_launchd: bool,
) -> VectorRetargetReport {
    match resolve_vector_target(cfg) {
        ResolvedVectorTarget::Hub(node) => {
            retarget_managed_vector_configs(
                cfg,
                paths,
                VectorRetargetIntent::SyncHub(&node),
                &[],
                skip_launchd,
            )
            .await
        }
        ResolvedVectorTarget::LocalVictoriaLogs => {
            let old_origins = collect_old_local_vl_origins(cfg);
            let hint_refs: Vec<&str> = old_origins.iter().map(String::as_str).collect();
            retarget_managed_vector_configs(
                cfg,
                paths,
                VectorRetargetIntent::SyncLocal,
                &hint_refs,
                skip_launchd,
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use crate::deploy::vector::{MANAGED_DROPIN_HEADER_PREFIX, NODE_VECTOR_HEADER};

    fn sample_node(with_cf: bool) -> NodeRoleConfig {
        NodeRoleConfig {
            hub_url: "https://hub.example.com".to_string(),
            node_id: "node-1".to_string(),
            node_name: "Studio & Lab \"A\"".to_string(),
            node_token: "mhm_node_secret_old_123".to_string(),
            cf_client_id: with_cf.then(|| "cf-id-123".to_string()),
            cf_client_secret: with_cf.then(|| "cf-secret-456".to_string()),
        }
    }

    #[tokio::test]
    async fn retarget_covers_join_rotate_and_leave_with_and_without_local_vl_and_error_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = test_config(dir.path());
        cfg.victoria_logs_url = "http://127.0.0.1:9428".into();
        let paths = DeployPaths::for_test(dir.path());
        std::fs::create_dir_all(cfg.vector_d_dir()).unwrap();
        std::fs::create_dir_all(&paths.launch_agents_dir).unwrap();

        let initial_hub_yaml = "# Custom Hub vector.yaml\nsinks:\n  victorialogs:\n    type: http\n    uri: http://127.0.0.1:9428/insert/jsonline\n";
        std::fs::write(cfg.vector_config_file(), initial_hub_yaml).unwrap();

        let dropin_path = cfg.vector_d_dir().join("cli-app_api.yaml");
        let initial_dropin = format!(
            "{MANAGED_DROPIN_HEADER_PREFIX} (test)\nsinks:\n  cli_vl_app_api:\n    type: http\n    inputs:\n      - cli_norm_app_api\n    uri: http://127.0.0.1:9428/insert/jsonline\nsources:\n  cli_src_app_api:\n    type: file\n    include:\n      - /var/log/app-api/*.log\ntransforms:\n  cli_norm_app_api:\n    type: remap\n    inputs:\n      - cli_src_app_api\n    source: |\n      .service = \"app-api\"\n"
        );
        std::fs::write(&dropin_path, &initial_dropin).unwrap();

        // A corrupted managed drop-in must report an error without blocking other managed files
        let broken_dropin = cfg.vector_d_dir().join("cli-broken.yaml");
        std::fs::write(
            &broken_dropin,
            format!("{MANAGED_DROPIN_HEADER_PREFIX} (broken)\nsinks: [\n"),
        )
        .unwrap();

        let user_dropin_path = cfg.vector_d_dir().join("user-extra.yaml");
        let user_dropin_bytes = b"# User file\nsinks:\n  my_hub:\n    uri: https://hub.example.com/api/node/logs/ingest\n";
        std::fs::write(&user_dropin_path, user_dropin_bytes).unwrap();

        // 1. Join Hub -> backs up Hub vector.yaml, updates valid drop-in, reports error for broken drop-in
        let node = sample_node(true);
        let r_join = retarget_managed_vector_configs(
            &cfg,
            &paths,
            VectorRetargetIntent::JoinHub(&node),
            &[],
            true,
        )
        .await;
        assert!(r_join.main_updated);
        assert!(r_join.main_points_to_target);
        assert_eq!(r_join.dropins_updated, 1);
        assert_eq!(r_join.errors.len(), 1);
        assert_eq!(r_join.errors[0].file, "vector.d/cli-broken.yaml");
        assert!(cfg.config_dir.join("vector.hub.yaml").exists());
        assert!(std::fs::read_to_string(&dropin_path)
            .unwrap()
            .contains(&node.node_token));

        // 2. While joined, node.env exists -> sync_vector_sinks MUST keep pointing to parent Hub & keep backup
        std::fs::write(
            &cfg.node_env_file,
            format!(
                "MONITOR_HUB_URL={}\nMONITOR_NODE_ID={}\nMONITOR_NODE_NAME={}\nMONITOR_NODE_TOKEN={}\nMONITOR_CF_CLIENT_ID=cf-id-123\nMONITOR_CF_CLIENT_SECRET=cf-secret-456\n",
                node.hub_url, node.node_id, node.node_name, node.node_token
            ),
        )
        .unwrap();
        let r_sync_while_joined = sync_vector_sinks(&cfg, &paths, true).await;
        assert!(r_sync_while_joined.target_is_hub);
        assert!(
            !r_sync_while_joined.main_updated,
            "unchanged managed node vector.yaml must not be rewritten on sync"
        );
        assert!(r_sync_while_joined.main_points_to_target);
        assert!(cfg.config_dir.join("vector.hub.yaml").exists());
        assert!(std::fs::read_to_string(cfg.vector_config_file())
            .unwrap()
            .contains(&node.hub_url));
        assert!(std::fs::read_to_string(&dropin_path)
            .unwrap()
            .contains(&node.hub_url));

        // 3. Change VICTORIALOGS_HTTP while joined, then leave -> restored backup AND cli-*.yaml both use new VL port
        std::fs::remove_file(&cfg.node_env_file).unwrap();
        cfg.victoria_logs_url = "http://127.0.0.1:19428".into();
        let r_leave_vl = retarget_managed_vector_configs(
            &cfg,
            &paths,
            VectorRetargetIntent::LeaveToLocal,
            &[node.hub_url.as_str()],
            true,
        )
        .await;
        assert!(r_leave_vl.main_updated);
        assert!(!r_leave_vl.main_removed);
        assert_eq!(r_leave_vl.dropins_updated, 1);
        assert_eq!(
            r_leave_vl.unmanaged_with_old_url,
            vec!["vector.d/user-extra.yaml".to_string()]
        );
        assert!(!cfg.config_dir.join("vector.hub.yaml").exists());
        let restored_main = std::fs::read_to_string(cfg.vector_config_file()).unwrap();
        assert!(restored_main.contains("http://127.0.0.1:19428/insert/jsonline"));
        let dropin_after_leave = std::fs::read_to_string(&dropin_path).unwrap();
        assert!(dropin_after_leave.contains("http://127.0.0.1:19428/insert/jsonline"));
        assert!(!dropin_after_leave.contains("hub.example.com"));
        assert!(!dropin_after_leave.contains("mhm_node_secret"));
        assert!(!dropin_after_leave.contains("cf-id-123"));
        assert_eq!(std::fs::read(&user_dropin_path).unwrap(), user_dropin_bytes);

        // 4. Pure sub-node leave removes node vector.yaml
        std::fs::remove_file(cfg.vector_config_file()).unwrap();
        std::fs::remove_file(&broken_dropin).unwrap();
        let _ = retarget_managed_vector_configs(
            &cfg,
            &paths,
            VectorRetargetIntent::JoinHub(&node),
            &[],
            true,
        )
        .await;
        assert!(std::fs::read_to_string(cfg.vector_config_file())
            .unwrap()
            .starts_with(NODE_VECTOR_HEADER));
        let r_pure = retarget_managed_vector_configs(
            &cfg,
            &paths,
            VectorRetargetIntent::LeaveToLocal,
            &[node.hub_url.as_str()],
            true,
        )
        .await;
        assert!(r_pure.main_removed);
        assert!(!cfg.vector_config_file().exists());
        assert!(r_pure.errors.is_empty());
    }

    #[tokio::test]
    async fn sync_vector_sinks_warns_on_broken_yaml_renamed_sink_remote_sink_and_env_var() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = test_config(dir.path());
        cfg.victoria_logs_url = "http://127.0.0.1:19428".into();
        let paths = DeployPaths::for_test(dir.path());
        std::fs::create_dir_all(cfg.vector_d_dir()).unwrap();
        std::fs::create_dir_all(&paths.launch_agents_dir).unwrap();
        std::fs::write(paths.plist_path(LABEL_VICTORIALOGS), "<plist/>").unwrap();

        // 1. Broken YAML -> warns with file + parse error + target, file untouched
        let broken = "sinks:\n bad: [\n";
        std::fs::write(cfg.vector_config_file(), broken).unwrap();
        let r1 = sync_vector_sinks(&cfg, &paths, true).await;
        assert!(!r1.main_updated);
        assert_eq!(
            std::fs::read_to_string(cfg.vector_config_file()).unwrap(),
            broken
        );
        assert!(r1
            .warnings
            .iter()
            .any(|w| w.contains("vector.yaml") && w.contains("19428")));

        // 2. Renamed local VL sink (not named victorialogs) -> warns, file untouched
        let renamed =
            "sinks:\n  my_vl:\n    type: http\n    uri: http://127.0.0.1:9428/insert/jsonline\n";
        std::fs::write(cfg.vector_config_file(), renamed).unwrap();
        let r2 = sync_vector_sinks(&cfg, &paths, true).await;
        assert!(!r2.main_updated);
        assert_eq!(
            std::fs::read_to_string(cfg.vector_config_file()).unwrap(),
            renamed
        );
        assert!(r2
            .warnings
            .iter()
            .any(|w| w.contains("my_vl") && w.contains("9428") && w.contains("19428")));

        // 3. Remote victorialogs sink -> warns, file untouched
        let remote = "sinks:\n  victorialogs:\n    type: http\n    uri: http://10.9.8.7:9428/insert/jsonline\n";
        std::fs::write(cfg.vector_config_file(), remote).unwrap();
        let r3 = sync_vector_sinks(&cfg, &paths, true).await;
        assert!(!r3.main_updated);
        assert_eq!(
            std::fs::read_to_string(cfg.vector_config_file()).unwrap(),
            remote
        );
        assert!(r3
            .warnings
            .iter()
            .any(|w| w.contains("10.9.8.7:9428") && w.contains("19428")));

        // 4. Env var URI -> warns, file untouched
        let dyn_uri = "sinks:\n  victorialogs:\n    type: http\n    uri: \"${VL_URL}\"\n";
        std::fs::write(cfg.vector_config_file(), dyn_uri).unwrap();
        let r4 = sync_vector_sinks(&cfg, &paths, true).await;
        assert!(!r4.main_updated);
        assert_eq!(
            std::fs::read_to_string(cfg.vector_config_file()).unwrap(),
            dyn_uri
        );
        assert!(r4
            .warnings
            .iter()
            .any(|w| w.contains("${VL_URL}") && w.contains("19428")));

        // 5. CRLF + single quotes + comments -> replaces ONLY the URI literal byte-identically
        let crlf_yaml = "# comment 127.0.0.1:9428\r\nsinks:\r\n  victorialogs:\r\n    type: http\r\n    uri: 'http://127.0.0.1:9428/insert/jsonline?_msg_field=message'\r\n";
        std::fs::write(cfg.vector_config_file(), crlf_yaml).unwrap();
        let r5 = sync_vector_sinks(&cfg, &paths, true).await;
        assert!(r5.main_updated);
        assert!(r5.warnings.is_empty());
        assert_eq!(
            std::fs::read_to_string(cfg.vector_config_file()).unwrap(),
            crlf_yaml.replacen(
                "'http://127.0.0.1:9428/insert/jsonline?_msg_field=message'",
                "'http://127.0.0.1:19428/insert/jsonline?_msg_field=message'",
                1
            )
        );
    }

    #[tokio::test]
    async fn matrix_covers_every_vector_yaml_state_for_join_and_sync() {
        use std::os::unix::fs::PermissionsExt;

        let node1 = sample_node(false);
        let mut node2 = sample_node(true);
        node2.node_token = "mhm_node_secret_new_999".to_string();

        // Row 1: Missing -> generated on both Join and Sync
        for intent in [
            VectorRetargetIntent::JoinHub(&node1),
            VectorRetargetIntent::SyncHub(&node1),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let cfg = test_config(dir.path());
            let paths = DeployPaths::for_test(dir.path());
            let r = retarget_managed_vector_configs(&cfg, &paths, intent, &[], true).await;
            assert!(r.main_updated && r.main_points_to_target && r.errors.is_empty());
            assert!(std::fs::read_to_string(cfg.vector_config_file())
                .unwrap()
                .starts_with(NODE_VECTOR_HEADER));
        }

        // Row 2: ManagedNode (with docker_logs & custom comment):
        // - Sync with unchanged target: untouched, main_updated == false, main_points_to_target == true
        // - Sync with changed token: ONLY sinks: replaced, custom comment & docker_logs preserved byte-for-byte
        // - Join with changed token: full regen (custom comment gone), docker_logs + docker_host preserved
        // - Sync with broken YAML in managed node file: falls back to full regen
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg = test_config(dir.path());
            let paths = DeployPaths::for_test(dir.path());
            let custom_sock = Path::new("/tmp/offline-colima-test.sock");
            let mut rendered = crate::deploy::vector::render_vector_yaml(
                &cfg,
                &paths,
                Some(custom_sock),
                Some(&node1),
            );
            rendered = rendered.replacen(
                "\ndata_dir:",
                "\n# Custom user note inside managed file\ndata_dir:",
                1,
            );
            std::fs::create_dir_all(&cfg.config_dir).unwrap();
            std::fs::write(cfg.vector_config_file(), &rendered).unwrap();

            let r_same = retarget_managed_vector_configs(
                &cfg,
                &paths,
                VectorRetargetIntent::SyncHub(&node1),
                &[],
                true,
            )
            .await;
            assert!(!r_same.main_updated);
            assert!(r_same.main_points_to_target);
            assert_eq!(
                std::fs::read_to_string(cfg.vector_config_file()).unwrap(),
                rendered
            );

            let r_sync = retarget_managed_vector_configs(
                &cfg,
                &paths,
                VectorRetargetIntent::SyncHub(&node2),
                &[],
                true,
            )
            .await;
            assert!(r_sync.main_updated && r_sync.main_points_to_target);
            let after_sync = std::fs::read_to_string(cfg.vector_config_file()).unwrap();
            assert!(after_sync.contains("# Custom user note inside managed file"));
            assert!(after_sync.contains("unix:///tmp/offline-colima-test.sock"));
            assert!(after_sync.contains("mhm_node_secret_new_999"));
            assert!(after_sync.contains("CF-Access-Client-Id"));

            let r_join = retarget_managed_vector_configs(
                &cfg,
                &paths,
                VectorRetargetIntent::JoinHub(&node2),
                &[],
                true,
            )
            .await;
            assert!(r_join.main_updated && r_join.main_points_to_target);
            let after_join = std::fs::read_to_string(cfg.vector_config_file()).unwrap();
            assert!(!after_join.contains("# Custom user note inside managed file"));
            assert!(
                after_join.contains("docker_logs:"),
                "full regen on join must preserve docker_logs"
            );
            assert_eq!(
                resolve_docker_socket_for_regen(None, Some(&after_sync)),
                Some(std::path::PathBuf::from("/tmp/offline-colima-test.sock")),
                "when no live Docker socket is detected, regen must reuse existing docker_host"
            );

            // Broken managed node YAML on Sync -> full regen recovers cleanly
            std::fs::write(
                cfg.vector_config_file(),
                format!("{NODE_VECTOR_HEADER}\nsinks: [\n"),
            )
            .unwrap();
            let r_broken = retarget_managed_vector_configs(
                &cfg,
                &paths,
                VectorRetargetIntent::SyncHub(&node2),
                &[],
                true,
            )
            .await;
            assert!(
                r_broken.main_updated
                    && r_broken.main_points_to_target
                    && r_broken.errors.is_empty()
            );
            assert!(serde_yaml::from_str::<serde_yaml::Value>(
                &std::fs::read_to_string(cfg.vector_config_file()).unwrap()
            )
            .is_ok());
        }

        // Row 3: HubToBackup -> backup fails (config_dir read-only so vector.hub.yaml cannot be created) => original vector.yaml untouched!
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg = test_config(dir.path());
            let paths = DeployPaths::for_test(dir.path());
            std::fs::create_dir_all(&cfg.config_dir).unwrap();
            let orig = "# Hub config\nsinks:\n  victorialogs:\n    type: http\n    uri: http://127.0.0.1:9428/insert/jsonline\n";
            std::fs::write(cfg.vector_config_file(), orig).unwrap();
            std::fs::set_permissions(&cfg.config_dir, std::fs::Permissions::from_mode(0o555))
                .unwrap();
            let r = retarget_managed_vector_configs(
                &cfg,
                &paths,
                VectorRetargetIntent::JoinHub(&node1),
                &[],
                true,
            )
            .await;
            std::fs::set_permissions(&cfg.config_dir, std::fs::Permissions::from_mode(0o755))
                .unwrap();
            assert!(!r.main_updated && !r.main_points_to_target);
            assert!(r.errors.iter().any(|e| e.file == "vector.hub.yaml"));
            assert_eq!(
                std::fs::read_to_string(cfg.vector_config_file()).unwrap(),
                orig
            );
        }

        // Row 4: UserAuthored (targeting another Hub, OR non-managed with backup already present)
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg = test_config(dir.path());
            let paths = DeployPaths::for_test(dir.path());
            std::fs::create_dir_all(&cfg.config_dir).unwrap();
            let user_old_hub = "# Hand-written\nsinks:\n  custom:\n    type: http\n    uri: https://old-hub.example.com/api/node/logs/ingest\n";
            std::fs::write(cfg.vector_config_file(), user_old_hub).unwrap();

            let r_join = retarget_managed_vector_configs(
                &cfg,
                &paths,
                VectorRetargetIntent::JoinHub(&node1),
                &[],
                true,
            )
            .await;
            assert!(r_join.main_user_managed && !r_join.main_updated);
            assert_eq!(
                std::fs::read_to_string(cfg.vector_config_file()).unwrap(),
                user_old_hub
            );

            let r_sync_warn = retarget_managed_vector_configs(
                &cfg,
                &paths,
                VectorRetargetIntent::SyncHub(&node1),
                &[],
                true,
            )
            .await;
            assert!(r_sync_warn.main_user_managed);
            assert!(r_sync_warn
                .warnings
                .iter()
                .any(|w| w.contains("vector.yaml")));

            // When user file already targets current Hub ingest URL -> Sync emits NO warning
            let user_cur_hub = "# Hand-written\nsinks:\n  custom:\n    type: http\n    uri: https://hub.example.com/api/node/logs/ingest\n";
            std::fs::write(cfg.vector_config_file(), user_cur_hub).unwrap();
            let r_sync_ok = retarget_managed_vector_configs(
                &cfg,
                &paths,
                VectorRetargetIntent::SyncHub(&node1),
                &[],
                true,
            )
            .await;
            assert!(r_sync_ok.main_user_managed && r_sync_ok.warnings.is_empty());

            // Non-managed without /api/node/logs/ingest, but backup already exists -> untouched
            std::fs::write(cfg.config_dir.join("vector.hub.yaml"), "# old backup\n").unwrap();
            let user_plain = "# Hand-written plain\nsinks:\n  out:\n    type: console\n";
            std::fs::write(cfg.vector_config_file(), user_plain).unwrap();
            let r_bak = retarget_managed_vector_configs(
                &cfg,
                &paths,
                VectorRetargetIntent::JoinHub(&node1),
                &[],
                true,
            )
            .await;
            assert!(r_bak.main_user_managed && !r_bak.main_updated);
            assert_eq!(
                std::fs::read_to_string(cfg.vector_config_file()).unwrap(),
                user_plain
            );
        }

        // Row 5: Unreadable vector.yaml -> untouched & recorded in errors on Join, Sync, and Leave
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg = test_config(dir.path());
            let paths = DeployPaths::for_test(dir.path());
            std::fs::create_dir_all(&cfg.config_dir).unwrap();
            let secret_user = b"# Unreadable user file\n";
            std::fs::write(cfg.vector_config_file(), secret_user).unwrap();
            std::fs::set_permissions(
                cfg.vector_config_file(),
                std::fs::Permissions::from_mode(0o000),
            )
            .unwrap();

            for intent in [
                VectorRetargetIntent::JoinHub(&node1),
                VectorRetargetIntent::SyncHub(&node1),
                VectorRetargetIntent::SyncLocal,
                VectorRetargetIntent::LeaveToLocal,
            ] {
                let r = retarget_managed_vector_configs(&cfg, &paths, intent, &[], true).await;
                assert!(!r.main_updated && !r.main_removed);
                assert!(r.errors.iter().any(|e| e.file == "vector.yaml"));
            }

            std::fs::set_permissions(
                cfg.vector_config_file(),
                std::fs::Permissions::from_mode(0o644),
            )
            .unwrap();
            assert_eq!(
                std::fs::read(cfg.vector_config_file()).unwrap(),
                secret_user
            );
        }
    }

    #[tokio::test]
    async fn join_status_sync_never_stops_vector_and_leave_preserves_user_vector() {
        // classify_join_vector_status covers all 5 truthful outcomes
        assert_eq!(
            classify_join_vector_status(
                &VectorRetargetReport {
                    vector_installed: true,
                    main_points_to_target: true,
                    main_updated: false,
                    vector_reloaded: true,
                    ..Default::default()
                },
                false,
            ),
            VectorSetupStatus::Configured
        );
        assert_eq!(
            classify_join_vector_status(
                &VectorRetargetReport {
                    vector_installed: false,
                    main_points_to_target: true,
                    ..Default::default()
                },
                false,
            ),
            VectorSetupStatus::VectorMissing
        );
        assert_eq!(
            classify_join_vector_status(
                &VectorRetargetReport {
                    vector_installed: true,
                    main_points_to_target: true,
                    vector_reloaded: false,
                    errors: vec![VectorFileError {
                        file: format!("{LABEL_VECTOR}.plist"),
                        error: "bootstrap failed (exit 5)".into(),
                    }],
                    ..Default::default()
                },
                false,
            ),
            VectorSetupStatus::LaunchdFailed {
                reason: "bootstrap failed (exit 5)".into()
            }
        );
        assert_eq!(
            classify_join_vector_status(
                &VectorRetargetReport {
                    vector_installed: true,
                    main_user_managed: true,
                    ..Default::default()
                },
                false,
            ),
            VectorSetupStatus::UserManaged {
                file: "vector.yaml".into()
            }
        );
        assert_eq!(
            classify_join_vector_status(
                &VectorRetargetReport {
                    vector_installed: true,
                    errors: vec![VectorFileError {
                        file: "vector.hub.yaml".into(),
                        error: "permission denied".into(),
                    }],
                    ..Default::default()
                },
                false,
            ),
            VectorSetupStatus::Error {
                file: "vector.hub.yaml".into(),
                reason: "permission denied".into(),
            }
        );

        // Unpaired machine with NO local VL plist running sync_vector_sinks must NOT delete vector.yaml or stop Vector
        let dir3 = tempfile::tempdir().unwrap();
        let mut cfg3 = test_config(dir3.path());
        cfg3.victoria_logs_url = "http://10.9.8.7:9428".into();
        let paths3 = DeployPaths::for_test(dir3.path());
        std::fs::create_dir_all(&cfg3.config_dir).unwrap();
        std::fs::create_dir_all(&paths3.launch_agents_dir).unwrap();
        std::fs::write(paths3.plist_path(LABEL_VECTOR), "<plist/>").unwrap();
        let remote_yaml = format!("{NODE_VECTOR_HEADER}\nsinks:\n  victorialogs:\n    type: http\n    uri: http://10.9.8.7:9428/insert/jsonline\n");
        std::fs::write(cfg3.vector_config_file(), &remote_yaml).unwrap();

        let r3 = sync_vector_sinks(&cfg3, &paths3, true).await;
        assert!(!r3.vector_stopped && !r3.main_removed);
        assert!(paths3.plist_path(LABEL_VECTOR).exists());
        assert!(cfg3.vector_config_file().exists());

        // Pure sub-node leaving Hub with user-authored vector.yaml must NOT stop Vector or remove vector.yaml
        let dir4 = tempfile::tempdir().unwrap();
        let cfg4 = test_config(dir4.path());
        let paths4 = DeployPaths::for_test(dir4.path());
        std::fs::create_dir_all(&cfg4.config_dir).unwrap();
        std::fs::create_dir_all(&paths4.launch_agents_dir).unwrap();
        let user_yaml = "# User custom vector\nsinks:\n  my_hub:\n    uri: https://old-hub.example.com/api/node/logs/ingest\n";
        std::fs::write(cfg4.vector_config_file(), user_yaml).unwrap();
        let mut r4 = VectorRetargetReport::default();
        let should_stop_user = retarget_main_to_local_on_leave(
            &cfg4,
            &paths4,
            &["https://old-hub.example.com"],
            &mut r4,
        );
        assert!(!should_stop_user, "leave must NOT stop user-managed Vector");
        assert!(!r4.main_removed);
        assert_eq!(r4.unmanaged_with_old_url, vec!["vector.yaml".to_string()]);
        assert_eq!(
            std::fs::read_to_string(cfg4.vector_config_file()).unwrap(),
            user_yaml
        );

        // Contrast: managed node vector.yaml on pure sub-node leave DOES remove file and request Vector stop
        std::fs::write(
            cfg4.vector_config_file(),
            format!("{NODE_VECTOR_HEADER}\nsinks: {{}}\n"),
        )
        .unwrap();
        let mut r4_managed = VectorRetargetReport::default();
        let should_stop_managed =
            retarget_main_to_local_on_leave(&cfg4, &paths4, &[], &mut r4_managed);
        assert!(should_stop_managed);
        assert!(r4_managed.main_removed);
        assert!(!cfg4.vector_config_file().exists());
    }

    #[tokio::test]
    async fn sync_local_matrix_covers_all_table_cells_and_never_stops_vector() {
        use std::os::unix::fs::PermissionsExt;

        let node = sample_node(true);

        // === Has local VictoriaLogs (VL plist present) ===

        // 1. Missing + no backup -> regenerates Hub vector.yaml
        {
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = test_config(dir.path());
            cfg.victoria_logs_url = "http://127.0.0.1:19428".into();
            let paths = DeployPaths::for_test(dir.path());
            std::fs::create_dir_all(&paths.launch_agents_dir).unwrap();
            std::fs::write(paths.plist_path(LABEL_VICTORIALOGS), "<plist/>").unwrap();

            let r = sync_vector_sinks(&cfg, &paths, true).await;
            assert!(r.main_updated && r.main_points_to_target && r.errors.is_empty());
            assert!(!r.vector_stopped && !r.main_removed);
            let content = std::fs::read_to_string(cfg.vector_config_file()).unwrap();
            assert!(!content.starts_with(NODE_VECTOR_HEADER));
            assert!(content.contains("http://127.0.0.1:19428/insert/jsonline"));
        }

        // 2. Missing + vector.hub.yaml backup -> restores backup, deletes backup, syncs VL port
        {
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = test_config(dir.path());
            cfg.victoria_logs_url = "http://127.0.0.1:19428".into();
            let paths = DeployPaths::for_test(dir.path());
            std::fs::create_dir_all(&cfg.config_dir).unwrap();
            let backup = "# Saved Hub\nsinks:\n  victorialogs:\n    type: http\n    uri: http://127.0.0.1:9428/insert/jsonline\n";
            std::fs::write(cfg.config_dir.join("vector.hub.yaml"), backup).unwrap();

            let r = sync_vector_sinks(&cfg, &paths, true).await;
            assert!(r.main_updated && r.main_points_to_target && r.errors.is_empty());
            assert!(!cfg.config_dir.join("vector.hub.yaml").exists());
            let content = std::fs::read_to_string(cfg.vector_config_file()).unwrap();
            assert!(content.starts_with("# Saved Hub"));
            assert!(content.contains("http://127.0.0.1:19428/insert/jsonline"));
        }

        // 3. Residual ManagedNode (with docker_logs + offline docker_host) + no backup -> regenerates Hub preserving docker_logs
        {
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = test_config(dir.path());
            cfg.victoria_logs_url = "http://127.0.0.1:19428".into();
            let paths = DeployPaths::for_test(dir.path());
            std::fs::create_dir_all(&cfg.config_dir).unwrap();
            std::fs::create_dir_all(&paths.launch_agents_dir).unwrap();
            std::fs::write(paths.plist_path(LABEL_VICTORIALOGS), "<plist/>").unwrap();
            let offline_sock = Path::new("/tmp/offline-e1-docker.sock");
            let residual = crate::deploy::vector::render_vector_yaml(
                &cfg,
                &paths,
                Some(offline_sock),
                Some(&node),
            );
            std::fs::write(cfg.vector_config_file(), &residual).unwrap();

            let r = sync_vector_sinks(&cfg, &paths, true).await;
            assert!(r.main_updated && r.main_points_to_target && r.errors.is_empty());
            assert!(!r.vector_stopped && !r.main_removed);
            let content = std::fs::read_to_string(cfg.vector_config_file()).unwrap();
            assert!(!content.starts_with(NODE_VECTOR_HEADER));
            assert!(content.contains("http://127.0.0.1:19428/insert/jsonline"));
            assert!(
                content.contains("docker_logs:"),
                "regenerated Hub vector.yaml must preserve docker_logs"
            );
            assert_eq!(
                resolve_docker_socket_for_regen(None, Some(&residual)),
                Some(std::path::PathBuf::from("/tmp/offline-e1-docker.sock"))
            );
        }

        // 4. Residual ManagedNode + vector.hub.yaml backup -> restores backup, deletes backup, syncs VL port
        {
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = test_config(dir.path());
            cfg.victoria_logs_url = "http://127.0.0.1:19428".into();
            let paths = DeployPaths::for_test(dir.path());
            std::fs::create_dir_all(&cfg.config_dir).unwrap();
            std::fs::create_dir_all(&paths.launch_agents_dir).unwrap();
            std::fs::write(paths.plist_path(LABEL_VICTORIALOGS), "<plist/>").unwrap();
            let backup = "# Original Hub with Docker\nsources:\n  docker_logs:\n    type: docker_logs\nsinks:\n  victorialogs:\n    type: http\n    uri: http://127.0.0.1:9428/insert/jsonline\n";
            std::fs::write(cfg.config_dir.join("vector.hub.yaml"), backup).unwrap();
            let residual =
                crate::deploy::vector::render_vector_yaml(&cfg, &paths, None, Some(&node));
            std::fs::write(cfg.vector_config_file(), residual).unwrap();

            let r = sync_vector_sinks(&cfg, &paths, true).await;
            assert!(r.main_updated && r.main_points_to_target && r.errors.is_empty());
            assert!(!cfg.config_dir.join("vector.hub.yaml").exists());
            let content = std::fs::read_to_string(cfg.vector_config_file()).unwrap();
            assert!(content.starts_with("# Original Hub with Docker"));
            assert!(content.contains("docker_logs:"));
            assert!(content.contains("http://127.0.0.1:19428/insert/jsonline"));
        }

        // === No local VictoriaLogs (no VL plist, no backup) ===

        // 5. Missing + no local VL -> no-op, no warning, does not generate vector.yaml
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg = test_config(dir.path());
            let paths = DeployPaths::for_test(dir.path());
            let r = sync_vector_sinks(&cfg, &paths, true).await;
            assert!(!r.main_updated && !r.main_removed && !r.vector_stopped);
            assert!(r.warnings.is_empty() && r.errors.is_empty());
            assert!(!cfg.vector_config_file().exists());
        }

        // 6. Residual ManagedNode + no local VL -> untouched, warns about old Hub & `mhm leave`, never stops Vector
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg = test_config(dir.path());
            let paths = DeployPaths::for_test(dir.path());
            std::fs::create_dir_all(&cfg.config_dir).unwrap();
            std::fs::create_dir_all(&paths.launch_agents_dir).unwrap();
            std::fs::write(paths.plist_path(LABEL_VECTOR), "<plist/>").unwrap();
            let residual =
                crate::deploy::vector::render_vector_yaml(&cfg, &paths, None, Some(&node));
            std::fs::write(cfg.vector_config_file(), &residual).unwrap();

            let r = sync_vector_sinks(&cfg, &paths, true).await;
            assert!(!r.main_updated && !r.main_removed && !r.vector_stopped);
            assert!(r.errors.is_empty());
            assert!(paths.plist_path(LABEL_VECTOR).exists());
            assert_eq!(
                std::fs::read_to_string(cfg.vector_config_file()).unwrap(),
                residual
            );
            assert!(
                r.warnings
                    .iter()
                    .any(|w| w.contains("vector.yaml") && w.contains("mhm leave")),
                "expected residual managed node warning mentioning mhm leave, got {:?}",
                r.warnings
            );
        }

        // 7. Unreadable vector.yaml + no local VL -> untouched, error recorded
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg = test_config(dir.path());
            let paths = DeployPaths::for_test(dir.path());
            std::fs::create_dir_all(&cfg.config_dir).unwrap();
            std::fs::write(cfg.vector_config_file(), "# unreadable\n").unwrap();
            std::fs::set_permissions(
                cfg.vector_config_file(),
                std::fs::Permissions::from_mode(0o000),
            )
            .unwrap();
            let r = sync_vector_sinks(&cfg, &paths, true).await;
            std::fs::set_permissions(
                cfg.vector_config_file(),
                std::fs::Permissions::from_mode(0o644),
            )
            .unwrap();
            assert!(!r.main_updated && !r.main_removed && !r.vector_stopped);
            assert!(r.errors.iter().any(|e| e.file == "vector.yaml"));
        }

        // 8. Fallback on SyncHub: managed main vector.yaml with un-spliceable whole-document flow falls back to full regen
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg = test_config(dir.path());
            let paths = DeployPaths::for_test(dir.path());
            std::fs::create_dir_all(&cfg.config_dir).unwrap();
            let whole_flow = format!(
                "{NODE_VECTOR_HEADER}\n{{sinks: {{hub_logs: {{type: http, inputs: [normalize_host], uri: \"https://old.example.com/api/node/logs/ingest\"}}}}, sources: {{host: {{type: file}}}}}}\n"
            );
            std::fs::write(cfg.vector_config_file(), &whole_flow).unwrap();
            let r = retarget_managed_vector_configs(
                &cfg,
                &paths,
                VectorRetargetIntent::SyncHub(&node),
                &[],
                true,
            )
            .await;
            assert!(r.main_updated && r.main_points_to_target && r.errors.is_empty());
            let parsed: serde_yaml::Value =
                serde_yaml::from_str(&std::fs::read_to_string(cfg.vector_config_file()).unwrap())
                    .unwrap();
            assert_eq!(
                parsed["sinks"]["hub_logs"]["uri"].as_str(),
                Some("https://hub.example.com/api/node/logs/ingest")
            );
        }
    }
}
