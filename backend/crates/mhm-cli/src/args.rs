use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "mhm", about = "Mac Host Monitor CLI & Server (Rust)")]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Commands,
}

#[derive(Subcommand)]
pub(crate) enum Commands {
    /// Run the dual-port HTTP/SSE server (:8095 management + :8096 node gateway)
    Serve(ServeArgs),
    /// Show running binary version and build metadata
    Version {
        #[arg(long)]
        json: bool,
    },
    /// Show host hardware metrics summary and optional history series
    Metrics(MetricsArgs),
    /// List containers and full host processes sorted by CPU or memory
    Top(TopArgs),
    /// Probe all services read-only and summarize SLA + incidents for a range
    Status(StatusArgs),
    /// Scan local listening ports, Docker/K8s containers, and LaunchAgents
    Discover(DiscoverArgs),
    /// Manage composable service probe definitions
    Service {
        #[command(subcommand)]
        action: Box<ServiceAction>,
    },
    /// Query VictoriaLogs entries with Hub host-alias normalization
    Logs(LogsArgs),
    /// List indexed log hosts and services from VictoriaLogs
    LogServices(LogServicesArgs),
    /// Alert rules and recent alert events
    Alerts {
        #[command(subcommand)]
        action: AlertsAction,
    },
    /// Inspect installation health, endpoints, LaunchAgents, and paired nodes
    Doctor {
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// One-shot incident triage bundle (hardware, workloads, services, ERROR logs, alerts)
    Triage(TriageArgs),
    /// Manage custom Vector drop-in log sources under vector.d/
    #[command(name = "log-source")]
    LogSource {
        #[command(subcommand)]
        action: Option<LogSourceAction>,
    },
    /// Run the local MCP server over stdio JSON-RPC 2.0
    Mcp,
    /// Pair this Mac as a lightweight outbound-only sub-node to a Hub
    Join(JoinArgs),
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
    Update(UpdateArgs),
    /// Show Hub/node onboarding information
    Onboarding {
        #[arg(long)]
        json: bool,
    },
    /// Internal deployment helpers used by manage.sh
    #[command(hide = true)]
    Deploy {
        #[command(subcommand)]
        action: DeployAction,
    },
}

#[derive(Args)]
pub(crate) struct ServeArgs {
    #[arg(long)]
    pub(crate) host: Option<String>,
    #[arg(long)]
    pub(crate) port: Option<u16>,
    #[arg(long)]
    pub(crate) gateway_host: Option<String>,
    #[arg(long)]
    pub(crate) gateway_port: Option<u16>,
    #[arg(long)]
    pub(crate) web_dir: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct MetricsArgs {
    #[arg(long)]
    pub(crate) host: Option<String>,
    #[arg(long, default_value = "1h")]
    pub(crate) range: String,
    #[arg(long)]
    pub(crate) series: bool,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args)]
pub(crate) struct TopArgs {
    #[arg(long)]
    pub(crate) host: Option<String>,
    #[arg(long, default_value = "all")]
    pub(crate) kind: String,
    #[arg(long, default_value = "cpu")]
    pub(crate) sort: String,
    #[arg(long)]
    pub(crate) query: Option<String>,
    #[arg(long, default_value_t = 15)]
    pub(crate) limit: usize,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args)]
pub(crate) struct StatusArgs {
    #[arg(long)]
    pub(crate) host: Option<String>,
    #[arg(long, default_value = "24h")]
    pub(crate) range: String,
    #[arg(long)]
    pub(crate) incidents_only: bool,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args)]
pub(crate) struct DiscoverArgs {
    #[arg(long)]
    pub(crate) host: Option<String>,
    #[arg(long)]
    pub(crate) kind: Option<String>,
    #[arg(long)]
    pub(crate) unmonitored_only: bool,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args)]
pub(crate) struct LogsArgs {
    #[arg(long)]
    pub(crate) host: Option<String>,
    #[arg(long)]
    pub(crate) service: Option<String>,
    #[arg(long)]
    pub(crate) level: Option<String>,
    #[arg(long, default_value = "1h")]
    pub(crate) since: String,
    #[arg(long)]
    pub(crate) q: Option<String>,
    #[arg(long, default_value_t = 50)]
    pub(crate) limit: usize,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args)]
pub(crate) struct LogServicesArgs {
    #[arg(long)]
    pub(crate) host: Option<String>,
    #[arg(long, default_value = "24h")]
    pub(crate) since: String,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args)]
pub(crate) struct TriageArgs {
    #[arg(long)]
    pub(crate) host: Option<String>,
    #[arg(long)]
    pub(crate) service: Option<String>,
    #[arg(long, default_value = "1h")]
    pub(crate) since: String,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args)]
pub(crate) struct JoinArgs {
    #[arg(long)]
    pub(crate) hub: String,
    #[arg(long)]
    pub(crate) token: String,
    #[arg(long)]
    pub(crate) name: Option<String>,
    #[arg(long)]
    pub(crate) cf_client_id: Option<String>,
    #[arg(long)]
    pub(crate) cf_client_secret: Option<String>,
    #[arg(long)]
    pub(crate) keep_local_web: bool,
    #[arg(long)]
    pub(crate) skip_launchd: bool,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args)]
pub(crate) struct UpdateArgs {
    #[arg(long)]
    pub(crate) host: Option<String>,
    #[arg(long)]
    pub(crate) check: bool,
    #[arg(long)]
    pub(crate) version: Option<String>,
    #[arg(long)]
    pub(crate) force: bool,
    #[arg(long)]
    pub(crate) run_job: bool,
    #[arg(long)]
    pub(crate) job_id: Option<String>,
    #[arg(long)]
    pub(crate) local_tarball: Option<PathBuf>,
    #[arg(long)]
    pub(crate) skip_restart: bool,
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Subcommand)]
pub(crate) enum DeployAction {
    /// Persist (if needed) and print the resolved local host name
    HostName,
    /// Render vector.yaml from the built-in template (preserving existing file unless --reset)
    RenderVector {
        #[arg(long)]
        reset: bool,
        #[arg(long)]
        docker_socket: Option<PathBuf>,
        #[arg(long)]
        no_docker: bool,
    },
    /// Atomically stage, smoke-test, and swap a bundle directory or tarball into data_dir/app
    InstallBundle {
        #[arg(long)]
        source: PathBuf,
        #[arg(long)]
        bin_dir: Option<PathBuf>,
    },
    /// Render and write LaunchAgent plists for Hub or Node role
    WritePlists {
        #[command(subcommand)]
        target: WritePlistsTarget,
    },
    /// Sync Vector sink URIs with current role (Hub or Sub-Node) and monitor.env
    SyncVectorSinks {
        #[arg(long)]
        no_reload: bool,
    },
    /// Emit shell-safe KEY='value' lines for all resolved monitor settings
    Settings,
}

#[derive(Subcommand)]
pub(crate) enum WritePlistsTarget {
    /// Render and write all Hub LaunchAgent plists
    Hub(Box<HubPlistsArgs>),
    /// Render and write the Sub-Node LaunchAgent plist
    Node {
        #[arg(long)]
        mhm_bin: PathBuf,
    },
}

#[derive(Args)]
pub(crate) struct HubPlistsArgs {
    #[arg(long)]
    pub(crate) beszel_bin: Option<PathBuf>,
    #[arg(long)]
    pub(crate) victorialogs_bin: PathBuf,
    #[arg(long)]
    pub(crate) vector_bin: PathBuf,
    #[arg(long)]
    pub(crate) search_path: String,
}

#[derive(Args, Debug, Clone)]
pub(crate) struct ProbeFlags {
    #[arg(long)]
    pub(crate) file: Option<String>,
    #[arg(long)]
    pub(crate) name: Option<String>,
    #[arg(long)]
    pub(crate) id: Option<String>,
    #[arg(long)]
    pub(crate) badge: Option<String>,
    #[arg(long)]
    pub(crate) host: Option<String>,
    #[arg(long)]
    pub(crate) group: Option<String>,
    #[arg(long)]
    pub(crate) log_service: Option<String>,
    #[arg(long)]
    pub(crate) force_direct_telegram: bool,
    #[arg(long)]
    pub(crate) severity: Option<String>,
    #[arg(long)]
    pub(crate) label: Option<String>,
    #[arg(long)]
    pub(crate) expect_status: Option<u16>,
    #[arg(long)]
    pub(crate) exact: bool,
    #[arg(long)]
    pub(crate) socket_http_path: Option<String>,
    #[arg(long)]
    pub(crate) http: Vec<String>,
    #[arg(long = "assert")]
    pub(crate) assertions: Vec<String>,
    #[arg(long)]
    pub(crate) tcp: Vec<String>,
    #[arg(long)]
    pub(crate) unix_socket: Vec<String>,
    #[arg(long)]
    pub(crate) process: Vec<String>,
    #[arg(long)]
    pub(crate) launchd: Vec<String>,
    #[arg(long)]
    pub(crate) docker: Vec<String>,
    #[arg(long)]
    pub(crate) k8s_pod: Vec<String>,
}

#[derive(Subcommand)]
pub(crate) enum ServiceAction {
    /// List configured service probe definitions (config / dropin)
    List {
        #[arg(long)]
        host: Option<String>,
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
pub(crate) enum LogSourceAction {
    /// List Vector drop-in log sources and active indexed services
    List {
        #[arg(long)]
        host: Option<String>,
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
pub(crate) enum AlertsAction {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_deploy_subcommand_is_omitted_from_help_and_struct_field_order_preserved() {
        use clap::CommandFactory;
        let help = Cli::command().render_help().to_string();
        assert!(
            !help.contains("deploy"),
            "hidden deploy subcommand must not appear in --help:\n{help}"
        );

        let meta = mhm_core::version::BuildMeta {
            version: "2.0.3".into(),
            tag: "v2.0.3".into(),
            commit: "abc".into(),
            built_at: "2026-12-25T00:00:00Z".into(),
            source: "test".into(),
        };
        let s = serde_json::to_string_pretty(&meta).unwrap();
        let v_pos = s.find("\"version\"").unwrap();
        let t_pos = s.find("\"tag\"").unwrap();
        let c_pos = s.find("\"commit\"").unwrap();
        let b_pos = s.find("\"builtAt\"").unwrap();
        let src_pos = s.find("\"source\"").unwrap();
        assert!(v_pos < t_pos && t_pos < c_pos && c_pos < b_pos && b_pos < src_pos);
    }
}
