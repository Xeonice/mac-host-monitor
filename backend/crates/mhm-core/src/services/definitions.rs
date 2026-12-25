use anyhow::{anyhow, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use crate::config::AppConfig;
use crate::util::{list_yaml_files, sanitize_service_id};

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
    pub failure_threshold: u64,
    pub services: Vec<ServiceDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteDropinResult {
    pub deleted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

pub fn sanitize_id(raw: &str) -> String {
    sanitize_service_id(raw, 48, || format!("svc-{}", Utc::now().timestamp_millis()))
}

pub(super) fn normalize_group(raw: Option<&str>) -> String {
    match raw {
        Some("k8s") => "k8s".to_string(),
        Some("monitor") => "monitor".to_string(),
        _ => "host".to_string(),
    }
}

pub fn load_services_config(cfg: &AppConfig) -> ServicesConfig {
    let mut interval_seconds: u64 = 30;
    let mut failure_threshold: u64 = 2;
    let mut services: Vec<ServiceDef> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();

    let mut upsert = |mut def: ServiceDef, source: &str, file: &Path| {
        if def.id.trim().is_empty() || def.name.trim().is_empty() {
            return;
        }
        def.source = Some(source.to_string());
        def.source_file = Some(file.to_string_lossy().into_owned());
        if let Some(&idx) = index_by_id.get(&def.id) {
            services[idx] = def;
        } else {
            index_by_id.insert(def.id.clone(), services.len());
            services.push(def);
        }
    };

    // 1. Base services.yaml (first existing candidate wins)
    let mut candidates = Vec::new();
    if let Some(p) = &cfg.services_config_file {
        candidates.push(p.clone());
    }
    candidates.push(cfg.config_dir.join("services.yaml"));
    if let Ok(cwd) = std::env::current_dir() {
        if let Some(parent) = cwd.parent() {
            candidates.push(parent.join("config/services.yaml"));
        }
        candidates.push(cwd.join("config/services.yaml"));
    }

    for p in candidates {
        if p.exists() {
            if let Ok(raw) = std::fs::read_to_string(&p) {
                if let Ok(parsed) = serde_yaml::from_str::<Value>(&raw) {
                    if let Some(iv) = parsed.get("interval_seconds").and_then(|v| v.as_u64()) {
                        if iv > 0 {
                            interval_seconds = iv;
                        }
                    }
                    if let Some(ft) = parsed.get("failure_threshold").and_then(|v| v.as_u64()) {
                        if ft > 0 {
                            failure_threshold = ft;
                        }
                    }
                    if let Some(arr) = parsed.get("services").and_then(|v| v.as_array()) {
                        for item in arr {
                            if let Ok(def) = serde_json::from_value::<ServiceDef>(item.clone()) {
                                upsert(def, "config", &p);
                            }
                        }
                    }
                }
            }
            break;
        }
    }

    // 2. Drop-in services.d/*.yaml (hot-reloaded every probe cycle)
    if cfg.services_d_dir.exists() {
        for (_, full) in list_yaml_files(&cfg.services_d_dir) {
            let Ok(raw) = std::fs::read_to_string(&full) else {
                continue;
            };
            let Ok(parsed) = serde_yaml::from_str::<Value>(&raw) else {
                continue;
            };
            let items: Vec<ServiceDef> =
                if let Some(arr) = parsed.get("services").and_then(|v| v.as_array()) {
                    arr.iter()
                        .filter_map(|v| serde_json::from_value::<ServiceDef>(v.clone()).ok())
                        .collect()
                } else if let Some(arr) = parsed.as_array() {
                    arr.iter()
                        .filter_map(|v| serde_json::from_value::<ServiceDef>(v.clone()).ok())
                        .collect()
                } else if parsed.is_object() {
                    serde_json::from_value::<ServiceDef>(parsed)
                        .ok()
                        .into_iter()
                        .collect()
                } else {
                    Vec::new()
                };
            for def in items {
                upsert(def, "dropin", &full);
            }
        }
    }

    ServicesConfig {
        interval_seconds,
        failure_threshold,
        services,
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

pub fn normalize_service_def(input: &ServiceDef) -> Result<ServiceDef> {
    let name = input.name.trim().to_string();
    if name.is_empty() {
        return Err(anyhow!("服务名称不能为空"));
    }
    let id_seed = if input.id.trim().is_empty() {
        &name
    } else {
        input.id.trim()
    };
    let id = sanitize_id(id_seed);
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

pub fn delete_dropin_service(cfg: &AppConfig, id: &str) -> DeleteDropinResult {
    if !cfg.services_d_dir.exists() {
        return DeleteDropinResult {
            deleted: false,
            file: None,
        };
    }
    let safe = sanitize_id(id);
    let direct = cfg.services_d_dir.join(format!("ui-{safe}.yaml"));
    if direct.exists() && std::fs::remove_file(&direct).is_ok() {
        return DeleteDropinResult {
            deleted: true,
            file: Some(direct.to_string_lossy().into_owned()),
        };
    }
    for (_, full) in list_yaml_files(&cfg.services_d_dir) {
        let Ok(raw) = std::fs::read_to_string(&full) else {
            continue;
        };
        let Ok(parsed) = serde_yaml::from_str::<Value>(&raw) else {
            continue;
        };
        if parsed.is_object()
            && parsed.get("services").is_none()
            && parsed.get("id").and_then(|v| v.as_str()) == Some(id)
            && std::fs::remove_file(&full).is_ok()
        {
            return DeleteDropinResult {
                deleted: true,
                file: Some(full.to_string_lossy().into_owned()),
            };
        }
    }
    DeleteDropinResult {
        deleted: false,
        file: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;

    #[test]
    fn loads_multitype_yaml_dropin_override_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::write(
            dir.path().join("services.yaml"),
            r#"
interval_seconds: 25
failure_threshold: 3
services:
  - id: gw
    name: Gateway
    type: composite
    checks:
      - type: http
        url: http://127.0.0.1:15021/healthz
        assert_json:
          - path: status
            equals: ok
  - id: k8s-pods-test
    name: Storage Pods
    type: k8s_pods
    checks:
      - namespace: default
        prefix: pg
        label: Postgres
  - id: k8s-mp
    name: Multi Port
    type: k8s_multi_port
    checks:
      - namespace: default
        prefix: grafana
        label: Grafana
        port: 3000
  - id: hermes
    name: Hermes
    type: hermes_health
    url: http://127.0.0.1:8642/health/detailed
    require_platforms: [telegram]
  - id: monitor-stack
    name: Monitor Stack
    type: monitor_stack
    beszel_url: http://127.0.0.1:8090/api/health
"#,
        )
        .unwrap();

        let loaded = load_services_config(&cfg);
        assert_eq!(loaded.interval_seconds, 25);
        assert_eq!(loaded.failure_threshold, 3);
        assert_eq!(loaded.services.len(), 5);
        assert_eq!(
            loaded.services[1].checks.as_ref().unwrap()[0].check_type,
            ""
        );

        // Drop-in save overrides base id & creates ui- file
        let clean = normalize_service_def(&ServiceDef {
            id: "my-custom".to_string(),
            name: "My Custom".to_string(),
            group: Some("host".to_string()),
            checks: Some(vec![AtomicCheckDef {
                check_type: "tcp".to_string(),
                host: Some("127.0.0.1".to_string()),
                port: Some(6379),
                ..Default::default()
            }]),
            ..Default::default()
        })
        .unwrap();
        let saved = save_dropin_service(&cfg, &clean).unwrap();
        assert_eq!(saved.source.as_deref(), Some("dropin"));
        let reloaded = load_services_config(&cfg);
        assert_eq!(reloaded.services.len(), 6);
        assert_eq!(reloaded.services[5].source.as_deref(), Some("dropin"));

        // Non-dropin delete returns false
        assert!(!delete_dropin_service(&cfg, "monitor-stack").deleted);
        // Drop-in delete removes file
        let del = delete_dropin_service(&cfg, "my-custom");
        assert!(del.deleted);
        assert_eq!(load_services_config(&cfg).services.len(), 5);
    }

    #[test]
    fn parse_tcp_target_handles_host_port_and_invalid_inputs() {
        assert_eq!(parse_tcp_target("8080"), Some(("127.0.0.1".into(), 8080)));
        assert_eq!(parse_tcp_target(":6379"), Some(("127.0.0.1".into(), 6379)));
        assert_eq!(
            parse_tcp_target(" 192.168.1.5:5432 "),
            Some(("192.168.1.5".into(), 5432))
        );
        assert_eq!(parse_tcp_target(""), None);
        assert_eq!(parse_tcp_target("0"), None);
        assert_eq!(parse_tcp_target("127.0.0.1:0"), None);
        assert_eq!(parse_tcp_target("host:abc"), None);
    }
}
