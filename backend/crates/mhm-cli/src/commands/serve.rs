use anyhow::Result;
use std::path::PathBuf;

use mhm_core::config::{env_non_empty, AppConfig};
use mhm_core::mcp::run_mcp_stdio_server;
use mhm_server::{run_server, ServerOptions};

use super::open_standalone_ctx;
use crate::args::ServeArgs;

fn parse_cors_origins() -> Vec<String> {
    std::env::var("CORS_ORIGINS")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub(crate) async fn run_serve(mut cfg: AppConfig, args: ServeArgs) -> Result<()> {
    let resolved_host = args
        .host
        .filter(|s| !s.trim().is_empty())
        .or_else(|| env_non_empty("HOST"))
        .unwrap_or_else(|| "127.0.0.1".to_string());
    cfg.apply_server_overrides(args.port, args.gateway_host, args.gateway_port);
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
            host: resolved_host,
            web_dir: resolved_web_dir,
            cors_origins: parse_cors_origins(),
        },
    )
    .await
}

pub(crate) async fn run_mcp(cfg: AppConfig) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    run_mcp_stdio_server(ctx).await
}
