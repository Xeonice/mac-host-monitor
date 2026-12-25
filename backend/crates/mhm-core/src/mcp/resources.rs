use serde_json::{json, Value};

use crate::app::alerts::get_alerts_overview;
use crate::app::context::AppContext;
use crate::app::hosts::get_host_metrics;
use crate::app::nodes::list_managed_hosts;
use crate::app::services::get_services_overview;
use crate::mcp::McpRpcError;
use crate::version::get_build_meta;

pub(super) fn mcp_prompts() -> Value {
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

pub(super) fn build_prompt_messages(
    name: &str,
    args: &Value,
) -> std::result::Result<Value, McpRpcError> {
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

pub(super) fn mcp_resources() -> Value {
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

pub(super) async fn build_nodes_list_payload(ctx: &AppContext) -> Value {
    let nodes = list_managed_hosts(ctx).await;
    let online = nodes.iter().filter(|n| n.status == "up").count();
    json!({
        "hubName": ctx.config.local_host_name(),
        "hubVersion": get_build_meta(&ctx.config.data_dir).tag,
        "total": nodes.len(),
        "online": online,
        "nodes": nodes,
    })
}

pub(super) async fn read_mcp_resource(
    ctx: &AppContext,
    uri: &str,
) -> std::result::Result<Value, McpRpcError> {
    let payload = match uri {
        "monitor://nodes/list" => build_nodes_list_payload(ctx).await,
        "monitor://host/overview" => get_host_metrics(ctx, None, "1h", false).await?,
        "monitor://services/status" => get_services_overview(ctx, None, "24h", false).await?,
        "monitor://alerts/recent" => json!(get_alerts_overview(ctx, 20).await?),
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
