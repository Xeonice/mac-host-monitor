use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const APP_VERSION: &str = "2.1.0";
pub const REPO_SLUG: &str = "Xeonice/mac-host-monitor";
pub const RELEASES_PAGE_URL: &str = "https://github.com/Xeonice/mac-host-monitor/releases";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BuildMeta {
    pub version: String,
    pub tag: String,
    pub commit: String,
    pub built_at: String,
    pub source: String,
}

pub fn normalize_version(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
    {
        rest.to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn normalize_tag(raw: &str) -> String {
    let clean = normalize_version(raw);
    if clean.is_empty() {
        String::new()
    } else {
        format!("v{clean}")
    }
}

pub fn is_valid_semver_tag(tag: &str) -> bool {
    let s = tag.trim();
    if !s.starts_with('v') {
        return false;
    }
    parse_semver(s).is_some()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedSemver {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Vec<String>,
}

fn parse_semver(raw: &str) -> Option<ParsedSemver> {
    let clean = normalize_version(raw);
    let (core, pre) = match clean.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (clean.as_str(), None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let prerelease = match pre {
        Some(p) if !p.is_empty() => {
            let items: Vec<String> = p.split('.').map(|x| x.to_string()).collect();
            if items.iter().any(|x| {
                x.is_empty() || !x.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
            }) {
                return None;
            }
            items
        }
        Some(_) => return None,
        None => Vec::new(),
    };
    Some(ParsedSemver {
        major,
        minor,
        patch,
        prerelease,
    })
}

/// Returns Ordering comparing `a` against `b` following SemVer 2.0.0 rules.
pub fn compare_semver(a_raw: &str, b_raw: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (Some(a), Some(b)) = (parse_semver(a_raw), parse_semver(b_raw)) else {
        return normalize_version(a_raw).cmp(&normalize_version(b_raw));
    };
    if a.major != b.major {
        return a.major.cmp(&b.major);
    }
    if a.minor != b.minor {
        return a.minor.cmp(&b.minor);
    }
    if a.patch != b.patch {
        return a.patch.cmp(&b.patch);
    }
    match (a.prerelease.is_empty(), b.prerelease.is_empty()) {
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (true, true) => Ordering::Equal,
        (false, false) => {
            let len = a.prerelease.len().max(b.prerelease.len());
            for i in 0..len {
                match (a.prerelease.get(i), b.prerelease.get(i)) {
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(pa), Some(pb)) => {
                        let na = pa
                            .parse::<u64>()
                            .ok()
                            .filter(|_| pa.chars().all(|c| c.is_ascii_digit()));
                        let nb = pb
                            .parse::<u64>()
                            .ok()
                            .filter(|_| pb.chars().all(|c| c.is_ascii_digit()));
                        match (na, nb) {
                            (Some(x), Some(y)) if x != y => return x.cmp(&y),
                            (Some(_), None) => return Ordering::Less,
                            (None, Some(_)) => return Ordering::Greater,
                            _ if pa != pb => return pa.cmp(pb),
                            _ => {}
                        }
                    }
                    (None, None) => break,
                }
            }
            Ordering::Equal
        }
    }
}

pub fn get_runtime_app_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("app")
}

pub fn get_runtime_mhm_bin(data_dir: &Path) -> PathBuf {
    get_runtime_app_dir(data_dir).join("bin/mhm")
}

/// Parses a `build-meta.json` payload, filling any missing/empty fields from `defaults`.
/// `tag` is always derived from the resolved `version` when absent, and `source` only
/// accepts known build source identifiers.
pub fn parse_build_meta(raw: &str, defaults: &BuildMeta) -> Option<BuildMeta> {
    let val = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let version = val
        .get("version")
        .and_then(|v| v.as_str())
        .map(normalize_version)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| defaults.version.clone());
    let tag = val
        .get("tag")
        .and_then(|v| v.as_str())
        .map(normalize_tag)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| normalize_tag(&version));
    let commit = val
        .get("commit")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .unwrap_or_else(|| defaults.commit.clone());
    let built_at = val
        .get("builtAt")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .unwrap_or_else(|| defaults.built_at.clone());
    let source = match val.get("source").and_then(|v| v.as_str()) {
        Some("release-dist") => "release-dist".to_string(),
        Some("release-source") => "release-source".to_string(),
        Some("local-build") => "local-build".to_string(),
        _ => defaults.source.clone(),
    };
    Some(BuildMeta {
        version,
        tag,
        commit,
        built_at,
        source,
    })
}

pub fn get_build_meta(data_dir: &Path) -> BuildMeta {
    let mut candidates = Vec::new();
    let runtime_meta = get_runtime_app_dir(data_dir).join("build-meta.json");
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("build-meta.json"));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join("build-meta.json"));
            }
        }
    }
    if std::env::var_os("MONITOR_DATA_DIR").is_some() {
        candidates.insert(0, runtime_meta);
    } else {
        candidates.push(runtime_meta);
    }

    let defaults = BuildMeta {
        version: APP_VERSION.to_string(),
        tag: normalize_tag(APP_VERSION),
        commit: "unknown".to_string(),
        built_at: String::new(),
        source: "unknown".to_string(),
    };

    for file in candidates {
        if let Ok(raw) = std::fs::read_to_string(&file) {
            if let Some(meta) = parse_build_meta(&raw, &defaults) {
                return meta;
            }
        }
    }

    BuildMeta {
        version: APP_VERSION.to_string(),
        tag: normalize_tag(APP_VERSION),
        commit: "dev".to_string(),
        built_at: String::new(),
        source: "unknown".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn semver_ordering_matches_spec() {
        assert_eq!(compare_semver("v1.3.2", "1.3.2"), Ordering::Equal);
        assert_eq!(compare_semver("v1.3.2", "v1.3.1"), Ordering::Greater);
        assert_eq!(
            compare_semver("v2.0.0", "v2.0.0-alpha.1"),
            Ordering::Greater
        );
        assert_eq!(
            compare_semver("v2.0.0-alpha.2", "v2.0.0-alpha.10"),
            Ordering::Less
        );
        assert_eq!(compare_semver("v2.0.0-1", "v2.0.0-alpha"), Ordering::Less);
        assert_eq!(compare_semver("v1.10.0", "v1.2.9"), Ordering::Greater);
        assert!(is_valid_semver_tag("v2.0.0-alpha.1"));
        assert!(!is_valid_semver_tag("2.0.0"));
        assert!(!is_valid_semver_tag("v2.0"));
    }
}
