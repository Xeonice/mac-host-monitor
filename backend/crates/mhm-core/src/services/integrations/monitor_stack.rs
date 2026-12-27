use std::path::Path;
use std::time::{Duration, Instant};

use crate::config::{
    AppConfig, DEFAULT_BESZEL_AGENT_PORT, DEFAULT_BESZEL_HUB_PORT, DEFAULT_VICTORIA_LOGS_URL,
};
use crate::deploy::paths::DeployPaths;
use crate::deploy::plist::LABEL_BESZEL_HUB;
use crate::hub_client::build_hub_ping_request;
use crate::models::ProbeLayer;
use crate::services::checks::{check_http, check_tcp};
use crate::services::definitions::ServiceDef;
use crate::services::probe::ProbeOutcome;
use crate::services::targets::{LocalHostIdentity, MonitoredTargets};
use crate::util::{find_binary, run_cmd_stdout};

struct MonitorStackEndpoints {
    vl_url: String,
    vl_port: u16,
    beszel_url: String,
    beszel_port: u16,
    beszel_agent_port: u16,
    beszel_enabled: bool,
    gw_enabled: bool,
    gw_port: u16,
}

fn resolve_endpoints(cfg: &AppConfig, def: &ServiceDef) -> MonitorStackEndpoints {
    let gw_enabled = cfg.gateway_enabled;
    let gw_port = cfg.gateway_port;
    let beszel_enabled = find_binary("beszel").is_some()
        || DeployPaths::from_home()
            .plist_path(LABEL_BESZEL_HUB)
            .exists();

    // Legacy services.yaml templates embedded hardcoded default URLs/ports.
    // Treat those exact template defaults as "not overridden" so they follow `monitor.env`,
    // while still honoring any genuinely custom values edited by the user.
    let template_vl_url = format!("{DEFAULT_VICTORIA_LOGS_URL}/health");
    let vl_url = def
        .extra_str("victorialogs_url")
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(&template_vl_url))
        .map(String::from)
        .unwrap_or_else(|| format!("{}/health", cfg.victoria_logs_url));

    let template_beszel_url = format!("http://127.0.0.1:{DEFAULT_BESZEL_HUB_PORT}/api/health");
    let beszel_url = def
        .extra_str("beszel_url")
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(&template_beszel_url))
        .map(String::from)
        .unwrap_or_else(|| format!("{}/api/health", cfg.beszel_url()));

    let beszel_agent_port = def
        .extra_u64("beszel_agent_port")
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p > 0)
        .unwrap_or(DEFAULT_BESZEL_AGENT_PORT);

    let url_port = |raw: &str, fallback: u16| -> u16 {
        reqwest::Url::parse(raw)
            .ok()
            .and_then(|u| u.port_or_known_default())
            .unwrap_or(fallback)
    };
    let beszel_port = url_port(&beszel_url, cfg.beszel_port());
    let vl_port = url_port(&vl_url, cfg.victoria_logs_port());
    MonitorStackEndpoints {
        vl_url,
        vl_port,
        beszel_url,
        beszel_port,
        beszel_agent_port,
        beszel_enabled,
        gw_enabled,
        gw_port,
    }
}

pub(in crate::services) fn collect_monitored_targets(
    cfg: &AppConfig,
    def: &ServiceDef,
    local: &LocalHostIdentity,
    out: &mut MonitoredTargets,
) {
    if cfg.is_node_mode() {
        return;
    }
    let ep = resolve_endpoints(cfg, def);
    out.add_url(&ep.vl_url, local);
    if ep.gw_enabled {
        out.add_local_port("127.0.0.1", ep.gw_port, local);
    }
    if ep.beszel_enabled {
        out.add_url(&ep.beszel_url, local);
        out.add_local_port("127.0.0.1", ep.beszel_agent_port, local);
    }
}

struct NodeMonitorStackReadings {
    agent_ok: bool,
    hub_ok: bool,
    hub_ms: i64,
    vector_ok: bool,
    vector_installed: bool,
    reported_by_agent: bool,
}

fn evaluate_node_monitor_stack(r: NodeMonitorStackReadings) -> ProbeOutcome {
    // When the node agent itself runs this probe, the result only reaches the Hub
    // over the same link, so a transient ping failure is already stale on arrival;
    // real disconnects are handled by the Hub's node-offline rule.
    let (hub_text, hub_state) = if r.hub_ok {
        ("Hub 网关在线", "ok")
    } else if r.reported_by_agent {
        ("Hub 连接不稳定", "warn")
    } else {
        ("Hub 网关不可达", "down")
    };

    let layers = vec![
        ProbeLayer {
            text: if r.agent_ok {
                "Node Agent 运行中"
            } else {
                "Node Agent 离线"
            }
            .to_string(),
            state: if r.agent_ok { "ok" } else { "down" }.to_string(),
        },
        ProbeLayer {
            text: hub_text.to_string(),
            state: hub_state.to_string(),
        },
        ProbeLayer {
            text: if r.vector_ok {
                "Vector 转发中"
            } else if r.vector_installed {
                "Vector 停止"
            } else {
                "Vector 未安装"
            }
            .to_string(),
            state: if r.vector_ok {
                "ok"
            } else if r.vector_installed {
                "down"
            } else {
                "warn"
            }
            .to_string(),
        },
    ];
    let hub_critical_down = !r.hub_ok && !r.reported_by_agent;
    let critical_down = !r.agent_ok || hub_critical_down || (r.vector_installed && !r.vector_ok);
    let has_warn = !r.vector_installed && !r.vector_ok;
    let status = if critical_down {
        "down"
    } else if has_warn {
        "warn"
    } else {
        "up"
    };
    ProbeOutcome {
        status: status.to_string(),
        latency_ms: r.hub_ms,
        summary: if status == "up" {
            "子节点采集与转发正常"
        } else if status == "warn" {
            "子节点运行中（未启用日志转发）"
        } else {
            "子节点底座组件异常"
        }
        .to_string(),
        layers,
    }
}

pub(in crate::services) async fn run_monitor_stack_probe(
    http: &reqwest::Client,
    cfg: &AppConfig,
    def: &ServiceDef,
) -> ProbeOutcome {
    let vector_ok = run_cmd_stdout(Path::new("pgrep"), &["-x", "vector"], 2500, &[])
        .await
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);

    if cfg.is_node_mode() {
        let node_cfg = cfg.load_node_config();
        let vector_installed = find_binary("vector").is_some();
        let (hub_ok, hub_ms) = if let Some(nc) = &node_cfg {
            let req = build_hub_ping_request(http, nc, Duration::from_millis(3500));
            let t0 = Instant::now();
            let ok = req
                .send()
                .await
                .map(|r| r.status().is_success())
                .unwrap_or(false);
            (ok, t0.elapsed().as_millis() as i64)
        } else {
            (false, 0)
        };

        let reported_by_agent = std::env::args().any(|a| a == "node-agent");
        let agent_ok = if reported_by_agent {
            true
        } else {
            run_cmd_stdout(
                Path::new("pgrep"),
                &["-f", r"(mhm|mhm\.mjs) node-agent"],
                2500,
                &[],
            )
            .await
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
        };

        return evaluate_node_monitor_stack(NodeMonitorStackReadings {
            agent_ok,
            hub_ok,
            hub_ms,
            vector_ok,
            vector_installed,
            reported_by_agent,
        });
    }

    let ep = resolve_endpoints(cfg, def);
    let gw_enabled = ep.gw_enabled;
    let gw_port = ep.gw_port;
    let beszel_enabled = ep.beszel_enabled;
    let vl_url = ep.vl_url;
    let beszel_url = ep.beszel_url;
    let beszel_agent_port = ep.beszel_agent_port;
    let beszel_port = ep.beszel_port;
    let vl_port = ep.vl_port;

    let (vl_res, gw_res, bz_res, ag_res) = tokio::join!(
        check_http(http, &vl_url, 3500, "GET", None),
        async {
            if gw_enabled {
                check_http(
                    http,
                    &format!("{}/api/node/ping", cfg.local_gateway_base_url()),
                    3500,
                    "GET",
                    None,
                )
                .await
            } else {
                (true, 200u16, 0i64, String::new())
            }
        },
        async {
            if beszel_enabled {
                check_http(http, &beszel_url, 3500, "GET", None).await
            } else {
                (true, 200u16, 0i64, String::new())
            }
        },
        async {
            if beszel_enabled {
                check_tcp("127.0.0.1", beszel_agent_port, 2500).await
            } else {
                (true, 0i64)
            }
        }
    );

    let mut layers = Vec::new();
    if beszel_enabled {
        layers.push(ProbeLayer {
            text: if bz_res.0 {
                format!("Beszel :{beszel_port}")
            } else {
                "Beszel 离线".to_string()
            },
            state: if bz_res.0 { "ok" } else { "down" }.to_string(),
        });
        layers.push(ProbeLayer {
            text: if ag_res.0 {
                format!("Agent :{beszel_agent_port}")
            } else {
                "Agent 离线".to_string()
            },
            state: if ag_res.0 { "ok" } else { "down" }.to_string(),
        });
    }
    layers.push(ProbeLayer {
        text: if vl_res.0 {
            format!("VictoriaLogs :{vl_port}")
        } else {
            "VictoriaLogs 离线".to_string()
        },
        state: if vl_res.0 { "ok" } else { "down" }.to_string(),
    });
    layers.push(ProbeLayer {
        text: if vector_ok {
            "Vector 采集中"
        } else {
            "Vector 停止"
        }
        .to_string(),
        state: if vector_ok { "ok" } else { "down" }.to_string(),
    });
    if gw_enabled {
        layers.push(ProbeLayer {
            text: if gw_res.0 {
                format!("节点网关 :{gw_port}")
            } else {
                "节点网关离线".to_string()
            },
            state: if gw_res.0 { "ok" } else { "down" }.to_string(),
        });
    }

    let has_cf_tunnel = cfg.config_dir.join("cloudflared.env").exists();
    let cf_ok = if has_cf_tunnel {
        let ok = run_cmd_stdout(
            Path::new("pgrep"),
            &["-f", "cloudflared.*--token"],
            2500,
            &[],
        )
        .await
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
        layers.push(ProbeLayer {
            text: if ok {
                "CF Tunnel 在线"
            } else {
                "CF Tunnel 离线"
            }
            .to_string(),
            state: if ok { "ok" } else { "down" }.to_string(),
        });
        ok
    } else {
        true
    };

    let all_ok = vl_res.0
        && vector_ok
        && (!gw_enabled || gw_res.0)
        && (!beszel_enabled || (bz_res.0 && ag_res.0))
        && cf_ok;
    ProbeOutcome {
        status: if all_ok { "up" } else { "down" }.to_string(),
        latency_ms: vl_res.2.max(gw_res.2).max(bz_res.2),
        summary: if all_ok {
            "采集与日志底座正常"
        } else {
            "监控底座组件异常"
        }
        .to_string(),
        layers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use serde_json::json;

    #[test]
    fn resolve_endpoints_treats_legacy_template_defaults_as_unset_and_honors_custom_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = test_config(dir.path());
        cfg.victoria_logs_http = "127.0.0.1:19428".into();
        cfg.victoria_logs_url = "http://127.0.0.1:19428".into();
        cfg.beszel_http = "127.0.0.1:18090".into();

        // 1. Legacy template defaults in services.yaml -> ignored, follow monitor.env cfg
        let legacy_def: ServiceDef = serde_json::from_value(json!({
            "id": "monitor-stack",
            "name": "监控与日志底座",
            "type": "monitor_stack",
            "beszel_url": "http://127.0.0.1:8090/api/health",
            "victorialogs_url": "http://127.0.0.1:9428/health",
            "beszel_agent_port": 45876
        }))
        .unwrap();
        let ep_legacy = resolve_endpoints(&cfg, &legacy_def);
        assert_eq!(ep_legacy.vl_url, "http://127.0.0.1:19428/health");
        assert_eq!(ep_legacy.vl_port, 19428);
        assert_eq!(ep_legacy.beszel_url, "http://127.0.0.1:18090/api/health");
        assert_eq!(ep_legacy.beszel_port, 18090);

        // 2. Custom non-default values in services.yaml -> honored over cfg
        let custom_def: ServiceDef = serde_json::from_value(json!({
            "id": "monitor-stack",
            "name": "监控与日志底座",
            "type": "monitor_stack",
            "beszel_url": "http://10.0.0.2:28090/api/health",
            "victorialogs_url": "http://10.0.0.2:29428/health",
            "beszel_agent_port": 46000
        }))
        .unwrap();
        let ep_custom = resolve_endpoints(&cfg, &custom_def);
        assert_eq!(ep_custom.vl_url, "http://10.0.0.2:29428/health");
        assert_eq!(ep_custom.vl_port, 29428);
        assert_eq!(ep_custom.beszel_url, "http://10.0.0.2:28090/api/health");
        assert_eq!(ep_custom.beszel_port, 28090);
        assert_eq!(ep_custom.beszel_agent_port, 46000);
    }

    #[test]
    fn evaluate_node_monitor_stack_handles_agent_report_and_local_status() {
        // 1. Agent reporting + Hub ping failed -> Hub layer warns only, overall stays up
        let agent_ping_fail = evaluate_node_monitor_stack(NodeMonitorStackReadings {
            agent_ok: true,
            hub_ok: false,
            hub_ms: 3501,
            vector_ok: true,
            vector_installed: true,
            reported_by_agent: true,
        });
        assert_eq!(agent_ping_fail.status, "up");
        assert_eq!(agent_ping_fail.summary, "子节点采集与转发正常");
        assert_eq!(agent_ping_fail.latency_ms, 3501);
        assert_eq!(agent_ping_fail.layers[1].text, "Hub 连接不稳定");
        assert_eq!(agent_ping_fail.layers[1].state, "warn");

        // 2. Agent reporting + Vector stopped -> overall down
        let agent_vector_down = evaluate_node_monitor_stack(NodeMonitorStackReadings {
            agent_ok: true,
            hub_ok: true,
            hub_ms: 12,
            vector_ok: false,
            vector_installed: true,
            reported_by_agent: true,
        });
        assert_eq!(agent_vector_down.status, "down");
        assert_eq!(agent_vector_down.summary, "子节点底座组件异常");
        assert_eq!(agent_vector_down.layers[1].text, "Hub 网关在线");
        assert_eq!(agent_vector_down.layers[1].state, "ok");

        // 3. Local CLI check + Hub ping failed -> Hub layer down, overall down
        let local_ping_fail = evaluate_node_monitor_stack(NodeMonitorStackReadings {
            agent_ok: true,
            hub_ok: false,
            hub_ms: 3500,
            vector_ok: true,
            vector_installed: true,
            reported_by_agent: false,
        });
        assert_eq!(local_ping_fail.status, "down");
        assert_eq!(local_ping_fail.summary, "子节点底座组件异常");
        assert_eq!(local_ping_fail.layers[1].text, "Hub 网关不可达");
        assert_eq!(local_ping_fail.layers[1].state, "down");

        // 4. All healthy -> overall up, Hub layer ok
        let healthy = evaluate_node_monitor_stack(NodeMonitorStackReadings {
            agent_ok: true,
            hub_ok: true,
            hub_ms: 8,
            vector_ok: true,
            vector_installed: true,
            reported_by_agent: true,
        });
        assert_eq!(healthy.status, "up");
        assert_eq!(healthy.summary, "子节点采集与转发正常");
        assert_eq!(healthy.latency_ms, 8);
        assert_eq!(healthy.layers[1].text, "Hub 网关在线");
        assert_eq!(healthy.layers[1].state, "ok");
    }
}
