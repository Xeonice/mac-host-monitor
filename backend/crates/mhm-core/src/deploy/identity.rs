use anyhow::Result;
use std::collections::HashMap;

use crate::config::{
    read_env_file, set_env_file_value, validate_setting_value, AppConfig, MonitorSettingSpec,
    MONITOR_SETTINGS,
};
use crate::deploy::paths::DeployPaths;
use crate::deploy::plist::{
    read_plist_arg_value, read_plist_string_key, LABEL_BESZEL_HUB, LABEL_VICTORIALOGS, LABEL_WEB,
};

fn is_legacy_deployment_plist(paths: &DeployPaths) -> bool {
    let web_plist = paths.plist_path(LABEL_WEB);
    read_plist_string_key(&web_plist, "HOST").is_some()
        || read_plist_string_key(&web_plist, "PORT").is_some()
}

fn legacy_plist_value(spec: &MonitorSettingSpec, paths: &DeployPaths) -> Option<String> {
    let web_plist = paths.plist_path(LABEL_WEB);
    let vl_plist = paths.plist_path(LABEL_VICTORIALOGS);
    let beszel_plist = paths.plist_path(LABEL_BESZEL_HUB);

    let raw = match spec.key {
        "LOCAL_HOST_NAME" => read_plist_string_key(&web_plist, "LOCAL_HOST_NAME"),
        "WEB_HOST" => read_plist_string_key(&web_plist, "HOST"),
        "WEB_PORT" => read_plist_string_key(&web_plist, "PORT"),
        "NODE_GATEWAY_HOST" => read_plist_string_key(&web_plist, "NODE_GATEWAY_HOST"),
        "NODE_GATEWAY_PORT" => read_plist_string_key(&web_plist, "NODE_GATEWAY_PORT"),
        "NODE_GATEWAY_ENABLED" => read_plist_string_key(&web_plist, "NODE_GATEWAY_ENABLED"),
        "VICTORIALOGS_HTTP" => read_plist_arg_value(&vl_plist, "-httpListenAddr="),
        "VICTORIALOGS_RETENTION" => read_plist_arg_value(&vl_plist, "-retentionPeriod="),
        "VICTORIALOGS_MAX_DISK" => {
            read_plist_arg_value(&vl_plist, "-retention.maxDiskSpaceUsageBytes=")
        }
        "BESZEL_HTTP" => read_plist_arg_value(&beszel_plist, "--http="),
        _ => None,
    }?;

    let valid = validate_setting_value(spec.kind, &raw)?;
    if !spec.default_val.is_empty() && valid == spec.default_val {
        return None;
    }
    Some(valid)
}

/// Persists explicit deployment env vars and migrates legacy non-default plist values into
/// `monitor.env`, iterating the single `MONITOR_SETTINGS` table while preserving comments and
/// unrelated keys.
///
/// For each key:
/// 1. Explicit install env var set (key matches `spec.key`; generic `HOST`/`PORT` do NOT count) -> write.
/// 2. Else if `monitor.env` already has a non-empty value -> keep as-is.
/// 3. Else if legacy LaunchAgent plist has a valid non-default value -> migrate into `monitor.env`.
/// 4. Else leave `monitor.env` untouched.
///
/// Returns the resolved local host name.
pub fn ensure_monitor_env_persisted(cfg: &AppConfig, paths: &DeployPaths) -> Result<String> {
    let mut proc_env = HashMap::new();
    for spec in MONITOR_SETTINGS {
        if let Ok(v) = std::env::var(spec.key) {
            proc_env.insert(spec.key.to_string(), v);
        }
    }
    ensure_monitor_env_persisted_with_env(cfg, paths, &proc_env)
}

/// Same persistence logic with an explicit process env map (pass an empty map when migrating
/// legacy plists on `mhm serve` startup so old plist env vars are never treated as explicit overrides).
pub fn ensure_monitor_env_persisted_with_env(
    cfg: &AppConfig,
    paths: &DeployPaths,
    proc_env: &HashMap<String, String>,
) -> Result<String> {
    let env_file = cfg.config_dir.join("monitor.env");
    let mut file_env = read_env_file(&env_file);
    let migrate_legacy = is_legacy_deployment_plist(paths);

    for spec in MONITOR_SETTINGS {
        if let Some(explicit) = proc_env
            .get(spec.key)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            if let Some(valid) = validate_setting_value(spec.kind, explicit) {
                set_env_file_value(&env_file, spec.key, &valid)?;
                file_env.insert(spec.key.to_string(), valid);
            } else {
                tracing::warn!(
                    "Ignoring invalid explicit deployment env {}={explicit:?}; keeping existing/default value",
                    spec.key
                );
            }
            continue;
        }

        if file_env
            .get(spec.key)
            .map(|s| s.trim())
            .is_some_and(|s| !s.is_empty())
        {
            continue;
        }

        if migrate_legacy {
            if let Some(migrated) = legacy_plist_value(spec, paths) {
                set_env_file_value(&env_file, spec.key, &migrated)?;
                file_env.insert(spec.key.to_string(), migrated);
            }
        }
    }

    if let Some(name) = file_env
        .get("LOCAL_HOST_NAME")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        Ok(name)
    } else {
        Ok(cfg.local_host_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use crate::deploy::plist::{test_hub_plist_options, write_hub_plists};
    use crate::deploy::vector::write_vector_config;

    fn write_legacy_web_plist(paths: &DeployPaths, legacy_name_xml: &str) {
        std::fs::create_dir_all(&paths.launch_agents_dir).unwrap();
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.web</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>HOST</key>
    <string>127.0.0.1</string>
    <key>PORT</key>
    <string>8095</string>
    <key>LOCAL_HOST_NAME</key>
    <string>{legacy_name_xml}</string>
  </dict>
</dict>
</plist>
"#
        );
        std::fs::write(paths.plist_path(LABEL_WEB), xml).unwrap();
    }

    #[test]
    fn host_name_persistence_covers_all_four_cases() {
        let empty = HashMap::new();

        // 1. Explicit env var writes into monitor.env while preserving comments/other keys
        let d1 = tempfile::tempdir().unwrap();
        let cfg1 = test_config(d1.path());
        let paths1 = DeployPaths::for_test(d1.path());
        let env_file1 = cfg1.config_dir.join("monitor.env");
        std::fs::write(&env_file1, "# keep me\nOTHER=1\n").unwrap();
        let env1 = HashMap::from([("LOCAL_HOST_NAME".to_string(), "EnvHost".to_string())]);
        let name1 = ensure_monitor_env_persisted_with_env(&cfg1, &paths1, &env1).unwrap();
        assert_eq!(name1, "EnvHost");
        let raw1 = std::fs::read_to_string(&env_file1).unwrap();
        assert!(raw1.contains("# keep me\nOTHER=1\n"));
        assert!(raw1.contains("LOCAL_HOST_NAME=EnvHost\n"));

        // 2. monitor.env already set -> kept even if legacy plist has another name
        let d2 = tempfile::tempdir().unwrap();
        let cfg2 = test_config(d2.path());
        let paths2 = DeployPaths::for_test(d2.path());
        set_env_file_value(
            &cfg2.config_dir.join("monitor.env"),
            "LOCAL_HOST_NAME",
            "FileHost",
        )
        .unwrap();
        write_legacy_web_plist(&paths2, "OldPlistHost");
        let name2 = ensure_monitor_env_persisted_with_env(&cfg2, &paths2, &empty).unwrap();
        assert_eq!(name2, "FileHost");
        assert_eq!(cfg2.configured_host_name().as_deref(), Some("FileHost"));

        // 3. Only legacy web plist has LOCAL_HOST_NAME (with XML entities) -> migrated to monitor.env
        let d3 = tempfile::tempdir().unwrap();
        let cfg3 = test_config(d3.path());
        let paths3 = DeployPaths::for_test(d3.path());
        write_legacy_web_plist(&paths3, "Studio &amp; Lab");
        let name3 = ensure_monitor_env_persisted_with_env(&cfg3, &paths3, &empty).unwrap();
        assert_eq!(name3, "Studio & Lab");
        assert_eq!(
            cfg3.monitor_env()
                .get("LOCAL_HOST_NAME")
                .map(String::as_str),
            Some("Studio & Lab")
        );

        // 4. None set anywhere -> monitor.env is NOT created, returns default local_host_name
        let d4 = tempfile::tempdir().unwrap();
        let cfg4 = test_config(d4.path());
        let paths4 = DeployPaths::for_test(d4.path());
        let name4 = ensure_monitor_env_persisted_with_env(&cfg4, &paths4, &empty).unwrap();
        assert!(!cfg4.config_dir.join("monitor.env").exists());
        assert_eq!(name4, cfg4.local_host_name());
    }

    #[test]
    fn monitor_env_migration_handles_legacy_plists_comments_and_ignores_generic_host_port() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let paths = DeployPaths::for_test(dir.path());
        std::fs::create_dir_all(&paths.launch_agents_dir).unwrap();

        let env_file = cfg.config_dir.join("monitor.env");
        std::fs::write(&env_file, "# User comment\nCUSTOM_FLAG=yes\n").unwrap();

        std::fs::write(
            paths.plist_path(LABEL_WEB),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>EnvironmentVariables</key><dict>
    <key>HOST</key><string>0.0.0.0</string>
    <key>PORT</key><string>18195</string>
    <key>NODE_GATEWAY_HOST</key><string>127.0.0.1</string>
    <key>NODE_GATEWAY_PORT</key><string>18196</string>
    <key>NODE_GATEWAY_ENABLED</key><string>false</string>
  </dict>
</dict></plist>"#,
        )
        .unwrap();
        std::fs::write(
            paths.plist_path(LABEL_VICTORIALOGS),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>ProgramArguments</key><array>
    <string>/opt/homebrew/bin/victoria-logs</string>
    <string>-httpListenAddr=127.0.0.1:19428</string>
    <string>-retentionPeriod=30d</string>
    <string>-retention.maxDiskSpaceUsageBytes=25GiB</string>
  </array>
</dict></plist>"#,
        )
        .unwrap();
        std::fs::write(
            paths.plist_path(LABEL_BESZEL_HUB),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>ProgramArguments</key><array>
    <string>/opt/homebrew/bin/beszel</string>
    <string>serve</string>
    <string>--http=127.0.0.1:18090</string>
  </array>
</dict></plist>"#,
        )
        .unwrap();

        let proc_env: HashMap<String, String> = [
            ("HOST".to_string(), "10.9.9.9".to_string()),
            ("PORT".to_string(), "19999".to_string()),
            (
                "CORS_ORIGINS".to_string(),
                "https://dash.example.com".to_string(),
            ),
        ]
        .into_iter()
        .collect();

        ensure_monitor_env_persisted_with_env(&cfg, &paths, &proc_env).unwrap();

        let raw = std::fs::read_to_string(&env_file).unwrap();
        assert!(raw.starts_with("# User comment\nCUSTOM_FLAG=yes\n"));
        let env_map = read_env_file(&env_file);
        assert_eq!(env_map.get("WEB_HOST").map(String::as_str), Some("0.0.0.0"));
        assert_eq!(env_map.get("WEB_PORT").map(String::as_str), Some("18195"));
        assert_eq!(
            env_map.get("NODE_GATEWAY_HOST").map(String::as_str),
            Some("127.0.0.1")
        );
        assert_eq!(
            env_map.get("NODE_GATEWAY_PORT").map(String::as_str),
            Some("18196")
        );
        assert_eq!(
            env_map.get("NODE_GATEWAY_ENABLED").map(String::as_str),
            Some("false")
        );
        assert_eq!(
            env_map.get("VICTORIALOGS_HTTP").map(String::as_str),
            Some("127.0.0.1:19428")
        );
        assert_eq!(
            env_map.get("VICTORIALOGS_RETENTION").map(String::as_str),
            Some("30d")
        );
        assert_eq!(
            env_map.get("VICTORIALOGS_MAX_DISK").map(String::as_str),
            Some("25GiB")
        );
        assert_eq!(
            env_map.get("BESZEL_HTTP").map(String::as_str),
            Some("127.0.0.1:18090")
        );
        assert_eq!(
            env_map.get("CORS_ORIGINS").map(String::as_str),
            Some("https://dash.example.com")
        );

        let explicit_port: HashMap<String, String> =
            [("WEB_PORT".to_string(), "18295".to_string())]
                .into_iter()
                .collect();
        ensure_monitor_env_persisted_with_env(&cfg, &paths, &explicit_port).unwrap();
        assert_eq!(
            read_env_file(&env_file).get("WEB_PORT").map(String::as_str),
            Some("18295")
        );
        ensure_monitor_env_persisted_with_env(&cfg, &paths, &HashMap::new()).unwrap();
        assert_eq!(
            read_env_file(&env_file).get("WEB_PORT").map(String::as_str),
            Some("18295")
        );
    }

    #[test]
    fn legacy_plist_host_name_survives_both_render_then_plist_and_plist_then_render_orders() {
        let empty = HashMap::new();
        for render_first in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let cfg = test_config(dir.path());
            let paths = DeployPaths::for_test(dir.path());
            let expected = if render_first {
                "LegacyMac-A"
            } else {
                "LegacyMac-B"
            };
            write_legacy_web_plist(&paths, expected);

            let n1 = ensure_monitor_env_persisted_with_env(&cfg, &paths, &empty).unwrap();
            assert_eq!(n1, expected);
            if render_first {
                write_vector_config(&cfg, &paths, None, None, true).unwrap();
            } else {
                write_hub_plists(&cfg, &paths, &test_hub_plist_options()).unwrap();
            }

            let n2 = ensure_monitor_env_persisted_with_env(&cfg, &paths, &empty).unwrap();
            assert_eq!(n2, expected);
            if render_first {
                write_hub_plists(&cfg, &paths, &test_hub_plist_options()).unwrap();
            } else {
                write_vector_config(&cfg, &paths, None, None, true).unwrap();
            }

            let vec_raw = std::fs::read_to_string(cfg.vector_config_file()).unwrap();
            assert!(vec_raw.contains(&format!("\"{expected}\"")));
            assert_eq!(
                cfg.monitor_env().get("LOCAL_HOST_NAME").map(String::as_str),
                Some(expected)
            );
            let web_plist_raw = std::fs::read_to_string(paths.plist_path(LABEL_WEB)).unwrap();
            assert!(!web_plist_raw.contains("LOCAL_HOST_NAME"));
        }
    }

    #[test]
    fn new_format_plists_never_migrate_deleted_settings_back_into_monitor_env() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = test_config(dir.path());
        let paths = DeployPaths::for_test(dir.path());
        cfg.victoria_logs_http = "127.0.0.1:19428".into();
        cfg.victoria_logs_retention = "30d".into();
        cfg.victoria_logs_max_disk = "25GiB".into();
        cfg.beszel_http = "127.0.0.1:18090".into();

        // Write new-format plists (web plist has NO HOST/PORT env vars)
        let mut opts = test_hub_plist_options();
        opts.beszel_bin = Some(std::path::PathBuf::from("/opt/homebrew/bin/beszel"));
        write_hub_plists(&cfg, &paths, &opts).unwrap();
        assert!(!is_legacy_deployment_plist(&paths));

        // User deletes all custom settings from monitor.env to revert to defaults
        let env_file = cfg.config_dir.join("monitor.env");
        std::fs::write(&env_file, "# Reverted to defaults\n").unwrap();

        ensure_monitor_env_persisted_with_env(&cfg, &paths, &HashMap::new()).unwrap();
        let after = read_env_file(&env_file);
        for key in [
            "VICTORIALOGS_HTTP",
            "VICTORIALOGS_RETENTION",
            "VICTORIALOGS_MAX_DISK",
            "BESZEL_HTTP",
        ] {
            assert!(
                !after.contains_key(key),
                "new-format plist must NOT migrate {key} back into monitor.env: {after:?}"
            );
        }
    }
}
