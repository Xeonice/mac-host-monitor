use anyhow::Result;

use crate::config::{set_env_file_value, AppConfig};
use crate::deploy::paths::DeployPaths;
use crate::deploy::plist::{read_plist_string_key, LABEL_WEB};

/// Ensures the host name is persisted in `monitor.env` according to the deploy rules:
/// 1. If `LOCAL_HOST_NAME` env var is explicitly set, write it into `monitor.env`.
/// 2. Else if `monitor.env` already has a non-empty `LOCAL_HOST_NAME`, keep it as-is.
/// 3. Else if the legacy `local.monitor.web.plist` contains `LOCAL_HOST_NAME`,
///    migrate it into `monitor.env` so reinstalling / rewriting plists never renames the host.
/// 4. Otherwise leave `monitor.env` untouched and return `cfg.local_host_name()`.
///
/// Other lines and comments in `monitor.env` are always preserved.
pub fn ensure_local_host_name_persisted(cfg: &AppConfig, paths: &DeployPaths) -> Result<String> {
    let env_val = std::env::var("LOCAL_HOST_NAME").ok();
    ensure_local_host_name_persisted_with_env(cfg, paths, env_val.as_deref())
}

pub fn ensure_local_host_name_persisted_with_env(
    cfg: &AppConfig,
    paths: &DeployPaths,
    env_local_host_name: Option<&str>,
) -> Result<String> {
    let env_file = cfg.config_dir.join("monitor.env");

    if let Some(explicit) = env_local_host_name.map(str::trim).filter(|s| !s.is_empty()) {
        set_env_file_value(&env_file, "LOCAL_HOST_NAME", explicit)?;
        return Ok(explicit.to_string());
    }

    if let Some(existing) = cfg
        .monitor_env()
        .get("LOCAL_HOST_NAME")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Ok(existing);
    }

    let web_plist_path = paths.plist_path(LABEL_WEB);
    if let Some(from_plist) = read_plist_string_key(&web_plist_path, "LOCAL_HOST_NAME") {
        set_env_file_value(&env_file, "LOCAL_HOST_NAME", &from_plist)?;
        return Ok(from_plist);
    }

    Ok(cfg.local_host_name())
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
        // 1. Explicit env var writes into monitor.env while preserving comments/other keys
        let d1 = tempfile::tempdir().unwrap();
        let cfg1 = test_config(d1.path());
        let paths1 = DeployPaths::for_test(d1.path());
        let env_file1 = cfg1.config_dir.join("monitor.env");
        std::fs::write(&env_file1, "# keep me\nOTHER=1\n").unwrap();
        let name1 =
            ensure_local_host_name_persisted_with_env(&cfg1, &paths1, Some("EnvHost")).unwrap();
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
        let name2 = ensure_local_host_name_persisted_with_env(&cfg2, &paths2, None).unwrap();
        assert_eq!(name2, "FileHost");
        assert_eq!(cfg2.configured_host_name().as_deref(), Some("FileHost"));

        // 3. Only legacy web plist has LOCAL_HOST_NAME (with XML entities) -> migrated to monitor.env
        let d3 = tempfile::tempdir().unwrap();
        let cfg3 = test_config(d3.path());
        let paths3 = DeployPaths::for_test(d3.path());
        write_legacy_web_plist(&paths3, "Studio &amp; Lab");
        let name3 = ensure_local_host_name_persisted_with_env(&cfg3, &paths3, None).unwrap();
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
        let name4 = ensure_local_host_name_persisted_with_env(&cfg4, &paths4, None).unwrap();
        assert!(!cfg4.config_dir.join("monitor.env").exists());
        assert_eq!(name4, cfg4.local_host_name());
    }

    #[test]
    fn legacy_plist_host_name_survives_both_render_then_plist_and_plist_then_render_orders() {
        // Order A: render-vector first, then write-plists
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg = test_config(dir.path());
            let paths = DeployPaths::for_test(dir.path());
            write_legacy_web_plist(&paths, "LegacyMac-A");

            let n1 = ensure_local_host_name_persisted_with_env(&cfg, &paths, None).unwrap();
            assert_eq!(n1, "LegacyMac-A");
            write_vector_config(&cfg, &paths, None, None, true).unwrap();

            let n2 = ensure_local_host_name_persisted_with_env(&cfg, &paths, None).unwrap();
            assert_eq!(n2, "LegacyMac-A");
            write_hub_plists(&cfg, &paths, &test_hub_plist_options()).unwrap();

            let vec_raw = std::fs::read_to_string(cfg.vector_config_file()).unwrap();
            assert!(vec_raw.contains("\"LegacyMac-A\""));
            assert_eq!(
                cfg.monitor_env().get("LOCAL_HOST_NAME").map(String::as_str),
                Some("LegacyMac-A")
            );
            let web_plist_raw = std::fs::read_to_string(paths.plist_path(LABEL_WEB)).unwrap();
            assert!(!web_plist_raw.contains("LOCAL_HOST_NAME"));
        }

        // Order B: write-plists first, then render-vector
        {
            let dir = tempfile::tempdir().unwrap();
            let cfg = test_config(dir.path());
            let paths = DeployPaths::for_test(dir.path());
            write_legacy_web_plist(&paths, "LegacyMac-B");

            let n1 = ensure_local_host_name_persisted_with_env(&cfg, &paths, None).unwrap();
            assert_eq!(n1, "LegacyMac-B");
            write_hub_plists(&cfg, &paths, &test_hub_plist_options()).unwrap();

            let web_plist_raw = std::fs::read_to_string(paths.plist_path(LABEL_WEB)).unwrap();
            assert!(!web_plist_raw.contains("LOCAL_HOST_NAME"));

            let n2 = ensure_local_host_name_persisted_with_env(&cfg, &paths, None).unwrap();
            assert_eq!(n2, "LegacyMac-B");
            write_vector_config(&cfg, &paths, None, None, true).unwrap();

            let vec_raw = std::fs::read_to_string(cfg.vector_config_file()).unwrap();
            assert!(vec_raw.contains("\"LegacyMac-B\""));
            assert_eq!(
                cfg.monitor_env().get("LOCAL_HOST_NAME").map(String::as_str),
                Some("LegacyMac-B")
            );
        }
    }
}
