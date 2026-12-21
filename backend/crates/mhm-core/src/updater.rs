use anyhow::{anyhow, Result};
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::{broadcast, watch, Mutex, RwLock};

use crate::config::{should_skip_launchd, AppConfig};
use crate::version::{
    compare_semver, get_build_meta, get_runtime_app_dir, is_valid_semver_tag, normalize_tag,
    normalize_version, BuildMeta, APP_VERSION, RELEASES_PAGE_URL, REPO_SLUG,
};

const DEFAULT_RELEASE_CHECK_INTERVAL_MS: u64 = 2 * 60 * 1000;
const UPDATER_LABEL: &str = "local.monitor.updater";
const WEB_LABEL: &str = "local.monitor.web";
const NODE_LABEL: &str = "local.monitor.node";

static HEADING_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#{1,6}\s").unwrap());
static FULL_CHANGELOG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^full changelog:").unwrap());
static BULLET_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[-*•]\s+").unwrap());
static NUM_LIST_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+\.\s+").unwrap());
static BOLD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*\*([^*]+)\*\*").unwrap());
static CODE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([^`]+)`").unwrap());
static PR_ATTRIB_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+by\s+@[\w-]+\s+in\s+https?://\S+$").unwrap());
static SHA_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*([a-fA-F0-9]{64})\s+\*?(.+?)\s*$").unwrap());
static LAUNCHCTL_PID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bpid\s*=\s*(\d+)").unwrap());

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: String,
    pub name: String,
    pub published_at: String,
    pub html_url: String,
    pub body: String,
    pub notes: Vec<String>,
    pub dist_asset_url: Option<String>,
    pub dist_asset_name: Option<String>,
    pub checksum_asset_url: Option<String>,
    pub source_tarball_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub ok: bool,
    pub checked_at: String,
    pub cached: bool,
    pub repo: String,
    pub releases_url: String,
    pub current: BuildMeta,
    pub latest: Option<ReleaseInfo>,
    pub update_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateJobState {
    pub job_id: String,
    pub phase: String,
    pub progress: u8,
    pub from_version: String,
    pub target_version: String,
    pub target_tag: String,
    pub release_url: String,
    pub method: String,
    pub started_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_built_at: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub logs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionStreamSnapshot {
    pub boot: BuildMeta,
    pub version: Option<UpdateCheckResult>,
    pub job: Option<UpdateJobState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseCacheFile {
    checked_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    etag: Option<String>,
    release: Option<ReleaseInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateLockFile {
    pid: u32,
    job_id: String,
    started_at: String,
}

struct FetchLatestOutcome {
    not_modified: bool,
    etag: String,
    release: Option<ReleaseInfo>,
}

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

fn cache_ttl_ms() -> u64 {
    std::env::var("MONITOR_RELEASE_CHECK_INTERVAL_MS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .map(|v| v.clamp(30_000, 3_600_000))
        .unwrap_or(DEFAULT_RELEASE_CHECK_INTERVAL_MS)
}

fn github_api_base() -> String {
    std::env::var("GITHUB_API_BASE")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://api.github.com".to_string())
}

fn state_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join("update-state.json")
}

fn lock_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join("update.lock")
}

fn release_cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("release-cache.json")
}

fn updater_plist_path(data_dir: &Path) -> PathBuf {
    data_dir.join(format!("{UPDATER_LABEL}.plist"))
}

pub fn job_signature(job: Option<&UpdateJobState>) -> String {
    match job {
        Some(j) => format!("{}|{}|{}|{}", j.job_id, j.phase, j.progress, j.updated_at),
        None => String::new(),
    }
}

pub fn is_update_active_phase(phase: &str) -> bool {
    matches!(
        phase,
        "queued" | "downloading" | "preparing" | "staging" | "restarting"
    )
}

pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    let err = std::io::Error::last_os_error();
    err.raw_os_error() == Some(libc::EPERM)
}

fn write_json_atomic<T: Serialize>(file_path: &Path, data: &T) -> Result<()> {
    if let Some(parent) = file_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = file_path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        Utc::now().timestamp_millis()
    ));
    let mut json_str = serde_json::to_string_pretty(data)?;
    json_str.push('\n');
    std::fs::write(&tmp, json_str)?;
    std::fs::rename(&tmp, file_path)?;
    Ok(())
}

pub fn read_update_job_state(data_dir: &Path) -> Option<UpdateJobState> {
    let fp = state_file_path(data_dir);
    let raw = std::fs::read_to_string(&fp).ok()?;
    let mut state: UpdateJobState = serde_json::from_str(&raw).ok()?;

    if is_update_active_phase(&state.phase) {
        let updated_ms = chrono::DateTime::parse_from_rfc3339(&state.updated_at)
            .or_else(|_| chrono::DateTime::parse_from_rfc3339(&state.started_at))
            .map(|d| d.timestamp_millis())
            .unwrap_or_else(|_| Utc::now().timestamp_millis());
        let age_ms = (Utc::now().timestamp_millis() - updated_ms).max(0);
        let pid_dead = match state.pid {
            Some(pid) => !is_pid_alive(pid),
            None => age_ms > 90_000,
        };
        if (state.phase != "queued" && pid_dead) || age_ms > 10 * 60_000 {
            state.phase = "failed".to_string();
            state.updated_at = Utc::now().to_rfc3339();
            state.message = "Updater process exited unexpectedly before completion".to_string();
            if state.error.is_none() {
                state.error = Some("Updater process terminated unexpectedly".to_string());
            }
            let _ = write_json_atomic(&fp, &state);
        }
    }
    Some(state)
}

fn acquire_update_lock(data_dir: &Path, job_id: &str) -> bool {
    let fp = lock_file_path(data_dir);
    if let Some(parent) = fp.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(raw) = std::fs::read_to_string(&fp) {
        if let Ok(existing) = serde_json::from_str::<UpdateLockFile>(&raw) {
            if existing.pid != 0 && existing.pid != std::process::id() && is_pid_alive(existing.pid)
            {
                return false;
            }
        }
    }
    let payload = UpdateLockFile {
        pid: std::process::id(),
        job_id: job_id.to_string(),
        started_at: Utc::now().to_rfc3339(),
    };
    write_json_atomic(&fp, &payload).is_ok()
}

fn release_update_lock(data_dir: &Path, job_id: &str) {
    let fp = lock_file_path(data_dir);
    if !fp.exists() {
        return;
    }
    if let Ok(raw) = std::fs::read_to_string(&fp) {
        if let Ok(existing) = serde_json::from_str::<UpdateLockFile>(&raw) {
            if !existing.job_id.is_empty()
                && existing.job_id != job_id
                && existing.pid != std::process::id()
            {
                return;
            }
        }
    }
    let _ = std::fs::remove_file(&fp);
}

pub fn extract_release_notes(body: &str) -> Vec<String> {
    let mut bullets = Vec::new();
    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.is_empty() || HEADING_RE.is_match(line) || FULL_CHANGELOG_RE.is_match(line) {
            continue;
        }
        let s = BULLET_RE.replace(line, "");
        let s = NUM_LIST_RE.replace(&s, "");
        let s = BOLD_RE.replace_all(&s, "$1");
        let s = CODE_RE.replace_all(&s, "$1");
        let s = PR_ATTRIB_RE.replace(&s, "");
        let cleaned = s.trim();
        if cleaned.chars().count() < 3 {
            continue;
        }
        bullets.push(cleaned.chars().take(220).collect());
        if bullets.len() >= 10 {
            break;
        }
    }
    bullets
}

fn host_arch_slug() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => other,
    }
}

pub fn parse_github_release(raw: &Value) -> Option<ReleaseInfo> {
    let tag = raw.get("tag_name")?.as_str()?.trim().to_string();
    if !is_valid_semver_tag(&tag) {
        return None;
    }
    let version = normalize_version(&tag);
    let assets = raw
        .get("assets")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let arch = host_arch_slug();
    let arch_exact = format!("mac-host-monitor-{tag}-darwin-{arch}.tar.gz");
    let arch_suffix = format!("-darwin-{arch}.tar.gz");
    let dist_exact = format!("mac-host-monitor-{tag}-dist.tar.gz");

    let find_asset = |pred: &dyn Fn(&str) -> bool| {
        assets.iter().find(|a| {
            a.get("name")
                .and_then(|v| v.as_str())
                .map(pred)
                .unwrap_or(false)
        })
    };

    let dist_asset = find_asset(&|n| n == arch_exact)
        .or_else(|| find_asset(&|n| n.ends_with(&arch_suffix)))
        .or_else(|| find_asset(&|n| n == dist_exact))
        .or_else(|| find_asset(&|n| n.ends_with("-dist.tar.gz")));

    let checksum_asset = find_asset(&|n| {
        let lower = n.to_lowercase();
        lower == "sha256sums" || lower == "sha256sums.txt"
    });

    let body = raw
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let notes = extract_release_notes(&body);

    Some(ReleaseInfo {
        tag: tag.clone(),
        version,
        name: raw
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("Mac Host Monitor {tag}")),
        published_at: raw
            .get("published_at")
            .or_else(|| raw.get("created_at"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        html_url: raw
            .get("html_url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("{RELEASES_PAGE_URL}/tag/{tag}")),
        body,
        notes,
        dist_asset_url: dist_asset
            .and_then(|a| a.get("browser_download_url"))
            .and_then(|v| v.as_str())
            .map(String::from),
        dist_asset_name: dist_asset
            .and_then(|a| a.get("name"))
            .and_then(|v| v.as_str())
            .map(String::from),
        checksum_asset_url: checksum_asset
            .and_then(|a| a.get("browser_download_url"))
            .and_then(|v| v.as_str())
            .map(String::from),
        source_tarball_url: format!(
            "https://github.com/{REPO_SLUG}/archive/refs/tags/{}.tar.gz",
            urlencoding::encode(&tag)
        ),
    })
}

fn read_release_cache(data_dir: &Path) -> Option<ReleaseCacheFile> {
    let raw = std::fs::read_to_string(release_cache_path(data_dir)).ok()?;
    serde_json::from_str(&raw).ok()
}

async fn fetch_release_by_path(
    http: &reqwest::Client,
    api_base: &str,
    api_path: &str,
    etag: Option<&str>,
    rate_limit_until: &Mutex<i64>,
) -> Result<FetchLatestOutcome> {
    let url = format!(
        "{}/repos/{REPO_SLUG}/{api_path}",
        api_base.trim_end_matches('/')
    );
    let mut req = http
        .get(&url)
        .timeout(Duration::from_secs(10))
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", format!("mac-host-monitor/{APP_VERSION}"));
    if let Ok(tok) = std::env::var("GITHUB_TOKEN").or_else(|_| std::env::var("GH_TOKEN")) {
        let trimmed = tok.trim();
        if !trimmed.is_empty() {
            req = req.header("Authorization", format!("Bearer {trimmed}"));
        }
    }
    if let Some(e) = etag.filter(|s| !s.is_empty()) {
        req = req.header("If-None-Match", e);
    }

    let res = req.send().await?;
    let status = res.status().as_u16();
    let resp_etag = res
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(String::from)
        .or_else(|| etag.map(String::from))
        .unwrap_or_default();

    if status == 304 {
        return Ok(FetchLatestOutcome {
            not_modified: true,
            etag: resp_etag,
            release: None,
        });
    }
    if (status == 403 || status == 429)
        && res
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            == Some("0")
    {
        let reset_ms = res
            .headers()
            .get("x-ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|&s| s > 0)
            .map(|s| s * 1000 + 2_000)
            .unwrap_or_else(|| Utc::now().timestamp_millis() + 5 * 60_000);
        *rate_limit_until.lock().await = reset_ms;
    }
    if status == 404 {
        return Ok(FetchLatestOutcome {
            not_modified: false,
            etag: resp_etag,
            release: None,
        });
    }
    if !(200..300).contains(&status) {
        return Err(anyhow!("GitHub API HTTP {status}"));
    }
    let body: Value = res.json().await?;
    Ok(FetchLatestOutcome {
        not_modified: false,
        etag: resp_etag,
        release: parse_github_release(&body),
    })
}

pub async fn check_for_updates(
    http: &reqwest::Client,
    cfg: &AppConfig,
    force: bool,
    current_override: Option<&BuildMeta>,
) -> UpdateCheckResult {
    let base = github_api_base();
    let rl = Mutex::new(0i64);
    check_for_updates_with_base(http, cfg, &base, force, current_override, &rl).await
}

async fn check_for_updates_with_base(
    http: &reqwest::Client,
    cfg: &AppConfig,
    api_base: &str,
    force: bool,
    current_override: Option<&BuildMeta>,
    rate_limit_until: &Mutex<i64>,
) -> UpdateCheckResult {
    let current = current_override
        .cloned()
        .unwrap_or_else(|| get_build_meta(&cfg.data_dir));
    let cached = read_release_cache(&cfg.data_dir);
    let now_ms = Utc::now().timestamp_millis();

    let build_res = |ok: bool,
                     checked_ms: i64,
                     is_cached: bool,
                     latest: Option<ReleaseInfo>,
                     error: Option<String>| {
        let update_available = latest
            .as_ref()
            .map(|rel| compare_semver(&rel.version, &current.version).is_gt())
            .unwrap_or(false);
        let checked_at = chrono::DateTime::from_timestamp_millis(checked_ms)
            .map(|d| d.to_rfc3339())
            .unwrap_or_else(|| Utc::now().to_rfc3339());
        UpdateCheckResult {
            ok,
            checked_at,
            cached: is_cached,
            repo: REPO_SLUG.to_string(),
            releases_url: RELEASES_PAGE_URL.to_string(),
            current: current.clone(),
            latest,
            update_available,
            error,
        }
    };

    if !force {
        if let Some(c) = &cached {
            let age = (now_ms - c.checked_at).max(0) as u64;
            if age < cache_ttl_ms() {
                return build_res(true, c.checked_at, true, c.release.clone(), None);
            }
            if *rate_limit_until.lock().await > now_ms {
                return build_res(true, c.checked_at, true, c.release.clone(), None);
            }
        }
    }

    let cond_etag = cached
        .as_ref()
        .filter(|c| c.release.is_some())
        .and_then(|c| c.etag.as_deref());

    match fetch_release_by_path(
        http,
        api_base,
        "releases/latest",
        cond_etag,
        rate_limit_until,
    )
    .await
    {
        Ok(outcome) => {
            let latest = if outcome.not_modified {
                cached.as_ref().and_then(|c| c.release.clone())
            } else {
                outcome.release
            };
            let next_etag = if !outcome.etag.is_empty() {
                Some(outcome.etag)
            } else if outcome.not_modified {
                cached.as_ref().and_then(|c| c.etag.clone())
            } else {
                None
            };
            let checked_ms = Utc::now().timestamp_millis();
            let _ = write_json_atomic(
                &release_cache_path(&cfg.data_dir),
                &ReleaseCacheFile {
                    checked_at: checked_ms,
                    etag: next_etag,
                    release: latest.clone(),
                },
            );
            build_res(true, checked_ms, false, latest, None)
        }
        Err(err) => {
            let fallback = cached.as_ref().and_then(|c| c.release.clone());
            let checked_ms = cached.as_ref().map(|c| c.checked_at).unwrap_or(now_ms);
            build_res(
                false,
                checked_ms,
                cached.is_some(),
                fallback,
                Some(err.to_string()),
            )
        }
    }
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

fn refresh_mhm_wrapper(runtime_dir: &Path) -> Option<String> {
    let home = dirs::home_dir()?;
    let candidates = [
        PathBuf::from("/opt/homebrew/bin/mhm"),
        PathBuf::from("/usr/local/bin/mhm"),
        home.join(".local/bin/mhm"),
    ];
    let target = candidates.into_iter().find(|p| p.exists()).or_else(|| {
        let brew = PathBuf::from("/opt/homebrew/bin");
        if brew.exists() {
            Some(brew.join("mhm"))
        } else {
            let local_bin = home.join(".local/bin");
            let _ = std::fs::create_dir_all(&local_bin);
            Some(local_bin.join("mhm"))
        }
    })?;
    let bin = runtime_dir.join("bin/mhm");
    let script = format!("#!/usr/bin/env bash\nexec \"{}\" \"$@\"\n", bin.display());
    std::fs::write(&target, script).ok()?;
    let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
    Some(target.to_string_lossy().into_owned())
}

fn sync_installed_skills(skill_src_dir: &Path) -> Vec<String> {
    if !skill_src_dir.join("SKILL.md").exists() {
        return Vec::new();
    }
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let targets = [
        home.join(".hermes/skills/devops/mac-host-monitor"),
        home.join(".agents/skills/mac-host-monitor"),
        home.join(".claude/skills/mac-host-monitor"),
    ];
    let mut updated = Vec::new();
    for dst in targets {
        if !dst.exists() {
            continue;
        }
        if copy_dir_recursive(skill_src_dir, &dst).is_ok() {
            updated.push(dst.to_string_lossy().into_owned());
        }
    }
    updated
}

fn current_uid() -> u32 {
    unsafe { libc::getuid() }
}

async fn kickstart_runtime_service(node_mode: bool) -> Result<()> {
    let uid = current_uid();
    let label = if node_mode { NODE_LABEL } else { WEB_LABEL };
    let out = tokio::time::timeout(
        Duration::from_secs(15),
        Command::new("launchctl")
            .args(["kickstart", "-k", &format!("gui/{uid}/{label}")])
            .output(),
    )
    .await??;
    if !out.status.success() {
        return Err(anyhow!(
            "launchctl kickstart failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

async fn wait_for_node_agent_healthy(timeout_ms: u64) -> (bool, Option<u32>, Option<String>) {
    let uid = current_uid();
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut last_err = "Node agent PID not ready".to_string();
    while Instant::now() < deadline {
        if let Ok(Ok(out)) = tokio::time::timeout(
            Duration::from_secs(3),
            Command::new("launchctl")
                .args(["print", &format!("gui/{uid}/{NODE_LABEL}")])
                .output(),
        )
        .await
        {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                if let Some(caps) = LAUNCHCTL_PID_RE.captures(&stdout) {
                    if let Ok(pid) = caps[1].parse::<u32>() {
                        tokio::time::sleep(Duration::from_millis(1200)).await;
                        if is_pid_alive(pid) {
                            return (true, Some(pid), None);
                        }
                        last_err = format!("Process {pid} exited immediately");
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    (false, None, Some(last_err))
}

async fn wait_for_health(
    http: &reqwest::Client,
    expected_version: Option<&str>,
    expected_built_at: Option<&str>,
    timeout_ms: u64,
) -> (bool, Option<Value>, Option<String>) {
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8095);
    let url = format!("http://127.0.0.1:{port}/api/health");
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut last_err = "No response".to_string();
    while Instant::now() < deadline {
        match http
            .get(&url)
            .timeout(Duration::from_millis(2500))
            .send()
            .await
        {
            Ok(res) if res.status().is_success() => {
                if let Ok(body) = res.json::<Value>().await {
                    if body.get("status").and_then(|v| v.as_str()) == Some("ok") {
                        let built_ok = match expected_built_at.filter(|s| !s.is_empty()) {
                            Some(eb) => body.get("builtAt").and_then(|v| v.as_str()) == Some(eb),
                            None => true,
                        };
                        let ver_ok = match expected_version.filter(|s| !s.is_empty()) {
                            Some(ev) => {
                                let got =
                                    body.get("version").and_then(|v| v.as_str()).unwrap_or("");
                                normalize_version(got) == normalize_version(ev)
                            }
                            None => true,
                        };
                        if built_ok && ver_ok {
                            return (true, Some(body), None);
                        }
                        last_err = format!(
                            "Waiting for new build (got version={}, builtAt={})",
                            body.get("version").and_then(|v| v.as_str()).unwrap_or("?"),
                            body.get("builtAt").and_then(|v| v.as_str()).unwrap_or("?"),
                        );
                    }
                }
            }
            Ok(res) => last_err = format!("HTTP {}", res.status().as_u16()),
            Err(err) => last_err = err.to_string(),
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    (false, None, Some(last_err))
}

fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub async fn run_atomic_update(
    http: &reqwest::Client,
    cfg: &AppConfig,
    opts: RunAtomicUpdateOptions,
) -> Result<UpdateJobState> {
    let api_base = github_api_base();
    run_atomic_update_with_base(http, cfg, &api_base, opts).await
}

async fn run_atomic_update_with_base(
    http: &reqwest::Client,
    cfg: &AppConfig,
    api_base: &str,
    opts: RunAtomicUpdateOptions,
) -> Result<UpdateJobState> {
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

    let push = |st: &mut UpdateJobState, log_line: Option<String>| {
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
    };

    let stage_root = cfg.data_dir.join(".staging").join(&job_id);
    let runtime_app_dir = get_runtime_app_dir(&cfg.data_dir);
    let app_next_dir = cfg.data_dir.join("app.next");
    let app_prev_dir = cfg.data_dir.join("app.prev");
    let app_prev_old_dir = cfg.data_dir.join("app.prev.old");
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

        let target_version = release.version.clone();
        let target_tag = release.tag.clone();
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

        let extract_dir = stage_root.join("extracted");
        std::fs::create_dir_all(&extract_dir)?;
        if app_next_dir.exists() {
            std::fs::remove_dir_all(&app_next_dir)?;
        }
        std::fs::create_dir_all(app_next_dir.join("bin"))?;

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

        if let Some(sum_url) = release.checksum_asset_url.as_deref() {
            let sum_path = stage_root.join("SHA256SUMS.txt");
            download_file(http, sum_url, &sum_path).await?;
            let sum_text = std::fs::read_to_string(&sum_path)?;
            if let Some(expected) = parse_checksum_for_file(&sum_text, &dist_name) {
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
        }

        state.phase = "preparing".to_string();
        state.progress = 48;
        state.message = format!("Extracting prebuilt bundle {target_tag}…");
        push(&mut state, Some(format!("tar -xzf {dist_name}")));

        let tar_out = tokio::time::timeout(
            Duration::from_secs(30),
            Command::new("/usr/bin/tar")
                .args([
                    "-xzf",
                    &archive_path.to_string_lossy(),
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

        let pkg_root = find_single_top_dir(&extract_dir);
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

        let mut staged_built_at = Utc::now().to_rfc3339();
        let meta_src = pkg_root.join("build-meta.json");
        let meta = if let Ok(raw_meta) = std::fs::read_to_string(&meta_src) {
            if let Ok(parsed) = serde_json::from_str::<Value>(&raw_meta) {
                let ver = parsed
                    .get("version")
                    .and_then(|v| v.as_str())
                    .map(normalize_version)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| target_version.clone());
                let tag = parsed
                    .get("tag")
                    .and_then(|v| v.as_str())
                    .map(normalize_tag)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| target_tag.clone());
                let commit = parsed
                    .get("commit")
                    .and_then(|v| v.as_str())
                    .unwrap_or("release")
                    .to_string();
                staged_built_at = parsed
                    .get("builtAt")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or(staged_built_at);
                BuildMeta {
                    version: ver,
                    tag,
                    commit,
                    built_at: staged_built_at.clone(),
                    source: "release-dist".to_string(),
                }
            } else {
                BuildMeta {
                    version: target_version.clone(),
                    tag: target_tag.clone(),
                    commit: "release".to_string(),
                    built_at: staged_built_at.clone(),
                    source: "release-dist".to_string(),
                }
            }
        } else {
            BuildMeta {
                version: target_version.clone(),
                tag: target_tag.clone(),
                commit: "release".to_string(),
                built_at: staged_built_at.clone(),
                source: "release-dist".to_string(),
            }
        };
        write_json_atomic(&app_next_dir.join("build-meta.json"), &meta)?;

        // Smoke-test staged binary before touching live runtime
        state.progress = 62;
        push(
            &mut state,
            Some("Verifying staged binary with mhm version --json…".to_string()),
        );
        let smoke = tokio::time::timeout(
            Duration::from_secs(5),
            Command::new(&staged_bin)
                .args(["version", "--json"])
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

        // Atomic swap
        state.phase = "staging".to_string();
        state.progress = 74;
        state.message = format!("Swapping runtime to {target_tag}…");
        push(
            &mut state,
            Some(format!(
                "backup app -> app.prev && swap app.next -> app ({target_tag})"
            )),
        );

        if app_prev_old_dir.exists() {
            std::fs::remove_dir_all(&app_prev_old_dir)?;
        }
        if app_prev_dir.exists() {
            std::fs::rename(&app_prev_dir, &app_prev_old_dir)?;
        }
        if runtime_app_dir.exists() {
            std::fs::rename(&runtime_app_dir, &app_prev_dir)?;
        }
        std::fs::rename(&app_next_dir, &runtime_app_dir)?;
        swapped = true;
        if app_prev_old_dir.exists() {
            let _ = std::fs::remove_dir_all(&app_prev_old_dir);
        }

        if !skip_side_effects {
            if let Some(wrapper) = refresh_mhm_wrapper(&runtime_app_dir) {
                state.progress = 80;
                push(
                    &mut state,
                    Some(format!("Refreshed CLI wrapper: {wrapper}")),
                );
            }
            let synced = sync_installed_skills(&runtime_app_dir.join("skills/mac-host-monitor"));
            if !synced.is_empty() {
                state.progress = 82;
                push(
                    &mut state,
                    Some(format!("Synced local skill ({} path(s))", synced.len())),
                );
            }

            let node_mode = cfg.is_node_mode();
            let target_label = if node_mode { NODE_LABEL } else { WEB_LABEL };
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
                        "{NODE_LABEL} active (PID {}, v{target_version})",
                        pid.unwrap_or(0)
                    )),
                );
            } else {
                let (ok, body, err) =
                    wait_for_health(http, Some(&target_version), Some(&staged_built_at), 15_000)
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
                    refresh_mhm_wrapper(&runtime_app_dir);
                    let node_mode = cfg.is_node_mode();
                    let _ = kickstart_runtime_service(node_mode).await;
                    if node_mode {
                        let _ = wait_for_node_agent_healthy(10_000).await;
                    } else {
                        let _ = wait_for_health(http, None, None, 12_000).await;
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
    let _ = std::fs::remove_dir_all(&app_next_dir);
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
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let log_dir = home.join("Library/Logs/macmini-monitor");
    std::fs::create_dir_all(&log_dir)?;
    let updater_log = log_dir.join("updater.log");
    let web_port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8095);
    let plist_content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{UPDATER_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
    <string>update</string>
    <string>--run-job</string>
    <string>--version</string>
    <string>{}</string>
    <string>--job-id</string>
    <string>{}</string>
  </array>
  <key>WorkingDirectory</key>
  <string>{}</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>MONITOR_CONFIG_DIR</key>
    <string>{}</string>
    <key>MONITOR_DATA_DIR</key>
    <string>{}</string>
    <key>PORT</key>
    <string>{web_port}</string>
    <key>PATH</key>
    <string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <false/>
  <key>StandardOutPath</key>
  <string>{}</string>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
        xml_escape(&exe_path.to_string_lossy()),
        xml_escape(&target_tag),
        xml_escape(&job_id),
        xml_escape(&cfg.data_dir.to_string_lossy()),
        xml_escape(&cfg.config_dir.to_string_lossy()),
        xml_escape(&cfg.data_dir.to_string_lossy()),
        xml_escape(&updater_log.to_string_lossy()),
        xml_escape(&updater_log.to_string_lossy()),
    );

    let plist_path = updater_plist_path(&cfg.data_dir);
    std::fs::write(&plist_path, plist_content)?;

    let uid = current_uid();
    let _ = Command::new("launchctl")
        .args(["bootout", &format!("gui/{uid}/{UPDATER_LABEL}")])
        .output()
        .await;
    for _ in 0..20 {
        let chk = Command::new("launchctl")
            .args(["print", &format!("gui/{uid}/{UPDATER_LABEL}")])
            .output()
            .await;
        if !matches!(chk, Ok(o) if o.status.success()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let boot = Command::new("launchctl")
        .args([
            "bootstrap",
            &format!("gui/{uid}"),
            &plist_path.to_string_lossy(),
        ])
        .output()
        .await;
    if !matches!(&boot, Ok(o) if o.status.success()) {
        let err_msg = match boot {
            Ok(o) => String::from_utf8_lossy(&o.stderr).trim().to_string(),
            Err(e) => e.to_string(),
        };
        let mut failed = initial;
        failed.phase = "failed".to_string();
        failed.progress = 0;
        failed.updated_at = Utc::now().to_rfc3339();
        failed.completed_at = Some(Utc::now().to_rfc3339());
        failed.message = "Failed to launch isolated updater service".to_string();
        failed.error = Some(err_msg.clone());
        failed
            .logs
            .push(format!("launchctl bootstrap failed: {err_msg}"));
        let _ = write_json_atomic(&state_file_path(&cfg.data_dir), &failed);
        return Err(anyhow!(err_msg));
    }

    Ok(StartUpdateResponse {
        started: true,
        already_running: None,
        state: initial,
    })
}

pub struct ReleaseWatcher {
    latest_check: RwLock<Option<UpdateCheckResult>>,
    last_sig: RwLock<String>,
    tx: broadcast::Sender<()>,
    stop_tx: watch::Sender<bool>,
    rate_limit_until: Mutex<i64>,
}

fn release_sig(res: &UpdateCheckResult) -> String {
    format!(
        "{}|{}|{}|{}|{}",
        res.ok,
        res.latest.as_ref().map(|r| r.tag.as_str()).unwrap_or(""),
        res.latest
            .as_ref()
            .map(|r| r.published_at.as_str())
            .unwrap_or(""),
        res.latest.as_ref().map(|r| r.body.len()).unwrap_or(0),
        res.checked_at,
    )
}

impl ReleaseWatcher {
    pub fn new(data_dir: &Path, boot_meta: &BuildMeta) -> Arc<Self> {
        let (tx, _) = broadcast::channel(32);
        let (stop_tx, _) = watch::channel(false);
        let initial = read_release_cache(data_dir).map(|c| {
            let update_available = c
                .release
                .as_ref()
                .map(|r| compare_semver(&r.version, &boot_meta.version).is_gt())
                .unwrap_or(false);
            let checked_at = chrono::DateTime::from_timestamp_millis(c.checked_at)
                .map(|d| d.to_rfc3339())
                .unwrap_or_else(|| Utc::now().to_rfc3339());
            UpdateCheckResult {
                ok: true,
                checked_at,
                cached: true,
                repo: REPO_SLUG.to_string(),
                releases_url: RELEASES_PAGE_URL.to_string(),
                current: boot_meta.clone(),
                latest: c.release,
                update_available,
                error: None,
            }
        });
        let sig = initial.as_ref().map(release_sig).unwrap_or_default();
        Arc::new(Self {
            latest_check: RwLock::new(initial),
            last_sig: RwLock::new(sig),
            tx,
            stop_tx,
            rate_limit_until: Mutex::new(0),
        })
    }

    pub fn start(self: &Arc<Self>, http: reqwest::Client, cfg: AppConfig, boot_meta: BuildMeta) {
        if std::env::var("DISABLE_RELEASE_WATCHER").as_deref() == Ok("1") {
            return;
        }
        let me = Arc::clone(self);
        let mut stop_rx = self.stop_tx.subscribe();
        let interval = Duration::from_millis(cache_ttl_ms());
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(3)) => {
                    let _ = me.refresh(&http, &cfg, &boot_meta, false).await;
                }
                _ = stop_rx.changed() => return,
            }
            let mut ticker = tokio::time::interval(interval);
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        let _ = me.refresh(&http, &cfg, &boot_meta, false).await;
                    }
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        });
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.tx.subscribe()
    }

    pub fn notify(&self) {
        let _ = self.tx.send(());
    }

    pub async fn refresh(
        &self,
        http: &reqwest::Client,
        cfg: &AppConfig,
        boot_meta: &BuildMeta,
        force: bool,
    ) -> UpdateCheckResult {
        let base = github_api_base();
        let res = check_for_updates_with_base(
            http,
            cfg,
            &base,
            force,
            Some(boot_meta),
            &self.rate_limit_until,
        )
        .await;
        self.record_check(res.clone(), boot_meta).await;
        res
    }

    pub async fn record_check(&self, mut res: UpdateCheckResult, boot_meta: &BuildMeta) {
        res.current = boot_meta.clone();
        res.update_available = res
            .latest
            .as_ref()
            .map(|r| compare_semver(&r.version, &boot_meta.version).is_gt())
            .unwrap_or(false);
        let sig = release_sig(&res);
        *self.latest_check.write().await = Some(res);
        let mut last = self.last_sig.write().await;
        if *last != sig {
            *last = sig;
            let _ = self.tx.send(());
        }
    }

    pub async fn get_snapshot(
        &self,
        boot_meta: &BuildMeta,
        data_dir: &Path,
    ) -> VersionStreamSnapshot {
        let version = self.latest_check.read().await.clone().map(|mut v| {
            v.current = boot_meta.clone();
            v.update_available = v
                .latest
                .as_ref()
                .map(|r| compare_semver(&r.version, &boot_meta.version).is_gt())
                .unwrap_or(false);
            v
        });
        VersionStreamSnapshot {
            boot: boot_meta.clone(),
            version,
            job: read_update_job_state(data_dir),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_cfg(dir: &Path) -> AppConfig {
        AppConfig {
            config_dir: dir.join("cfg"),
            data_dir: dir.join("data"),
            node_env_file: dir.join("cfg/node.env"),
            access_env_file: dir.join("cfg/access.env"),
            mcp_env_file: dir.join("cfg/mcp.env"),
            alerts_env_file: dir.join("cfg/alerts.env"),
            services_config_file: None,
            services_d_dir: dir.join("cfg/services.d"),
            victoria_logs_url: "http://127.0.0.1:9".to_string(),
            beszel_db_path: dir.join("beszel.db"),
        }
    }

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

    #[test]
    fn extracts_notes_and_selects_multi_arch_asset() {
        let arch = host_arch_slug();
        let raw = json!({
            "tag_name": "v2.5.0",
            "name": "v2.5.0",
            "published_at": "2026-12-21T00:00:00Z",
            "html_url": "https://github.com/Xeonice/mac-host-monitor/releases/tag/v2.5.0",
            "body": "## Changes\n- **Fast** `Rust` server by @dev in https://github.com/org/repo/pull/1\n1. Zero Node.js\nFull Changelog: https://example.com",
            "assets": [
                { "name": "mac-host-monitor-v2.5.0-dist.tar.gz", "browser_download_url": "https://ex/legacy.tar.gz" },
                { "name": format!("mac-host-monitor-v2.5.0-darwin-{arch}.tar.gz"), "browser_download_url": "https://ex/arch.tar.gz" },
                { "name": "SHA256SUMS.txt", "browser_download_url": "https://ex/sums.txt" }
            ]
        });
        let rel = parse_github_release(&raw).unwrap();
        assert_eq!(
            rel.dist_asset_url.as_deref(),
            Some("https://ex/arch.tar.gz")
        );
        assert_eq!(
            rel.checksum_asset_url.as_deref(),
            Some("https://ex/sums.txt")
        );
        assert_eq!(rel.notes, vec!["Fast Rust server", "Zero Node.js"]);
    }

    #[tokio::test]
    async fn github_check_supports_etag_304_caching() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_cfg(dir.path());
        std::fs::create_dir_all(&cfg.data_dir).unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);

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
                let count = hits_c.fetch_add(1, Ordering::SeqCst);
                if req.to_lowercase().contains("if-none-match: \"etag-v290\"") && count >= 1 {
                    let _ = s
                        .write_all(b"HTTP/1.1 304 Not Modified\r\nETag: \"etag-v290\"\r\nConnection: close\r\n\r\n")
                        .await;
                } else {
                    let body = json!({
                        "tag_name": "v2.9.0",
                        "name": "v2.9.0",
                        "body": "- Native Rust update",
                        "assets": []
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"etag-v290\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                }
            }
        });

        let http = reqwest::Client::new();
        let rl = Mutex::new(0i64);
        let base = format!("http://{addr}");
        let r1 = check_for_updates_with_base(&http, &cfg, &base, true, None, &rl).await;
        assert!(r1.ok);
        assert!(r1.update_available);
        assert_eq!(r1.latest.as_ref().unwrap().tag, "v2.9.0");

        let r2 = check_for_updates_with_base(&http, &cfg, &base, true, None, &rl).await;
        assert!(r2.ok);
        assert_eq!(r2.latest.as_ref().unwrap().tag, "v2.9.0");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        srv.abort();
    }

    #[tokio::test]
    async fn atomic_swap_smoke_check_and_sha256_mismatch_guard() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_cfg(dir.path());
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

        // 2. Valid local tarball swaps atomically & saves app.prev
        let good_tar = create_release_tarball(
            dir.path(),
            "good.tar.gz",
            "#!/bin/sh\necho '{\"version\":\"2.9.0\"}'\n",
            "v2.9.0",
        )
        .await;
        let good_st = run_atomic_update(
            &http,
            &cfg,
            RunAtomicUpdateOptions {
                target_version: Some("v2.9.0".to_string()),
                local_dist_tarball: Some(good_tar),
                skip_restart: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(good_st.phase, "completed");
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
        let mm_st = run_atomic_update_with_base(
            &http,
            &cfg,
            &format!("http://{addr}"),
            RunAtomicUpdateOptions {
                target_version: Some("v3.0.0".to_string()),
                skip_restart: true,
                ..Default::default()
            },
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
    }
}
