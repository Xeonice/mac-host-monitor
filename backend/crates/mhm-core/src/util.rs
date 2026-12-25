use anyhow::{Context, Result};
use regex::Regex;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::process::Command;

static NON_SERVICE_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9-_]+").unwrap());
static K8S_POD_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-[a-z0-9]{5,10}(-[a-z0-9]{5})?$").unwrap());

pub const MIB: f64 = 1024.0 * 1024.0;
pub const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
pub const TIB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;

/// Default PATH used when spawning system and Homebrew commands.
pub fn default_search_path() -> String {
    let current = std::env::var("PATH").unwrap_or_default();
    let mut parts = vec![
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ];
    if !current.is_empty() {
        parts.push(&current);
    }
    parts.join(":")
}

/// Executes a command with a standard search `PATH`, optional extra environment
/// variables, and a timeout, returning stdout if the process exits successfully.
pub async fn run_cmd_stdout(
    bin: impl AsRef<OsStr>,
    args: &[&str],
    timeout_ms: u64,
    extra_env: &[(&str, &str)],
) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("PATH", default_search_path())
        .kill_on_drop(true);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let out = tokio::time::timeout(Duration::from_millis(timeout_ms), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Rounds `val` to `places` decimal places; returns `0.0` for non-finite values.
pub fn round_to(val: f64, places: i32) -> f64 {
    if !val.is_finite() {
        return 0.0;
    }
    let factor = 10_f64.powi(places);
    (val * factor).round() / factor
}

pub fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn xml_unescape(raw: &str) -> String {
    raw.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Lists non-hidden `.yaml` / `.yml` files in `dir`, sorted by filename.
pub fn list_yaml_files(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(String, PathBuf)> = rd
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
}

/// Formats a Unix millisecond timestamp as RFC 3339.
pub fn rfc3339_from_millis(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms).map(|d| d.to_rfc3339())
}

/// Replaces disallowed characters (matched by `disallowed`) with `sep`, trims
/// leading/trailing `sep`, and truncates to `max_len` characters. Returns `None`
/// if the result is empty.
pub fn slugify(raw: &str, disallowed: &Regex, sep: char, max_len: usize) -> Option<String> {
    let mut sep_buf = [0u8; 4];
    let sep_str: &str = sep.encode_utf8(&mut sep_buf);
    let replaced = disallowed.replace_all(raw, sep_str);
    let trimmed = replaced.trim_matches(sep);
    let out: String = trimmed.chars().take(max_len).collect();
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Normalizes an arbitrary string into a lowercase service ID (`[a-z0-9-_]`),
/// bounded to `max_len` characters and using `fallback` if empty.
pub fn sanitize_service_id(raw: &str, max_len: usize, fallback: impl FnOnce() -> String) -> String {
    slugify(&raw.to_lowercase(), &NON_SERVICE_ID_RE, '-', max_len).unwrap_or_else(fallback)
}

pub fn find_executable(candidates: &[&str]) -> Option<PathBuf> {
    for raw in candidates {
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        let p = Path::new(s);
        if let Ok(meta) = std::fs::metadata(p) {
            if meta.is_file() && (meta.permissions().mode() & 0o111 != 0) {
                return Some(p.to_path_buf());
            }
        }
    }
    None
}

/// Locates a CLI binary across standard Homebrew / system paths (and known macOS
/// app bundle paths such as Tailscale).
pub fn find_binary(name: &str) -> Option<PathBuf> {
    let brew = format!("/opt/homebrew/bin/{name}");
    let local = format!("/usr/local/bin/{name}");
    let sys = format!("/usr/bin/{name}");
    if name == "tailscale" {
        find_executable(&[
            &brew,
            &local,
            &sys,
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ])
    } else {
        find_executable(&[&brew, &local, &sys])
    }
}

/// Strips the trailing Kubernetes Deployment/ReplicaSet random suffix from a Pod name,
/// falling back to the original name if stripping would leave an empty string.
pub fn strip_k8s_pod_suffix(pod_name: &str) -> String {
    let stripped = K8S_POD_SUFFIX_RE.replace(pod_name, "");
    if stripped.is_empty() {
        pod_name.to_string()
    } else {
        stripped.into_owned()
    }
}

fn resolve_atomic_write_target(path: &Path) -> Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..40 {
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                if let Ok(canon) = std::fs::canonicalize(&current) {
                    return Ok(canon);
                }
                let link_target = std::fs::read_link(&current).with_context(|| {
                    format!("failed to read symlink target for {}", current.display())
                })?;
                current = if link_target.is_absolute() {
                    link_target
                } else {
                    current
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("."))
                        .join(link_target)
                };
            }
            Ok(_) => return Ok(current),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(current),
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("failed to stat target {}", current.display()));
            }
        }
    }
    anyhow::bail!("too many symlink levels when resolving {}", path.display())
}

/// Atomically writes `contents` to `path` via a same-directory temp file + rename.
///
/// - If `path` is a symlink, writes to the symlink's resolved target so the symlink itself is preserved.
/// - `Some(mode)` always applies `mode` from temp-file creation onward.
/// - `None` preserves existing file permissions, or uses `0644` when creating a new file.
/// - Cleans up the temporary file if any step fails.
pub fn write_file_atomic(path: &Path, contents: &[u8], mode: Option<u32>) -> Result<()> {
    let target = resolve_atomic_write_target(path)?;
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .with_context(|| format!("failed to create directory {}", parent.display()))?;

    let effective_mode = match mode {
        Some(m) => m & 0o7777,
        None => match std::fs::metadata(&target) {
            Ok(meta) => meta.permissions().mode() & 0o7777,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => 0o644,
            Err(err) => {
                return Err(err).with_context(|| format!("failed to stat {}", target.display()));
            }
        },
    };

    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let mut rnd = [0u8; 6];
    let _ = getrandom::getrandom(&mut rnd);
    let tmp_path = parent.join(format!(
        ".{file_name}.tmp.{}.{}",
        std::process::id(),
        hex::encode(rnd)
    ));

    let write_res = (|| -> Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(effective_mode)
            .open(&tmp_path)
            .with_context(|| format!("failed to create temp file {}", tmp_path.display()))?;
        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(effective_mode))
            .with_context(|| format!("failed to set permissions on {}", tmp_path.display()))?;
        f.write_all(contents)
            .with_context(|| format!("failed to write temp file {}", tmp_path.display()))?;
        f.sync_all()
            .with_context(|| format!("failed to sync temp file {}", tmp_path.display()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = std::fs::rename(&tmp_path, &target) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "failed to atomically replace {} with {}",
                target.display(),
                tmp_path.display()
            )
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn slugify_replaces_trims_truncates_and_returns_none_when_empty() {
        assert_eq!(
            slugify("my api / v2!", &NON_SERVICE_ID_RE, '-', 40).as_deref(),
            Some("my-api-v2")
        );
        assert_eq!(slugify("///", &NON_SERVICE_ID_RE, '-', 40), None);
        assert_eq!(
            slugify("abcdefghij", &NON_SERVICE_ID_RE, '-', 5).as_deref(),
            Some("abcde")
        );
    }

    #[test]
    fn round_to_handles_finite_and_non_finite() {
        assert_eq!(round_to(12.345, 1), 12.3);
        assert_eq!(round_to(12.355, 2), 12.36);
        assert_eq!(round_to(f64::NAN, 1), 0.0);
        assert_eq!(round_to(f64::INFINITY, 2), 0.0);
        assert_eq!(round_to(f64::NEG_INFINITY, 2), 0.0);
    }

    #[test]
    fn write_file_atomic_handles_modes_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();

        // New file with None defaults to 0644
        let p_default = dir.path().join("default.txt");
        write_file_atomic(&p_default, b"hello", None).unwrap();
        assert_eq!(std::fs::read_to_string(&p_default).unwrap(), "hello");
        assert_eq!(
            std::fs::metadata(&p_default).unwrap().permissions().mode() & 0o777,
            0o644
        );

        // Existing file with None preserves mode
        std::fs::set_permissions(&p_default, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_file_atomic(&p_default, b"updated", None).unwrap();
        assert_eq!(std::fs::read_to_string(&p_default).unwrap(), "updated");
        assert_eq!(
            std::fs::metadata(&p_default).unwrap().permissions().mode() & 0o777,
            0o640
        );

        // Explicit Some(mode) enforces that mode
        write_file_atomic(&p_default, b"secret", Some(0o600)).unwrap();
        assert_eq!(
            std::fs::metadata(&p_default).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // Symlink target is updated without replacing the symlink
        let real = dir.path().join("real.env");
        let link = dir.path().join("link.env");
        std::fs::write(&real, "OLD=1\n").unwrap();
        symlink(&real, &link).unwrap();

        write_file_atomic(&link, b"NEW=2\n", None).unwrap();
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "NEW=2\n");
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "NEW=2\n");
    }
}
