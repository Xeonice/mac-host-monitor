use anyhow::Result;
use serde_json::json;

use mhm_core::app::log_sources::{
    add_log_source, list_log_hosts_and_services, list_log_sources, remove_log_source,
};
use mhm_core::config::AppConfig;
use mhm_core::logs::{query_logs, LogQueryParams};

use super::open_standalone_ctx;
use crate::args::{LogServicesArgs, LogSourceAction, LogsArgs};
use crate::output::print_json;

pub(crate) async fn run_logs(cfg: &AppConfig, args: LogsArgs) -> Result<()> {
    let client = reqwest::Client::new();
    let res = query_logs(
        &client,
        cfg,
        &LogQueryParams {
            host: args.host.as_deref(),
            service: args.service.as_deref(),
            level: args.level.as_deref(),
            since: Some(&args.since),
            q: args.q.as_deref(),
            limit: Some(args.limit),
            ..Default::default()
        },
    )
    .await?;
    if args.json {
        print_json(&res)?;
    } else {
        println!("Query: {} ({} entries)", res.query, res.entries.len());
        for e in res.entries {
            let t = if e.ts.len() >= 19 {
                &e.ts[11..19]
            } else {
                &e.ts
            };
            let preview: String = e.msg.chars().take(200).collect();
            println!(
                "{} [{:<5}] {}: {}",
                t,
                e.level.to_uppercase(),
                e.service,
                preview
            );
        }
    }
    Ok(())
}

pub(crate) async fn run_log_services(cfg: AppConfig, args: LogServicesArgs) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    let data = list_log_hosts_and_services(&ctx, &args.since, args.host.as_deref()).await;
    if args.json {
        print_json(&data)?;
    } else {
        let h_str: Vec<String> = data
            .hosts
            .iter()
            .map(|h| format!("{}({})", h.host, h.count))
            .collect();
        println!(
            "Indexed Log Hosts ({}): {}",
            args.since,
            if h_str.is_empty() {
                "none".to_string()
            } else {
                h_str.join(", ")
            }
        );
        println!("Indexed Log Services ({}):", data.services.len());
        for s in &data.services {
            println!("  [{:<4}] {:<32} {}", s.source_type, s.service, s.count);
        }
    }
    Ok(())
}

pub(crate) async fn run_log_source(cfg: AppConfig, action: Option<LogSourceAction>) -> Result<()> {
    match action.unwrap_or(LogSourceAction::List { json: false }) {
        LogSourceAction::List { json: as_json } => {
            let dropins = list_log_sources(&cfg);
            let ctx = open_standalone_ctx(cfg)?;
            let indexed = list_log_hosts_and_services(&ctx, "24h", None).await;
            if as_json {
                print_json(&json!({
                    "dropins": dropins,
                    "activeServices": indexed.services,
                    "hosts": indexed.hosts,
                }))?;
            } else {
                println!("Vector drop-ins ({}):", dropins.len());
                for d in &dropins {
                    println!("  - {}: {}", d.file, d.paths.join(", "));
                }
                println!("Active log services (24h): {}", indexed.services.len());
            }
        }
        LogSourceAction::Add {
            service,
            path,
            no_reload,
            json: as_json,
        } => {
            let res = add_log_source(&cfg, &service, &path, !no_reload).await?;
            if as_json {
                print_json(&res)?;
            } else {
                println!(
                    "[OK] 已添加日志源 {} -> {} ({}, vector reloaded={})",
                    res.service, res.path, res.file, res.reloaded,
                );
            }
        }
        LogSourceAction::Remove {
            service,
            no_reload,
            json: as_json,
        } => {
            let res = remove_log_source(&cfg, &service, !no_reload).await?;
            if as_json {
                print_json(&res)?;
            } else if res.deleted {
                println!(
                    "[OK] 已移除日志源 {} (vector reloaded={})",
                    res.file,
                    res.reloaded.unwrap_or(false),
                );
            } else {
                eprintln!("未找到日志源：{service}");
            }
            if !res.deleted {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}
