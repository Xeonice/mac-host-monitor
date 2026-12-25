mod loader;

use anyhow::{anyhow, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::PathBuf;

use crate::config::AppConfig;
use crate::util::{
    allocate_stable_id, list_yaml_files, sanitize_service_id, sanitize_service_id_opt,
    short_identity_hash, StableIdSpec,
};

pub use loader::{load_services_config, load_services_config_with_cache};

pub const DEFAULT_PROBE_INTERVAL_SECONDS: u64 = 30;
pub const MIN_PROBE_INTERVAL_SECONDS: u64 = 15;

/// Single source of truth for the effective probe interval floor.
pub fn effective_probe_interval(configured: u64) -> u64 {
    configured.max(MIN_PROBE_INTERVAL_SECONDS)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ServiceConfigIssueCode {
    ReadFailed,
    ParseFailed,
    InvalidService,
    DuplicateId,
}

impl ServiceConfigIssueCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadFailed => "read_failed",
            Self::ParseFailed => "parse_failed",
            Self::InvalidService => "invalid_service",
            Self::DuplicateId => "duplicate_id",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::ReadFailed => "读取失败",
            Self::ParseFailed => "解析失败",
            Self::InvalidService => "服务定义无效",
            Self::DuplicateId => "服务 ID 重复",
        }
    }
}

impl fmt::Display for ServiceConfigIssueCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServiceConfigIssue {
    pub host: String,
    pub file: String,
    pub code: ServiceConfigIssueCode,
    pub service_id: Option<String>,
    pub detail: String,
    pub using_last_good: bool,
}

impl ServiceConfigIssue {
    pub fn new(
        host: impl Into<String>,
        file: impl Into<String>,
        code: ServiceConfigIssueCode,
        service_id: Option<String>,
        detail: impl Into<String>,
        using_last_good: bool,
    ) -> Self {
        Self {
            host: host.into(),
            file: file.into(),
            code,
            service_id,
            detail: detail.into(),
            using_last_good,
        }
    }

    /// Single shared Chinese one-line presentation used by `mhm doctor` and `mhm service list`.
    pub fn format_line(&self) -> String {
        let svc_part = self
            .service_id
            .as_deref()
            .map(|id| format!("（{id}）"))
            .unwrap_or_default();
        let fallback = if self.using_last_good {
            "（已沿用上次可用配置）"
        } else {
            ""
        };
        format!(
            "服务配置问题 [{}] {}{}：{}{}",
            self.code.label_zh(),
            self.file,
            svc_part,
            self.detail,
            fallback
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonAssertion {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub equals: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exists: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_empty: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AtomicCheckDef {
    #[serde(rename = "type", default, skip_serializing_if = "String::is_empty")]
    pub check_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assert_json: Option<Vec<JsonAssertion>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_path: Option<String>,
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exact: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launchd_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServiceDef {
    #[serde(default)]
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub svc_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<Vec<AtomicCheckDef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_service: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force_direct_telegram: Option<bool>,
    #[serde(rename = "_source", skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(rename = "_sourceFile", skip_serializing_if = "Option::is_none")]
    pub source_file: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl ServiceDef {
    pub fn without_source_file(&self) -> Self {
        let mut cloned = self.clone();
        cloned.source_file = None;
        cloned
    }

    pub(super) fn extra_str(&self, key: &str) -> Option<&str> {
        self.extra.get(key).and_then(|v| v.as_str())
    }

    pub(super) fn extra_u64(&self, key: &str) -> Option<u64> {
        self.extra.get(key).and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
    }

    pub(super) fn extra_str_list(&self, key: &str) -> Option<Vec<String>> {
        self.extra.get(key).and_then(|v| {
            v.as_array().map(|arr| {
                arr.iter()
                    .filter_map(|item| item.as_str().map(String::from))
                    .collect()
            })
        })
    }
}

#[derive(Debug, Clone)]
pub struct ServicesConfig {
    pub interval_seconds: u64,
    pub services: Vec<ServiceDef>,
    pub config_issues: Vec<ServiceConfigIssue>,
}

#[derive(Debug, Clone)]
pub(super) struct CachedFileEntry {
    pub(super) interval_seconds: Option<u64>,
    pub(super) services: Vec<ServiceDef>,
}

/// Per-file last-good cache + change-only issue logger for long-running daemons.
#[derive(Debug, Default)]
pub struct ServiceConfigCache {
    pub(super) files: HashMap<PathBuf, CachedFileEntry>,
    pub(super) last_logged_issues: Vec<ServiceConfigIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteDropinResult {
    pub deleted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

pub fn sanitize_id(raw: &str) -> String {
    sanitize_service_id(raw, 48, || {
        format!("svc-{}", short_identity_hash(raw.trim()))
    })
}

pub(super) fn normalize_group(raw: Option<&str>) -> String {
    match raw {
        Some("k8s") => "k8s".to_string(),
        Some("monitor") => "monitor".to_string(),
        _ => "host".to_string(),
    }
}

/// Parses a TCP target in `port`, `:port`, or `host:port` form (defaulting host to `127.0.0.1` and rejecting port 0).
pub fn parse_tcp_target(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (h, p_str) = if let Some((h, p)) = trimmed.rsplit_once(':') {
        (if h.is_empty() { "127.0.0.1" } else { h }, p)
    } else {
        ("127.0.0.1", trimmed)
    };
    let port = p_str.parse::<u16>().ok()?;
    if port == 0 {
        return None;
    }
    Some((h.to_string(), port))
}

/// Validates and normalizes a service definition, allocating its ID via the shared
/// collision-free allocator (`allocate_stable_id`).
pub fn normalize_service_def_for_save<F>(
    input: &ServiceDef,
    existing_id: Option<&str>,
    identity_key: &str,
    is_taken: F,
) -> Result<ServiceDef>
where
    F: Fn(&str) -> bool,
{
    let name = input.name.trim().to_string();
    if name.is_empty() {
        return Err(anyhow!("服务名称不能为空"));
    }
    let explicit_id = Some(input.id.trim()).filter(|s| !s.is_empty());
    let spec = StableIdSpec {
        sep: '-',
        empty_prefix: "svc",
        max_len: 48,
        sanitize: sanitize_service_id_opt,
    };
    let id = allocate_stable_id(
        &spec,
        explicit_id,
        &name,
        identity_key,
        existing_id,
        is_taken,
    );
    let checks: Vec<AtomicCheckDef> = input
        .checks
        .clone()
        .unwrap_or_default()
        .into_iter()
        .filter(|c| !c.check_type.trim().is_empty())
        .collect();
    let svc_type_trimmed = input.svc_type.as_deref().unwrap_or("").trim();
    let has_non_composite_type =
        !svc_type_trimmed.is_empty() && !svc_type_trimmed.eq_ignore_ascii_case("composite");
    if checks.is_empty() && !has_non_composite_type {
        return Err(anyhow!(
            "请至少配置一项探测检查（HTTP / TCP / 进程 / 容器等）"
        ));
    }

    Ok(ServiceDef {
        id,
        badge: input
            .badge
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        host: Some(
            input
                .host
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("local")
                .to_string(),
        ),
        group: Some(normalize_group(input.group.as_deref())),
        name,
        svc_type: if !checks.is_empty() {
            Some("composite".to_string())
        } else {
            input.svc_type.clone()
        },
        checks: if checks.is_empty() {
            None
        } else {
            Some(checks)
        },
        log_service: Some(
            input
                .log_service
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("all")
                .to_string(),
        ),
        force_direct_telegram: Some(input.force_direct_telegram.unwrap_or(false)),
        source: None,
        source_file: None,
        extra: BTreeMap::new(),
    })
}

pub fn save_dropin_service(cfg: &AppConfig, clean: &ServiceDef) -> Result<ServiceDef> {
    let id = clean.id.clone();
    std::fs::create_dir_all(&cfg.services_d_dir)?;

    let file_path = cfg.services_d_dir.join(format!("ui-{id}.yaml"));
    let dumped = serde_yaml::to_string(clean)?;
    let content = format!(
        "# Managed by Mac Host Monitor UI ({})\n{dumped}",
        Utc::now().to_rfc3339()
    );
    std::fs::write(&file_path, content)?;

    let mut saved = clean.clone();
    saved.source = Some("dropin".to_string());
    saved.source_file = Some(file_path.to_string_lossy().into_owned());
    Ok(saved)
}

pub fn delete_dropin_service(cfg: &AppConfig, id: &str) -> Result<DeleteDropinResult> {
    let target_id = id.trim();
    if target_id.is_empty() || !cfg.services_d_dir.exists() {
        return Ok(DeleteDropinResult {
            deleted: false,
            file: None,
        });
    }
    for (_, full) in list_yaml_files(&cfg.services_d_dir) {
        let Ok(raw) = std::fs::read_to_string(&full) else {
            continue;
        };
        let Ok(parsed) = serde_yaml::from_str::<Value>(&raw) else {
            continue;
        };
        let matched = parsed.is_object()
            && parsed.get("services").is_none()
            && parsed.get("id").and_then(|v| v.as_str()).map(str::trim) == Some(target_id);
        if matched {
            std::fs::remove_file(&full)
                .map_err(|err| anyhow!("删除服务配置文件 {} 失败：{err}", full.display()))?;
            return Ok(DeleteDropinResult {
                deleted: true,
                file: Some(full.to_string_lossy().into_owned()),
            });
        }
    }
    Ok(DeleteDropinResult {
        deleted: false,
        file: None,
    })
}
