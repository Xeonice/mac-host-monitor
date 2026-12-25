use anyhow::{anyhow, Result};
use chrono::Utc;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

use crate::config::AppConfig;
use crate::deploy::paths::DeployPaths;
use crate::util::write_file_atomic;
use crate::version::{
    get_runtime_app_dir, normalize_tag, normalize_version, parse_build_meta, BuildMeta, APP_VERSION,
};

#[derive(Debug, Clone)]
pub enum BundleSource {
    /// Pre-staged directory containing `bin/mhm` (or `mhm`) and `web/index.html`.
    Dir(PathBuf),
    /// Compressed `.tar.gz` release archive.
    Tarball(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallStage {
    Extracting,
    SmokeTesting,
    Swapping,
}

#[derive(Debug, Clone, Default)]
pub struct InstallBundleOptions {
    pub fallback_version: Option<String>,
    pub expected_version: Option<String>,
    pub skip_side_effects: bool,
}

#[derive(Debug, Clone)]
pub struct InstallBundleResult {
    pub runtime_dir: PathBuf,
    pub meta: BuildMeta,
    pub wrapper_path: Option<PathBuf>,
    pub synced_skills: Vec<PathBuf>,
}

fn find_single_top_dir(extract_dir: &Path) -> PathBuf {
    let Ok(rd) = std::fs::read_dir(extract_dir) else {
        return extract_dir.to_path_buf();
    };
    let entries: Vec<PathBuf> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("._") || name == ".DS_Store" {
                return None;
            }
            Some(e.path())
        })
        .collect();
    if entries.len() == 1 && entries[0].is_dir() {
        entries[0].clone()
    } else {
        extract_dir.to_path_buf()
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    if dst.exists() {
        std::fs::remove_dir_all(dst)?;
    }
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dst_path)?;
        } else {
            std::fs::copy(entry.path(), dst_path)?;
        }
    }
    Ok(())
}

fn build_staged_meta(pkg_root: &Path, fallback_version: Option<&str>) -> BuildMeta {
    let version = fallback_version
        .map(normalize_version)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| APP_VERSION.to_string());
    let defaults = BuildMeta {
        tag: normalize_tag(&version),
        version,
        commit: "release".to_string(),
        built_at: Utc::now().to_rfc3339(),
        source: "release-dist".to_string(),
    };
    std::fs::read_to_string(pkg_root.join("build-meta.json"))
        .ok()
        .and_then(|raw| parse_build_meta(&raw, &defaults))
        .unwrap_or(defaults)
}

/// Refreshes or installs the `mhm` CLI wrapper script pointing to `<runtime_dir>/bin/mhm`.
///
/// Placement rule:
/// 1. If an existing `mhm` wrapper is found in `paths.wrapper_candidates`, update it in place.
/// 2. Otherwise, try `paths.preferred_bin_dir` (e.g. Homebrew bin dir) if it exists and is writable.
/// 3. Otherwise, fall back to `paths.fallback_bin_dir` (`~/.local/bin`).
pub fn refresh_mhm_wrapper(runtime_dir: &Path, paths: &DeployPaths) -> Option<PathBuf> {
    let bin = runtime_dir.join("bin/mhm");
    let script = format!("#!/usr/bin/env bash\nexec \"{}\" \"$@\"\n", bin.display());

    if let Some(existing) = paths
        .wrapper_candidates
        .iter()
        .find(|p| p.exists() || std::fs::symlink_metadata(p).is_ok())
    {
        if write_file_atomic(existing, script.as_bytes(), Some(0o755)).is_ok() {
            return Some(existing.clone());
        }
    }

    if let Some(pref_dir) = &paths.preferred_bin_dir {
        if pref_dir.is_dir() {
            let target = pref_dir.join("mhm");
            if write_file_atomic(&target, script.as_bytes(), Some(0o755)).is_ok() {
                return Some(target);
            }
        }
    }

    let fallback = paths.fallback_bin_dir.join("mhm");
    write_file_atomic(&fallback, script.as_bytes(), Some(0o755)).ok()?;
    Some(fallback)
}

/// Copies bundled skill files into any already-existing skill directories listed in `paths`.
pub fn sync_installed_skills(skill_src_dir: &Path, paths: &DeployPaths) -> Vec<PathBuf> {
    if !skill_src_dir.join("SKILL.md").exists() {
        return Vec::new();
    }
    let mut updated = Vec::new();
    for dst in &paths.skill_target_dirs {
        if !dst.exists() {
            continue;
        }
        if copy_dir_recursive(skill_src_dir, dst).is_ok() {
            updated.push(dst.clone());
        }
    }
    updated
}

/// Atomically installs a bundle (from a staged directory or `.tar.gz` archive) into
/// `<data_dir>/app`:
///
/// 1. Extracts (if tarball) and stages `bin/mhm`, `web/`, optional `skills/mac-host-monitor/`,
///    and `build-meta.json` into `<data_dir>/app.next`.
/// 2. Smoke-tests `<data_dir>/app.next/bin/mhm version --json`. On failure, cleans up
///    `app.next` and leaves the existing `<data_dir>/app` completely untouched.
/// 3. Atomically swaps `app -> app.prev` and `app.next -> app`.
/// 4. Unless `skip_side_effects` is set, refreshes the `mhm` wrapper and syncs installed skills.
pub async fn install_bundle_atomic<F>(
    cfg: &AppConfig,
    paths: &DeployPaths,
    source: BundleSource,
    opts: &InstallBundleOptions,
    mut on_stage: F,
) -> Result<InstallBundleResult>
where
    F: FnMut(InstallStage),
{
    std::fs::create_dir_all(&cfg.data_dir)?;

    let runtime_app_dir = get_runtime_app_dir(&cfg.data_dir);
    let app_next_dir = cfg.data_dir.join("app.next");
    let app_prev_dir = cfg.data_dir.join("app.prev");
    let app_prev_old_dir = cfg.data_dir.join("app.prev.old");

    let mut rnd = [0u8; 4];
    let _ = getrandom::getrandom(&mut rnd);
    let temp_extract_dir = match &source {
        BundleSource::Tarball(_) => Some(cfg.data_dir.join(format!(
            ".bundle-extract-{}-{}",
            std::process::id(),
            hex::encode(rnd)
        ))),
        BundleSource::Dir(_) => None,
    };

    let outcome: Result<InstallBundleResult> = async {
        on_stage(InstallStage::Extracting);
        let pkg_root = match &source {
            BundleSource::Dir(dir) => {
                if !dir.is_dir() {
                    return Err(anyhow!(
                        "Bundle directory does not exist: {}",
                        dir.display()
                    ));
                }
                dir.clone()
            }
            BundleSource::Tarball(tar_path) => {
                let extract_dir = temp_extract_dir.as_ref().unwrap();
                std::fs::create_dir_all(extract_dir)?;
                let tar_out = tokio::time::timeout(
                    Duration::from_secs(30),
                    Command::new("/usr/bin/tar")
                        .args([
                            "-xzf",
                            &tar_path.to_string_lossy(),
                            "-C",
                            &extract_dir.to_string_lossy(),
                        ])
                        .output(),
                )
                .await??;
                if !tar_out.status.success() {
                    return Err(anyhow!(
                        "tar extraction failed: {}",
                        String::from_utf8_lossy(&tar_out.stderr).trim()
                    ));
                }
                find_single_top_dir(extract_dir)
            }
        };

        if app_next_dir.exists() {
            std::fs::remove_dir_all(&app_next_dir)?;
        }
        std::fs::create_dir_all(app_next_dir.join("bin"))?;

        let bin_src = if pkg_root.join("bin/mhm").exists() {
            pkg_root.join("bin/mhm")
        } else {
            pkg_root.join("mhm")
        };
        let web_src = pkg_root.join("web");
        if !bin_src.exists() || !web_src.join("index.html").exists() {
            return Err(anyhow!(
                "Release archive is missing bin/mhm (or mhm) or web/index.html"
            ));
        }

        let staged_bin = app_next_dir.join("bin/mhm");
        std::fs::copy(&bin_src, &staged_bin)?;
        std::fs::set_permissions(&staged_bin, std::fs::Permissions::from_mode(0o755))?;
        copy_dir_recursive(&web_src, &app_next_dir.join("web"))?;

        let skills_src = pkg_root.join("skills/mac-host-monitor");
        if skills_src.join("SKILL.md").exists() {
            let _ = copy_dir_recursive(&skills_src, &app_next_dir.join("skills/mac-host-monitor"));
        }

        let meta = build_staged_meta(&pkg_root, opts.fallback_version.as_deref());
        if let Some(expected) = opts
            .expected_version
            .as_deref()
            .map(normalize_version)
            .filter(|s| !s.is_empty())
        {
            if normalize_version(&meta.version) != expected {
                return Err(anyhow!(
                    "离线包内 build-meta.json 版本（v{}）与指定的 --version（v{}）不一致，已中止切换",
                    meta.version,
                    expected
                ));
            }
        }
        let meta_bytes = serde_json::to_vec_pretty(&meta)?;
        write_file_atomic(&app_next_dir.join("build-meta.json"), &meta_bytes, None)?;

        // Smoke-test staged binary before touching live runtime
        on_stage(InstallStage::SmokeTesting);
        let smoke = tokio::time::timeout(
            Duration::from_secs(5),
            Command::new(&staged_bin)
                .args(["version", "--json"])
                .env_remove("MONITOR_DATA_DIR")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        if !smoke.status.success() {
            return Err(anyhow!(
                "Staged binary smoke check failed (exit {:?}): {}",
                smoke.status.code(),
                String::from_utf8_lossy(&smoke.stderr).trim()
            ));
        }

        // Atomic swap: app.prev -> app.prev.old, app -> app.prev, app.next -> app
        on_stage(InstallStage::Swapping);
        if app_prev_old_dir.exists() {
            std::fs::remove_dir_all(&app_prev_old_dir)?;
        }
        let moved_prev_to_old = if app_prev_dir.exists() {
            std::fs::rename(&app_prev_dir, &app_prev_old_dir)?;
            true
        } else {
            false
        };
        let moved_runtime_to_prev = if runtime_app_dir.exists() {
            std::fs::rename(&runtime_app_dir, &app_prev_dir)?;
            true
        } else {
            false
        };
        if let Err(err) = std::fs::rename(&app_next_dir, &runtime_app_dir) {
            if moved_runtime_to_prev && !runtime_app_dir.exists() && app_prev_dir.exists() {
                let _ = std::fs::rename(&app_prev_dir, &runtime_app_dir);
            }
            if moved_prev_to_old && !app_prev_dir.exists() && app_prev_old_dir.exists() {
                let _ = std::fs::rename(&app_prev_old_dir, &app_prev_dir);
            }
            return Err(err.into());
        }
        if app_prev_old_dir.exists() {
            let _ = std::fs::remove_dir_all(&app_prev_old_dir);
        }

        let (wrapper_path, synced_skills) = if opts.skip_side_effects {
            (None, Vec::new())
        } else {
            let wp = refresh_mhm_wrapper(&runtime_app_dir, paths);
            let ss = sync_installed_skills(&runtime_app_dir.join("skills/mac-host-monitor"), paths);
            (wp, ss)
        };

        Ok(InstallBundleResult {
            runtime_dir: runtime_app_dir,
            meta,
            wrapper_path,
            synced_skills,
        })
    }
    .await;

    if let Some(extract_dir) = temp_extract_dir {
        let _ = std::fs::remove_dir_all(extract_dir);
    }
    if outcome.is_err() {
        let _ = std::fs::remove_dir_all(&app_next_dir);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;

    fn make_bundle_dir(
        dir: &Path,
        bin_script: &str,
        with_meta: bool,
        with_skill: bool,
        version: &str,
    ) {
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("web")).unwrap();
        let bin = dir.join("bin/mhm");
        std::fs::write(&bin, bin_script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            dir.join("web/index.html"),
            format!("<html>{version}</html>"),
        )
        .unwrap();
        if with_skill {
            std::fs::create_dir_all(dir.join("skills/mac-host-monitor")).unwrap();
            std::fs::write(
                dir.join("skills/mac-host-monitor/SKILL.md"),
                format!("# Skill {version}\n"),
            )
            .unwrap();
        }
        if with_meta {
            std::fs::write(
                dir.join("build-meta.json"),
                serde_json::json!({
                    "version": version,
                    "tag": format!("v{version}"),
                    "commit": "abc1234",
                    "builtAt": "2026-12-25T00:00:00Z",
                    "source": "local-build",
                })
                .to_string(),
            )
            .unwrap();
        }
    }

    async fn pack_tarball(src_dir: &Path, tar_path: &Path) {
        let out = Command::new("/usr/bin/tar")
            .args([
                "-czf",
                &tar_path.to_string_lossy(),
                "-C",
                &src_dir.to_string_lossy(),
                ".",
            ])
            .output()
            .await
            .unwrap();
        assert!(out.status.success());
    }

    #[tokio::test]
    async fn install_bundle_atomic_supports_dir_tarball_smoke_guard_and_fallback_meta() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let paths = DeployPaths::for_test(dir.path());
        std::fs::create_dir_all(paths.preferred_bin_dir.as_ref().unwrap()).unwrap();
        // Pre-create one skill dir so sync updates ONLY existing skill dirs
        std::fs::create_dir_all(&paths.skill_target_dirs[0]).unwrap();

        // 1. Install v1 from directory source (missing build-meta.json -> auto-generated)
        let b1 = dir.path().join("bundle-v1");
        make_bundle_dir(
            &b1,
            "#!/bin/sh\necho '{\"version\":\"2.1.0\"}'\n",
            false,
            true,
            "2.1.0",
        );
        let mut stages = Vec::new();
        let res1 = install_bundle_atomic(
            &cfg,
            &paths,
            BundleSource::Dir(b1),
            &InstallBundleOptions::default(),
            |st| stages.push(st),
        )
        .await
        .unwrap();
        assert_eq!(
            stages,
            vec![
                InstallStage::Extracting,
                InstallStage::SmokeTesting,
                InstallStage::Swapping,
            ]
        );
        assert!(cfg.data_dir.join("app/build-meta.json").exists());
        assert_eq!(res1.meta.version, APP_VERSION);
        assert_eq!(
            res1.wrapper_path,
            Some(paths.preferred_bin_dir.as_ref().unwrap().join("mhm"))
        );
        assert_eq!(res1.synced_skills, vec![paths.skill_target_dirs[0].clone()]);
        assert!(!paths.skill_target_dirs[1].exists());
        assert!(
            std::fs::read_to_string(paths.skill_target_dirs[0].join("SKILL.md"))
                .unwrap()
                .contains("2.1.0")
        );

        // 2. Smoke-test failure must leave existing app untouched
        let bad = dir.path().join("bundle-bad");
        make_bundle_dir(&bad, "#!/bin/sh\nexit 1\n", true, false, "2.2.0");
        let err = install_bundle_atomic(
            &cfg,
            &paths,
            BundleSource::Dir(bad),
            &InstallBundleOptions::default(),
            |_| {},
        )
        .await;
        assert!(err.is_err());
        assert!(!cfg.data_dir.join("app.next").exists());
        assert!(
            std::fs::read_to_string(cfg.data_dir.join("app/web/index.html"))
                .unwrap()
                .contains("2.1.0")
        );

        // 3. Tarball install swaps atomically and preserves v1 in app.prev
        let b2 = dir.path().join("bundle-v2");
        make_bundle_dir(
            &b2,
            "#!/bin/sh\necho '{\"version\":\"2.3.0\"}'\n",
            true,
            true,
            "2.3.0",
        );
        let tar2 = dir.path().join("v2.tar.gz");
        pack_tarball(&b2, &tar2).await;
        let res2 = install_bundle_atomic(
            &cfg,
            &paths,
            BundleSource::Tarball(tar2),
            &InstallBundleOptions::default(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(res2.meta.version, "2.3.0");
        assert_eq!(res2.meta.tag, "v2.3.0");
        assert!(
            std::fs::read_to_string(cfg.data_dir.join("app/web/index.html"))
                .unwrap()
                .contains("2.3.0")
        );
        assert!(
            std::fs::read_to_string(cfg.data_dir.join("app.prev/web/index.html"))
                .unwrap()
                .contains("2.1.0")
        );
    }

    #[test]
    fn refresh_mhm_wrapper_prefers_existing_then_writable_preferred_then_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("app");
        let mut paths = DeployPaths::for_test(dir.path());

        // Missing preferred_bin_dir -> falls back to ~/.local/bin
        let w1 = refresh_mhm_wrapper(&runtime, &paths).unwrap();
        assert_eq!(w1, paths.fallback_bin_dir.join("mhm"));

        // Once wrapper exists in fallback, creating preferred_bin_dir keeps updating existing wrapper
        std::fs::create_dir_all(paths.preferred_bin_dir.as_ref().unwrap()).unwrap();
        let w2 = refresh_mhm_wrapper(&runtime, &paths).unwrap();
        assert_eq!(w2, paths.fallback_bin_dir.join("mhm"));

        // Fresh install with existing writable preferred_bin_dir installs there
        std::fs::remove_file(&w2).unwrap();
        let w3 = refresh_mhm_wrapper(&runtime, &paths).unwrap();
        assert_eq!(w3, paths.preferred_bin_dir.as_ref().unwrap().join("mhm"));

        // Non-writable preferred_bin_dir falls back cleanly
        paths.wrapper_candidates.clear();
        let ro_dir = dir.path().join("ro-bin");
        std::fs::create_dir_all(&ro_dir).unwrap();
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        paths.preferred_bin_dir = Some(ro_dir.clone());
        let w4 = refresh_mhm_wrapper(&runtime, &paths).unwrap();
        let _ = std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755));
        assert_eq!(w4, paths.fallback_bin_dir.join("mhm"));
    }
}
