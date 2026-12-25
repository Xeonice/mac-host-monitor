use serde_json::{json, Value};

use crate::app::alerts::{get_alerts_overview, send_test_alert, set_alert_rule, TestAlertSource};
use crate::app::context::AppContext;
use crate::app::doctor::run_doctor_for_host;
use crate::app::hosts::{get_host_metrics, resolve_host, HostTarget};
use crate::app::log_sources::{
    add_log_source, list_log_hosts_and_services, list_log_sources_for_host, remove_log_source,
};
use crate::app::onboarding::get_node_onboarding_info;
use crate::app::services::{
    discover_services, get_services_overview, remove_service, save_service, service_definitions,
    test_service, DiscoverFilter, SaveVerifyMode,
};
use crate::app::triage::triage_incident;
use crate::app::updates::check_updates;
use crate::app::workloads::list_workloads;
use crate::logs::{query_logs, LogQueryParams};
use crate::mcp::resources::build_nodes_list_payload;
use crate::mcp::{McpRpcError, McpScope, WRITE_TOOLS};
use crate::models::AlertRulePatch;
use crate::services::definitions::{sanitize_id, ServiceDef};
use crate::services::history::normalize_service_range;

fn assert_local_host_mutation_only(
    ctx: &AppContext,
    host_arg: Option<&str>,
    tool_name: &str,
) -> std::result::Result<(), McpRpcError> {
    if matches!(resolve_host(ctx, host_arg), Ok(HostTarget::Local)) {
        return Ok(());
    }
    let h = host_arg.unwrap_or("").trim();
    Err(McpRpcError::new(
        -32003,
        format!(
            "Forbidden: MCP tool \"{tool_name}\" only allows mutating the local Hub host (received host=\"{h}\"). Manage paired sub-nodes via the Hub Web UI or directly on the node."
        ),
    ))
}

pub async fn handle_mcp_tool_call(
    ctx: &AppContext,
    name: &str,
    args: &Value,
    scope: McpScope,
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
        "list_nodes" => Ok(build_nodes_list_payload(ctx).await),
        "get_host_overview" => {
            let range = normalize_service_range(arg_str_nonempty("range").or(Some("1h")));
            let inc = args
                .get("include_series")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(get_host_metrics(ctx, arg_str_nonempty("host"), range, inc).await?)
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
            .await?)
        }
        "get_monitor_doctor" => Ok(run_doctor_for_host(ctx, arg_str_nonempty("host")).await?),
        "get_host_health" => {
            let host = arg_str_nonempty("host");
            let (doctor, services) = tokio::join!(
                run_doctor_for_host(ctx, host),
                get_services_overview(ctx, host, "24h", false)
            );
            Ok(json!({ "doctor": doctor?, "services": services? }))
        }
        "get_services_status" => {
            let range = normalize_service_range(arg_str_nonempty("range").or(Some("24h")));
            let inc_only = args
                .get("incidents_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(get_services_overview(ctx, arg_str_nonempty("host"), range, inc_only).await?)
        }
        "discover_services" => {
            let filter = DiscoverFilter {
                kind: arg_str_nonempty("kind").map(String::from),
                unmonitored_only: args.get("unmonitored_only").and_then(|v| v.as_bool())
                    == Some(true),
            };
            let res = discover_services(ctx, arg_str_nonempty("host"), filter).await?;
            Ok(json!({
                "host": res.host,
                "scannedAt": res.scanned_at,
                "total": res.candidates.len(),
                "candidates": res.candidates,
            }))
        }
        "list_services" => {
            let res = service_definitions(ctx, arg_str_nonempty("host")).await?;
            Ok(json!({
                "host": res.host,
                "interval_seconds": res.interval_seconds,
                "configIssues": res.config_issues,
                "services": res.definitions,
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
            def.host = Some("local".to_string());
            let res = test_service(ctx, None, def).await?;
            Ok(json!(res))
        }
        "upsert_service" | "add_service" => {
            assert_local_host_mutation_only(ctx, arg_str("host"), name)?;
            let mut def: ServiceDef = serde_json::from_value(args.clone())
                .map_err(|e| McpRpcError::new(-32603, format!("Invalid service payload: {e}")))?;
            def.host = Some("local".to_string());

            let verify = args
                .get("verify_before_save")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let allow_unhealthy = args
                .get("allow_unhealthy")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let verify_mode = if !verify {
                SaveVerifyMode::Skip
            } else if allow_unhealthy {
                SaveVerifyMode::ProbeAndAllowUnhealthy
            } else {
                SaveVerifyMode::RequireHealthy
            };

            let res = save_service(ctx, None, def, verify_mode, None).await?;
            if !res.saved {
                return Ok(json!({
                    "saved": false,
                    "reason": "Probe returned down before saving. Pass allow_unhealthy=true to save anyway.",
                    "probeResult": res.probe_result,
                }));
            }
            Ok(json!({
                "saved": true,
                "service": res.service,
                "probeResult": res.probe_result,
            }))
        }
        "remove_service" => {
            assert_local_host_mutation_only(ctx, arg_str("host"), name)?;
            let id = arg_str("id").unwrap_or("");
            let res = remove_service(ctx, None, id, None).await?;
            Ok(json!(res.to_delete_result()))
        }
        "list_log_services" => {
            let since = arg_str_nonempty("since").unwrap_or("24h");
            let data = list_log_hosts_and_services(ctx, since, arg_str_nonempty("host")).await;
            Ok(json!(data))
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
            .await?;
            Ok(json!(res))
        }
        "list_log_sources" => Ok(list_log_sources_for_host(ctx, arg_str_nonempty("host")).await?),
        "manage_log_source" => {
            assert_local_host_mutation_only(ctx, arg_str("host"), name)?;
            let action = arg_str("action").unwrap_or("");
            let service = arg_str("service").unwrap_or("");
            match action {
                "add" => {
                    let log_path = arg_str("path").unwrap_or("");
                    let res = add_log_source(&ctx.config, service, log_path, true).await?;
                    Ok(json!(res))
                }
                "remove" => {
                    let res = remove_log_source(&ctx.config, service, true).await?;
                    Ok(json!(res))
                }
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
            let res = add_log_source(&ctx.config, service, log_path, true).await?;
            Ok(json!(res))
        }
        "get_alerts" => {
            let limit = args.get("limit").and_then(|v| v.as_i64()).unwrap_or(20);
            let ov = get_alerts_overview(ctx, limit).await?;
            Ok(json!(ov))
        }
        "update_alert_rule" => {
            let id = arg_str("id").unwrap_or("");
            let patch = AlertRulePatch {
                enabled: args.get("enabled").and_then(|v| v.as_bool()),
                threshold: args.get("threshold").and_then(|v| v.as_f64()),
                duration_mins: args.get("duration_mins").and_then(|v| v.as_i64()),
            };
            let updated = set_alert_rule(ctx, id, &patch).await?;
            Ok(json!({ "updated": true, "rule": updated }))
        }
        "send_test_alert" => {
            let mode = if arg_str("mode") == Some("direct") {
                "direct"
            } else {
                "webhook"
            };
            let res = send_test_alert(ctx, mode, TestAlertSource::CliMcp).await;
            Ok(json!(res))
        }
        "triage_incident" => Ok(triage_incident(
            ctx,
            arg_str_nonempty("host"),
            arg_str_nonempty("service"),
            arg_str_nonempty("since").unwrap_or("1h"),
        )
        .await?),
        "get_onboarding_info" => {
            let snap = ctx.local_collector().await.snapshot().await;
            Ok(get_node_onboarding_info(&ctx.config, &snap.meta).await)
        }
        "check_for_updates" => {
            let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            let include_nodes = args
                .get("include_nodes")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            Ok(check_updates(ctx, arg_str_nonempty("host"), force, include_nodes).await?)
        }
        other => Err(McpRpcError::new(
            -32601,
            format!("Unknown MCP tool: {other}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::process_jsonrpc_message;
    use crate::store::MonitorStore;
    use std::path::Path;

    fn test_ctx(dir: &Path) -> AppContext {
        let cfg = crate::config::test_config(dir);
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        AppContext::standalone(cfg, store)
    }

    #[tokio::test]
    async fn mcp_upsert_service_rejects_empty_checks_without_writing_file() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_ctx(dir.path());

        for (id, verify, allow_unhealthy) in [(1, true, false), (2, false, false), (3, true, true)]
        {
            let resp = process_jsonrpc_message(
                &ctx,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": {
                        "name": "upsert_service",
                        "arguments": {
                            "name": "No Check Service",
                            "checks": [],
                            "verify_before_save": verify,
                            "allow_unhealthy": allow_unhealthy
                        }
                    }
                }),
                McpScope::Admin,
            )
            .await
            .unwrap();
            assert_eq!(
                resp["result"]["isError"],
                json!(true),
                "case id={id} should return MCP tool error"
            );
            assert!(
                !ctx.config.services_d_dir.exists()
                    || std::fs::read_dir(&ctx.config.services_d_dir)
                        .unwrap()
                        .next()
                        .is_none(),
                "no drop-in file should be written for invalid service"
            );
        }

        // Removing a non-existent service omits the `file` key (no `"file": null`)
        let rem = process_jsonrpc_message(
            &ctx,
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "remove_service", "arguments": { "id": "does-not-exist" } }
            }),
            McpScope::Admin,
        )
        .await
        .unwrap();
        let rem_text = rem["result"]["content"][0]["text"].as_str().unwrap();
        let rem_val: Value = serde_json::from_str(rem_text).unwrap();
        assert_eq!(rem_val["deleted"], json!(false));
        assert!(rem_val.get("file").is_none());
    }

    #[tokio::test]
    async fn mcp_get_host_health_routes_doctor_by_host_and_rejects_unknown_or_nas() {
        use crate::alerts::engine::AlertEngine;
        use crate::app::context::{HubRuntime, LocalRuntime};
        use crate::fleet::registry::NodeRegistry;
        use crate::fleet::{CompletePairingInput, RpcResponse, RpcStreamMsg};
        use crate::host::collector::LocalCollector;
        use crate::services::scheduler::ProbeScheduler;
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let cfg = crate::config::test_config(dir.path());
        std::fs::create_dir_all(cfg.beszel_db_path.parent().unwrap()).unwrap();
        {
            let conn = rusqlite::Connection::open(&cfg.beszel_db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE systems (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    host TEXT NOT NULL,
                    port TEXT NOT NULL,
                    status TEXT,
                    info TEXT,
                    created TEXT NOT NULL DEFAULT ''
                );
                INSERT INTO systems (id, name, host, port, status, info, created) VALUES
                    ('bz-1', 'NAS-Box', '192.168.1.99', '45876', 'up', '{}', '2025-01-01 00:00:01Z');",
            )
            .unwrap();
        }
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let http = reqwest::Client::new();
        let fleet = NodeRegistry::new();
        let alerts = AlertEngine::new(http.clone(), cfg.clone(), store.clone());

        let tok = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
        let paired = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code,
                    name: Some("Sub-Mac".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let (sid, mut rx) = fleet.register_rpc_stream(&paired.node_id).await;
        let fleet_c = Arc::clone(&fleet);
        let id_c = paired.node_id.clone();
        let responder = tokio::spawn(async move {
            while let Some(RpcStreamMsg::Request(req)) = rx.recv().await {
                if req.method == "get_doctor" {
                    fleet_c
                        .resolve_rpc_result(
                            &id_c,
                            RpcResponse {
                                id: req.id,
                                ok: true,
                                result: Some(json!({
                                    "ok": true,
                                    "role": "node",
                                    "host": "Sub-Mac",
                                    "issues": []
                                })),
                                error: None,
                                error_kind: None,
                            },
                        )
                        .await;
                }
            }
        });

        let ctx = AppContext::hub(
            cfg.clone(),
            store,
            http,
            LocalRuntime {
                collector: LocalCollector::new(),
                probes: ProbeScheduler::new(),
            },
            HubRuntime {
                fleet: Arc::clone(&fleet),
                alerts,
                boot_meta: crate::version::get_build_meta(&cfg.data_dir),
            },
        );

        // 1. Paired sub-node -> doctor comes from Sub-Mac RPC (NOT Hub)
        let sub_resp = process_jsonrpc_message(
            &ctx,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "get_host_health", "arguments": { "host": "Sub-Mac" } }
            }),
            McpScope::Readonly,
        )
        .await
        .unwrap();
        assert_eq!(sub_resp["result"]["isError"], json!(false));
        let payload: Value =
            serde_json::from_str(sub_resp["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(payload["doctor"]["role"], "node");
        assert_eq!(payload["doctor"]["host"], "Sub-Mac");

        // 2. Unknown host -> MCP tool error
        let ghost_resp = process_jsonrpc_message(
            &ctx,
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "get_host_health", "arguments": { "host": "ghost-host" } }
            }),
            McpScope::Readonly,
        )
        .await
        .unwrap();
        assert_eq!(ghost_resp["result"]["isError"], json!(true));
        assert!(ghost_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("未找到主机"));

        // 3. Beszel/NAS -> MCP tool error (unsupported)
        let nas_resp = process_jsonrpc_message(
            &ctx,
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "get_host_health", "arguments": { "host": "NAS-Box" } }
            }),
            McpScope::Readonly,
        )
        .await
        .unwrap();
        assert_eq!(nas_resp["result"]["isError"], json!(true));

        fleet.unregister_rpc_stream(&paired.node_id, &sid).await;
        responder.abort();
    }
}
