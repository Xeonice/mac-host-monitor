mod args;
mod commands;
mod output;
mod service_flags;

use anyhow::Result;
use clap::Parser;
use serde_json::json;

use mhm_core::config::AppConfig;

use crate::args::{Cli, Commands};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    if let Err(err) = run_cli().await {
        if std::env::args().any(|a| a == "--json") {
            println!("{}", json!({ "ok": false, "error": err.to_string() }));
        } else {
            eprintln!("Error: {err}");
        }
        std::process::exit(1);
    }
}

async fn run_cli() -> Result<()> {
    let cli = Cli::parse();
    if let Commands::Serve(args) = cli.command {
        let cfg = AppConfig::from_env_paths();
        return commands::serve::run_serve(cfg, args).await;
    }
    let cfg = AppConfig::from_env();

    match cli.command {
        Commands::Serve(_) => unreachable!(),
        Commands::Version { json } => commands::update::run_version(&cfg, json)?,
        Commands::Metrics(args) => commands::metrics::run_metrics(cfg, args).await?,
        Commands::Top(args) => commands::metrics::run_top(cfg, args).await?,
        Commands::Status(args) => commands::services::run_status(cfg, args).await?,
        Commands::Discover(args) => commands::services::run_discover(cfg, args).await?,
        Commands::Service { action } => commands::services::run_service(cfg, *action).await?,
        Commands::Logs(args) => commands::logs::run_logs(&cfg, args).await?,
        Commands::LogServices(args) => commands::logs::run_log_services(cfg, args).await?,
        Commands::Alerts { action } => commands::alerts::run_alerts(cfg, action).await?,
        Commands::Join(args) => commands::nodes::run_join(&cfg, args).await?,
        Commands::Leave { skip_launchd, json } => {
            commands::nodes::run_leave(&cfg, skip_launchd, json).await?
        }
        Commands::NodeAgent => commands::nodes::run_node_agent_cmd(cfg).await?,
        Commands::Doctor { host, json } => {
            commands::doctor::run_doctor_cmd(cfg, host, json).await?
        }
        Commands::Triage(args) => commands::doctor::run_triage(cfg, args).await?,
        Commands::LogSource { action } => commands::logs::run_log_source(cfg, action).await?,
        Commands::Mcp => commands::serve::run_mcp(cfg).await?,
        Commands::Nodes { json } => commands::nodes::run_nodes(cfg, json).await?,
        Commands::Update(args) => commands::update::run_update(&cfg, args).await?,
        Commands::Onboarding { json } => commands::nodes::run_onboarding(&cfg, json).await?,
        Commands::Deploy { action } => commands::deploy::run_deploy(&cfg, action).await?,
    }

    Ok(())
}
