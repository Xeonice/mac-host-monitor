use anyhow::{anyhow, Result};
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::sync::{broadcast, watch, Mutex, RwLock};

use crate::config::{env_non_empty, AppConfig};
use crate::deploy::job::{read_update_job_state, write_json_atomic, UpdateJobState};
use crate::util::rfc3339_from_millis;
use crate::version::{
    compare_semver, get_build_meta, is_valid_semver_tag, normalize_version, BuildMeta, APP_VERSION,
    RELEASES_PAGE_URL, REPO_SLUG,
};

const DEFAULT_RELEASE_CHECK_INTERVAL_MS: u64 = 2 * 60 * 1000;

static HEADING_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#{1,6}\s").unwrap());
static FULL_CHANGELOG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^full changelog:").unwrap());
static BULLET_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[-*•]\s+").unwrap());
static NUM_LIST_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+\.\s+").unwrap());
static BOLD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*\*([^*]+)\*\*").unwrap());
static CODE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([^`]+)`").unwrap());
static PR_ATTRIB_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+by\s+@[\w-]+\s+in\s+https?://\S+$").unwrap());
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
pub struct VersionStreamSnapshot {
    pub boot: BuildMeta,
    pub version: Option<UpdateCheckResult>,
    pub job: Option<UpdateJobState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReleaseCacheFile {
    pub(super) checked_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) etag: Option<String>,
    pub(super) release: Option<ReleaseInfo>,
}

pub(super) struct FetchLatestOutcome {
    pub(super) not_modified: bool,
    pub(super) etag: String,
    pub(super) release: Option<ReleaseInfo>,
}

fn cache_ttl_ms() -> u64 {
    std::env::var("MONITOR_RELEASE_CHECK_INTERVAL_MS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .map(|v| v.clamp(30_000, 3_600_000))
        .unwrap_or(DEFAULT_RELEASE_CHECK_INTERVAL_MS)
}

pub(super) fn github_api_base() -> String {
    env_non_empty("GITHUB_API_BASE")
        .map(|s| s.trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://api.github.com".to_string())
}

pub(super) fn release_cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("release-cache.json")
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

pub(super) fn host_arch_slug() -> &'static str {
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

pub(super) fn read_release_cache(data_dir: &Path) -> Option<ReleaseCacheFile> {
    let raw = std::fs::read_to_string(release_cache_path(data_dir)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub(super) async fn fetch_release_by_path(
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
    if let Some(tok) = env_non_empty("GITHUB_TOKEN").or_else(|| env_non_empty("GH_TOKEN")) {
        req = req.header("Authorization", format!("Bearer {tok}"));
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

pub(super) async fn check_for_updates_with_base(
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
        let checked_at = rfc3339_from_millis(checked_ms).unwrap_or_else(|| Utc::now().to_rfc3339());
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
            let checked_at =
                rfc3339_from_millis(c.checked_at).unwrap_or_else(|| Utc::now().to_rfc3339());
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
    use crate::config::test_config;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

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
        let cfg = test_config(dir.path());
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
}
