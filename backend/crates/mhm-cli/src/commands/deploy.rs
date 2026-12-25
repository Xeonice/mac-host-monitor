use anyhow::{anyhow, Result};

use mhm_core::config::{detect_docker_socket, AppConfig};
use mhm_core::deploy::bundle::{install_bundle_atomic, BundleSource, InstallBundleOptions};
use mhm_core::deploy::identity::ensure_monitor_env_persisted;
use mhm_core::deploy::paths::DeployPaths;
use mhm_core::deploy::plist::{write_hub_plists, write_node_plist, HubPlistOptions};
use mhm_core::deploy::vector::{resolve_vector_target, sync_vector_sinks, write_vector_config};

use crate::args::{DeployAction, WritePlistsTarget};

fn shell_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

pub(crate) fn format_deploy_settings_shell(cfg: &AppConfig) -> String {
    let pairs = [
        ("EFF_WEB_HOST", cfg.web_host.clone()),
        ("EFF_WEB_PORT", cfg.port.to_string()),
        ("EFF_WEB_URL", cfg.effective_web_base_url()),
        ("EFF_NODE_GATEWAY_HOST", cfg.gateway_host.clone()),
        ("EFF_NODE_GATEWAY_PORT", cfg.gateway_port.to_string()),
        ("EFF_NODE_GATEWAY_ENABLED", cfg.gateway_enabled.to_string()),
        ("EFF_GATEWAY_URL", cfg.local_gateway_base_url()),
        ("EFF_VICTORIALOGS_HTTP", cfg.victoria_logs_http.clone()),
        ("EFF_VICTORIALOGS_URL", cfg.victoria_logs_url.clone()),
        ("EFF_BESZEL_HTTP", cfg.beszel_http.clone()),
        ("EFF_BESZEL_URL", cfg.beszel_url()),
        ("EFF_LOCAL_HOST_NAME", cfg.local_host_name()),
    ];
    let mut out = String::new();
    for (k, v) in pairs {
        out.push_str(k);
        out.push('=');
        out.push_str(&shell_single_quote(&v));
        out.push('\n');
    }
    out
}

pub(crate) async fn run_deploy(cfg: &AppConfig, action: DeployAction) -> Result<()> {
    match action {
        DeployAction::HostName => {
            let paths = DeployPaths::from_home();
            let name = ensure_monitor_env_persisted(cfg, &paths)?;
            println!("{name}");
        }
        DeployAction::Settings => {
            print!("{}", format_deploy_settings_shell(cfg));
        }
        DeployAction::RenderVector {
            reset,
            docker_socket,
            no_docker,
        } => {
            let paths = DeployPaths::from_home();
            ensure_monitor_env_persisted(cfg, &paths)?;
            let mut resolved_cfg = cfg.clone();
            resolved_cfg.reload_monitor_env();
            let sock = if no_docker {
                None
            } else {
                docker_socket
                    .filter(|p| !p.as_os_str().is_empty())
                    .or_else(detect_docker_socket)
            };
            let target = resolve_vector_target(&resolved_cfg);
            write_vector_config(
                &resolved_cfg,
                &paths,
                sock.as_deref(),
                target.node_config(),
                reset,
            )?;
        }
        DeployAction::InstallBundle { source, bin_dir } => {
            let paths = DeployPaths::from_home().with_preferred_bin_dir(bin_dir);
            let bundle_source = if source.is_dir() {
                BundleSource::Dir(source)
            } else {
                BundleSource::Tarball(source)
            };
            let res = install_bundle_atomic(
                cfg,
                &paths,
                bundle_source,
                &InstallBundleOptions::default(),
                |_| {},
            )
            .await?;
            if let Some(wp) = res.wrapper_path {
                println!("{}", wp.display());
            }
        }
        DeployAction::WritePlists { target } => {
            let paths = DeployPaths::from_home();
            match target {
                WritePlistsTarget::Hub(args) => {
                    ensure_monitor_env_persisted(cfg, &paths)?;
                    let mut hub_cfg = cfg.clone();
                    hub_cfg.reload_monitor_env();
                    let opts = HubPlistOptions {
                        beszel_bin: args.beszel_bin.filter(|p| !p.as_os_str().is_empty()),
                        victorialogs_bin: args.victorialogs_bin,
                        vector_bin: args.vector_bin,
                        search_path: args.search_path,
                    };
                    write_hub_plists(&hub_cfg, &paths, &opts)?;
                }
                WritePlistsTarget::Node { mhm_bin } => {
                    write_node_plist(cfg, &paths, &mhm_bin)?;
                }
            }
        }
        DeployAction::SyncVectorSinks { no_reload } => {
            let paths = DeployPaths::from_home();
            let mut resolved_cfg = cfg.clone();
            resolved_cfg.reload_monitor_env();
            let report = sync_vector_sinks(&resolved_cfg, &paths, no_reload).await;
            let dest_desc = if report.target_is_hub {
                "配对上级 Hub".to_string()
            } else {
                resolved_cfg.victoria_logs_url.clone()
            };
            if report.main_updated {
                println!("[OK] 已同步 vector.yaml 指向 -> {dest_desc}");
            }
            if report.dropins_updated > 0 {
                println!(
                    "[OK] 已同步 {} 个受管日志源配置 (vector.d/cli-*.yaml) -> {dest_desc}",
                    report.dropins_updated
                );
            }
            if report.target_is_hub && report.vector_reloaded {
                println!("[OK] 已加载并启动 local.monitor.vector");
            }
            for w in &report.warnings {
                println!("[WARN] {w}");
            }
            if !report.unmanaged_with_old_url.is_empty() {
                println!(
                    "[WARN] 以下用户自定义 Vector 配置仍包含旧地址，未自动修改，请按需手动更新：{}",
                    report.unmanaged_with_old_url.join(", ")
                );
            }
            for err in &report.errors {
                eprintln!("[WARN] 同步 Vector 配置 {} 失败：{}", err.file, err.error);
            }
            if !report.errors.is_empty() {
                return Err(anyhow!(
                    "同步 Vector 配置存在 {} 处失败",
                    report.errors.len()
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deploy_settings_escapes_single_quotes_and_uses_effective_web_url() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = AppConfig::with_dirs(dir.path().to_path_buf(), dir.path().join("data"));
        cfg.web_host = "::1".into();
        cfg.port = 18095;
        cfg.write_runtime_web_endpoint("http://[::1]:18195", 1234)
            .unwrap();
        mhm_core::config::set_env_file_value(
            &cfg.config_dir.join("monitor.env"),
            "LOCAL_HOST_NAME",
            "Bob's Mac #1",
        )
        .unwrap();

        let rendered = format_deploy_settings_shell(&cfg);
        assert!(rendered.contains("EFF_WEB_URL='http://[::1]:18195'\n"));
        assert!(rendered.contains("EFF_LOCAL_HOST_NAME='Bob'\\''s Mac #1'\n"));
    }
}
