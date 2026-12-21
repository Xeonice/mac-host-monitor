use anyhow::Result;
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use std::path::PathBuf;

use mhm_core::beszel::{get_beszel_containers, get_local_host_name, list_beszel_hosts};
use mhm_core::config::AppConfig;
use mhm_core::discovery::discover_local_services;
use mhm_core::logs::{list_log_hosts, list_log_services, query_logs, LogQueryParams};
use mhm_core::store::MonitorStore;
use mhm_core::telemetry::{sample_all_host_processes, sample_docker_containers, LocalCollector};
use mhm_core::version::get_build_meta;
use mhm_server::{run_server, AppState, ServerOptions};

#[derive(Parser)]
#[command(name = "mhm", about = "Mac Host Monitor CLI & Server (Rust)")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the dual-port HTTP/SSE server (:8095 management + :8096 node gateway)
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8095)]
        port: u16,
        #[arg(long, default_value = "0.0.0.0")]
        gateway_host: String,
        #[arg(long, default_value_t = 8096)]
        gateway_port: u16,
        #[arg(long)]
        web_dir: Option<PathBuf>,
    },
    /// Show running binary version and build metadata
    Version {
        #[arg(long)]
        json: bool,
    },
    /// Show host hardware metrics summary and optional history series
    Metrics {
        #[arg(long)]
        host: Option<String>,
        #[arg(long, default_value = "1h")]
        range: String,
        #[arg(long)]
        series: bool,
        #[arg(long)]
        json: bool,
    },
    /// List containers and full host processes sorted by CPU or memory
    Top {
        #[arg(long)]
        host: Option<String>,
        #[arg(long, default_value = "all")]
        kind: String,
        #[arg(long, default_value = "cpu")]
        sort: String,
        #[arg(long)]
        query: Option<String>,
        #[arg(long, default_value_t = 15)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Scan local listening ports, Docker/K8s containers, and LaunchAgents
    Discover {
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        unmonitored_only: bool,
        #[arg(long)]
        json: bool,
    },
    /// Query VictoriaLogs entries with Hub host-alias normalization
    Logs {
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        service: Option<String>,
        #[arg(long)]
        level: Option<String>,
        #[arg(long, default_value = "1h")]
        since: String,
        #[arg(long)]
        q: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// List indexed log hosts and services from VictoriaLogs
    LogServices {
        #[arg(long)]
        host: Option<String>,
        #[arg(long, default_value = "24h")]
        since: String,
        #[arg(long)]
        json: bool,
    },
    /// Alert rules and recent alert events
    Alerts {
        #[command(subcommand)]
        action: AlertsAction,
    },
}

#[derive(Subcommand)]
enum AlertsAction {
    /// List alert rules and recent events from SQLite
    List {
        #[arg(long, default_value_t = 20)]
        limit: i64,
        #[arg(long)]
        json: bool,
    },
}

fn parse_cors_origins() -> Vec<String> {
    std::env::var("CORS_ORIGINS")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let cfg = AppConfig::from_env();

    match cli.command {
        Commands::Serve {
            host,
            port,
            gateway_host,
            gateway_port,
            web_dir,
        } => {
            let resolved_web_dir = web_dir
                .or_else(|| {
                    std::env::var("WEB_DIR")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                        .map(PathBuf::from)
                })
                .unwrap_or_else(|| PathBuf::from("frontend/dist"));
            run_server(
                cfg,
                ServerOptions {
                    host,
                    port,
                    gateway_host,
                    gateway_port,
                    web_dir: resolved_web_dir,
                    cors_origins: parse_cors_origins(),
                },
            )
            .await?;
        }
        Commands::Version { json } => {
            let meta = get_build_meta(&cfg.data_dir);
            if json {
                println!("{}", serde_json::to_string_pretty(&meta)?);
            } else {
                println!("{} ({}, {})", meta.tag, meta.commit, meta.source);
            }
        }
        Commands::Metrics {
            host,
            range,
            series,
            json: as_json,
        } => {
            let store = MonitorStore::open(&cfg.data_dir)?;
            let collector = LocalCollector::new();
            let state = AppState {
                boot_meta: get_build_meta(&cfg.data_dir),
                collector,
                config: cfg,
                store,
                http: reqwest::Client::new(),
                auth: Default::default(),
                started_at: std::time::Instant::now(),
                web_dir: PathBuf::from("frontend/dist"),
            };
            let mut ov = state
                .build_overview(host.as_deref(), Some(range.as_str()))
                .await;
            if !series {
                if let Some(obj) = ov.as_object_mut() {
                    obj.remove("history");
                }
            }
            if as_json {
                println!("{}", serde_json::to_string_pretty(&ov)?);
            } else {
                println!(
                    "Host: {} ({})  CPU: {}%  Mem: {}/{} GB ({}%)  Disk: {}%",
                    ov["host"]["name"].as_str().unwrap_or(""),
                    range,
                    ov["cpu"]["pct"].as_f64().unwrap_or(0.0),
                    ov["memory"]["usedGb"].as_f64().unwrap_or(0.0),
                    ov["memory"]["totalGb"].as_f64().unwrap_or(0.0),
                    ov["memory"]["pct"].as_f64().unwrap_or(0.0),
                    ov["disk"]["pct"].as_f64().unwrap_or(0.0),
                );
            }
        }
        Commands::Top {
            host,
            kind,
            sort,
            query,
            limit,
            json: as_json,
        } => {
            let lim = limit.clamp(1, 50);
            let q = query.unwrap_or_default().trim().to_lowercase();
            let sort_by = if sort == "memory" { "memory" } else { "cpu" };
            let beszel_hosts = list_beszel_hosts(&cfg);
            let target = host
                .as_deref()
                .and_then(|hp| beszel_hosts.iter().find(|h| h.name == hp || h.id == hp))
                .or_else(|| beszel_hosts.iter().find(|h| h.is_local))
                .or_else(|| beszel_hosts.first());
            let target_name = target
                .map(|h| h.name.clone())
                .unwrap_or_else(|| get_local_host_name(&cfg));
            let is_local = target.map(|h| h.is_local).unwrap_or(true);

            let mut containers: Vec<Value> = if kind == "all" || kind == "containers" {
                let b_ctrs = target
                    .map(|h| get_beszel_containers(&cfg, &h.id))
                    .unwrap_or_default();
                if !b_ctrs.is_empty() {
                    b_ctrs
                        .into_iter()
                        .map(|c| serde_json::to_value(c).unwrap_or(Value::Null))
                        .collect()
                } else if is_local {
                    sample_docker_containers()
                        .await
                        .into_iter()
                        .map(|c| serde_json::to_value(c).unwrap_or(Value::Null))
                        .collect()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };

            let mut processes = if (kind == "all" || kind == "processes") && is_local {
                sample_all_host_processes().await
            } else {
                Vec::new()
            };

            if !q.is_empty() {
                containers.retain(|c| {
                    let name = c["name"].as_str().unwrap_or("").to_lowercase();
                    let img = c["image"].as_str().unwrap_or("").to_lowercase();
                    name.contains(&q) || img.contains(&q)
                });
                processes.retain(|p| {
                    p.name.to_lowercase().contains(&q)
                        || p.args.to_lowercase().contains(&q)
                        || p.pid.to_string() == q
                });
            }

            let containers_total = containers.len();
            let processes_total = processes.len();

            containers.sort_by(|a, b| {
                let (ka, kb) = if sort_by == "memory" {
                    (
                        a["memory"].as_f64().unwrap_or(0.0),
                        b["memory"].as_f64().unwrap_or(0.0),
                    )
                } else {
                    (
                        a["cpu"].as_f64().unwrap_or(0.0),
                        b["cpu"].as_f64().unwrap_or(0.0),
                    )
                };
                kb.partial_cmp(&ka).unwrap_or(std::cmp::Ordering::Equal)
            });
            containers.truncate(lim);

            processes.sort_by(|a, b| {
                if sort_by == "memory" {
                    b.rss_mb
                        .partial_cmp(&a.rss_mb)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| {
                            b.cpu
                                .partial_cmp(&a.cpu)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                } else {
                    b.cpu
                        .partial_cmp(&a.cpu)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| {
                            b.rss_mb
                                .partial_cmp(&a.rss_mb)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                }
            });
            processes.truncate(lim);

            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "host": target_name,
                        "sortBy": sort_by,
                        "containersTotal": containers_total,
                        "containers": containers,
                        "processesTotal": processes_total,
                        "processes": processes,
                    }))?
                );
            } else {
                println!(
                    "Host: {target_name} (sort={sort_by})  containers={containers_total}  processes={processes_total}"
                );
                for p in processes {
                    println!(
                        "  PID {:>6}  CPU {:>5.1}%  RSS {:>7.1} MB  {}",
                        p.pid, p.cpu, p.rss_mb, p.name
                    );
                }
            }
        }
        Commands::Discover {
            kind,
            unmonitored_only,
            json: as_json,
        } => {
            let mut result = discover_local_services("").await;
            if let Some(arr) = result.get_mut("candidates").and_then(|v| v.as_array_mut()) {
                if let Some(k) = kind.as_deref() {
                    arr.retain(|item| item["kind"].as_str() == Some(k));
                }
                if unmonitored_only {
                    arr.retain(|item| item["alreadyMonitored"].as_bool() != Some(true));
                }
            }
            if as_json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else if let Some(arr) = result["candidates"].as_array() {
                println!("Discovered candidates ({}):", arr.len());
                for item in arr {
                    println!(
                        "  [{:<11}] {}  — {}",
                        item["kind"].as_str().unwrap_or(""),
                        item["title"].as_str().unwrap_or(""),
                        item["subtitle"].as_str().unwrap_or("")
                    );
                }
            }
        }
        Commands::Logs {
            host,
            service,
            level,
            since,
            q,
            limit,
            json,
        } => {
            let client = reqwest::Client::new();
            let res = query_logs(
                &client,
                &cfg,
                &LogQueryParams {
                    host: host.as_deref(),
                    service: service.as_deref(),
                    level: level.as_deref(),
                    since: Some(&since),
                    q: q.as_deref(),
                    limit: Some(limit),
                    ..Default::default()
                },
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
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
        }
        Commands::LogServices { host, since, json } => {
            let client = reqwest::Client::new();
            let store = MonitorStore::open(&cfg.data_dir).ok();
            let mut known_hosts = vec![get_local_host_name(&cfg)];
            if let Some(s) = &store {
                if let Ok(nodes) = s.list_paired_nodes() {
                    for n in nodes {
                        known_hosts.push(n.name);
                    }
                }
            }
            let (services, hosts) = tokio::join!(
                list_log_services(&client, &cfg, &since, host.as_deref()),
                list_log_hosts(&client, &cfg, &since, &known_hosts)
            );
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "since": since,
                        "host": host.unwrap_or_else(|| "all".to_string()),
                        "hosts": hosts,
                        "services": services,
                    }))?
                );
            } else {
                let h_str: Vec<String> = hosts
                    .iter()
                    .map(|h| format!("{}({})", h.host, h.count))
                    .collect();
                println!(
                    "Indexed Log Hosts ({since}): {}",
                    if h_str.is_empty() {
                        "none".to_string()
                    } else {
                        h_str.join(", ")
                    }
                );
                println!("Indexed Log Services ({}):", services.len());
                for s in services {
                    println!("  [{:<4}] {:<32} {}", s.source_type, s.service, s.count);
                }
            }
        }
        Commands::Alerts { action } => match action {
            AlertsAction::List { limit, json } => {
                let store = MonitorStore::open(&cfg.data_dir)?;
                let rules = store.get_alert_rules()?;
                let events = store.get_recent_alert_events(limit)?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "rules": rules,
                            "events": events,
                        }))?
                    );
                } else {
                    println!("Alert Rules ({}):", rules.len());
                    for r in rules {
                        println!(
                            "  [{}] {:<16} {} (threshold={}, {}m)",
                            if r.enabled == 1 { "ON " } else { "OFF" },
                            r.id,
                            r.name,
                            r.threshold,
                            r.duration_mins
                        );
                    }
                    println!("Recent Events ({}):", events.len());
                    for ev in events {
                        println!("  [{}] {} -> {}", ev.severity, ev.target, ev.title);
                    }
                }
            }
        },
    }

    Ok(())
}
