use anyhow::Result;
use std::collections::HashMap;
use std::path::PathBuf;

use mhm_core::config::{env_non_empty, should_skip_launchd, AppConfig};
use mhm_core::deploy::identity::ensure_monitor_env_persisted_with_env;
use mhm_core::deploy::paths::DeployPaths;
use mhm_core::mcp::run_mcp_stdio_server;
use mhm_server::{run_server, ServerOptions};

use super::open_standalone_ctx;
use crate::args::ServeArgs;

pub(crate) fn prepare_serve_config(
    cfg: &mut AppConfig,
    paths: &DeployPaths,
    skip_launchd: bool,
) -> Vec<String> {
    if !skip_launchd {
        if let Err(err) = ensure_monitor_env_persisted_with_env(cfg, paths, &HashMap::new()) {
            tracing::warn!("legacy plist -> monitor.env migration skipped: {err}");
        }
    }
    cfg.reload_monitor_env_collect_warnings()
}

pub(crate) async fn run_serve(mut cfg: AppConfig, args: ServeArgs) -> Result<()> {
    // Migrate legacy plists (if applicable) first, then load monitor.env ONCE so each warning is logged once.
    let skip_ld = should_skip_launchd(false, &cfg.config_dir);
    for w in prepare_serve_config(&mut cfg, &DeployPaths::from_home(), skip_ld) {
        tracing::warn!("{w}");
    }

    // Generic HOST env var is intentionally honored ONLY by `mhm serve` (never by CLI client commands).
    let serve_host_override = args.host.or_else(|| env_non_empty("HOST"));
    cfg.apply_server_overrides(
        serve_host_override,
        args.port,
        args.gateway_host,
        args.gateway_port,
    );

    let resolved_web_dir = args
        .web_dir
        .or_else(|| env_non_empty("WEB_DIR").map(PathBuf::from))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent()?.parent().map(|p| p.join("web")))
                .filter(|p| p.join("index.html").is_file())
        })
        .or_else(|| {
            let cwd_web = PathBuf::from("web");
            cwd_web.join("index.html").is_file().then_some(cwd_web)
        })
        .unwrap_or_else(|| PathBuf::from("frontend/dist"));
    run_server(
        cfg,
        ServerOptions {
            web_dir: resolved_web_dir,
        },
    )
    .await
}

pub(crate) async fn run_mcp(cfg: AppConfig) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    run_mcp_stdio_server(ctx).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_serve_config_migrates_first_and_warns_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let paths = DeployPaths {
            launch_agents_dir: home.join("Library/LaunchAgents"),
            log_dir: home.join("Library/Logs/macmini-monitor"),
            wrapper_candidates: Vec::new(),
            preferred_bin_dir: None,
            fallback_bin_dir: home.join(".local/bin"),
            skill_target_dirs: Vec::new(),
            home_dir: home.clone(),
        };
        std::fs::create_dir_all(&paths.launch_agents_dir).unwrap();
        let cfg_dir = home.join(".config/macmini-monitor");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        // Legacy plist sets PORT=18095 while monitor.env has an invalid WEB_HOST
        std::fs::write(
            paths.plist_path("local.monitor.web"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>EnvironmentVariables</key><dict>
    <key>PORT</key><string>18095</string>
  </dict>
</dict></plist>"#,
        )
        .unwrap();
        std::fs::write(cfg_dir.join("monitor.env"), "WEB_HOST=bad host\n").unwrap();

        let mut cfg = AppConfig::with_dirs(cfg_dir, home.join(".local/share/macmini-monitor"));
        let warnings = prepare_serve_config(&mut cfg, &paths, false);
        assert_eq!(cfg.port, 18095, "legacy PORT must migrate before reload");
        assert_eq!(
            warnings.len(),
            1,
            "expected exactly 1 warning, got {warnings:?}"
        );
        assert!(warnings[0].contains("WEB_HOST"));
    }
}
