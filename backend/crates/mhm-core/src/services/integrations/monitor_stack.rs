use std::path::Path;
use std::time::{Duration, Instant};

use crate::config::{
    AppConfig, DEFAULT_BESZEL_AGENT_PORT, DEFAULT_BESZEL_HUB_PORT, DEFAULT_VICTORIA_LOGS_PORT,
    DEFAULT_VICTORIA_LOGS_URL,
};
use crate::deploy::paths::DeployPaths;
use crate::deploy::plist::LABEL_BESZEL_HUB;
use crate::hub_client::build_hub_ping_request;
use crate::models::ProbeLayer;
use crate::services::checks::{check_http, check_tcp};
use crate::services::definitions::ServiceDef;
use crate::services::probe::ProbeOutcome;
use crate::util::{find_binary, run_cmd_stdout};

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

        let mut agent_ok = std::env::args().any(|a| a == "node-agent");
        if !agent_ok {
            agent_ok = run_cmd_stdout(
                Path::new("pgrep"),
                &["-f", r"(mhm|mhm\.mjs) node-agent"],
                2500,
                &[],
            )
            .await
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        }

        let layers = vec![
            ProbeLayer {
                text: if agent_ok {
                    "Node Agent 运行中"
                } else {
                    "Node Agent 离线"
                }
                .to_string(),
                state: if agent_ok { "ok" } else { "down" }.to_string(),
            },
            ProbeLayer {
                text: if hub_ok {
                    "Hub 网关在线"
                } else {
                    "Hub 网关不可达"
                }
                .to_string(),
                state: if hub_ok { "ok" } else { "down" }.to_string(),
            },
            ProbeLayer {
                text: if vector_ok {
                    "Vector 转发中"
                } else if vector_installed {
                    "Vector 停止"
                } else {
                    "Vector 未安装"
                }
                .to_string(),
                state: if vector_ok {
                    "ok"
                } else if vector_installed {
                    "down"
                } else {
                    "warn"
                }
                .to_string(),
            },
        ];
        let critical_down = !agent_ok || !hub_ok || (vector_installed && !vector_ok);
        let has_warn = !vector_installed && !vector_ok;
        let status = if critical_down {
            "down"
        } else if has_warn {
            "warn"
        } else {
            "up"
        };
        return ProbeOutcome {
            status: status.to_string(),
            latency_ms: hub_ms,
            summary: if status == "up" {
                "子节点采集与转发正常"
            } else if status == "warn" {
                "子节点运行中（未启用日志转发）"
            } else {
                "子节点底座组件异常"
            }
            .to_string(),
            layers,
        };
    }

    let gw_enabled = cfg.gateway_enabled;
    let gw_port = cfg.gateway_port;
    let beszel_enabled = find_binary("beszel").is_some()
        || DeployPaths::from_home()
            .plist_path(LABEL_BESZEL_HUB)
            .exists();

    let vl_url = if cfg.victoria_logs_url != DEFAULT_VICTORIA_LOGS_URL {
        format!("{}/health", cfg.victoria_logs_url)
    } else {
        def.extra_str("victorialogs_url")
            .map(String::from)
            .unwrap_or_else(|| format!("{DEFAULT_VICTORIA_LOGS_URL}/health"))
    };
    let default_beszel_url = format!("http://127.0.0.1:{DEFAULT_BESZEL_HUB_PORT}/api/health");
    let beszel_url = def.extra_str("beszel_url").unwrap_or(&default_beszel_url);
    let beszel_agent_port = def
        .extra_u64("beszel_agent_port")
        .unwrap_or(u64::from(DEFAULT_BESZEL_AGENT_PORT)) as u16;
    let url_port = |raw: &str, fallback: u16| -> u16 {
        reqwest::Url::parse(raw)
            .ok()
            .and_then(|u| u.port_or_known_default())
            .unwrap_or(fallback)
    };
    let beszel_port = url_port(beszel_url, DEFAULT_BESZEL_HUB_PORT);
    let vl_port = url_port(&vl_url, DEFAULT_VICTORIA_LOGS_PORT);

    let (vl_res, gw_res, bz_res, ag_res) = tokio::join!(
        check_http(http, &vl_url, 3500, "GET", None),
        async {
            if gw_enabled {
                check_http(
                    http,
                    &format!("http://127.0.0.1:{gw_port}/api/node/ping"),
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
                check_http(http, beszel_url, 3500, "GET", None).await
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
