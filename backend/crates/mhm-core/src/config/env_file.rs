use anyhow::{anyhow, Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::util::write_file_atomic;

/// Reads an environment variable, trimming whitespace and treating blank values as unset.
pub fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(super) fn env_path(key: &str) -> Option<PathBuf> {
    env_non_empty(key).map(PathBuf::from)
}

pub(super) fn override_path_from_env(slot: &mut PathBuf, key: &str) {
    if let Some(p) = env_path(key) {
        *slot = p;
    }
}

pub fn env_or_file(key: &str, file_env: &HashMap<String, String>) -> String {
    if let Some(v) = env_non_empty(key) {
        return v;
    }
    file_env
        .get(key)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub(super) fn non_empty(s: String) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn parse_env_value(val: &str) -> &str {
    let bytes = val.as_bytes();
    if bytes.len() >= 2 && (bytes[0] == b'"' || bytes[0] == b'\'') {
        let quote = bytes[0] as char;
        // 1. Quoted value followed only by whitespace or `#` inline comment
        if let Some(close_rel) = val[1..].find(quote) {
            let close_idx = 1 + close_rel;
            let rest = val[close_idx + 1..].trim_start();
            if rest.is_empty() || rest.starts_with('#') {
                return &val[1..close_idx];
            }
        }
        // 2. Fallback to legacy outer-quote stripping when matching quotes wrap the full value (e.g. "a"b")
        if val.ends_with(quote) {
            return &val[1..val.len() - 1];
        }
    }
    val
}

pub fn read_env_file(path: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(raw) = std::fs::read_to_string(path) else {
        return out;
    };
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let Some((k, v)) = t.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = parse_env_value(v.trim());
        if !key.is_empty() {
            out.insert(key.to_string(), val.to_string());
        }
    }
    out
}

fn format_env_value(value: &str) -> Result<String> {
    if value.contains('\n') || value.contains('\r') || value.contains('"') {
        return Err(anyhow!(
            "env file value must not contain newlines or double quotes"
        ));
    }
    if value.is_empty() {
        return Ok(String::new());
    }
    let needs_quotes = !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '@' | '+'));
    if needs_quotes {
        Ok(format!("\"{value}\""))
    } else {
        Ok(value.to_string())
    }
}

pub fn set_env_file_value(path: &Path, key: &str, value: &str) -> Result<()> {
    let key = key.trim();
    if key.is_empty()
        || key.contains('=')
        || key.contains('\n')
        || key.contains('\r')
        || key.chars().any(char::is_whitespace)
    {
        return Err(anyhow!("invalid env key: {key:?}"));
    }
    let formatted_value = format_env_value(value)?;
    let new_line = format!("{key}={formatted_value}");

    let (existing_content, create_mode) = match std::fs::metadata(path) {
        Ok(_) => {
            let raw = std::fs::read_to_string(path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            (Some(raw), None)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (None, Some(0o600)),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to stat {}", path.display()));
        }
    };

    let output = if let Some(raw) = existing_content {
        let mut lines: Vec<String> = Vec::new();
        let mut replaced = false;
        for line in raw.lines() {
            let trimmed = line.trim();
            let matches_key = if !trimmed.is_empty() && !trimmed.starts_with('#') {
                trimmed
                    .split_once('=')
                    .map(|(k, _)| k.trim() == key)
                    .unwrap_or(false)
            } else {
                false
            };
            if matches_key {
                if !replaced {
                    lines.push(new_line.clone());
                    replaced = true;
                }
            } else {
                lines.push(line.to_string());
            }
        }
        if !replaced {
            lines.push(new_line);
        }
        format!("{}\n", lines.join("\n"))
    } else {
        format!("{new_line}\n")
    };

    write_file_atomic(path, output.as_bytes(), create_mode)
}

pub fn detect_docker_socket() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(raw) = std::env::var("DOCKER_HOST") {
        let stripped = raw.trim().trim_start_matches("unix://");
        if !stripped.is_empty() {
            candidates.push(PathBuf::from(stripped));
        }
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".colima/default/docker.sock"));
        candidates.push(home.join(".orbstack/run/docker.sock"));
        candidates.push(home.join(".docker/run/docker.sock"));
    }
    candidates.push(PathBuf::from("/var/run/docker.sock"));
    candidates.into_iter().find(|p| p.exists())
}

pub fn expand_home(input: &str) -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    if input == "~" {
        return home;
    }
    if let Some(rest) = input.strip_prefix("~/") {
        return home.join(rest);
    }
    PathBuf::from(input.replace("${HOME}", &home.to_string_lossy()))
}

/// Guards host LaunchAgent plist mutations when running tests or isolated config dirs.
pub fn should_skip_launchd(explicit_skip: bool, config_dir: &Path) -> bool {
    if explicit_skip {
        return true;
    }
    if let Ok(flag) = std::env::var("MHM_SKIP_LAUNCHD") {
        let f = flag.trim().to_lowercase();
        if f == "1" || f == "true" {
            return true;
        }
    }
    let Some(home) = dirs::home_dir() else {
        return true;
    };
    let default_dir = home.join(".config/macmini-monitor");
    let resolved_cfg =
        std::fs::canonicalize(config_dir).unwrap_or_else(|_| config_dir.to_path_buf());
    let resolved_def = std::fs::canonicalize(&default_dir).unwrap_or(default_dir);
    resolved_cfg != resolved_def
}
