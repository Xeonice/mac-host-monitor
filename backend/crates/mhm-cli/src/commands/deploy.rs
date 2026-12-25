use anyhow::Result;

use mhm_core::config::{detect_docker_socket, AppConfig};
use mhm_core::deploy::bundle::{install_bundle_atomic, BundleSource, InstallBundleOptions};
use mhm_core::deploy::identity::ensure_local_host_name_persisted;
use mhm_core::deploy::paths::DeployPaths;
use mhm_core::deploy::plist::{write_hub_plists, write_node_plist, HubPlistOptions};
use mhm_core::deploy::vector::write_vector_config;

use crate::args::{DeployAction, WritePlistsTarget};

pub(crate) async fn run_deploy(cfg: &AppConfig, action: DeployAction) -> Result<()> {
    match action {
        DeployAction::HostName => {
            let paths = DeployPaths::from_home();
            let name = ensure_local_host_name_persisted(cfg, &paths)?;
            println!("{name}");
        }
        DeployAction::RenderVector {
            reset,
            docker_socket,
            no_docker,
        } => {
            let paths = DeployPaths::from_home();
            ensure_local_host_name_persisted(cfg, &paths)?;
            let sock = if no_docker {
                None
            } else {
                docker_socket
                    .filter(|p| !p.as_os_str().is_empty())
                    .or_else(detect_docker_socket)
            };
            write_vector_config(cfg, &paths, sock.as_deref(), None, reset)?;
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
                    ensure_local_host_name_persisted(cfg, &paths)?;
                    let mut hub_cfg = cfg.clone();
                    hub_cfg.apply_server_overrides(
                        Some(args.web_port),
                        Some(args.gateway_host),
                        Some(args.gateway_port),
                    );
                    let opts = HubPlistOptions {
                        web_host: args.web_host,
                        beszel_bin: args.beszel_bin.filter(|p| !p.as_os_str().is_empty()),
                        beszel_http: args.beszel_http,
                        victorialogs_bin: args.victorialogs_bin,
                        victorialogs_http: args.victorialogs_http,
                        victorialogs_retention: args.victorialogs_retention,
                        victorialogs_max_disk: args.victorialogs_max_disk,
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
    }
    Ok(())
}
