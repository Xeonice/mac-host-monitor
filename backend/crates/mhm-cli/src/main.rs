use anyhow::{anyhow, Result};
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use mhm_core::alerts::{
    dispatch_notification, get_alert_channels_status, DispatchNotificationOpts,
};
use mhm_core::beszel::get_local_host_name;
use mhm_core::config::{expand_home, AppConfig};
use mhm_core::discovery::{discover_local_services, get_node_onboarding_info};
use mhm_core::logs::{list_log_hosts, list_log_services, query_logs, LogQueryParams};
use mhm_core::mcp::run_mcp_stdio_server;
use mhm_core::models::AlertRulePatch;
use mhm_core::node_agent::{join_hub, leave_hub, run_node_agent, JoinHubOpts};
use mhm_core::ops::{
    add_log_source, get_host_metrics, get_managed_hosts, get_services_overview, list_log_sources,
    list_workloads, remove_log_source, run_doctor, triage_incident, OpsContext,
};
use mhm_core::probes::{
    delete_dropin_service, load_services_config, normalize_service_range, sanitize_id,
    save_dropin_service, test_service_definition, AtomicCheckDef, JsonAssertion, ServiceDef,
};
use mhm_core::store::MonitorStore;
use mhm_core::telemetry::LocalCollector;
use mhm_core::updater::{check_for_updates, run_atomic_update, RunAtomicUpdateOptions};
use mhm_core::version::get_build_meta;
use mhm_server::{run_server, ServerOptions};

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
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        gateway_host: Option<String>,
        #[arg(long)]
        gateway_port: Option<u16>,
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
    /// Probe all services read-only and summarize SLA + incidents for a range
    Status {
        #[arg(long)]
        host: Option<String>,
        #[arg(long, default_value = "24h")]
        range: String,
        #[arg(long)]
        incidents_only: bool,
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
    /// Manage composable service probe definitions
    Service {
        #[command(subcommand)]
        action: Box<ServiceAction>,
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
    /// Inspect installation health, endpoints, LaunchAgents, and paired nodes
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// One-shot incident triage bundle (hardware, workloads, services, ERROR logs, alerts)
    Triage {
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        service: Option<String>,
        #[arg(long, default_value = "1h")]
        since: String,
        #[arg(long)]
        json: bool,
    },
    /// Manage custom Vector drop-in log sources under vector.d/
    #[command(name = "log-source")]
    LogSource {
        #[command(subcommand)]
        action: Option<LogSourceAction>,
    },
    /// Run the local MCP server over stdio JSON-RPC 2.0
    Mcp,
    /// Pair this Mac as a lightweight outbound-only sub-node to a Hub
    Join {
        #[arg(long)]
        hub: String,
        #[arg(long)]
        token: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        cf_client_id: Option<String>,
        #[arg(long)]
        cf_client_secret: Option<String>,
        #[arg(long)]
        keep_local_web: bool,
        #[arg(long)]
        skip_launchd: bool,
        #[arg(long)]
        json: bool,
    },
    /// Unpair this Mac from its Hub and stop the local node-agent
    Leave {
        #[arg(long)]
        skip_launchd: bool,
        #[arg(long)]
        json: bool,
    },
    /// Run the outbound-only sub-node telemetry & reverse-RPC daemon
    #[command(name = "node-agent")]
    NodeAgent,
    /// List Hub and paired/Beszel managed nodes
    Nodes {
        #[arg(long)]
        json: bool,
    },
    /// Check for GitHub Releases or run an atomic binary + web upgrade
    Update {
        #[arg(long)]
        check: bool,
        #[arg(long)]
        version: Option<String>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        run_job: bool,
        #[arg(long)]
        job_id: Option<String>,
        #[arg(long)]
        local_tarball: Option<PathBuf>,
        #[arg(long)]
        skip_restart: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show Hub/node onboarding information
    Onboarding {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args, Debug, Clone)]
struct ProbeFlags {
    #[arg(long)]
    file: Option<String>,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    id: Option<String>,
    #[arg(long)]
    badge: Option<String>,
    #[arg(long)]
    host: Option<String>,
    #[arg(long)]
    group: Option<String>,
    #[arg(long)]
    log_service: Option<String>,
    #[arg(long)]
    force_direct_telegram: bool,
    #[arg(long)]
    severity: Option<String>,
    #[arg(long)]
    label: Option<String>,
    #[arg(long)]
    expect_status: Option<u16>,
    #[arg(long)]
    exact: bool,
    #[arg(long)]
    socket_http_path: Option<String>,
    #[arg(long)]
    http: Vec<String>,
    #[arg(long = "assert")]
    assertions: Vec<String>,
    #[arg(long)]
    tcp: Vec<String>,
    #[arg(long)]
    unix_socket: Vec<String>,
    #[arg(long)]
    process: Vec<String>,
    #[arg(long)]
    launchd: Vec<String>,
    #[arg(long)]
    docker: Vec<String>,
    #[arg(long)]
    k8s_pod: Vec<String>,
}

#[derive(Subcommand)]
enum ServiceAction {
    /// List configured service probe definitions (config / dropin)
    List {
        #[arg(long)]
        json: bool,
    },
    /// Dry-run a composable probe without persisting to disk
    Test {
        #[command(flatten)]
        flags: ProbeFlags,
        #[arg(long)]
        json: bool,
    },
    /// Add or update a drop-in service definition in services.d/
    Add {
        #[command(flatten)]
        flags: ProbeFlags,
        #[arg(long)]
        test: bool,
        #[arg(long)]
        allow_unhealthy: bool,
        #[arg(long)]
        json: bool,
    },
    /// Remove a drop-in service definition from services.d/
    #[command(alias = "rm", alias = "delete")]
    Remove {
        id: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum LogSourceAction {
    /// List Vector drop-in log sources and active indexed services
    List {
        #[arg(long)]
        json: bool,
    },
    /// Add or update a custom log file glob source under vector.d/
    Add {
        #[arg(long)]
        service: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        no_reload: bool,
        #[arg(long)]
        json: bool,
    },
    /// Remove a custom CLI/MCP-managed log source from vector.d/
    #[command(alias = "rm")]
    Remove {
        service: String,
        #[arg(long)]
        no_reload: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum AlertsAction {
    /// List redacted alert channels, rules, and recent events
    List {
        #[arg(long, default_value_t = 20)]
        limit: i64,
        #[arg(long)]
        json: bool,
    },
    /// Update an alert rule's enabled state, threshold, or sustain duration
    RuleSet {
        id: String,
        #[arg(long)]
        enabled: Option<String>,
        #[arg(long)]
        threshold: Option<f64>,
        #[arg(long)]
        duration: Option<i64>,
        #[arg(long)]
        json: bool,
    },
    /// Send a test alert (default webhook + fallback; --direct forces Telegram direct)
    Test {
        #[arg(long)]
        direct: bool,
        #[arg(long)]
        json: bool,
    },
}

fn parse_assertion(raw: &str) -> JsonAssertion {
    let Some((path, val_raw)) = raw.split_once('=') else {
        return JsonAssertion {
            path: raw.trim().to_string(),
            equals: None,
            exists: None,
            not_empty: Some(true),
        };
    };
    let trimmed = val_raw.trim();
    let val = if trimmed == "true" {
        Value::Bool(true)
    } else if trimmed == "false" {
        Value::Bool(false)
    } else if let Ok(i) = trimmed.parse::<i64>() {
        json!(i)
    } else if let Ok(f) = trimmed.parse::<f64>() {
        json!(f)
    } else {
        Value::String(trimmed.to_string())
    };
    JsonAssertion {
        path: path.trim().to_string(),
        equals: Some(val),
        exists: None,
        not_empty: None,
    }
}

fn build_service_from_flags(flags: &ProbeFlags) -> Result<ServiceDef> {
    if let Some(file_flag) = flags.file.as_deref() {
        let p = expand_home(file_flag);
        let raw = std::fs::read_to_string(&p)?;
        let def: ServiceDef = serde_yaml::from_str(&raw)?;
        return Ok(def);
    }

    let severity = if flags.severity.as_deref() == Some("warn") {
        "warn"
    } else {
        "critical"
    }
    .to_string();
    let assertions: Vec<JsonAssertion> = flags
        .assertions
        .iter()
        .map(|s| parse_assertion(s))
        .collect();
    let mut checks: Vec<AtomicCheckDef> = Vec::new();

    for url in &flags.http {
        let short: String = url
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .chars()
            .take(28)
            .collect();
        checks.push(AtomicCheckDef {
            check_type: "http".to_string(),
            url: Some(url.clone()),
            label: Some(
                flags
                    .label
                    .clone()
                    .unwrap_or_else(|| format!("HTTP {short}")),
            ),
            severity: Some(severity.clone()),
            expect_status: flags.expect_status,
            assert_json: if assertions.is_empty() {
                None
            } else {
                Some(assertions.clone())
            },
            ..Default::default()
        });
    }

    for tcp_spec in &flags.tcp {
        let (host, port_str) = if let Some((h, p)) = tcp_spec.rsplit_once(':') {
            (if h.is_empty() { "127.0.0.1" } else { h }, p)
        } else {
            ("127.0.0.1", tcp_spec.as_str())
        };
        let port = port_str
            .parse::<u16>()
            .map_err(|_| anyhow!("Invalid --tcp target: {tcp_spec}"))?;
        if port == 0 {
            return Err(anyhow!("Invalid --tcp target: {tcp_spec}"));
        }
        checks.push(AtomicCheckDef {
            check_type: "tcp".to_string(),
            host: Some(host.to_string()),
            port: Some(port),
            label: Some(format!("TCP :{port}")),
            severity: Some(severity.clone()),
            ..Default::default()
        });
    }

    for sock in &flags.unix_socket {
        let expanded = expand_home(sock);
        let base = Path::new(sock)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| sock.clone());
        checks.push(AtomicCheckDef {
            check_type: "unix_socket".to_string(),
            path: Some(expanded.to_string_lossy().into_owned()),
            http_path: flags.socket_http_path.clone(),
            label: Some(format!("Socket {base}")),
            severity: Some(severity.clone()),
            ..Default::default()
        });
    }

    for m in &flags.process {
        checks.push(AtomicCheckDef {
            check_type: "process".to_string(),
            match_pattern: Some(m.clone()),
            exact: Some(flags.exact),
            label: Some(format!("进程 {m}")),
            severity: Some(severity.clone()),
            ..Default::default()
        });
    }

    for label in &flags.launchd {
        let short = label.rsplit('.').next().unwrap_or(label);
        checks.push(AtomicCheckDef {
            check_type: "launchd".to_string(),
            launchd_label: Some(label.clone()),
            label: Some(format!("Launchd {short}")),
            severity: Some(severity.clone()),
            ..Default::default()
        });
    }

    for ctr in &flags.docker {
        checks.push(AtomicCheckDef {
            check_type: "docker".to_string(),
            container: Some(ctr.clone()),
            label: Some(format!("Docker {ctr}")),
            severity: Some(severity.clone()),
            ..Default::default()
        });
    }

    for pod_spec in &flags.k8s_pod {
        let (ns, prefix) = if let Some((n, p)) = pod_spec.split_once('/') {
            (n, p)
        } else {
            ("default", pod_spec.as_str())
        };
        checks.push(AtomicCheckDef {
            check_type: "k8s_pod".to_string(),
            namespace: Some(ns.to_string()),
            prefix: Some(prefix.to_string()),
            label: Some(format!("Pod {ns}/{prefix}")),
            severity: Some(severity.clone()),
            ..Default::default()
        });
    }

    if checks.is_empty() {
        return Err(anyhow!(
            "至少需要提供一个检查参数：--http <url> | --tcp <host:port> | --unix-socket <path> | --process <match> | --launchd <label> | --docker <name> | --k8s-pod <ns/prefix> 或 --file <yaml>"
        ));
    }

    let name = flags
        .name
        .clone()
        .or_else(|| flags.id.clone())
        .unwrap_or_else(|| "Custom Service".to_string());
    let id = sanitize_id(flags.id.as_deref().unwrap_or(&name));
    let group = match flags.group.as_deref() {
        Some("k8s") => "k8s",
        Some("monitor") => "monitor",
        _ => "host",
    }
    .to_string();

    Ok(ServiceDef {
        id,
        name,
        badge: flags.badge.clone(),
        host: Some(flags.host.clone().unwrap_or_else(|| "local".to_string())),
        group: Some(group),
        svc_type: Some("composite".to_string()),
        checks: Some(checks),
        log_service: Some(
            flags
                .log_service
                .clone()
                .unwrap_or_else(|| "all".to_string()),
        ),
        force_direct_telegram: Some(flags.force_direct_telegram),
        ..Default::default()
    })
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
    let cfg = AppConfig::from_env();

    match cli.command {
        Commands::Serve {
            host,
            port,
            gateway_host,
            gateway_port,
            web_dir,
        } => {
            let resolved_host = host
                .filter(|s| !s.trim().is_empty())
                .or_else(|| std::env::var("HOST").ok().filter(|s| !s.trim().is_empty()))
                .unwrap_or_else(|| "127.0.0.1".to_string());
            let resolved_port = port
                .or_else(|| {
                    std::env::var("PORT")
                        .ok()
                        .and_then(|s| s.trim().parse::<u16>().ok())
                })
                .unwrap_or(8095);
            let resolved_gateway_host = gateway_host
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    std::env::var("NODE_GATEWAY_HOST")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                })
                .unwrap_or_else(|| "0.0.0.0".to_string());
            let resolved_gateway_port = gateway_port
                .or_else(|| {
                    std::env::var("NODE_GATEWAY_PORT")
                        .ok()
                        .and_then(|s| s.trim().parse::<u16>().ok())
                })
                .unwrap_or(8096);
            let resolved_web_dir = web_dir
                .or_else(|| {
                    std::env::var("WEB_DIR")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                        .map(PathBuf::from)
                })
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
                    port: resolved_port,
                    gateway_host: resolved_gateway_host,
                    gateway_port: resolved_gateway_port,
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
            let ctx = OpsContext::standalone(cfg, store);
            let norm_range = normalize_service_range(Some(range.as_str()));
            let data = get_host_metrics(&ctx, host.as_deref(), norm_range, series).await;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&data)?);
            } else {
                let c = &data["current"];
                let load_str = c["loadAvg"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|v| format!("{}", v.as_f64().unwrap_or(0.0)))
                            .collect::<Vec<_>>()
                            .join(" / ")
                    })
                    .unwrap_or_default();
                println!(
                    "Host: {} ({} cores, status={})",
                    data["host"]["name"].as_str().unwrap_or(""),
                    data["host"]["cores"].as_i64().unwrap_or(0),
                    data["host"]["status"].as_str().unwrap_or(""),
                );
                println!(
                    "  CPU:     {}%  (Load: {load_str})  [{norm_range} avg={}% peak={}%]",
                    c["cpuPct"].as_f64().unwrap_or(0.0),
                    data["trend"]["avgCpuPct"].as_f64().unwrap_or(0.0),
                    data["trend"]["peakCpuPct"].as_f64().unwrap_or(0.0),
                );
                println!(
                    "  Memory:  {}/{} GB ({}%)  Swap: {}/{} GB",
                    c["memory"]["usedGb"].as_f64().unwrap_or(0.0),
                    c["memory"]["totalGb"].as_f64().unwrap_or(0.0),
                    c["memory"]["usedPct"].as_f64().unwrap_or(0.0),
                    c["memory"]["swapUsedGb"].as_f64().unwrap_or(0.0),
                    c["memory"]["swapTotalGb"].as_f64().unwrap_or(0.0),
                );
                println!(
                    "  Disk/IO: {}/{} GB ({}%) · R {} MB/s / W {} MB/s",
                    c["disk"]["usedGb"].as_f64().unwrap_or(0.0),
                    c["disk"]["totalGb"].as_f64().unwrap_or(0.0),
                    c["disk"]["usedPct"].as_f64().unwrap_or(0.0),
                    c["disk"]["readMBs"].as_f64().unwrap_or(0.0),
                    c["disk"]["writeMBs"].as_f64().unwrap_or(0.0),
                );
                println!(
                    "  Network: ↓ {} MB/s · ↑ {} MB/s",
                    c["network"]["inMBs"].as_f64().unwrap_or(0.0),
                    c["network"]["outMBs"].as_f64().unwrap_or(0.0),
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
            let store = MonitorStore::open(&cfg.data_dir)?;
            let ctx = OpsContext::standalone(cfg, store);
            let data =
                list_workloads(&ctx, host.as_deref(), &kind, &sort, query.as_deref(), limit).await;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&data)?);
            } else {
                println!(
                    "Host: {} (sorted by {})",
                    data["host"].as_str().unwrap_or(""),
                    data["sortBy"].as_str().unwrap_or("cpu"),
                );
                if let Some(ctrs) = data["containers"].as_array() {
                    println!(
                        "Containers ({}/{}):",
                        ctrs.len(),
                        data["containersTotal"].as_u64().unwrap_or(0)
                    );
                    for c in ctrs {
                        println!(
                            "  {:>6.1}% CPU  {:>7.1} MB  {} ({})",
                            c["cpuPct"].as_f64().unwrap_or(0.0),
                            c["memoryMb"].as_f64().unwrap_or(0.0),
                            c["name"].as_str().unwrap_or(""),
                            c["status"].as_str().unwrap_or(""),
                        );
                    }
                }
                if let Some(procs) = data["processes"].as_array() {
                    println!(
                        "Host Processes ({}/{}):",
                        procs.len(),
                        data["processesTotal"].as_u64().unwrap_or(0)
                    );
                    for p in procs {
                        println!(
                            "  PID {:>6}  {:>5.1}% CPU  {:>7.1} MB  {}",
                            p["pid"].as_i64().unwrap_or(0),
                            p["cpu"].as_f64().unwrap_or(0.0),
                            p["rssMb"].as_f64().unwrap_or(0.0),
                            p["name"].as_str().unwrap_or(""),
                        );
                    }
                }
            }
        }
        Commands::Status {
            host,
            range,
            incidents_only,
            json: as_json,
        } => {
            let store = MonitorStore::open(&cfg.data_dir)?;
            let ctx = OpsContext::standalone(cfg, store);
            let norm_range = normalize_service_range(Some(range.as_str()));
            let data =
                get_services_overview(&ctx, host.as_deref(), norm_range, incidents_only, false)
                    .await;
            let down = data["summary"]["down"].as_u64().unwrap_or(0);
            if as_json {
                println!("{}", serde_json::to_string_pretty(&data)?);
            } else {
                let sm = &data["summary"];
                println!(
                    "Services ({norm_range}): {}/{} UP (warn={}, down={}, withIncidents={})",
                    sm["up"].as_u64().unwrap_or(0),
                    sm["total"].as_u64().unwrap_or(0),
                    sm["warn"].as_u64().unwrap_or(0),
                    down,
                    sm["withIncidentsInRange"].as_u64().unwrap_or(0),
                );
                if let Some(svcs) = data["services"].as_array() {
                    for s in svcs {
                        let st = s["status"].as_str().unwrap_or("warn");
                        let icon = match st {
                            "up" => "OK  ",
                            "warn" => "WARN",
                            _ => "DOWN",
                        };
                        let inc_len = s["incidents"].as_array().map(|a| a.len()).unwrap_or(0);
                        let inc_note = if inc_len > 0 {
                            format!(" ({inc_len} incident window(s))")
                        } else {
                            String::new()
                        };
                        println!(
                            "  [{icon}] {} ({}, {}) — {} · {norm_range} {}%{inc_note}",
                            s["name"].as_str().unwrap_or(""),
                            s["id"].as_str().unwrap_or(""),
                            s["source"].as_str().unwrap_or(""),
                            s["summary"].as_str().unwrap_or(""),
                            s["uptimePct"].as_f64().unwrap_or(100.0),
                        );
                    }
                }
            }
            if down > 0 {
                std::process::exit(1);
            }
        }
        Commands::Discover {
            kind,
            unmonitored_only,
            json: as_json,
        } => {
            let defs: Vec<ServiceDef> = load_services_config(&cfg)
                .services
                .into_iter()
                .map(|d| d.without_source_file())
                .collect();
            let blob = serde_json::to_string(&defs).unwrap_or_default();
            let mut result = discover_local_services(&blob).await;
            let mut total = 0usize;
            if let Some(arr) = result.get_mut("candidates").and_then(|v| v.as_array_mut()) {
                if let Some(k) = kind.as_deref() {
                    arr.retain(|item| item["kind"].as_str() == Some(k));
                }
                if unmonitored_only {
                    arr.retain(|item| item["alreadyMonitored"].as_bool() != Some(true));
                }
                total = arr.len();
            }
            result["total"] = json!(total);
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
        Commands::Service { action } => match *action {
            ServiceAction::List { json: as_json } => {
                let scfg = load_services_config(&cfg);
                let list: Vec<ServiceDef> = scfg
                    .services
                    .into_iter()
                    .map(|d| d.without_source_file())
                    .collect();
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "total": list.len(),
                            "services": list,
                        }))?
                    );
                } else {
                    for s in &list {
                        println!(
                            "  {:<26} [{:<6}] {} ({})",
                            s.id,
                            s.source.as_deref().unwrap_or("config"),
                            s.name,
                            s.group.as_deref().unwrap_or("host")
                        );
                    }
                }
            }
            ServiceAction::Test {
                flags,
                json: as_json,
            } => {
                let def = build_service_from_flags(&flags)?;
                let http = reqwest::Client::new();
                let result = test_service_definition(&http, &cfg, &def).await;
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "definition": def,
                            "result": result,
                        }))?
                    );
                } else {
                    println!(
                        "[{}] {} — {} ({} ms)",
                        result.status.to_uppercase(),
                        def.name,
                        result.summary,
                        result.latency_ms
                    );
                    for l in &result.layers {
                        println!("  - ({}) {}", l.state, l.text);
                    }
                }
                if result.status == "down" {
                    std::process::exit(2);
                }
            }
            ServiceAction::Add {
                flags,
                test,
                allow_unhealthy,
                json: as_json,
            } => {
                let def = build_service_from_flags(&flags)?;
                let probe_result = if test {
                    let http = reqwest::Client::new();
                    let res = test_service_definition(&http, &cfg, &def).await;
                    if res.status == "down" && !allow_unhealthy {
                        if as_json {
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&json!({
                                    "saved": false,
                                    "error": "Probe failed before saving (use --allow-unhealthy to persist anyway)",
                                    "definition": def,
                                    "probeResult": res,
                                }))?
                            );
                        } else {
                            eprintln!("[FAIL] 探测未通过，未写入配置：{}", res.summary);
                            for l in &res.layers {
                                eprintln!("  - ({}) {}", l.state, l.text);
                            }
                        }
                        std::process::exit(2);
                    }
                    Some(res)
                } else {
                    None
                };
                let saved = save_dropin_service(&cfg, &def)?;
                let file_str = saved.source_file.clone();
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "saved": true,
                            "service": saved.without_source_file(),
                            "file": file_str,
                            "probeResult": probe_result,
                        }))?
                    );
                } else {
                    println!(
                        "[OK] 已写入 {}（30 秒内热生效）",
                        file_str.unwrap_or_default()
                    );
                    if let Some(pr) = &probe_result {
                        println!(
                            "     探测结果：{} · {}",
                            pr.status.to_uppercase(),
                            pr.summary
                        );
                    }
                }
            }
            ServiceAction::Remove { id, json: as_json } => {
                let res = delete_dropin_service(&cfg, &id);
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if res.deleted {
                    println!("[OK] 已移除 {}", res.file.unwrap_or_default());
                } else {
                    eprintln!("未找到可删除的 drop-in 服务：{id}");
                }
                if !res.deleted {
                    std::process::exit(1);
                }
            }
        },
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
        Commands::Alerts { action } => {
            match action {
                AlertsAction::List { limit, json } => {
                    let store = MonitorStore::open(&cfg.data_dir)?;
                    let http = reqwest::Client::new();
                    let channels = get_alert_channels_status(&http, &cfg).await;
                    let rules = store.get_alert_rules()?;
                    let events = store.get_recent_alert_events(limit.clamp(1, 100))?;
                    if json {
                        let rule_vals: Vec<Value> = rules
                            .iter()
                            .map(|r| {
                                json!({
                                    "id": r.id,
                                    "name": r.name,
                                    "kind": r.kind,
                                    "threshold": r.threshold,
                                    "duration_mins": r.duration_mins,
                                    "channel": r.channel,
                                    "enabled": r.enabled != 0,
                                    "description": r.description,
                                })
                            })
                            .collect();
                        let event_vals: Vec<Value> = events
                            .iter()
                            .map(|ev| {
                                let ts_iso = chrono::DateTime::from_timestamp_millis(ev.ts)
                                    .map(|d| d.to_rfc3339())
                                    .unwrap_or_default();
                                json!({
                                    "id": ev.id,
                                    "ts": ts_iso,
                                    "host": ev.host_id,
                                    "ruleId": ev.rule_id,
                                    "target": ev.target,
                                    "severity": ev.severity,
                                    "title": ev.title,
                                    "message": ev.message,
                                    "channel": ev.channel_used,
                                    "delivered": ev.delivered != 0,
                                })
                            })
                            .collect();
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "channels": {
                                    "webhook": channels.hermes,
                                    "telegramDirect": {
                                        "configured": channels.telegram_direct.configured,
                                        "chatIdMasked": channels.telegram_direct.chat_id,
                                    },
                                },
                                "rules": rule_vals,
                                "events": event_vals,
                            }))?
                        );
                    } else {
                        println!(
                            "Channels: Webhook={}  TelegramDirect={}",
                            if channels.hermes.configured {
                                if channels.hermes.healthy {
                                    "ONLINE"
                                } else {
                                    "UNREACHABLE"
                                }
                            } else {
                                "OFF"
                            },
                            if channels.telegram_direct.configured {
                                format!(
                                    "READY ({})",
                                    channels.telegram_direct.chat_id.as_deref().unwrap_or("")
                                )
                            } else {
                                "OFF".to_string()
                            }
                        );
                        println!("Alert Rules ({}):", rules.len());
                        for r in rules {
                            println!(
                                "  [{}] {:<18} {} (threshold={}, duration={}m)",
                                if r.enabled == 1 { "ON " } else { "OFF" },
                                r.id,
                                r.name,
                                r.threshold,
                                r.duration_mins
                            );
                        }
                        println!("Recent Events ({}):", events.len());
                        for ev in events.iter().take(10) {
                            println!(
                                "  [{}] {} -> {} ({})",
                                ev.severity.to_uppercase(),
                                ev.target,
                                ev.title,
                                ev.channel_used
                            );
                        }
                    }
                }
                AlertsAction::RuleSet {
                    id,
                    enabled,
                    threshold,
                    duration,
                    json: as_json,
                } => {
                    let store = MonitorStore::open(&cfg.data_dir)?;
                    let patch = AlertRulePatch {
                        enabled: enabled.as_deref().map(|s| s == "true" || s == "1"),
                        threshold,
                        duration_mins: duration,
                    };
                    let updated = store
                        .update_alert_rule(&id, &patch)?
                        .ok_or_else(|| anyhow!("未找到告警规则：{id}"))?;
                    if as_json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "updated": true,
                                "rule": {
                                    "id": updated.id,
                                    "name": updated.name,
                                    "kind": updated.kind,
                                    "threshold": updated.threshold,
                                    "duration_mins": updated.duration_mins,
                                    "channel": updated.channel,
                                    "enabled": updated.enabled != 0,
                                    "description": updated.description,
                                }
                            }))?
                        );
                    } else {
                        println!(
                            "[OK] 规则已更新：{} (enabled={}, threshold={}, duration={}m)",
                            updated.id,
                            updated.enabled != 0,
                            updated.threshold,
                            updated.duration_mins
                        );
                    }
                }
                AlertsAction::Test {
                    direct,
                    json: as_json,
                } => {
                    let store = MonitorStore::open(&cfg.data_dir)?;
                    let http = reqwest::Client::new();
                    let host_id = get_local_host_name(&cfg);
                    let target = if direct {
                        "Telegram 直发通道"
                    } else {
                        "Webhook 告警通道"
                    };
                    let title = if direct {
                        "测试告警（Telegram 直发）"
                    } else {
                        "Test Alert"
                    };
                    let message = if direct {
                        format!("这是一条来自 {host_id} 主机监控台的 Telegram 直发测试消息（via CLI/MCP）。")
                    } else {
                        format!("This is a test notification from {host_id} Host Monitor (via CLI/MCP).")
                    };
                    let res = dispatch_notification(
                        &http,
                        &cfg,
                        &store,
                        DispatchNotificationOpts {
                            host_id: &host_id,
                            rule_id: "manual_test",
                            target,
                            severity: "info",
                            title,
                            message: &message,
                            force_direct: direct,
                        },
                    )
                    .await;
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&res)?);
                    } else if res.delivered {
                        println!("[OK] 测试通知已送达（通道：{}）", res.channel);
                    } else {
                        println!("[FAIL] 测试通知发送失败（尝试通道：{}）", res.channel);
                    }
                    if !res.delivered {
                        std::process::exit(1);
                    }
                }
            }
        }
        Commands::Join {
            hub,
            token,
            name,
            cf_client_id,
            cf_client_secret,
            keep_local_web,
            skip_launchd,
            json: as_json,
        } => {
            let http = reqwest::Client::new();
            let res = join_hub(
                &http,
                &cfg,
                JoinHubOpts {
                    hub_url: hub,
                    token,
                    name,
                    cf_client_id,
                    cf_client_secret,
                    keep_local_web,
                    skip_launchd,
                },
            )
            .await?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!(
                    "[OK] 已配对至 Hub {} ({}) — 节点 {} (id={})",
                    res.hub_name, res.hub_url, res.node_name, res.node_id
                );
                println!("  配置:   {}", res.node_env_file);
                if !res.node_plist.is_empty() {
                    println!(
                        "  Agent:  {} ({})",
                        mhm_core::node_agent::NODE_AGENT_LABEL,
                        res.node_plist
                    );
                }
                if res.vector_configured {
                    println!("  Vector: 已配置转发日志至 Hub (/api/node/logs/ingest)");
                }
            }
        }
        Commands::Leave {
            skip_launchd,
            json: as_json,
        } => {
            let res = leave_hub(&cfg, skip_launchd).await;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!(
                    "[OK] 已退出配对（原节点：{}）",
                    res.previous_node.as_deref().unwrap_or("none")
                );
            }
        }
        Commands::NodeAgent => {
            let store = MonitorStore::open(&cfg.data_dir)?;
            let http = reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(5))
                .build()?;
            run_node_agent(http, cfg, store).await?;
        }
        Commands::Doctor { json: as_json } => {
            let store = MonitorStore::open(&cfg.data_dir)?;
            let ctx = OpsContext::standalone(cfg, store);
            let report = run_doctor(&ctx).await;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Host: {} ({})  Role: {}  Version: v{}  Status: {}",
                    report["host"].as_str().unwrap_or(""),
                    report["platform"].as_str().unwrap_or(""),
                    report["role"].as_str().unwrap_or("hub"),
                    report["version"]["version"].as_str().unwrap_or(""),
                    if report["ok"].as_bool() == Some(true) {
                        "OK"
                    } else {
                        "ISSUES FOUND"
                    }
                );
                if let Some(issues) = report["issues"].as_array() {
                    for i in issues {
                        if let Some(s) = i.as_str() {
                            println!("  - {s}");
                        }
                    }
                }
            }
            if report["ok"].as_bool() != Some(true) {
                std::process::exit(1);
            }
        }
        Commands::Triage {
            host,
            service,
            since,
            json: as_json,
        } => {
            let store = MonitorStore::open(&cfg.data_dir)?;
            let ctx = OpsContext::standalone(cfg, store);
            let data =
                triage_incident(&ctx, host.as_deref(), service.as_deref(), &since, false).await;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&data)?);
            } else {
                println!(
                    "Triage Report — {} (last {since})",
                    data["host"].as_str().unwrap_or("")
                );
                if let Some(findings) = data["findings"].as_array() {
                    println!("Findings:");
                    for f in findings {
                        if let Some(s) = f.as_str() {
                            println!("  - {s}");
                        }
                    }
                }
                println!(
                    "Hardware: CPU {}% · Mem {}% · Peak {}°C · Disk {}%",
                    data["hardware"]["current"]["cpuPct"]
                        .as_f64()
                        .unwrap_or(0.0),
                    data["hardware"]["current"]["memory"]["usedPct"]
                        .as_f64()
                        .unwrap_or(0.0),
                    data["hardware"]["current"]["thermal"]["maxTempC"]
                        .as_f64()
                        .unwrap_or(0.0),
                    data["hardware"]["current"]["disk"]["usedPct"]
                        .as_f64()
                        .unwrap_or(0.0),
                );
                println!(
                    "Services: {}/{} UP · Error Logs ({}): {}",
                    data["servicesSummary"]["up"].as_u64().unwrap_or(0),
                    data["servicesSummary"]["total"].as_u64().unwrap_or(0),
                    data["recentErrorLogs"]["serviceFilter"]
                        .as_str()
                        .unwrap_or("all"),
                    data["recentErrorLogs"]["count"].as_u64().unwrap_or(0),
                );
            }
        }
        Commands::LogSource { action } => {
            match action.unwrap_or(LogSourceAction::List { json: false }) {
                LogSourceAction::List { json: as_json } => {
                    let dropins = list_log_sources(&cfg);
                    let http = reqwest::Client::new();
                    let store = MonitorStore::open(&cfg.data_dir)?;
                    let ctx = OpsContext::standalone(cfg.clone(), store);
                    let known: Vec<String> = get_managed_hosts(&ctx)
                        .await
                        .into_iter()
                        .map(|h| h.name)
                        .collect();
                    let (active_services, hosts) = tokio::join!(
                        list_log_services(&http, &cfg, "24h", None),
                        list_log_hosts(&http, &cfg, "24h", &known)
                    );
                    if as_json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "dropins": dropins,
                                "activeServices": active_services,
                                "hosts": hosts,
                            }))?
                        );
                    } else {
                        println!("Vector drop-ins ({}):", dropins.len());
                        for d in &dropins {
                            let paths = d["paths"]
                                .as_array()
                                .map(|a| {
                                    a.iter()
                                        .filter_map(|v| v.as_str())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                })
                                .unwrap_or_default();
                            println!("  - {}: {paths}", d["file"].as_str().unwrap_or(""));
                        }
                        println!("Active log services (24h): {}", active_services.len());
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
                        println!("{}", serde_json::to_string_pretty(&res)?);
                    } else {
                        println!(
                            "[OK] 已添加日志源 {} -> {} ({}, vector reloaded={})",
                            res["service"].as_str().unwrap_or(""),
                            res["path"].as_str().unwrap_or(""),
                            res["file"].as_str().unwrap_or(""),
                            res["reloaded"].as_bool().unwrap_or(false),
                        );
                    }
                }
                LogSourceAction::Remove {
                    service,
                    no_reload,
                    json: as_json,
                } => {
                    let res = remove_log_source(&cfg, &service, !no_reload).await?;
                    let deleted = res["deleted"].as_bool().unwrap_or(false);
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&res)?);
                    } else if deleted {
                        println!(
                            "[OK] 已移除日志源 {} (vector reloaded={})",
                            res["file"].as_str().unwrap_or(""),
                            res["reloaded"].as_bool().unwrap_or(false),
                        );
                    } else {
                        eprintln!("未找到日志源：{service}");
                    }
                    if !deleted {
                        std::process::exit(1);
                    }
                }
            }
        }
        Commands::Mcp => {
            let store = MonitorStore::open(&cfg.data_dir)?;
            let ctx = OpsContext::standalone(cfg, store);
            run_mcp_stdio_server(ctx).await?;
        }
        Commands::Nodes { json: as_json } => {
            if let Some(node) = cfg.load_node_config() {
                let payload = json!({
                    "role": "node",
                    "node": {
                        "id": node.node_id,
                        "name": node.node_name,
                        "hubUrl": node.hub_url,
                    }
                });
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&payload)?);
                } else {
                    println!(
                        "Role: sub-node ({}, id={}) -> Hub {}",
                        node.node_name, node.node_id, node.hub_url
                    );
                }
            } else {
                let store = MonitorStore::open(&cfg.data_dir)?;
                let ctx = OpsContext::standalone(cfg, store);
                let hosts = get_managed_hosts(&ctx).await;
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "role": "hub",
                            "total": hosts.len(),
                            "hosts": hosts,
                        }))?
                    );
                } else {
                    println!("Managed Nodes ({}):", hosts.len());
                    for h in &hosts {
                        let status = h.status.to_uppercase();
                        let role = h.role.as_deref().unwrap_or("host");
                        let ver = h.agent_version.as_deref().unwrap_or("");
                        let cpu = h
                            .cpu_pct
                            .map(|c| format!("{c:.1}%"))
                            .unwrap_or_else(|| "-".to_string());
                        println!(
                            "  [{status:<3}] {:<24} ({role:<6})  CPU={cpu:<6}  {ver}",
                            h.name
                        );
                    }
                }
            }
        }
        Commands::Update {
            check,
            version,
            force,
            run_job,
            job_id,
            local_tarball,
            skip_restart,
            json: as_json,
        } => {
            let http = reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(10))
                .build()?;
            if check && !run_job && local_tarball.is_none() {
                let res = check_for_updates(&http, &cfg, force, None).await;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if let Some(latest) = &res.latest {
                    let note = if res.update_available {
                        "UPDATE AVAILABLE"
                    } else {
                        "UP TO DATE"
                    };
                    println!(
                        "Current: {}  Latest: {}  [{note}]",
                        res.current.tag, latest.tag
                    );
                } else if let Some(err) = &res.error {
                    println!("Current: {}  Check failed: {err}", res.current.tag);
                } else {
                    println!("Current: {}  No releases found", res.current.tag);
                }
                if !res.ok {
                    std::process::exit(1);
                }
            } else {
                let st = run_atomic_update(
                    &http,
                    &cfg,
                    RunAtomicUpdateOptions {
                        target_version: version,
                        job_id,
                        force,
                        local_dist_tarball: local_tarball,
                        skip_restart,
                    },
                )
                .await?;
                if run_job {
                    println!("{}", serde_json::to_string(&st)?);
                    return Ok(());
                }
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&st)?);
                } else {
                    println!(
                        "[{}] {} ({}%)",
                        st.phase.to_uppercase(),
                        st.message,
                        st.progress
                    );
                }
                if st.phase != "completed" {
                    std::process::exit(1);
                }
            }
        }
        Commands::Onboarding { json: as_json } => {
            let collector = LocalCollector::new();
            collector.refresh_meta().await;
            let snap = collector.snapshot().await;
            let mut info = get_node_onboarding_info(&cfg, &snap.meta).await;
            info["vectorDDir"] = json!(cfg.config_dir.join("vector.d").to_string_lossy());
            if as_json {
                println!("{}", serde_json::to_string_pretty(&info)?);
            } else {
                println!(
                    "Host: {}  Hub IP: {}  Beszel Key: {}",
                    snap.meta.hostname,
                    if snap.meta.tailscale_ip.is_empty() {
                        &snap.meta.lan_ip
                    } else {
                        &snap.meta.tailscale_ip
                    },
                    if info["beszelPublicKey"].as_str().unwrap_or("").is_empty() {
                        "not configured"
                    } else {
                        "present"
                    }
                );
                if let Some(cmd) = info["command"].as_str() {
                    println!("  {cmd}");
                }
            }
        }
    }

    Ok(())
}
