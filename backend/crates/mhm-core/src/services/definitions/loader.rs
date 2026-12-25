use std::collections::HashMap;
use std::path::Path;

use crate::config::AppConfig;
use crate::util::list_yaml_files;

use super::{
    effective_probe_interval, CachedFileEntry, ServiceConfigCache, ServiceConfigIssue,
    ServiceConfigIssueCode, ServiceDef, ServicesConfig, DEFAULT_PROBE_INTERVAL_SECONDS,
};

fn has_valid_probe_target(def: &ServiceDef) -> bool {
    let svc_type = def.svc_type.as_deref().unwrap_or("").trim();
    let has_builtin_type = !svc_type.is_empty() && !svc_type.eq_ignore_ascii_case("composite");
    if has_builtin_type {
        return true;
    }
    def.checks
        .as_ref()
        .is_some_and(|cs| cs.iter().any(|c| !c.check_type.trim().is_empty()))
}

fn display_relative_file(cfg: &AppConfig, path: &Path, default_label: &str) -> String {
    if let Ok(rel) = path.strip_prefix(&cfg.config_dir) {
        return rel.to_string_lossy().into_owned();
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| default_label.to_string())
}

fn validate_and_extract_items(
    raw_items: &[serde_yaml::Value],
    host: &str,
    rel_file: &str,
    source: &str,
    full_path: &Path,
    issues: &mut Vec<ServiceConfigIssue>,
) -> Vec<ServiceDef> {
    let mut valid = Vec::new();
    for item in raw_items {
        let raw_id = item
            .as_mapping()
            .and_then(|m| m.get(serde_yaml::Value::String("id".into())))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        let mut def = match serde_yaml::from_value::<ServiceDef>(item.clone()) {
            Ok(d) => d,
            Err(err) => {
                issues.push(ServiceConfigIssue::new(
                    host,
                    rel_file,
                    ServiceConfigIssueCode::InvalidService,
                    raw_id,
                    err.to_string(),
                    false,
                ));
                continue;
            }
        };

        if def.id.trim().is_empty() {
            issues.push(ServiceConfigIssue::new(
                host,
                rel_file,
                ServiceConfigIssueCode::InvalidService,
                None,
                "服务定义缺少非空 id",
                false,
            ));
            continue;
        }
        if def.name.trim().is_empty() {
            issues.push(ServiceConfigIssue::new(
                host,
                rel_file,
                ServiceConfigIssueCode::InvalidService,
                Some(def.id.clone()),
                "服务定义缺少非空 name",
                false,
            ));
            continue;
        }
        if !has_valid_probe_target(&def) {
            issues.push(ServiceConfigIssue::new(
                host,
                rel_file,
                ServiceConfigIssueCode::InvalidService,
                Some(def.id.clone()),
                "服务定义缺少任何有效探测检查（checks 或内置 type）",
                false,
            ));
            continue;
        }

        def.source = Some(source.to_string());
        def.source_file = Some(full_path.to_string_lossy().into_owned());
        valid.push(def);
    }
    valid
}

fn parse_base_services_file(
    raw: &str,
    host: &str,
    rel_file: &str,
    full_path: &Path,
    issues: &mut Vec<ServiceConfigIssue>,
) -> std::result::Result<(Option<u64>, Vec<ServiceDef>), String> {
    if raw.trim().is_empty() {
        return Ok((None, Vec::new()));
    }
    let parsed: serde_yaml::Value = serde_yaml::from_str(raw).map_err(|e| e.to_string())?;
    if parsed.is_null() {
        return Ok((None, Vec::new()));
    }
    let Some(map) = parsed.as_mapping() else {
        return Err("顶层必须是 YAML 映射对象".to_string());
    };
    let interval = map
        .get(serde_yaml::Value::String("interval_seconds".into()))
        .and_then(|v| v.as_u64())
        .filter(|&iv| iv > 0);
    let services = match map.get(serde_yaml::Value::String("services".into())) {
        None | Some(serde_yaml::Value::Null) => Vec::new(),
        Some(serde_yaml::Value::Sequence(arr)) => {
            validate_and_extract_items(arr, host, rel_file, "config", full_path, issues)
        }
        Some(_) => return Err("services 字段必须是数组".to_string()),
    };
    Ok((interval, services))
}

fn parse_dropin_services_file(
    raw: &str,
    host: &str,
    rel_file: &str,
    full_path: &Path,
    issues: &mut Vec<ServiceConfigIssue>,
) -> std::result::Result<Vec<ServiceDef>, String> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let parsed: serde_yaml::Value = serde_yaml::from_str(raw).map_err(|e| e.to_string())?;
    if parsed.is_null() {
        return Ok(Vec::new());
    }
    match &parsed {
        serde_yaml::Value::Sequence(arr) => Ok(validate_and_extract_items(
            arr, host, rel_file, "dropin", full_path, issues,
        )),
        serde_yaml::Value::Mapping(map) => {
            if let Some(svcs_val) = map.get(serde_yaml::Value::String("services".into())) {
                match svcs_val {
                    serde_yaml::Value::Null => Ok(Vec::new()),
                    serde_yaml::Value::Sequence(arr) => Ok(validate_and_extract_items(
                        arr, host, rel_file, "dropin", full_path, issues,
                    )),
                    _ => Err("services 字段必须是数组".to_string()),
                }
            } else {
                Ok(validate_and_extract_items(
                    std::slice::from_ref(&parsed),
                    host,
                    rel_file,
                    "dropin",
                    full_path,
                    issues,
                ))
            }
        }
        _ => Err("顶层必须是服务对象、服务数组或包含 services 的映射".to_string()),
    }
}

pub fn load_services_config(cfg: &AppConfig) -> ServicesConfig {
    load_services_config_with_cache(cfg, None, None)
}

type ParsedFileResult = std::result::Result<(Option<u64>, Vec<ServiceDef>), String>;

fn load_cached_service_file(
    full_path: &Path,
    rel: &str,
    host_name: &str,
    cache: &mut Option<&mut ServiceConfigCache>,
    issues: &mut Vec<ServiceConfigIssue>,
    parse: impl FnOnce(&str, &mut Vec<ServiceConfigIssue>) -> ParsedFileResult,
) -> (Option<u64>, Vec<ServiceDef>) {
    let file_result = match std::fs::read_to_string(full_path) {
        Ok(raw) => parse(&raw, issues).map_err(|e| (ServiceConfigIssueCode::ParseFailed, e)),
        Err(e) => Err((ServiceConfigIssueCode::ReadFailed, e.to_string())),
    };
    match file_result {
        Ok((iv, defs)) => {
            if let Some(c) = cache.as_deref_mut() {
                c.files.insert(
                    full_path.to_path_buf(),
                    CachedFileEntry {
                        interval_seconds: iv,
                        services: defs.clone(),
                    },
                );
            }
            (iv, defs)
        }
        Err((code, detail)) => {
            let cached = cache
                .as_deref()
                .and_then(|c| c.files.get(full_path))
                .cloned();
            let using_last_good = cached.is_some();
            issues.push(ServiceConfigIssue::new(
                host_name,
                rel,
                code,
                None,
                detail,
                using_last_good,
            ));
            match cached {
                Some(entry) => (entry.interval_seconds, entry.services),
                None => (None, Vec::new()),
            }
        }
    }
}

fn record_duplicate_ids_and_upsert(
    defs: Vec<ServiceDef>,
    rel: &str,
    host_name: &str,
    seen_in_layer: &mut HashMap<String, String>,
    issues: &mut Vec<ServiceConfigIssue>,
    upsert: &mut impl FnMut(ServiceDef),
) {
    for def in defs {
        if let Some(prev_file) = seen_in_layer.get(&def.id) {
            let detail = if prev_file == rel {
                format!("服务 id \"{}\" 在 {rel} 中重复定义", def.id)
            } else {
                format!("服务 id \"{}\" 与 {prev_file} 中的定义重复", def.id)
            };
            issues.push(ServiceConfigIssue::new(
                host_name,
                rel,
                ServiceConfigIssueCode::DuplicateId,
                Some(def.id.clone()),
                detail,
                false,
            ));
        } else {
            seen_in_layer.insert(def.id.clone(), rel.to_string());
        }
        upsert(def);
    }
}

/// Unified loader for `services.yaml` + `services.d/*.yaml` used by the probe
/// scheduler, definitions listing, discovery, label merge, and `mhm doctor`.
///
/// When `cache` is provided (long-running Hub/Node daemons), unreadable or
/// unparseable files fall back to their per-file last-good contents while
/// deleted files disappear normally, and issues are logged only on transitions.
pub fn load_services_config_with_cache(
    cfg: &AppConfig,
    host_override: Option<&str>,
    mut cache: Option<&mut ServiceConfigCache>,
) -> ServicesConfig {
    let host_name = host_override
        .map(String::from)
        .unwrap_or_else(|| cfg.local_host_name());
    let mut configured_interval: u64 = DEFAULT_PROBE_INTERVAL_SECONDS;
    let mut services: Vec<ServiceDef> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    let mut issues: Vec<ServiceConfigIssue> = Vec::new();

    if let Some(c) = cache.as_deref_mut() {
        // Deleted files are intentional removals, never last-good fallbacks.
        c.files.retain(|p, _| p.exists());
    }

    let mut upsert = |def: ServiceDef| {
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

    if let Some(base_path) = candidates.into_iter().find(|p| p.exists()) {
        let rel = display_relative_file(cfg, &base_path, "services.yaml");
        let (base_iv, base_defs) = load_cached_service_file(
            &base_path,
            &rel,
            &host_name,
            &mut cache,
            &mut issues,
            |raw, iss| parse_base_services_file(raw, &host_name, &rel, &base_path, iss),
        );
        if let Some(iv) = base_iv {
            configured_interval = iv;
        }
        let mut seen_base_ids: HashMap<String, String> = HashMap::new();
        record_duplicate_ids_and_upsert(
            base_defs,
            &rel,
            &host_name,
            &mut seen_base_ids,
            &mut issues,
            &mut upsert,
        );
    }

    // 2. Drop-in services.d/*.yaml (overrides base services.yaml by design;
    //    duplicate IDs within services.d/ are reported as duplicate_id).
    if cfg.services_d_dir.exists() {
        let mut seen_dropin_ids: HashMap<String, String> = HashMap::new();
        for (name, full) in list_yaml_files(&cfg.services_d_dir) {
            let rel = format!("services.d/{name}");
            let (_, defs) = load_cached_service_file(
                &full,
                &rel,
                &host_name,
                &mut cache,
                &mut issues,
                |raw, iss| {
                    parse_dropin_services_file(raw, &host_name, &rel, &full, iss)
                        .map(|svcs| (None, svcs))
                },
            );
            record_duplicate_ids_and_upsert(
                defs,
                &rel,
                &host_name,
                &mut seen_dropin_ids,
                &mut issues,
                &mut upsert,
            );
        }
    }

    if let Some(c) = cache {
        if c.last_logged_issues != issues {
            if issues.is_empty() && !c.last_logged_issues.is_empty() {
                tracing::info!("all service configuration issues resolved on {host_name}");
            } else if !issues.is_empty() {
                for issue in &issues {
                    tracing::warn!(
                        "service config issue [{}] {} ({}): {} (usingLastGood={})",
                        issue.code,
                        issue.file,
                        issue.service_id.as_deref().unwrap_or("-"),
                        issue.detail,
                        issue.using_last_good
                    );
                }
            }
            c.last_logged_issues = issues.clone();
        }
    }

    ServicesConfig {
        interval_seconds: effective_probe_interval(configured_interval),
        services,
        config_issues: issues,
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::config::test_config;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn loads_multitype_yaml_dropin_override_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        // Includes legacy `failure_threshold: 3` which must be ignored without error or issue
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
        assert!(loaded.config_issues.is_empty());
        assert_eq!(loaded.services.len(), 5);
        assert_eq!(
            loaded.services[1].checks.as_ref().unwrap()[0].check_type,
            ""
        );

        let clean = normalize_service_def_for_save(
            &ServiceDef {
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
            },
            None,
            "service\0local\0My Custom",
            |_| false,
        )
        .unwrap();
        let saved = save_dropin_service(&cfg, &clean).unwrap();
        assert_eq!(saved.source.as_deref(), Some("dropin"));
        let reloaded = load_services_config(&cfg);
        assert_eq!(reloaded.services.len(), 6);
        assert_eq!(reloaded.services[5].source.as_deref(), Some("dropin"));
        assert!(reloaded.config_issues.is_empty());

        assert!(
            !delete_dropin_service(&cfg, "monitor-stack")
                .unwrap()
                .deleted
        );
        // Non-exact IDs that sanitize to "my-custom" must NOT delete ui-my-custom.yaml
        for wrong_id in ["支付 my-custom", "MY-CUSTOM", "../my-custom", "my-custom!"] {
            assert!(
                !delete_dropin_service(&cfg, wrong_id).unwrap().deleted,
                "delete_dropin_service({wrong_id:?}) must NOT delete my-custom"
            );
        }
        // Permission error on deleting matched file must return Err, not Ok(deleted: false)
        std::fs::set_permissions(&cfg.services_d_dir, std::fs::Permissions::from_mode(0o555))
            .unwrap();
        let perm_err = delete_dropin_service(&cfg, "my-custom");
        std::fs::set_permissions(&cfg.services_d_dir, std::fs::Permissions::from_mode(0o755))
            .unwrap();
        assert!(
            perm_err.is_err(),
            "unremovable matched drop-in must return Err"
        );

        // Exact ID (with surrounding whitespace trimmed) deletes cleanly
        let del = delete_dropin_service(&cfg, " my-custom ").unwrap();
        assert!(del.deleted);
        assert_eq!(load_services_config(&cfg).services.len(), 5);
    }

    #[test]
    fn reports_all_four_config_issue_codes_enforces_interval_floor_and_preserves_last_good() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::create_dir_all(&cfg.services_d_dir).unwrap();

        // 1. Valid initial load with interval_seconds: 5 -> floored to 15
        let base_path = dir.path().join("services.yaml");
        std::fs::write(
            &base_path,
            r#"
interval_seconds: 5
services:
  - id: base-svc
    name: Base Svc
    checks:
      - type: tcp
        host: 127.0.0.1
        port: 8080
"#,
        )
        .unwrap();

        let drop_a = cfg.services_d_dir.join("a.yaml");
        std::fs::write(
            &drop_a,
            r#"
id: base-svc
name: Overridden Base Svc
checks:
  - type: tcp
    host: 127.0.0.1
    port: 8081
"#,
        )
        .unwrap();

        let mut cache = ServiceConfigCache::default();
        let ok = load_services_config_with_cache(&cfg, Some("hub-test"), Some(&mut cache));
        assert_eq!(ok.interval_seconds, MIN_PROBE_INTERVAL_SECONDS);
        assert!(
            ok.config_issues.is_empty(),
            "drop-in overriding base id must not be duplicate_id: {:?}",
            ok.config_issues
        );
        assert_eq!(ok.services.len(), 1);
        assert_eq!(ok.services[0].name, "Overridden Base Svc");

        // 2. Break base services.yaml (syntax error) -> parse_failed with line/col + usingLastGood=true
        std::fs::write(&base_path, "services:\n  - id: [unclosed\n").unwrap();
        // Add drop-in with duplicate_id against a.yaml + invalid_service (no checks) + unreadable file
        let drop_b = cfg.services_d_dir.join("b.yaml");
        std::fs::write(
            &drop_b,
            r#"
services:
  - id: base-svc
    name: Dup Dropin
    checks:
      - type: tcp
        port: 8082
  - id: no-checks
    name: Missing Checks
    checks: []
  - id: ""
    name: Missing Id
    checks:
      - type: tcp
        port: 8083
"#,
        )
        .unwrap();
        let drop_c = cfg.services_d_dir.join("c-bad-top.yaml");
        std::fs::write(&drop_c, "\"just a scalar string\"\n").unwrap();
        let drop_unreadable = cfg.services_d_dir.join("d-unreadable.yaml");
        std::fs::write(&drop_unreadable, "id: x\nname: X\n").unwrap();
        std::fs::set_permissions(&drop_unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();

        let bad = load_services_config_with_cache(&cfg, Some("hub-test"), Some(&mut cache));
        // Base file fell back to last good (interval 15, base-svc present)
        assert_eq!(bad.interval_seconds, MIN_PROBE_INTERVAL_SECONDS);
        assert!(bad.services.iter().any(|s| s.id == "base-svc"));
        let codes: Vec<&str> = bad.config_issues.iter().map(|i| i.code.as_str()).collect();
        assert!(
            codes.contains(&"parse_failed"),
            "issues={:?}",
            bad.config_issues
        );
        assert!(
            codes.contains(&"invalid_service"),
            "issues={:?}",
            bad.config_issues
        );
        assert!(
            codes.contains(&"duplicate_id"),
            "issues={:?}",
            bad.config_issues
        );
        assert!(
            codes.contains(&"read_failed"),
            "issues={:?}",
            bad.config_issues
        );

        let base_issue = bad
            .config_issues
            .iter()
            .find(|i| i.file == "services.yaml")
            .unwrap();
        assert_eq!(base_issue.code, ServiceConfigIssueCode::ParseFailed);
        assert!(base_issue.using_last_good);
        assert!(
            base_issue.detail.contains("line"),
            "parse_failed detail should include line info: {}",
            base_issue.detail
        );
        let top_issue = bad
            .config_issues
            .iter()
            .find(|i| i.file == "services.d/c-bad-top.yaml")
            .unwrap();
        assert_eq!(top_issue.code, ServiceConfigIssueCode::ParseFailed);
        assert!(!top_issue.using_last_good);

        // 3. Repair base & remove broken drop-ins -> issues clear, deleted a.yaml removes override
        std::fs::set_permissions(&drop_unreadable, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::remove_file(&drop_unreadable).unwrap();
        std::fs::remove_file(&drop_c).unwrap();
        std::fs::remove_file(&drop_b).unwrap();
        std::fs::remove_file(&drop_a).unwrap();
        std::fs::write(
            &base_path,
            r#"
interval_seconds: 20
services:
  - id: base-svc
    name: Repaired Base
    checks:
      - type: tcp
        port: 8080
"#,
        )
        .unwrap();

        let fixed = load_services_config_with_cache(&cfg, Some("hub-test"), Some(&mut cache));
        assert!(fixed.config_issues.is_empty());
        assert_eq!(fixed.interval_seconds, 20);
        assert_eq!(fixed.services.len(), 1);
        assert_eq!(fixed.services[0].name, "Repaired Base");

        // 4. Deleting base services.yaml is NOT an error and drops its service from cache
        std::fs::remove_file(&base_path).unwrap();
        let deleted = load_services_config_with_cache(&cfg, Some("hub-test"), Some(&mut cache));
        assert!(deleted.config_issues.is_empty());
        assert!(deleted.services.is_empty());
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
