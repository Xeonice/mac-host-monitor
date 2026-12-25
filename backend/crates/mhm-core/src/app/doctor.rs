use serde_json::{json, Value};
use std::time::Duration;

use crate::app::context::AppContext;
use crate::app::error::{AppError, AppResult};
use crate::app::hosts::{resolve_host, HostTarget};
use crate::app::nodes::{call_readonly_node_rpc, list_managed_hosts};
use crate::config::detect_docker_socket;
use crate::deploy::launchd;
use crate::deploy::plist::{
    LABEL_BESZEL_AGENT, LABEL_BESZEL_HUB, LABEL_CLOUDFLARED, LABEL_NODE, LABEL_VECTOR,
    LABEL_VICTORIALOGS, LABEL_WATCHDOG, LABEL_WEB,
};
use crate::host::beszel::list_beszel_hosts;
use crate::hub_client::build_hub_ping_request;
use crate::models::HostSummary;
use crate::services::definitions::load_services_config;
use crate::util::find_binary;
use crate::version::get_build_meta;

fn platform_slug() -> String {
    let os = std::env::consts::OS;
    let os_norm = if os == "macos" { "darwin" } else { os };
    let arch = std::env::consts::ARCH;
    let arch_norm = match arch {
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os_norm}/{arch_norm}")
}

async fn check_http_request_ok(req: reqwest::RequestBuilder) -> Value {
    match req.send().await {
        Ok(res) => {
            let ok = res.status().is_success();
            let status = res.status().as_u16();
            let body = res.json::<Value>().await.ok();
            let mut obj = json!({ "ok": ok, "status": status });
            if let Some(b) = body {
                obj["body"] = b;
            }
            obj
        }
        Err(_) => json!({ "ok": false, "status": 0 }),
    }
}

async fn check_http_ok(http: &reqwest::Client, url: &str, timeout_ms: u64) -> Value {
    check_http_request_ok(http.get(url).timeout(Duration::from_millis(timeout_ms))).await
}

async fn check_launch_agent(label: &str) -> Value {
    let st = launchd::print_status(label, Duration::from_millis(2500)).await;
    json!({ "label": label, "loaded": st.loaded, "pid": st.pid })
}

pub async fn run_doctor_for_host(ctx: &AppContext, host: Option<&str>) -> AppResult<Value> {
    match resolve_host(ctx, host)? {
        HostTarget::Local => Ok(run_doctor(ctx).await),
        HostTarget::Paired(paired) => {
            call_readonly_node_rpc(ctx, &paired.id, "get_doctor", json!({})).await
        }
        HostTarget::Beszel(b) => Err(AppError::beszel_unsupported(&b.name, "诊断")),
    }
}

pub async fn run_doctor(ctx: &AppContext) -> Value {
    let service_config_issues = match &ctx.local {
        Some(local) => local
            .probes
            .config_issues()
            .await
            .unwrap_or_else(|| load_services_config(&ctx.config).config_issues),
        None => load_services_config(&ctx.config).config_issues,
    };
    let search_bin = |name: &str| find_binary(name).map(|p| p.to_string_lossy().into_owned());
    let bins = json!({
        "beszel": search_bin("beszel"),
        "beszelAgent": search_bin("beszel-agent"),
        "victoriaLogs": search_bin("victoria-logs"),
        "vector": search_bin("vector"),
        "macmon": search_bin("macmon"),
        "cloudflared": search_bin("cloudflared"),
    });
    let docker_socket = detect_docker_socket().map(|p| p.to_string_lossy().into_owned());
    let has_vector = bins["vector"].is_string();
    let has_macmon = bins["macmon"].is_string();
    let has_vl = bins["victoriaLogs"].is_string();
    let has_beszel = bins["beszel"].is_string();
    let has_beszel_agent = bins["beszelAgent"].is_string();
    let arch = std::env::consts::ARCH;
    let is_arm = arch == "aarch64" || arch == "arm64";
    let version = get_build_meta(&ctx.config.data_dir);
    let services_d = ctx.config.services_d_dir.to_string_lossy().into_owned();
    let vector_d = ctx.config.vector_d_dir().to_string_lossy().into_owned();

    if ctx.config.is_node_mode() {
        let node_cfg = ctx.config.load_node_config();
        let (a_node, a_vec, hub_ping) = tokio::join!(
            check_launch_agent(LABEL_NODE),
            check_launch_agent(LABEL_VECTOR),
            async {
                match &node_cfg {
                    Some(n) => {
                        let req = build_hub_ping_request(&ctx.http, n, Duration::from_millis(3000));
                        check_http_request_ok(req).await
                    }
                    None => json!({ "ok": false, "status": 0 }),
                }
            }
        );
        let agents = vec![a_node.clone(), a_vec];
        let mut issues: Vec<String> = Vec::new();
        if node_cfg.is_none() {
            issues.push("Missing or incomplete node.env configuration".to_string());
        }
        if !has_vector {
            issues.push(
                "Recommended: brew install vectordotdev/brew/vector for log forwarding".to_string(),
            );
        }
        if is_arm && !has_macmon {
            issues.push(
                "Recommended: brew install macmon for Apple Silicon GPU/power/fan telemetry"
                    .to_string(),
            );
        }
        if a_node["loaded"].as_bool() != Some(true) || a_node["pid"].is_null() {
            issues.push("Sub-node daemon (local.monitor.node) is not running".to_string());
        }
        if let Some(n) = &node_cfg {
            if hub_ping["ok"].as_bool() != Some(true) {
                issues.push(format!(
                    "Hub Node Gateway unreachable ({}/api/node/ping)",
                    n.hub_url
                ));
            }
        }
        for cfg_issue in &service_config_issues {
            issues.push(cfg_issue.format_line());
        }
        let ok = !issues.iter().any(|x| !x.starts_with("Recommended"));
        return json!({
            "ok": ok,
            "role": "node",
            "version": version,
            "host": node_cfg.as_ref().map(|n| n.node_name.clone()).unwrap_or_else(|| ctx.config.local_host_name()),
            "nodeId": node_cfg.as_ref().map(|n| n.node_id.clone()),
            "hubUrl": node_cfg.as_ref().map(|n| n.hub_url.clone()),
            "hubReachable": hub_ping["ok"].as_bool().unwrap_or(false),
            "platform": platform_slug(),
            "configDir": ctx.config.config_dir.to_string_lossy(),
            "servicesDDir": services_d,
            "vectorDDir": vector_d,
            "dataDir": ctx.config.data_dir.to_string_lossy(),
            "dockerSocket": docker_socket,
            "binaries": bins,
            "launchAgents": agents,
            "serviceConfigIssues": service_config_issues,
            "issues": issues,
        });
    }

    let mut labels = vec![
        LABEL_VICTORIALOGS,
        LABEL_VECTOR,
        LABEL_WEB,
        LABEL_WATCHDOG,
        LABEL_CLOUDFLARED,
    ];
    if has_beszel {
        labels.push(LABEL_BESZEL_HUB);
        labels.push(LABEL_BESZEL_AGENT);
    }

    let gw_enabled = ctx.config.gateway_enabled;
    let gw_port = ctx.config.gateway_port;
    let web_base = ctx.config.effective_web_base_url();
    let gw_base = ctx.config.local_gateway_base_url();
    let beszel_base = ctx.config.beszel_url();

    let agent_fut = async {
        let mut out = Vec::with_capacity(labels.len());
        for lbl in labels {
            out.push(check_launch_agent(lbl).await);
        }
        out
    };
    let web_url = format!("{web_base}/api/health");
    let vl_url = format!("{}/health", ctx.config.victoria_logs_url);
    let gw_url = format!("{gw_base}/api/node/ping");
    let beszel_health_url = format!("{beszel_base}/api/health");

    let (agents, web_health, vl_health, beszel_health, gw_health, managed_hosts) = tokio::join!(
        agent_fut,
        check_http_ok(&ctx.http, &web_url, 2000),
        check_http_ok(&ctx.http, &vl_url, 2000),
        async {
            if has_beszel {
                check_http_ok(&ctx.http, &beszel_health_url, 2000).await
            } else {
                json!({ "ok": false, "status": 0 })
            }
        },
        async {
            if gw_enabled {
                check_http_ok(&ctx.http, &gw_url, 2000).await
            } else {
                json!({ "ok": false, "status": 0 })
            }
        },
        list_managed_hosts(ctx),
    );

    let beszel_systems = list_beszel_hosts(&ctx.config).len();
    let paired: Vec<&HostSummary> = managed_hosts
        .iter()
        .filter(|h| h.source.as_deref() == Some("paired"))
        .collect();
    let online_count = paired.iter().filter(|h| h.status == "up").count();
    let paired_nodes_json: Vec<Value> = paired
        .iter()
        .map(|h| {
            json!({
                "id": h.id,
                "name": h.name,
                "status": h.status,
                "rpcConnected": h.rpc_connected.unwrap_or(false),
                "version": h.agent_version,
            })
        })
        .collect();

    let web_ok = web_health["ok"].as_bool().unwrap_or(false);
    let vl_ok = vl_health["ok"].as_bool().unwrap_or(false);
    let gw_ok = gw_health["ok"].as_bool().unwrap_or(false);
    let beszel_ok = beszel_health["ok"].as_bool().unwrap_or(false);

    let mut issues: Vec<String> = Vec::new();
    if !has_vl {
        issues.push("Missing victoria-logs (brew install victorialogs)".to_string());
    }
    if !has_vector {
        issues.push("Missing vector (brew install vectordotdev/brew/vector)".to_string());
    }
    if is_arm && !has_macmon {
        issues.push(
            "Recommended: brew install macmon for Apple Silicon GPU/power/fan telemetry"
                .to_string(),
        );
    }
    if !web_ok {
        issues.push(format!("Web UI ({web_base}) is not reachable"));
    }
    if !vl_ok {
        issues.push(format!(
            "VictoriaLogs ({}) is not reachable",
            ctx.config.victoria_logs_url
        ));
    }
    if gw_enabled && !gw_ok {
        issues.push(format!("Hub Node Gateway ({gw_base}) is not reachable"));
    }

    for cfg_issue in &service_config_issues {
        issues.push(cfg_issue.format_line());
    }

    let ok = web_ok && vl_ok && !issues.iter().any(|x| !x.starts_with("Recommended"));

    json!({
        "ok": ok,
        "role": "hub",
        "version": version,
        "host": ctx.config.local_host_name(),
        "platform": platform_slug(),
        "configDir": ctx.config.config_dir.to_string_lossy(),
        "servicesDDir": services_d,
        "vectorDDir": vector_d,
        "dataDir": ctx.config.data_dir.to_string_lossy(),
        "dockerSocket": docker_socket,
        "beszelSystems": beszel_systems,
        "beszel": {
            "optional": true,
            "installed": has_beszel,
            "agentInstalled": has_beszel_agent,
            "running": beszel_ok,
            "systems": beszel_systems,
        },
        "nodeGateway": {
            "enabled": gw_enabled,
            "port": gw_port,
            "ok": gw_ok,
        },
        "pairedNodes": {
            "total": paired.len(),
            "online": online_count,
            "offline": paired.len() - online_count,
            "nodes": paired_nodes_json,
        },
        "mcpHttpEnabled": ctx.config.load_mcp_http_config().enabled,
        "binaries": bins,
        "launchAgents": agents,
        "endpoints": {
            "web": web_health,
            "nodeGateway": gw_health,
            "beszel": { "optional": true, "ok": beszel_ok, "status": beszel_health["status"] },
            "victorialogs": { "ok": vl_ok, "status": vl_health["status"] },
        },
        "serviceConfigIssues": service_config_issues,
        "issues": issues,
    })
}
