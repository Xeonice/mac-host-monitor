use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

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
    pub(super) fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
            "annotations": self.annotations,
        })
    }
}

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
