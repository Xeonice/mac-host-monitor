use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::AppConfig;
use crate::models::ProbeLayer;
use crate::services::batch::{collect_shared_batch, SharedBatchContext};
use crate::services::checks::{check_http, check_tcp, match_pods, run_atomic_check};
use crate::services::definitions::ServiceDef;
use crate::services::integrations::colima::run_colima_probe;
use crate::services::integrations::hermes::run_hermes_health_probe;
use crate::services::integrations::lm_studio::run_http_plus_tcp_probe;
use crate::services::integrations::monitor_stack::run_monitor_stack_probe;
use crate::services::integrations::tailscale::run_tailscale_probe;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeOutcome {
    pub status: String, // "up" | "warn" | "down"
    pub latency_ms: i64,
    pub summary: String,
    pub layers: Vec<ProbeLayer>,
}

pub(super) async fn run_single_probe(
    http: &reqwest::Client,
    cfg: &AppConfig,
    def: &ServiceDef,
    ctx: &SharedBatchContext,
) -> ProbeOutcome {
    // 1. Universal composable checks
    if let Some(checks) = def.checks.as_ref().filter(|c| !c.is_empty()) {
        if def.svc_type.is_none() || def.svc_type.as_deref() == Some("composite") {
            let futs = checks.iter().map(|chk| run_atomic_check(http, chk, ctx));
            let outcomes = futures_util_join_all(futs).await;
            let mut layers = Vec::with_capacity(outcomes.len());
            let mut max_ms = 0i64;
            for (_, ms, layer) in outcomes {
                max_ms = max_ms.max(ms);
                layers.push(layer);
            }
            let has_down = layers.iter().any(|l| l.state == "down");
            let has_warn = layers.iter().any(|l| l.state == "warn");
            let status = if has_down {
                "down"
            } else if has_warn {
                "warn"
            } else {
                "up"
            };
            let first_bad = layers
                .iter()
                .find(|l| l.state != "ok")
                .map(|l| l.text.as_str());
            let summary = if status == "up" {
                if max_ms > 0 {
                    format!("正常 ({max_ms} ms)")
                } else {
                    "全部检查正常".to_string()
                }
            } else {
                first_bad
                    .unwrap_or(if status == "down" {
                        "探测异常"
                    } else {
                        "部分检查降级"
                    })
                    .to_string()
            };
            return ProbeOutcome {
                status: status.to_string(),
                latency_ms: max_ms,
                summary,
                layers,
            };
        }
    }

    // 2. Legacy specialized probe types
    let svc_type = def.svc_type.as_deref().unwrap_or("");
    match svc_type {
        "http_json" | "http" => {
            let url = def.extra_str("url").unwrap_or("");
            let (ok, status, ms, _) = check_http(http, url, 3500, "GET", None).await;
            let status_str = if status == 0 {
                "ERR".to_string()
            } else {
                status.to_string()
            };
            let mut layers = vec![ProbeLayer {
                text: format!("HTTP {status_str}"),
                state: if ok { "ok" } else { "down" }.to_string(),
            }];
            if ok {
                if let Some(extra_url) = def.extra_str("extra_url").filter(|s| !s.is_empty()) {
                    let (ex_ok, _, _, ex_text) =
                        check_http(http, extra_url, 3500, "GET", None).await;
                    if ex_ok {
                        let cnt = serde_json::from_str::<Value>(&ex_text).ok().and_then(|j| {
                            j.get("data").and_then(|d| d.as_array()).map(|a| a.len())
                        });
                        layers.push(ProbeLayer {
                            text: match cnt {
                                Some(n) => format!("{n} 模型就绪"),
                                None => "API 正常".to_string(),
                            },
                            state: "ok".to_string(),
                        });
                    } else {
                        layers.push(ProbeLayer {
                            text: "模型接口异常".to_string(),
                            state: "warn".to_string(),
                        });
                    }
                }
            }
            ProbeOutcome {
                status: if ok { "up" } else { "down" }.to_string(),
                latency_ms: ms,
                summary: if ok {
                    format!("正常 ({ms} ms)")
                } else {
                    "HTTP 探测失败".to_string()
                },
                layers,
            }
        }
        "hermes_health" => run_hermes_health_probe(http, def, ctx).await,
        "http_plus_tcp" => run_http_plus_tcp_probe(http, def).await,
        "colima" => run_colima_probe(def, ctx).await,
        "tailscale" => run_tailscale_probe(ctx),
        "k8s_dual" => {
            let ns = def.extra_str("namespace").unwrap_or("default");
            let prefixes = def.extra_str_list("pod_prefixes").unwrap_or_default();
            let mut matched = Vec::new();
            for pf in &prefixes {
                matched.extend(match_pods(&ctx.pods, ns, pf));
            }
            let ready_count = matched.iter().filter(|p| p.ready).count();
            let pod_ok = !matched.is_empty() && ready_count == matched.len();
            let local_port = def.extra_u64("local_port").unwrap_or(0) as u16;
            let (tcp_ok, tcp_ms) = check_tcp("127.0.0.1", local_port, 2500).await;
            let default_lbl = format!(":{local_port}");
            let local_lbl = def.extra_str("local_label").unwrap_or(&default_lbl);

            let layers = vec![
                ProbeLayer {
                    text: if !matched.is_empty() {
                        format!("Pod {ready_count}/{} Ready", matched.len())
                    } else {
                        "Pod 未找到".to_string()
                    },
                    state: if pod_ok { "ok" } else { "down" }.to_string(),
                },
                ProbeLayer {
                    text: if tcp_ok {
                        format!("{local_lbl} OK")
                    } else {
                        format!("仅 {local_lbl} 断开")
                    },
                    state: if tcp_ok {
                        "ok"
                    } else if pod_ok {
                        "warn"
                    } else {
                        "down"
                    }
                    .to_string(),
                },
            ];
            let (status, summary) = if !pod_ok {
                let bad_reason = matched
                    .iter()
                    .find(|p| !p.ready)
                    .and_then(|p| p.waiting_reason.as_deref());
                (
                    "down",
                    match bad_reason {
                        Some(r) => format!("Pod {r}"),
                        None => "Pod 未就绪".to_string(),
                    },
                )
            } else if !tcp_ok {
                (
                    "warn",
                    format!("Pod 正常，仅 port-forward :{local_port} 断开"),
                )
            } else {
                ("up", format!("正常 ({tcp_ms} ms)"))
            };
            ProbeOutcome {
                status: status.to_string(),
                latency_ms: tcp_ms,
                summary,
                layers,
            }
        }
        "k8s_pods" => {
            let mut layers = Vec::new();
            let mut all_ok = true;
            if let Some(checks) = def.checks.as_ref().filter(|c| !c.is_empty()) {
                for c in checks {
                    let ns = c.namespace.as_deref().unwrap_or("default");
                    let pf = c.prefix.as_deref().unwrap_or("");
                    let m = match_pods(&ctx.pods, ns, pf);
                    let rdy = m.iter().filter(|p| p.ready).count();
                    let ok = !m.is_empty() && rdy == m.len();
                    if !ok {
                        all_ok = false;
                    }
                    let crash = m.iter().find_map(|p| p.waiting_reason.as_deref());
                    let lbl = c.label.as_deref().unwrap_or(pf);
                    layers.push(ProbeLayer {
                        text: match crash {
                            Some(reason) => format!("{lbl}: {reason}"),
                            None => format!("{lbl} {rdy}/{}", m.len()),
                        },
                        state: if ok { "ok" } else { "down" }.to_string(),
                    });
                }
            } else {
                let ns = def.extra_str("namespace").unwrap_or("default");
                for pf in def.extra_str_list("pod_prefixes").unwrap_or_default() {
                    let m = match_pods(&ctx.pods, ns, &pf);
                    let rdy = m.iter().filter(|p| p.ready).count();
                    let ok = !m.is_empty() && rdy == m.len();
                    if !ok {
                        all_ok = false;
                    }
                    let short = pf.strip_prefix("agent-platform-").unwrap_or(&pf);
                    layers.push(ProbeLayer {
                        text: format!("{short} {rdy}/{}", m.len()),
                        state: if ok { "ok" } else { "down" }.to_string(),
                    });
                }
            }
            ProbeOutcome {
                status: if all_ok { "up" } else { "down" }.to_string(),
                latency_ms: 0,
                summary: if all_ok {
                    "全部 Pod Ready"
                } else {
                    "存在未就绪 Pod"
                }
                .to_string(),
                layers,
            }
        }
        "k8s_multi_port" => {
            let mut layers = Vec::new();
            let mut any_down = false;
            let mut any_warn = false;
            let mut max_ms = 0i64;
            for c in def.checks.as_deref().unwrap_or(&[]) {
                let ns = c.namespace.as_deref().unwrap_or("default");
                let pf = c.prefix.as_deref().unwrap_or("");
                let lbl = c.label.as_deref().unwrap_or(pf);
                let m = match_pods(&ctx.pods, ns, pf);
                let rdy = m.iter().filter(|p| p.ready).count();
                let pod_ok = !m.is_empty() && rdy == m.len();
                if let Some(port) = c.port.filter(|p| *p > 0) {
                    let (tcp_ok, tcp_ms) = check_tcp("127.0.0.1", port, 2500).await;
                    max_ms = max_ms.max(tcp_ms);
                    if !pod_ok {
                        any_down = true;
                        layers.push(ProbeLayer {
                            text: format!("{lbl} Pod 异常"),
                            state: "down".to_string(),
                        });
                    } else if !tcp_ok {
                        any_warn = true;
                        layers.push(ProbeLayer {
                            text: format!("{lbl} :{port} 转发断"),
                            state: "warn".to_string(),
                        });
                    } else {
                        layers.push(ProbeLayer {
                            text: format!("{lbl} :{port}"),
                            state: "ok".to_string(),
                        });
                    }
                } else {
                    if !pod_ok {
                        any_down = true;
                    }
                    layers.push(ProbeLayer {
                        text: format!("{lbl} {rdy}/{}", m.len()),
                        state: if pod_ok { "ok" } else { "down" }.to_string(),
                    });
                }
            }
            let status = if any_down {
                "down"
            } else if any_warn {
                "warn"
            } else {
                "up"
            };
            ProbeOutcome {
                status: status.to_string(),
                latency_ms: max_ms,
                summary: if status == "up" {
                    "面板与 CoreDNS 均正常"
                } else if any_down {
                    "存在 Pod 异常"
                } else {
                    "部分端口转发断开"
                }
                .to_string(),
                layers,
            }
        }
        "monitor_stack" => run_monitor_stack_probe(http, cfg, def).await,
        "tcp" => {
            let host = def.extra_str("tcp_host").unwrap_or("127.0.0.1");
            let port = def.extra_u64("tcp_port").unwrap_or(0) as u16;
            let (ok, ms) = check_tcp(host, port, 2500).await;
            ProbeOutcome {
                status: if ok { "up" } else { "down" }.to_string(),
                latency_ms: ms,
                summary: if ok {
                    format!("TCP 连通 ({ms} ms)")
                } else {
                    "TCP 不可达".to_string()
                },
                layers: vec![ProbeLayer {
                    text: format!("{host}:{port}"),
                    state: if ok { "ok" } else { "down" }.to_string(),
                }],
            }
        }
        other => ProbeOutcome {
            status: "warn".to_string(),
            latency_ms: 0,
            summary: format!("未知探针类型: {other}"),
            layers: Vec::new(),
        },
    }
}

pub async fn test_service_definition(
    http: &reqwest::Client,
    cfg: &AppConfig,
    def: &ServiceDef,
) -> ProbeOutcome {
    let ctx = collect_shared_batch(std::slice::from_ref(def)).await;
    run_single_probe(http, cfg, def, &ctx).await
}

pub(super) async fn futures_util_join_all<I, F>(iter: I) -> Vec<F::Output>
where
    I: IntoIterator<Item = F>,
    F: std::future::Future,
{
    let mut handles = Vec::new();
    for fut in iter {
        handles.push(fut);
    }
    futures_util::future::join_all(handles).await
}
