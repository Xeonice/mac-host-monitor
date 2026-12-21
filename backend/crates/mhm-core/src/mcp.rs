use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::beszel::get_local_host_name;
use crate::discovery::{discover_local_services, get_node_onboarding_info};
use crate::logs::{query_logs, LogQueryParams};
use crate::models::AlertRulePatch;
use crate::ops::{
    add_log_source, call_readonly_node_rpc, get_alerts_overview, get_host_metrics,
    get_managed_hosts, get_services_overview, list_log_hosts_and_services, list_log_sources,
    list_workloads, remove_log_source, resolve_paired_node, run_doctor, set_alert_rule,
    triage_incident, trigger_test_alert, OpsContext,
};
use crate::probes::{
    delete_dropin_service, load_services_config, normalize_service_range, sanitize_id,
    save_dropin_service, test_service_definition, ServiceDef,
};
use crate::telemetry::LocalCollector;
use crate::updater::check_for_updates;
use crate::version::{compare_semver, get_build_meta, normalize_version, APP_VERSION};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpScope {
    Admin,
    Readonly,
}

#[derive(Debug, Clone)]
pub struct McpRpcError {
    pub code: i32,
    pub message: String,
}

impl McpRpcError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolAnnotations {
    pub title: &'static str,
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

#[derive(Debug, Clone)]
pub struct McpToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub annotations: McpToolAnnotations,
}

impl McpToolDef {
    fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
            "annotations": self.annotations,
        })
    }
}

const WRITE_TOOLS: &[&str] = &[
    "upsert_service",
    "add_service",
    "remove_service",
    "manage_log_source",
    "add_log_source",
    "update_alert_rule",
    "send_test_alert",
];

pub fn mcp_tools() -> Vec<McpToolDef> {
    vec![
        McpToolDef {
            name: "list_nodes",
            description: "List the central Hub Mac, all paired Mac Sub-Nodes (with hardware chip/RAM, online/offline status, agent version, and reverse-RPC state), and any optional legacy Beszel hosts.",
            input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            annotations: McpToolAnnotations {
                title: "List Managed Hub & Paired Sub-Nodes",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "get_host_overview",
            description: "Get real-time hardware telemetry (CPU, load avg, unified memory & pressure, GPU, system/chip power, thermal sensors & fan, disk, network) and trend summary for a managed host over 1h, 24h, 7d, or 30d.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Optional host name or ID (defaults to local Mac)." },
                    "range": { "type": "string", "enum": ["1h", "24h", "7d", "30d"], "default": "1h" },
                    "include_series": { "type": "boolean", "default": false, "description": "Include up to 24 downsampled trend points." }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "Get Host Hardware Overview",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "list_workloads",
            description: "List running Docker/Kubernetes containers and/or top host processes sorted by CPU or memory usage.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Optional host name or ID." },
                    "kind": { "type": "string", "enum": ["all", "containers", "processes"], "default": "all" },
                    "sort_by": { "type": "string", "enum": ["cpu", "memory"], "default": "cpu" },
                    "query": { "type": "string", "description": "Filter by name, image, command, or PID." },
                    "limit": { "type": "number", "default": 15, "description": "Max items per category (1-50)." }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "List Containers & Top Processes",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "get_monitor_doctor",
            description: "Inspect mac-host-monitor installation health on the Hub (Node Gateway :8096, VictoriaLogs, Vector, paired nodes, optional Beszel) or on a paired Mac sub-node.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Optional paired Mac node name/ID (defaults to local Hub)." }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "Run Monitor Doctor Self-Check",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "get_services_status",
            description: "Inspect live layered health probes plus historical uptime and degraded/down incident windows (with root-cause summaries and failed layers) over 1h, 24h, 7d, or 30d.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Optional host name/ID, or \"all\" to aggregate local Hub and all paired Mac sub-nodes." },
                    "range": { "type": "string", "enum": ["1h", "24h", "7d", "30d"], "default": "24h" },
                    "incidents_only": { "type": "boolean", "default": false, "description": "Return only services currently unhealthy or having warn/down incidents in the selected range." }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "Get Core Services Status & SLA History",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "discover_services",
            description: "Scan the local Mac Hub or a paired Mac sub-node for listening TCP ports, running Docker/Kubernetes containers, and user LaunchAgents.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Optional paired Mac node name/ID (defaults to local Hub)." },
                    "kind": { "type": "string", "enum": ["port", "container", "launchagent"] },
                    "unmonitored_only": { "type": "boolean", "description": "Return only candidates not yet monitored." }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "Discover Host Services",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "list_services",
            description: "List all currently configured, drop-in, and auto-discovered service probe definitions for the Hub or a paired node.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Optional paired Mac node name/ID (defaults to local Hub)." }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "List Service Definitions",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "test_service",
            description: "Dry-run a composable service probe definition on the local Hub without writing it to disk.",
            input_schema: json!({
                "type": "object",
                "required": ["name", "checks"],
                "properties": {
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "host": { "type": "string", "description": "Local Hub only; remote sub-node tests via MCP are disabled." },
                    "group": { "type": "string", "enum": ["host", "k8s", "monitor"] },
                    "checks": { "type": "array", "description": "Composable atomic checks: http (with optional assert_json), tcp, unix_socket, process, launchd, docker, k8s_pod.", "items": { "type": "object" } }
                }
            }),
            annotations: McpToolAnnotations {
                title: "Test Service Probe (Dry Run)",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: true,
            },
        },
        McpToolDef {
            name: "upsert_service",
            description: "Add or update a drop-in monitored service on the local Hub (~/.config/macmini-monitor/services.d/). Rejects remote paired node hosts (manage sub-nodes in the Hub Web UI or directly on the node).",
            input_schema: json!({
                "type": "object",
                "required": ["name", "checks"],
                "properties": {
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "badge": { "type": "string" },
                    "group": { "type": "string", "enum": ["host", "k8s", "monitor"] },
                    "host": { "type": "string", "description": "Local Hub only; paired sub-node writes are rejected." },
                    "log_service": { "type": "string" },
                    "force_direct_telegram": { "type": "boolean" },
                    "checks": { "type": "array", "items": { "type": "object" } },
                    "verify_before_save": { "type": "boolean", "default": true },
                    "allow_unhealthy": { "type": "boolean", "default": false }
                }
            }),
            annotations: McpToolAnnotations {
                title: "Add or Update Monitored Service",
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "remove_service",
            description: "Remove a local Hub drop-in monitored service by id from ~/.config/macmini-monitor/services.d/. Rejects remote paired node hosts.",
            input_schema: json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "host": { "type": "string", "description": "Local Hub only; paired sub-node writes are rejected." }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "Remove Drop-In Monitored Service",
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "list_log_services",
            description: "List all hosts and service names currently ingested into local VictoriaLogs along with entry counts.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "since": { "type": "string", "default": "24h", "description": "Lookback duration such as 1h, 6h, 24h, 7d." },
                    "host": { "type": "string", "description": "Optional host name filter to scope listed services to a single Mac." }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "List Indexed Log Services & Hosts",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "query_logs",
            description: "Query recent logs from local VictoriaLogs by service, host, level, time window, and keyword/LogsQL.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "service": { "type": "string" },
                    "host": { "type": "string" },
                    "level": { "type": "string", "enum": ["all", "error", "warn", "info", "debug"] },
                    "q": { "type": "string" },
                    "since": { "type": "string", "description": "Duration such as 15m, 1h, 6h, 24h, 7d" },
                    "limit": { "type": "number", "description": "Max entries (1-200)" }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "Query VictoriaLogs",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "list_log_sources",
            description: "List custom Vector drop-in log source YAML files under ~/.config/macmini-monitor/vector.d/ on the Hub or a paired node.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Optional paired Mac node name/ID (defaults to local Hub)." }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "List Custom Vector Log Sources",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "manage_log_source",
            description: "Add or remove a custom local Hub log file glob under ~/.config/macmini-monitor/vector.d/. Rejects remote paired node hosts.",
            input_schema: json!({
                "type": "object",
                "required": ["action", "service"],
                "properties": {
                    "action": { "type": "string", "enum": ["add", "remove"] },
                    "host": { "type": "string", "description": "Local Hub only; paired sub-node writes are rejected." },
                    "service": { "type": "string", "description": "Logical service name used in VictoriaLogs & alerts." },
                    "path": { "type": "string", "description": "Required for action=add. File glob path, e.g. ~/logs/my-api/*.log" }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "Add or Remove Vector Log Source",
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "get_alerts",
            description: "Inspect alert notification channels (redacted, no secrets), all alert rules & thresholds, and recent alert/recovery events.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "limit": { "type": "number", "default": 20, "description": "Max recent events (1-100)." }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "Get Alert Channels, Rules & Events",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "update_alert_rule",
            description: "Update an alert rule (enable/disable, threshold value, or sustained duration in minutes).",
            input_schema: json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string", "description": "Rule ID (e.g. core_services, hermes_telegram, cpu_high, mem_high, temp_high, disk_high)." },
                    "enabled": { "type": "boolean" },
                    "threshold": { "type": "number" },
                    "duration_mins": { "type": "number" }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "Update Alert Rule",
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "send_test_alert",
            description: "Send a test notification via primary Webhook (with Telegram fallback) or direct Telegram Bot API.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["webhook", "direct"], "default": "webhook" }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "Send Test Alert Notification",
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: true,
            },
        },
        McpToolDef {
            name: "triage_incident",
            description: "One-shot root-cause triage bundle: concurrently collects host hardware metrics, top CPU/memory containers & processes, service statuses & incidents, recent ERROR logs, and recent alerts.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string" },
                    "service": { "type": "string", "description": "Optional service id/name to focus probe history and ERROR logs on." },
                    "since": { "type": "string", "default": "1h", "description": "Lookback window such as 15m, 1h, 6h, 24h, 7d." }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "One-Shot Incident Triage",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "get_onboarding_info",
            description: "Retrieve Hub pairing/gateway metadata (port 8096 URL, pairing API path), optional Beszel compatibility key, and VictoriaLogs push endpoint.",
            input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            annotations: McpToolAnnotations {
                title: "Get Multi-Node Onboarding Info",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        McpToolDef {
            name: "check_for_updates",
            description: "Check whether a newer official GitHub Release of Mac Host Monitor is available for the Hub and paired Mac sub-nodes, returning build metadata, latest release tag, release notes, and per-node versions.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Optional paired Mac node name/ID to run a live check on that node." },
                    "include_nodes": { "type": "boolean", "default": true, "description": "Include version comparison for paired sub-nodes against latest Release." },
                    "force": { "type": "boolean", "default": false, "description": "Bypass the 6-hour local cache and query GitHub Releases immediately." }
                },
                "additionalProperties": false
            }),
            annotations: McpToolAnnotations {
                title: "Check for Official Release Updates",
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: true,
            },
        },
    ]
}

fn mcp_prompts() -> Value {
    json!([
        {
            "name": "daily-health-report",
            "description": "Generate a concise Mac host & core services health report (CPU, memory, thermals, disk, 24h SLA, recent alerts).",
            "arguments": [
                { "name": "host", "description": "Optional host name (defaults to local Mac)", "required": false },
                { "name": "range", "description": "Lookback range: 1h, 24h, 7d, or 30d (default 24h)", "required": false }
            ]
        },
        {
            "name": "triage-service",
            "description": "Investigate why a service is degraded/down using layered probe history and VictoriaLogs ERROR entries without restarting user processes.",
            "arguments": [
                { "name": "service", "description": "Service ID or name to investigate", "required": true },
                { "name": "since", "description": "Lookback window (default 1h)", "required": false }
            ]
        },
        {
            "name": "onboard-services",
            "description": "Scan the Mac for unmonitored ports, containers, and LaunchAgents, propose a curated checklist, and register user-approved items with live verification.",
            "arguments": [
                { "name": "kind", "description": "Optional filter: port, container, or launchagent", "required": false }
            ]
        }
    ])
}

fn build_prompt_messages(name: &str, args: &Value) -> std::result::Result<Value, McpRpcError> {
    let arg_str = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("");
    match name {
        "daily-health-report" => {
            let host = arg_str("host");
            let host_note = if host.is_empty() {
                String::new()
            } else {
                format!(" for host \"{host}\"")
            };
            let range = if arg_str("range").is_empty() {
                "24h"
            } else {
                arg_str("range")
            };
            Ok(json!({
                "description": "Daily host & service health report workflow",
                "messages": [{
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": format!("Generate a concise health report{host_note} covering the last {range}. Call get_host_overview(range=\"{range}\"), get_services_status(range=\"{range}\"), and get_alerts(limit=15). Summarize: (1) CPU/memory pressure/peak temperature/disk capacity, (2) overall service availability & any degraded/down windows with root causes, (3) recent alerts. Flag only actionable anomalies.")
                    }
                }]
            }))
        }
        "triage-service" => {
            let svc = arg_str("service");
            let since = if arg_str("since").is_empty() {
                "1h"
            } else {
                arg_str("since")
            };
            Ok(json!({
                "description": "Non-destructive service incident triage workflow",
                "messages": [{
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": format!("Investigate service \"{svc}\" over the last {since}. Start with triage_incident(service=\"{svc}\", since=\"{since}\"). If needed, refine with query_logs. Explain the failing check layer, exact incident timestamps, correlated ERROR log lines, and suggested remediation. Guardrail: DO NOT restart or kill any user business process without explicit approval.")
                    }
                }]
            }))
        }
        "onboard-services" => {
            let kind = arg_str("kind");
            let kind_arg = if kind.is_empty() {
                String::new()
            } else {
                format!(", kind=\"{kind}\"")
            };
            Ok(json!({
                "description": "Interactive service discovery and onboarding workflow",
                "messages": [{
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": format!("Call discover_services(unmonitored_only=true{kind_arg}) and present a concise grouped list of discovered candidates. Ask the user which services are critical and should be monitored. Do NOT call upsert_service until the user confirms; when registering, keep verify_before_save=true.")
                    }
                }]
            }))
        }
        other => Err(McpRpcError::new(-32603, format!("Unknown prompt: {other}"))),
    }
}

fn mcp_resources() -> Value {
    json!([
        {
            "uri": "monitor://nodes/list",
            "name": "Managed Hub & Paired Sub-Nodes",
            "description": "Hub Mac and all paired Mac sub-nodes with chip, memory, status, version, and RPC state.",
            "mimeType": "application/json"
        },
        {
            "uri": "monitor://host/overview",
            "name": "Host Hardware Overview",
            "description": "Current CPU, unified memory, GPU, power, thermals, disk, network, and 1h trend summary.",
            "mimeType": "application/json"
        },
        {
            "uri": "monitor://services/status",
            "name": "Core Services Status & 24h SLA",
            "description": "Live layered probe status and 24h availability/incidents for all monitored services.",
            "mimeType": "application/json"
        },
        {
            "uri": "monitor://alerts/recent",
            "name": "Alert Rules & Recent Events",
            "description": "Redacted alert channels, alert rules, and recent alert/recovery history.",
            "mimeType": "application/json"
        }
    ])
}

async fn read_mcp_resource(
    ctx: &OpsContext,
    uri: &str,
    use_cached_snapshots: bool,
) -> std::result::Result<Value, McpRpcError> {
    let payload = match uri {
        "monitor://nodes/list" => {
            let nodes = get_managed_hosts(ctx).await;
            let online = nodes.iter().filter(|n| n.status == "up").count();
            json!({
                "hubName": get_local_host_name(&ctx.config),
                "hubVersion": get_build_meta(&ctx.config.data_dir).tag,
                "total": nodes.len(),
                "online": online,
                "nodes": nodes,
            })
        }
        "monitor://host/overview" => get_host_metrics(ctx, None, "1h", false).await,
        "monitor://services/status" => {
            get_services_overview(ctx, None, "24h", false, use_cached_snapshots).await
        }
        "monitor://alerts/recent" => get_alerts_overview(ctx, 20).await,
        other => {
            return Err(McpRpcError::new(
                -32603,
                format!("Unknown resource URI: {other}"),
            ))
        }
    };
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": "application/json",
            "text": text,
        }]
    }))
}

fn assert_local_host_mutation_only(
    ctx: &OpsContext,
    host_arg: Option<&str>,
    tool_name: &str,
) -> std::result::Result<(), McpRpcError> {
    let h = host_arg.unwrap_or("").trim();
    if h.is_empty() {
        return Ok(());
    }
    let lower = h.to_lowercase();
    let local_lower = get_local_host_name(&ctx.config).to_lowercase();
    if lower == "local" || lower == "localhost" || lower == "127.0.0.1" || lower == local_lower {
        return Ok(());
    }
    Err(McpRpcError::new(
        -32003,
        format!(
            "Forbidden: MCP tool \"{tool_name}\" only allows mutating the local Hub host (received host=\"{h}\"). Manage paired sub-nodes via the Hub Web UI or directly on the node."
        ),
    ))
}

fn compare_tag_newer(current: Option<&str>, target: &str) -> bool {
    let Some(cur) = current.filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    compare_semver(&normalize_version(target), &normalize_version(cur)).is_gt()
}

pub async fn handle_mcp_tool_call(
    ctx: &OpsContext,
    name: &str,
    args: &Value,
    scope: McpScope,
    use_cached_snapshots: bool,
) -> std::result::Result<Value, McpRpcError> {
    if scope == McpScope::Readonly && WRITE_TOOLS.contains(&name) {
        return Err(McpRpcError::new(
            -32003,
            format!("Forbidden: readonly MCP token cannot invoke write tool \"{name}\"."),
        ));
    }
    let arg_str = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::trim);
    let arg_str_nonempty = |k: &str| arg_str(k).filter(|s| !s.is_empty());

    match name {
        "list_nodes" => {
            let nodes = get_managed_hosts(ctx).await;
            let online = nodes.iter().filter(|n| n.status == "up").count();
            Ok(json!({
                "hubName": get_local_host_name(&ctx.config),
                "hubVersion": get_build_meta(&ctx.config.data_dir).tag,
                "total": nodes.len(),
                "online": online,
                "nodes": nodes,
            }))
        }
        "get_host_overview" => {
            let range = normalize_service_range(arg_str_nonempty("range").or(Some("1h")));
            let inc = args
                .get("include_series")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(get_host_metrics(ctx, arg_str_nonempty("host"), range, inc).await)
        }
        "list_workloads" => {
            let kind = arg_str_nonempty("kind").unwrap_or("all");
            let sort_by = arg_str_nonempty("sort_by").unwrap_or("cpu");
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(15) as usize;
            Ok(list_workloads(
                ctx,
                arg_str_nonempty("host"),
                kind,
                sort_by,
                arg_str_nonempty("query"),
                limit,
            )
            .await)
        }
        "get_monitor_doctor" => {
            if let Some(paired) = resolve_paired_node(ctx, arg_str_nonempty("host")).await {
                return call_readonly_node_rpc(ctx, &paired.id, "get_doctor", json!({}))
                    .await
                    .map_err(|e| McpRpcError::new(-32603, e.to_string()));
            }
            Ok(run_doctor(ctx).await)
        }
        "get_host_health" => {
            let (doctor, services) = tokio::join!(
                run_doctor(ctx),
                get_services_overview(
                    ctx,
                    arg_str_nonempty("host"),
                    "24h",
                    false,
                    use_cached_snapshots
                )
            );
            Ok(json!({ "doctor": doctor, "services": services }))
        }
        "get_services_status" => {
            let range = normalize_service_range(arg_str_nonempty("range").or(Some("24h")));
            let inc_only = args
                .get("incidents_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(get_services_overview(
                ctx,
                arg_str_nonempty("host"),
                range,
                inc_only,
                use_cached_snapshots,
            )
            .await)
        }
        "discover_services" => {
            let paired = resolve_paired_node(ctx, arg_str_nonempty("host")).await;
            let raw = match &paired {
                Some(p) => call_readonly_node_rpc(ctx, &p.id, "discover_services", json!({}))
                    .await
                    .map_err(|e| McpRpcError::new(-32603, e.to_string()))?,
                None => {
                    let defs: Vec<ServiceDef> = load_services_config(&ctx.config)
                        .services
                        .into_iter()
                        .map(|d| d.without_source_file())
                        .collect();
                    let blob = serde_json::to_string(&defs).unwrap_or_default();
                    discover_local_services(&blob).await
                }
            };
            let mut candidates = raw
                .get("candidates")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if let Some(k) = arg_str_nonempty("kind") {
                candidates.retain(|c| c["kind"].as_str() == Some(k));
            }
            if args.get("unmonitored_only").and_then(|v| v.as_bool()) == Some(true) {
                candidates.retain(|c| c["alreadyMonitored"].as_bool() != Some(true));
            }
            let host_name = paired
                .map(|p| p.name)
                .unwrap_or_else(|| get_local_host_name(&ctx.config));
            Ok(json!({
                "host": host_name,
                "scannedAt": raw["scannedAt"].as_i64().unwrap_or_else(|| chrono::Utc::now().timestamp_millis()),
                "total": candidates.len(),
                "candidates": candidates,
            }))
        }
        "list_services" => {
            if let Some(paired) = resolve_paired_node(ctx, arg_str_nonempty("host")).await {
                let res = call_readonly_node_rpc(ctx, &paired.id, "list_services", json!({}))
                    .await
                    .map_err(|e| McpRpcError::new(-32603, e.to_string()))?;
                return Ok(json!({
                    "host": paired.name,
                    "interval_seconds": res["interval_seconds"].as_i64().unwrap_or(30),
                    "services": res.get("services").cloned().unwrap_or_else(|| json!([])),
                }));
            }
            let scfg = load_services_config(&ctx.config);
            let svcs: Vec<ServiceDef> = scfg
                .services
                .into_iter()
                .map(|d| d.without_source_file())
                .collect();
            Ok(json!({
                "host": get_local_host_name(&ctx.config),
                "interval_seconds": scfg.interval_seconds,
                "services": svcs,
            }))
        }
        "test_service" => {
            assert_local_host_mutation_only(ctx, arg_str("host"), name)?;
            let mut def: ServiceDef = serde_json::from_value(args.clone()).unwrap_or_default();
            let raw_id = arg_str_nonempty("id")
                .or_else(|| arg_str_nonempty("name"))
                .unwrap_or("test");
            def.id = sanitize_id(raw_id);
            if def.name.trim().is_empty() {
                def.name = "Test Service".to_string();
            }
            if def.group.is_none() {
                def.group = Some("host".to_string());
            }
            def.svc_type = Some("composite".to_string());
            let res = test_service_definition(&ctx.http, &ctx.config, &def).await;
            Ok(serde_json::to_value(res).unwrap_or(Value::Null))
        }
        "upsert_service" | "add_service" => {
            assert_local_host_mutation_only(ctx, arg_str("host"), name)?;
            let mut def: ServiceDef = serde_json::from_value(args.clone())
                .map_err(|e| McpRpcError::new(-32603, format!("Invalid service payload: {e}")))?;
            let raw_id = arg_str_nonempty("id")
                .or_else(|| arg_str_nonempty("name"))
                .ok_or_else(|| McpRpcError::new(-32603, "Service name or id is required"))?;
            def.id = sanitize_id(raw_id);
            def.host = Some("local".to_string());
            if def.group.is_none() {
                def.group = Some("host".to_string());
            }
            if def.log_service.is_none() {
                def.log_service = Some("all".to_string());
            }
            def.svc_type = Some("composite".to_string());

            let verify = args
                .get("verify_before_save")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let allow_unhealthy = args
                .get("allow_unhealthy")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mut probe_result = Value::Null;
            if verify {
                let res = test_service_definition(&ctx.http, &ctx.config, &def).await;
                if res.status == "down" && !allow_unhealthy {
                    return Ok(json!({
                        "saved": false,
                        "reason": "Probe returned down before saving. Pass allow_unhealthy=true to save anyway.",
                        "probeResult": res,
                    }));
                }
                probe_result = serde_json::to_value(res).unwrap_or(Value::Null);
            }
            let saved = save_dropin_service(&ctx.config, &def)
                .map_err(|e| McpRpcError::new(-32603, e.to_string()))?;
            Ok(json!({
                "saved": true,
                "service": saved.without_source_file(),
                "probeResult": probe_result,
            }))
        }
        "remove_service" => {
            assert_local_host_mutation_only(ctx, arg_str("host"), name)?;
            let id = arg_str("id").unwrap_or("");
            let res = delete_dropin_service(&ctx.config, id);
            Ok(serde_json::to_value(res).unwrap_or(Value::Null))
        }
        "list_log_services" => {
            let since = arg_str_nonempty("since").unwrap_or("24h");
            Ok(list_log_hosts_and_services(ctx, since, arg_str_nonempty("host")).await)
        }
        "query_logs" => {
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(50)
                .clamp(1, 200) as usize;
            let res = query_logs(
                &ctx.http,
                &ctx.config,
                &LogQueryParams {
                    host: arg_str_nonempty("host"),
                    service: arg_str_nonempty("service"),
                    level: arg_str_nonempty("level"),
                    q: arg_str_nonempty("q"),
                    since: Some(arg_str_nonempty("since").unwrap_or("1h")),
                    limit: Some(limit),
                    ..Default::default()
                },
            )
            .await
            .map_err(|e| McpRpcError::new(-32603, e.to_string()))?;
            Ok(serde_json::to_value(res).unwrap_or(Value::Null))
        }
        "list_log_sources" => {
            if let Some(paired) = resolve_paired_node(ctx, arg_str_nonempty("host")).await {
                return call_readonly_node_rpc(ctx, &paired.id, "list_log_sources", json!({}))
                    .await
                    .map_err(|e| McpRpcError::new(-32603, e.to_string()));
            }
            Ok(json!({
                "host": get_local_host_name(&ctx.config),
                "sources": list_log_sources(&ctx.config),
            }))
        }
        "manage_log_source" => {
            assert_local_host_mutation_only(ctx, arg_str("host"), name)?;
            let action = arg_str("action").unwrap_or("");
            let service = arg_str("service").unwrap_or("");
            match action {
                "add" => {
                    let log_path = arg_str("path").unwrap_or("");
                    add_log_source(&ctx.config, service, log_path, true)
                        .await
                        .map_err(|e| McpRpcError::new(-32603, e.to_string()))
                }
                "remove" => remove_log_source(&ctx.config, service, true)
                    .await
                    .map_err(|e| McpRpcError::new(-32603, e.to_string())),
                other => Err(McpRpcError::new(
                    -32603,
                    format!("Invalid action \"{other}\": expected \"add\" or \"remove\""),
                )),
            }
        }
        "add_log_source" => {
            assert_local_host_mutation_only(ctx, arg_str("host"), name)?;
            let service = arg_str("service").unwrap_or("");
            let log_path = arg_str("path").unwrap_or("");
            add_log_source(&ctx.config, service, log_path, true)
                .await
                .map_err(|e| McpRpcError::new(-32603, e.to_string()))
        }
        "get_alerts" => {
            let limit = args.get("limit").and_then(|v| v.as_i64()).unwrap_or(20);
            Ok(get_alerts_overview(ctx, limit).await)
        }
        "update_alert_rule" => {
            let id = arg_str("id").unwrap_or("");
            let patch = AlertRulePatch {
                enabled: args.get("enabled").and_then(|v| v.as_bool()),
                threshold: args.get("threshold").and_then(|v| v.as_f64()),
                duration_mins: args.get("duration_mins").and_then(|v| v.as_i64()),
            };
            let updated = set_alert_rule(&ctx.store, id, &patch)
                .map_err(|e| McpRpcError::new(-32603, e.to_string()))?
                .ok_or_else(|| McpRpcError::new(-32603, format!("Alert rule not found: {id}")))?;
            Ok(json!({ "updated": true, "rule": updated }))
        }
        "send_test_alert" => {
            let mode = if arg_str("mode") == Some("direct") {
                "direct"
            } else {
                "webhook"
            };
            Ok(trigger_test_alert(ctx, mode).await)
        }
        "triage_incident" => Ok(triage_incident(
            ctx,
            arg_str_nonempty("host"),
            arg_str_nonempty("service"),
            arg_str_nonempty("since").unwrap_or("1h"),
            use_cached_snapshots,
        )
        .await),
        "get_onboarding_info" => {
            let snap = match &ctx.collector {
                Some(c) => c.snapshot().await,
                None => {
                    let c = LocalCollector::new();
                    c.refresh_meta().await;
                    c.snapshot().await
                }
            };
            Ok(get_node_onboarding_info(&ctx.config, &snap.meta).await)
        }
        "check_for_updates" => {
            let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            if let Some(paired) = resolve_paired_node(ctx, arg_str_nonempty("host")).await {
                return call_readonly_node_rpc(
                    ctx,
                    &paired.id,
                    "check_updates",
                    json!({ "force": force }),
                )
                .await
                .map_err(|e| McpRpcError::new(-32603, e.to_string()));
            }
            let hub_check = check_for_updates(&ctx.http, &ctx.config, force, None).await;
            let mut val = serde_json::to_value(&hub_check).unwrap_or_else(|_| json!({}));
            if args.get("include_nodes").and_then(|v| v.as_bool()) == Some(false) {
                return Ok(val);
            }
            let hosts = get_managed_hosts(ctx).await;
            let target_tag = hub_check
                .latest
                .as_ref()
                .map(|r| r.tag.clone())
                .unwrap_or_else(|| hub_check.current.tag.clone());
            let nodes: Vec<Value> = hosts
                .into_iter()
                .filter(|h| h.source.as_deref() == Some("paired"))
                .map(|n| {
                    let upd = compare_tag_newer(n.agent_version.as_deref(), &target_tag);
                    json!({
                        "id": n.id,
                        "name": n.name,
                        "status": n.status,
                        "agentVersion": n.agent_version,
                        "latestTag": target_tag,
                        "updateAvailable": upd,
                    })
                })
                .collect();
            val["nodes"] = json!(nodes);
            Ok(val)
        }
        other => Err(McpRpcError::new(
            -32601,
            format!("Unknown MCP tool: {other}"),
        )),
    }
}

pub async fn process_jsonrpc_message(
    ctx: &OpsContext,
    req: Value,
    scope: McpScope,
    use_cached_snapshots: bool,
) -> Option<Value> {
    if !req.is_object() {
        return Some(json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": { "code": -32600, "message": "Invalid Request" }
        }));
    }
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    if id.is_null() {
        // Notification expects no response
        return None;
    }
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    let result: std::result::Result<Value, McpRpcError> = match method {
        "initialize" => {
            let proto = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("2025-03-26");
            Ok(json!({
                "protocolVersion": proto,
                "capabilities": { "tools": {}, "prompts": {}, "resources": {} },
                "serverInfo": { "name": "mac-host-monitor", "version": APP_VERSION }
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            let tools: Vec<Value> = mcp_tools()
                .into_iter()
                .filter(|t| scope == McpScope::Admin || t.annotations.read_only_hint)
                .map(|t| t.to_json())
                .collect();
            Ok(json!({ "tools": tools }))
        }
        "tools/call" => {
            let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let tool_args = params
                .get("arguments")
                .filter(|v| v.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));
            match handle_mcp_tool_call(ctx, tool_name, &tool_args, scope, use_cached_snapshots)
                .await
            {
                Ok(data) => Ok(json!({
                    "content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&data).unwrap_or_else(|_| "{}".to_string()),
                    }],
                    "isError": false,
                })),
                Err(e) if e.code == -32603 => Ok(json!({
                    "content": [{
                        "type": "text",
                        "text": json!({ "error": e.message }).to_string(),
                    }],
                    "isError": true,
                })),
                Err(e) => Err(e),
            }
        }
        "prompts/list" => Ok(json!({ "prompts": mcp_prompts() })),
        "prompts/get" => {
            let p_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let p_args = params
                .get("arguments")
                .filter(|v| v.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));
            build_prompt_messages(p_name, &p_args)
        }
        "resources/list" => Ok(json!({ "resources": mcp_resources() })),
        "resources/read" => {
            let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            read_mcp_resource(ctx, uri, use_cached_snapshots).await
        }
        other => Err(McpRpcError::new(
            -32601,
            format!("Method not found: {other}"),
        )),
    };

    match result {
        Ok(res) => Some(json!({ "jsonrpc": "2.0", "id": id, "result": res })),
        Err(err) => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": err.code, "message": err.message },
        })),
    }
}

pub async fn run_mcp_stdio_server(ctx: OpsContext) -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(resp) = process_jsonrpc_message(&ctx, req, McpScope::Admin, false).await {
            let mut encoded = serde_json::to_string(&resp)?;
            encoded.push('\n');
            stdout.write_all(encoded.as_bytes()).await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::store::MonitorStore;
    use std::path::Path;

    fn test_ctx(dir: &Path) -> OpsContext {
        let cfg = AppConfig {
            config_dir: dir.join("cfg"),
            data_dir: dir.join("data"),
            node_env_file: dir.join("cfg/node.env"),
            access_env_file: dir.join("cfg/access.env"),
            mcp_env_file: dir.join("cfg/mcp.env"),
            alerts_env_file: dir.join("cfg/alerts.env"),
            services_config_file: None,
            services_d_dir: dir.join("cfg/services.d"),
            victoria_logs_url: "http://127.0.0.1:9".to_string(),
            beszel_db_path: dir.join("beszel.db"),
        };
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        OpsContext::standalone(cfg, store)
    }

    #[tokio::test]
    async fn mcp_protocol_counts_and_guardrails() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_ctx(dir.path());

        let init = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } }),
            McpScope::Admin,
            false,
        )
        .await
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "mac-host-monitor");

        assert!(process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            McpScope::Admin,
            false
        )
        .await
        .is_none());

        let ping = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
            McpScope::Readonly,
            false,
        )
        .await
        .unwrap();
        assert_eq!(ping["result"], json!({}));

        let admin_tools = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
            McpScope::Admin,
            false,
        )
        .await
        .unwrap();
        assert_eq!(admin_tools["result"]["tools"].as_array().unwrap().len(), 20);

        let ro_tools = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }),
            McpScope::Readonly,
            false,
        )
        .await
        .unwrap();
        assert_eq!(ro_tools["result"]["tools"].as_array().unwrap().len(), 15);

        let prompts = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 5, "method": "prompts/list" }),
            McpScope::Admin,
            false,
        )
        .await
        .unwrap();
        assert_eq!(prompts["result"]["prompts"].as_array().unwrap().len(), 3);

        let p_get = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 6, "method": "prompts/get", "params": { "name": "triage-service", "arguments": { "service": "api" } } }),
            McpScope::Admin,
            false,
        )
        .await
        .unwrap();
        assert!(p_get["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .contains("api"));

        let resources = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 7, "method": "resources/list" }),
            McpScope::Admin,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            resources["result"]["resources"].as_array().unwrap().len(),
            4
        );

        let r_read = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 8, "method": "resources/read", "params": { "uri": "monitor://nodes/list" } }),
            McpScope::Admin,
            false,
        )
        .await
        .unwrap();
        assert!(r_read["result"]["contents"][0]["text"].is_string());

        // Readonly scope rejects write tools with -32003
        let ro_deny = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "update_alert_rule", "arguments": { "id": "cpu_high", "enabled": false } } }),
            McpScope::Readonly,
            false,
        )
        .await
        .unwrap();
        assert_eq!(ro_deny["error"]["code"], -32003);

        // Remote mutation guardrail rejects non-local host with -32003
        let remote_deny = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": { "name": "upsert_service", "arguments": { "name": "x", "host": "other-mac", "checks": [] } } }),
            McpScope::Admin,
            false,
        )
        .await
        .unwrap();
        assert_eq!(remote_deny["error"]["code"], -32003);

        let unknown_tool = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": { "name": "does_not_exist", "arguments": {} } }),
            McpScope::Admin,
            false,
        )
        .await
        .unwrap();
        assert_eq!(unknown_tool["error"]["code"], -32601);

        let unknown_method = process_jsonrpc_message(
            &ctx,
            json!({ "jsonrpc": "2.0", "id": 12, "method": "foo/bar" }),
            McpScope::Admin,
            false,
        )
        .await
        .unwrap();
        assert_eq!(unknown_method["error"]["code"], -32601);
    }
}
