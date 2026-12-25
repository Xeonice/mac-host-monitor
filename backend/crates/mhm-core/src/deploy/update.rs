use anyhow::{anyhow, Result};
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::Mutex;

use crate::config::{should_skip_launchd, AppConfig};
use crate::deploy::bundle::{
    install_bundle_atomic, refresh_mhm_wrapper, BundleSource, InstallBundleOptions, InstallStage,
};
use crate::deploy::health::{
    kickstart_runtime_service, wait_for_health, wait_for_node_agent_healthy,
};
use crate::deploy::job::{
    acquire_update_lock, is_update_active_phase, read_update_job_state, release_update_lock,
    state_file_path, updater_plist_path, write_json_atomic, UpdateJobState,
};
use crate::deploy::launchd;
use crate::deploy::paths::DeployPaths;
use crate::deploy::plist::{updater_plist, write_plist, LABEL_NODE, LABEL_UPDATER, LABEL_WEB};
use crate::deploy::release::{
    check_for_updates, check_for_updates_with_base, fetch_release_by_path, github_api_base,
    host_arch_slug, read_release_cache, release_cache_path, ReleaseCacheFile, ReleaseInfo,
};
use crate::version::{
    compare_semver, get_build_meta, get_runtime_app_dir, is_valid_semver_tag, normalize_tag,
    normalize_version, APP_VERSION, RELEASES_PAGE_URL, REPO_SLUG,
};

static SHA_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*([a-fA-F0-9]{64})\s+\*?(.+?)\s*$").unwrap());

#[derive(Debug, Clone, Default)]
pub struct RunAtomicUpdateOptions {
    pub target_version: Option<String>,
    pub job_id: Option<String>,
    pub force: bool,
    pub local_dist_tarball: Option<PathBuf>,
    pub skip_restart: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartUpdateResponse {
    pub started: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub already_running: Option<bool>,
    pub state: UpdateJobState,
}

pub fn parse_checksum_for_file(checksum_text: &str, file_name: &str) -> Option<String> {
    for line in checksum_text.lines() {
        let Some(caps) = SHA_LINE_RE.captures(line) else {
            continue;
        };
        let cand_path = Path::new(caps[2].trim());
        let cand_name = cand_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(caps[2].trim());
        if cand_name == file_name {
            return Some(caps[1].to_lowercase());
        }
    }
    None
}

fn sha256_file(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path)?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(hex::encode(hasher.finalize()))
}

async fn download_file(http: &reqwest::Client, url: &str, dest: &Path) -> Result<usize> {
    let res = http
        .get(url)
        .timeout(Duration::from_secs(90))
        .header("User-Agent", format!("mac-host-monitor/{APP_VERSION}"))
        .send()
        .await?;
    if !res.status().is_success() {
        return Err(anyhow!(
            "Download failed (HTTP {}): {url}",
            res.status().as_u16()
        ));
    }
    let bytes = res.bytes().await?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(dest, &bytes)?;
    Ok(bytes.len())
}

pub async fn run_atomic_update(
    http: &reqwest::Client,
    cfg: &AppConfig,
    opts: RunAtomicUpdateOptions,
) -> Result<UpdateJobState> {
    let api_base = github_api_base();
    let paths = DeployPaths::from_home();
    run_atomic_update_with_observer(http, cfg, &paths, &api_base, opts, |_| {}).await
}

async fn run_atomic_update_with_observer<F>(
    http: &reqwest::Client,
    cfg: &AppConfig,
    paths: &DeployPaths,
    api_base: &str,
    opts: RunAtomicUpdateOptions,
    mut on_state: F,
) -> Result<UpdateJobState>
where
    F: FnMut(&UpdateJobState),
{
    let current = get_build_meta(&cfg.data_dir);
    let job_id = opts
        .job_id
        .clone()
        .unwrap_or_else(|| format!("upd-{}", Utc::now().timestamp_millis()));
    let skip_side_effects = opts.skip_restart || should_skip_launchd(false, &cfg.config_dir);

    if !acquire_update_lock(&cfg.data_dir, &job_id) {
        let active = read_update_job_state(&cfg.data_dir);
        let msg = match active {
            Some(st) if is_update_active_phase(&st.phase) => format!(
                "Another update ({}) is already in progress",
                if st.target_tag.is_empty() {
                    &st.job_id
                } else {
                    &st.target_tag
                }
            ),
            _ => "Another update process is already running".to_string(),
        };
        return Err(anyhow!(msg));
    }

    let mut state = UpdateJobState {
        job_id: job_id.clone(),
        phase: "downloading".to_string(),
        progress: 8,
        from_version: current.version.clone(),
        target_version: opts
            .target_version
            .as_deref()
            .map(normalize_version)
            .unwrap_or_default(),
        target_tag: opts
            .target_version
            .as_deref()
            .map(normalize_tag)
            .unwrap_or_default(),
        release_url: RELEASES_PAGE_URL.to_string(),
        method: String::new(),
        started_at: Utc::now().to_rfc3339(),
        updated_at: Utc::now().to_rfc3339(),
        completed_at: None,
        new_built_at: None,
        message: "Resolving GitHub Release metadata…".to_string(),
        error: None,
        logs: Vec::new(),
        pid: Some(std::process::id()),
    };

    let mut push = |st: &mut UpdateJobState, log_line: Option<String>| {
        if let Some(line) = log_line {
            st.logs.push(line);
            if st.logs.len() > 30 {
                let drop_n = st.logs.len() - 30;
                st.logs.drain(0..drop_n);
            }
        }
        st.updated_at = Utc::now().to_rfc3339();
        st.pid = Some(std::process::id());
        let _ = write_json_atomic(&state_file_path(&cfg.data_dir), st);
        on_state(st);
    };

    let stage_root = cfg.data_dir.join(".staging").join(&job_id);
    let runtime_app_dir = get_runtime_app_dir(&cfg.data_dir);
    let app_prev_dir = cfg.data_dir.join("app.prev");
    let mut swapped = false;

    let res: Result<()> = async {
        push(
            &mut state,
            Some("Checking target GitHub Release…".to_string()),
        );
        let rl = Mutex::new(0i64);

        let release = if let Some(local_tar) = &opts.local_dist_tarball {
            let tag = normalize_tag(opts.target_version.as_deref().unwrap_or(&current.version));
            if !is_valid_semver_tag(&tag) {
                return Err(anyhow!("Invalid SemVer tag: {:?}", opts.target_version));
            }
            ReleaseInfo {
                tag: tag.clone(),
                version: normalize_version(&tag),
                name: format!("Local Package {tag}"),
                published_at: Utc::now().to_rfc3339(),
                html_url: format!("{RELEASES_PAGE_URL}/tag/{tag}"),
                body: String::new(),
                notes: Vec::new(),
                dist_asset_url: Some(local_tar.to_string_lossy().into_owned()),
                dist_asset_name: local_tar
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned()),
                checksum_asset_url: None,
                source_tarball_url: String::new(),
            }
        } else if let Some(ver) = opts.target_version.as_deref() {
            let tag = normalize_tag(ver);
            if !is_valid_semver_tag(&tag) {
                return Err(anyhow!(
                    "Invalid SemVer release tag: \"{ver}\" (expected e.g. v2.0.0)"
                ));
            }
            let outcome = fetch_release_by_path(
                http,
                api_base,
                &format!("releases/tags/{}", urlencoding::encode(&tag)),
                None,
                &rl,
            )
            .await?;
            outcome
                .release
                .ok_or_else(|| anyhow!("GitHub Release {tag} not found in {REPO_SLUG}"))?
        } else {
            let check =
                check_for_updates_with_base(http, cfg, api_base, true, Some(&current), &rl).await;
            if !check.ok && check.latest.is_none() {
                return Err(anyhow!(
                    "{}",
                    check
                        .error
                        .unwrap_or_else(|| "Failed to check GitHub Releases".to_string())
                ));
            }
            check.latest.ok_or_else(|| {
                anyhow!("No official GitHub Releases published yet for {REPO_SLUG}")
            })?
        };

        let mut target_version = release.version.clone();
        let mut target_tag = release.tag.clone();
        state.target_version = target_version.clone();
        state.target_tag = target_tag.clone();
        state.release_url = release.html_url.clone();
        push(
            &mut state,
            Some(format!(
                "Resolved release {target_tag} (current: v{})",
                current.version
            )),
        );

        if !opts.force
            && opts.local_dist_tarball.is_none()
            && compare_semver(&target_version, &current.version).is_le()
        {
            state.phase = "completed".to_string();
            state.progress = 100;
            state.completed_at = Some(Utc::now().to_rfc3339());
            state.new_built_at = Some(current.built_at.clone());
            state.message = format!("Already up to date (v{})", current.version);
            push(
                &mut state,
                Some(format!(
                    "Already running v{} (latest is {target_tag})",
                    current.version
                )),
            );
            return Ok(());
        }

        let Some(dist_url) = release.dist_asset_url.clone() else {
            return Err(anyhow!(
                "Release {target_tag} does not include a prebuilt tarball for darwin-{}",
                host_arch_slug()
            ));
        };

        std::fs::create_dir_all(&stage_root)?;

        let dist_name = release.dist_asset_name.clone().unwrap_or_else(|| {
            format!(
                "mac-host-monitor-{target_tag}-darwin-{}.tar.gz",
                host_arch_slug()
            )
        });
        let archive_path = stage_root.join(&dist_name);

        state.phase = "downloading".to_string();
        state.progress = 20;
        state.method = "release-dist".to_string();
        state.message = format!("Downloading {dist_name}…");
        push(&mut state, Some(format!("GET {dist_name}")));

        if let Some(local_tar) = &opts.local_dist_tarball {
            std::fs::copy(local_tar, &archive_path)?;
        } else {
            let bytes = download_file(http, &dist_url, &archive_path).await?;
            state.progress = 30;
            push(
                &mut state,
                Some(format!(
                    "Downloaded {dist_name} ({:.1} KB)",
                    bytes as f64 / 1024.0
                )),
            );
        }

        if opts.local_dist_tarball.is_none() {
            let sum_url = release.checksum_asset_url.as_deref().ok_or_else(|| {
                anyhow!("Release {target_tag} 缺少 SHA256SUMS.txt 校验文件，已中止更新")
            })?;
            let sum_path = stage_root.join("SHA256SUMS.txt");
            download_file(http, sum_url, &sum_path)
                .await
                .map_err(|e| anyhow!("下载 SHA256SUMS.txt 失败（{e}），已中止更新"))?;
            let sum_text = std::fs::read_to_string(&sum_path)?;
            let expected = parse_checksum_for_file(&sum_text, &dist_name).ok_or_else(|| {
                anyhow!("SHA256SUMS.txt 中未找到 {dist_name} 的校验值，已中止更新")
            })?;
            let actual = sha256_file(&archive_path)?;
            if actual != expected {
                return Err(anyhow!(
                    "SHA256 checksum mismatch for {dist_name} (expected {}, got {})",
                    &expected[..12],
                    &actual[..12]
                ));
            }
            state.progress = 36;
            push(
                &mut state,
                Some(format!("SHA256 verified ({}…)", &actual[..12])),
            );
        }

        let install_res = install_bundle_atomic(
            cfg,
            paths,
            BundleSource::Tarball(archive_path),
            &InstallBundleOptions {
                fallback_version: if opts.local_dist_tarball.is_some() {
                    opts.target_version.as_deref().map(normalize_version)
                } else {
                    Some(target_version.clone())
                },
                expected_version: if opts.local_dist_tarball.is_some() {
                    opts.target_version.clone()
                } else {
                    None
                },
                skip_side_effects,
            },
            |stage| match stage {
                InstallStage::Extracting => {
                    state.phase = "preparing".to_string();
                    state.progress = 48;
                    state.message = format!("Extracting prebuilt bundle {target_tag}…");
                    push(&mut state, Some(format!("tar -xzf {dist_name}")));
                }
                InstallStage::SmokeTesting => {
                    state.progress = 62;
                    push(
                        &mut state,
                        Some("Verifying staged binary with mhm version --json…".to_string()),
                    );
                }
                InstallStage::Swapping => {
                    state.phase = "staging".to_string();
                    state.progress = 74;
                    state.message = format!("Swapping runtime to {target_tag}…");
                    push(
                        &mut state,
                        Some(format!(
                            "backup app -> app.prev && swap app.next -> app ({target_tag})"
                        )),
                    );
                }
            },
        )
        .await?;
        swapped = true;
        if opts.local_dist_tarball.is_some() {
            target_version = install_res.meta.version.clone();
            target_tag = install_res.meta.tag.clone();
            state.target_version = target_version.clone();
            state.target_tag = target_tag.clone();
        }
        let staged_built_at = install_res.meta.built_at.clone();

        if !skip_side_effects {
            if let Some(wrapper) = install_res.wrapper_path {
                state.progress = 80;
                push(
                    &mut state,
                    Some(format!("Refreshed CLI wrapper: {}", wrapper.display())),
                );
            }
            if !install_res.synced_skills.is_empty() {
                state.progress = 82;
                push(
                    &mut state,
                    Some(format!(
                        "Synced local skill ({} path(s))",
                        install_res.synced_skills.len()
                    )),
                );
            }

            let node_mode = cfg.is_node_mode();
            let target_label = if node_mode { LABEL_NODE } else { LABEL_WEB };
            state.phase = "restarting".to_string();
            state.progress = 88;
            state.message = if node_mode {
                format!("Restarting {target_label} and verifying node-agent PID…")
            } else {
                format!("Restarting {target_label} and verifying /api/health…")
            };
            push(
                &mut state,
                Some(format!("launchctl kickstart -k {target_label}")),
            );

            if !node_mode {
                cfg.clear_runtime_web_endpoint();
            }
            kickstart_runtime_service(node_mode).await?;

            if node_mode {
                let (ok, pid, err) = wait_for_node_agent_healthy(12_000).await;
                if !ok {
                    return Err(anyhow!(
                        "Post-update node-agent health check failed: {}",
                        err.unwrap_or_else(|| "timeout".to_string())
                    ));
                }
                state.progress = 96;
                push(
                    &mut state,
                    Some(format!(
                        "{LABEL_NODE} active (PID {}, v{target_version})",
                        pid.unwrap_or(0)
                    )),
                );
            } else {
                let (ok, body, err) = wait_for_health(
                    http,
                    cfg,
                    Some(&target_version),
                    Some(&staged_built_at),
                    15_000,
                )
                .await;
                if !ok {
                    return Err(anyhow!(
                        "Post-update health check failed: {}",
                        err.unwrap_or_else(|| "timeout".to_string())
                    ));
                }
                let got_ver = body
                    .as_ref()
                    .and_then(|b| b.get("version"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&target_version);
                state.progress = 96;
                push(
                    &mut state,
                    Some(format!("GET /api/health -> 200 OK (v{got_ver})")),
                );
            }
        }

        if let Some(existing_cache) = read_release_cache(&cfg.data_dir) {
            let _ = write_json_atomic(
                &release_cache_path(&cfg.data_dir),
                &ReleaseCacheFile {
                    checked_at: Utc::now().timestamp_millis(),
                    etag: existing_cache.etag,
                    release: existing_cache.release.or(Some(release)),
                },
            );
        }

        state.phase = "completed".to_string();
        state.progress = 100;
        state.completed_at = Some(Utc::now().to_rfc3339());
        state.new_built_at = Some(staged_built_at);
        state.message = format!("Successfully updated to {target_tag}");
        push(
            &mut state,
            Some(format!(
                "Update completed: v{} -> {target_tag}",
                current.version
            )),
        );
        Ok(())
    }
    .await;

    if let Err(err) = res {
        let err_msg = err.to_string();
        let mut recovered = false;

        if swapped && app_prev_dir.exists() {
            let failed_dir = cfg.data_dir.join(format!(".failed-{job_id}"));
            let _ = std::fs::remove_dir_all(&failed_dir);
            let rb_res: Result<()> = (|| {
                if runtime_app_dir.exists() {
                    std::fs::rename(&runtime_app_dir, &failed_dir)?;
                }
                std::fs::rename(&app_prev_dir, &runtime_app_dir)?;
                let _ = std::fs::remove_dir_all(&failed_dir);
                Ok(())
            })();
            if rb_res.is_ok() {
                if !skip_side_effects {
                    refresh_mhm_wrapper(&runtime_app_dir, paths);
                    let node_mode = cfg.is_node_mode();
                    if !node_mode {
                        cfg.clear_runtime_web_endpoint();
                    }
                    let _ = kickstart_runtime_service(node_mode).await;
                    if node_mode {
                        let _ = wait_for_node_agent_healthy(10_000).await;
                    } else {
                        let _ = wait_for_health(http, cfg, None, None, 12_000).await;
                    }
                }
                recovered = true;
            }
        }

        state.phase = if recovered { "rolled_back" } else { "failed" }.to_string();
        state.progress = 0;
        state.completed_at = Some(Utc::now().to_rfc3339());
        state.message = if recovered {
            format!("Update failed; automatically restored v{}", current.version)
        } else {
            format!("Update failed: {err_msg}")
        };
        state.error = Some(err_msg.clone());
        let log_msg = if recovered {
            format!(
                "ERROR: {err_msg} · automatically restored previous runtime (v{})",
                current.version
            )
        } else {
            format!("ERROR: {err_msg}")
        };
        push(&mut state, Some(log_msg));
    }

    let _ = std::fs::remove_dir_all(&stage_root);
    release_update_lock(&cfg.data_dir, &job_id);
    Ok(state)
}

pub async fn start_background_web_update(
    http: &reqwest::Client,
    cfg: &AppConfig,
    version: Option<&str>,
) -> Result<StartUpdateResponse> {
    if let Some(existing) = read_update_job_state(&cfg.data_dir) {
        if is_update_active_phase(&existing.phase) {
            return Ok(StartUpdateResponse {
                started: false,
                already_running: Some(true),
                state: existing,
            });
        }
    }

    let current = get_build_meta(&cfg.data_dir);
    let (target_tag, release_url) = if let Some(ver) = version.filter(|s| !s.trim().is_empty()) {
        let tag = normalize_tag(ver);
        if !is_valid_semver_tag(&tag) {
            return Err(anyhow!("Invalid SemVer release tag: \"{ver}\""));
        }
        if compare_semver(&normalize_version(&tag), &current.version).is_le() {
            return Err(anyhow!(
                "Target version {tag} is not newer than current v{}",
                current.version
            ));
        }
        let url = format!("{RELEASES_PAGE_URL}/tag/{tag}");
        (tag, url)
    } else {
        let check = check_for_updates(http, cfg, true, Some(&current)).await;
        let latest = check.latest.ok_or_else(|| {
            anyhow!(
                "{}",
                check
                    .error
                    .unwrap_or_else(|| "No official GitHub Releases found".to_string())
            )
        })?;
        if !check.update_available {
            return Err(anyhow!(
                "Already running latest version v{}",
                current.version
            ));
        }
        (latest.tag, latest.html_url)
    };

    let job_id = format!("upd-{}", Utc::now().timestamp_millis());
    let now = Utc::now().to_rfc3339();
    let initial = UpdateJobState {
        job_id: job_id.clone(),
        phase: "queued".to_string(),
        progress: 5,
        from_version: current.version,
        target_version: normalize_version(&target_tag),
        target_tag: target_tag.clone(),
        release_url,
        method: String::new(),
        started_at: now.clone(),
        updated_at: now,
        completed_at: None,
        new_built_at: None,
        message: format!("Starting update to {target_tag}…"),
        error: None,
        logs: vec![format!(
            "Queued isolated updater job {job_id} for {target_tag}"
        )],
        pid: None,
    };
    write_json_atomic(&state_file_path(&cfg.data_dir), &initial)?;

    // Isolated config dirs run in-process with skip_restart=true so tests never mutate host LaunchAgents.
    if should_skip_launchd(false, &cfg.config_dir) {
        let h = http.clone();
        let c = cfg.clone();
        let t_tag = target_tag.clone();
        let j_id = job_id.clone();
        tokio::spawn(async move {
            let _ = run_atomic_update(
                &h,
                &c,
                RunAtomicUpdateOptions {
                    target_version: Some(t_tag),
                    job_id: Some(j_id),
                    force: false,
                    local_dist_tarball: None,
                    skip_restart: true,
                },
            )
            .await;
        });
        return Ok(StartUpdateResponse {
            started: true,
            already_running: None,
            state: initial,
        });
    }

    let exe_path = std::env::current_exe()?;
    let paths = DeployPaths::from_home();
    std::fs::create_dir_all(&paths.log_dir)?;
    let plist_path = updater_plist_path(&cfg.data_dir);
    write_plist(
        &plist_path,
        &updater_plist(cfg, &paths, &exe_path, &target_tag, &job_id),
    )?;

    launchd::bootout_and_wait(LABEL_UPDATER, 20, Duration::from_millis(100)).await;

    if let Err(err) = launchd::bootstrap(LABEL_UPDATER, &plist_path).await {
        let err_msg = err.to_string();
        let mut failed = initial;
        failed.phase = "failed".to_string();
        failed.progress = 0;
        failed.updated_at = Utc::now().to_rfc3339();
        failed.completed_at = Some(Utc::now().to_rfc3339());
        failed.message = "Failed to launch isolated updater service".to_string();
        failed.error = Some(err_msg.clone());
        failed.logs.push(err_msg.clone());
        let _ = write_json_atomic(&state_file_path(&cfg.data_dir), &failed);
        return Err(anyhow!(err_msg));
    }

    Ok(StartUpdateResponse {
        started: true,
        already_running: None,
        state: initial,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::process::Command;

    async fn create_release_tarball(
        work_dir: &Path,
        name: &str,
        bin_script: &str,
        tag: &str,
    ) -> PathBuf {
        let pkg = work_dir.join(format!("pkg-{name}"));
        std::fs::create_dir_all(pkg.join("bin")).unwrap();
        std::fs::create_dir_all(pkg.join("web")).unwrap();
        let bin = pkg.join("bin/mhm");
        std::fs::write(&bin, bin_script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(pkg.join("web/index.html"), "<html>ok</html>").unwrap();
        std::fs::write(
            pkg.join("build-meta.json"),
            json!({
                "version": normalize_version(tag),
                "tag": tag,
                "commit": "abc123",
                "builtAt": "2026-12-21T00:00:00Z",
                "source": "release-dist"
            })
            .to_string(),
        )
        .unwrap();
        let tar_path = work_dir.join(name);
        let out = Command::new("/usr/bin/tar")
            .args([
                "-czf",
                &tar_path.to_string_lossy(),
                "-C",
                &pkg.to_string_lossy(),
                ".",
            ])
            .output()
            .await
            .unwrap();
        assert!(out.status.success());
        tar_path
    }

    #[tokio::test]
    async fn atomic_swap_smoke_check_and_sha256_mismatch_guard() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::create_dir_all(cfg.data_dir.join("app/bin")).unwrap();
        std::fs::write(cfg.data_dir.join("app/bin/mhm"), "#!/bin/sh\necho old\n").unwrap();
        let http = reqwest::Client::new();

        // 1. Failing smoke-check leaves app untouched
        let bad_tar =
            create_release_tarball(dir.path(), "bad.tar.gz", "#!/bin/sh\nexit 1\n", "v2.8.0").await;
        let bad_st = run_atomic_update(
            &http,
            &cfg,
            RunAtomicUpdateOptions {
                target_version: Some("v2.8.0".to_string()),
                local_dist_tarball: Some(bad_tar),
                skip_restart: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(bad_st.phase, "failed");
        assert!(std::fs::read_to_string(cfg.data_dir.join("app/bin/mhm"))
            .unwrap()
            .contains("old"));

        // 2. Valid local tarball swaps atomically, saves app.prev, and emits exact progress phases & logs
        let good_tar = create_release_tarball(
            dir.path(),
            "good.tar.gz",
            "#!/bin/sh\necho '{\"version\":\"2.9.0\"}'\n",
            "v2.9.0",
        )
        .await;
        let test_paths = DeployPaths::for_test(dir.path());
        let mut observed_phases: Vec<(String, u8)> = Vec::new();
        let good_st = run_atomic_update_with_observer(
            &http,
            &cfg,
            &test_paths,
            &github_api_base(),
            RunAtomicUpdateOptions {
                target_version: Some("v2.9.0".to_string()),
                local_dist_tarball: Some(good_tar),
                skip_restart: true,
                ..Default::default()
            },
            |st| observed_phases.push((st.phase.clone(), st.progress)),
        )
        .await
        .unwrap();
        assert_eq!(good_st.phase, "completed");
        let mut phase_seq: Vec<&str> = observed_phases.iter().map(|(p, _)| p.as_str()).collect();
        phase_seq.dedup();
        assert_eq!(
            phase_seq,
            vec!["downloading", "preparing", "staging", "completed"]
        );
        assert!(observed_phases.contains(&("preparing".to_string(), 48)));
        assert!(observed_phases.contains(&("preparing".to_string(), 62)));
        assert!(observed_phases.contains(&("staging".to_string(), 74)));
        assert!(good_st.logs.iter().any(|l| l == "tar -xzf good.tar.gz"));
        assert!(good_st
            .logs
            .iter()
            .any(|l| l == "Verifying staged binary with mhm version --json…"));
        assert!(good_st
            .logs
            .iter()
            .any(|l| l == "backup app -> app.prev && swap app.next -> app (v2.9.0)"));
        assert!(std::fs::read_to_string(cfg.data_dir.join("app/bin/mhm"))
            .unwrap()
            .contains("2.9.0"));
        assert!(cfg.data_dir.join("app.prev/bin/mhm").exists());

        // 3. SHA256 mismatch aborts before swapping
        let mismatch_tar = create_release_tarball(
            dir.path(),
            "mismatch.tar.gz",
            "#!/bin/sh\necho '{\"version\":\"3.0.0\"}'\n",
            "v3.0.0",
        )
        .await;
        let tar_bytes = std::fs::read(&mismatch_tar).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first = req.lines().next().unwrap_or("");
                if first.contains("/releases/tags/") {
                    let body = json!({
                        "tag_name": "v3.0.0",
                        "assets": [
                            { "name": "mac-host-monitor-v3.0.0-dist.tar.gz", "browser_download_url": format!("http://{addr}/pkg.tar.gz") },
                            { "name": "SHA256SUMS.txt", "browser_download_url": format!("http://{addr}/sums.txt") }
                        ]
                    })
                    .to_string();
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = s.write_all(resp.as_bytes()).await;
                } else if first.contains("/pkg.tar.gz") {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        tar_bytes.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                    let _ = s.write_all(&tar_bytes).await;
                } else if first.contains("/sums.txt") {
                    let body = "0000000000000000000000000000000000000000000000000000000000000000  mac-host-monitor-v3.0.0-dist.tar.gz\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                }
            }
        });
        let paths = DeployPaths::for_test(dir.path());
        let mm_st = run_atomic_update_with_observer(
            &http,
            &cfg,
            &paths,
            &format!("http://{addr}"),
            RunAtomicUpdateOptions {
                target_version: Some("v3.0.0".to_string()),
                skip_restart: true,
                ..Default::default()
            },
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(mm_st.phase, "failed");
        assert!(mm_st
            .error
            .unwrap_or_default()
            .contains("SHA256 checksum mismatch"));
        assert!(std::fs::read_to_string(cfg.data_dir.join("app/bin/mhm"))
            .unwrap()
            .contains("2.9.0"));
        srv.abort();

        // 4. Missing SHA256SUMS.txt asset AND missing entry in SHA256SUMS.txt both abort without swapping
        for (mode, expected_substr) in [
            ("missing-sums-asset", "缺少 SHA256SUMS.txt"),
            ("missing-sums-entry", "未找到"),
        ] {
            let tar_bytes_c = std::fs::read(&mismatch_tar).unwrap();
            let l2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let a2 = l2.local_addr().unwrap();
            let mode_s = mode.to_string();
            let srv2 = tokio::spawn(async move {
                loop {
                    let Ok((mut s, _)) = l2.accept().await else {
                        break;
                    };
                    let mut buf = [0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let first = req.lines().next().unwrap_or("");
                    if first.contains("/releases/tags/") {
                        let assets = if mode_s == "missing-sums-asset" {
                            json!([{ "name": "mac-host-monitor-v3.1.0-dist.tar.gz", "browser_download_url": format!("http://{a2}/pkg.tar.gz") }])
                        } else {
                            json!([
                                { "name": "mac-host-monitor-v3.1.0-dist.tar.gz", "browser_download_url": format!("http://{a2}/pkg.tar.gz") },
                                { "name": "SHA256SUMS.txt", "browser_download_url": format!("http://{a2}/sums.txt") }
                            ])
                        };
                        let body = json!({ "tag_name": "v3.1.0", "assets": assets }).to_string();
                        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        let _ = s.write_all(resp.as_bytes()).await;
                    } else if first.contains("/pkg.tar.gz") {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            tar_bytes_c.len()
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                        let _ = s.write_all(&tar_bytes_c).await;
                    } else if first.contains("/sums.txt") {
                        let body = "0000000000000000000000000000000000000000000000000000000000000000  unrelated-file.tar.gz\n";
                        let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        let _ = s.write_all(resp.as_bytes()).await;
                    }
                }
            });
            let st = run_atomic_update_with_observer(
                &http,
                &cfg,
                &paths,
                &format!("http://{a2}"),
                RunAtomicUpdateOptions {
                    target_version: Some("v3.1.0".to_string()),
                    skip_restart: true,
                    ..Default::default()
                },
                |_| {},
            )
            .await
            .unwrap();
            assert_eq!(st.phase, "failed", "mode={mode}");
            assert!(
                st.error.unwrap_or_default().contains(expected_substr),
                "mode={mode}"
            );
            assert!(std::fs::read_to_string(cfg.data_dir.join("app/bin/mhm"))
                .unwrap()
                .contains("2.9.0"));
            srv2.abort();
        }

        // 5. Local tarball without --version adopts build-meta.json version (9.8.60);
        //    local tarball with mismatched --version aborts before swap.
        let local_tar = create_release_tarball(
            dir.path(),
            "local-9860.tar.gz",
            "#!/bin/sh\necho '{\"version\":\"9.8.60\"}'\n",
            "v9.8.60",
        )
        .await;
        let mismatch_ver = run_atomic_update_with_observer(
            &http,
            &cfg,
            &paths,
            &github_api_base(),
            RunAtomicUpdateOptions {
                target_version: Some("v9.9.9".to_string()),
                local_dist_tarball: Some(local_tar.clone()),
                skip_restart: true,
                ..Default::default()
            },
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(mismatch_ver.phase, "failed");
        assert!(mismatch_ver.error.unwrap_or_default().contains("不一致"));
        assert!(std::fs::read_to_string(cfg.data_dir.join("app/bin/mhm"))
            .unwrap()
            .contains("2.9.0"));

        let auto_ver = run_atomic_update_with_observer(
            &http,
            &cfg,
            &paths,
            &github_api_base(),
            RunAtomicUpdateOptions {
                target_version: None,
                local_dist_tarball: Some(local_tar),
                skip_restart: true,
                ..Default::default()
            },
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(auto_ver.phase, "completed");
        assert_eq!(auto_ver.target_version, "9.8.60");
        assert_eq!(auto_ver.target_tag, "v9.8.60");
        assert!(std::fs::read_to_string(cfg.data_dir.join("app/bin/mhm"))
            .unwrap()
            .contains("9.8.60"));
    }
}
