use chrono::Utc;
use reqwest::Url;
use serde_json::Value;

use crate::config::{env_non_empty, expand_home, read_env_file};
use crate::models::ProbeLayer;
use crate::services::batch::SharedBatchContext;
use crate::services::checks::check_http;
use crate::services::definitions::ServiceDef;
use crate::services::probe::ProbeOutcome;
use crate::services::targets::{LocalHostIdentity, MonitoredTargets};

pub(in crate::services) fn collect_monitored_targets(
    def: &ServiceDef,
    local: &LocalHostIdentity,
    out: &mut MonitoredTargets,
) {
    if let Some(label) = def.extra_str("launchd_label") {
        out.add_launchd_label(label);
    }
    if let Some(url) = def.extra_str("url") {
        out.add_url(url, local);
    }
    if let Some(wh) = def.extra_str("fallback_webhook_url") {
        out.add_url(wh, local);
    }
}

pub(in crate::services) async fn run_hermes_health_probe(
    http: &reqwest::Client,
    def: &ServiceDef,
    ctx: &SharedBatchContext,
) -> ProbeOutcome {
    let mut layers = Vec::new();

    // 1. Optional LaunchAgent supervision check
    let mut launchd_ok = true;
    if let Some(label) = def.extra_str("launchd_label").filter(|s| !s.is_empty()) {
        match ctx.launchctl_loaded.get(label).map(String::as_str) {
            Some(pid) if !pid.is_empty() && pid != "-" => {
                layers.push(ProbeLayer {
                    text: format!("Launchd PID {pid}"),
                    state: "ok".to_string(),
                });
            }
            Some("-") => {
                launchd_ok = false;
                layers.push(ProbeLayer {
                    text: "Launchd 未运行".to_string(),
                    state: "down".to_string(),
                });
            }
            _ => {
                launchd_ok = false;
                layers.push(ProbeLayer {
                    text: "Launchd 未加载".to_string(),
                    state: "down".to_string(),
                });
            }
        }
    }

    // 2. Load Bearer key from env or file
    let mut api_key = env_non_empty("HERMES_API_SERVER_KEY").unwrap_or_default();
    if api_key.is_empty() {
        let env_path = expand_home(
            def.extra_str("api_key_env_file")
                .unwrap_or("~/.hermes/.env"),
        );
        if env_path.exists() {
            let map = read_env_file(&env_path);
            if let Some(k) = map.get("API_SERVER_KEY") {
                api_key = k.trim().to_string();
            }
        }
    }
    let url = def.extra_str("url").unwrap_or("");
    let auth_opt = if api_key.is_empty() {
        None
    } else {
        Some(api_key.as_str())
    };
    let (det_ok, det_status, det_ms, det_text) = check_http(http, url, 3000, "GET", auth_opt).await;

    let mut runtime: Option<Value> = None;
    let mut version = String::new();
    let mut endpoint_ok = false;
    let mut latency_ms = det_ms;

    if det_ok {
        endpoint_ok = true;
        match serde_json::from_str::<Value>(&det_text) {
            Ok(parsed) => {
                version = parsed
                    .get("version")
                    .or_else(|| parsed.get("code_version"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                layers.push(ProbeLayer {
                    text: if version.is_empty() {
                        "/health/detailed 200".to_string()
                    } else {
                        format!("API /health/detailed v{version}")
                    },
                    state: "ok".to_string(),
                });
                runtime = Some(parsed);
            }
            Err(_) => {
                layers.push(ProbeLayer {
                    text: "/health/detailed 解析失败".to_string(),
                    state: "warn".to_string(),
                });
            }
        }
    } else {
        let base_health_url = if det_status == 401 {
            Url::parse(url)
                .ok()
                .map(|u| format!("{}/health", u.origin().ascii_serialization()))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let fallback_wh_url = def.extra_str("fallback_webhook_url").unwrap_or("");

        let (pub_res, wh_res) = tokio::join!(
            async {
                if base_health_url.is_empty() {
                    (false, 0u16, 0i64, String::new())
                } else {
                    check_http(http, &base_health_url, 2500, "GET", None).await
                }
            },
            async {
                if fallback_wh_url.is_empty() {
                    (false, 0u16, 0i64, String::new())
                } else {
                    check_http(http, fallback_wh_url, 2500, "GET", None).await
                }
            }
        );

        if pub_res.0 {
            endpoint_ok = true;
            latency_ms = pub_res.2;
            if let Ok(pj) = serde_json::from_str::<Value>(&pub_res.3) {
                version = pj
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
            }
            layers.push(ProbeLayer {
                text: if version.is_empty() {
                    "API /health 200 (detailed 401)".to_string()
                } else {
                    format!("API /health v{version} (detailed 401)")
                },
                state: "warn".to_string(),
            });
        }
        if wh_res.0 {
            endpoint_ok = true;
            if !pub_res.0 {
                latency_ms = wh_res.2;
            }
            layers.push(ProbeLayer {
                text: "Webhook :8644 OK".to_string(),
                state: "ok".to_string(),
            });
        } else if !pub_res.0 {
            layers.push(ProbeLayer {
                text: if det_status == 401 {
                    "/health/detailed 401"
                } else {
                    "Hermes 端口无响应"
                }
                .to_string(),
                state: "down".to_string(),
            });
        }

        if let Some(sf) = def.extra_str("state_file").filter(|s| !s.is_empty()) {
            let state_path = expand_home(sf);
            if let Ok(raw) = std::fs::read_to_string(state_path) {
                if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                    if version.is_empty() {
                        version = parsed
                            .get("code_version")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                    }
                    runtime = Some(parsed);
                }
            }
        }
    }

    let mut status = if endpoint_ok && launchd_ok {
        "up"
    } else {
        "down"
    };
    let mut summary = if !launchd_ok {
        "LaunchAgent 未运行".to_string()
    } else if !endpoint_ok {
        "Hermes 端口无响应".to_string()
    } else {
        "正常".to_string()
    };

    if let Some(rt) = &runtime {
        // 3. Gateway runtime state
        if let Some(gw_state) = rt
            .get("gateway_state")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty() && *s != "running")
        {
            status = if gw_state == "starting" {
                "warn"
            } else {
                "down"
            };
            summary = format!("gateway_state: {gw_state}");
            layers.push(ProbeLayer {
                text: format!("Gateway: {gw_state}"),
                state: if status == "warn" { "warn" } else { "down" }.to_string(),
            });
        }

        // 4. readiness.checks
        if let Some(checks) = rt
            .get("readiness")
            .and_then(|r| r.get("checks"))
            .and_then(|c| c.as_object())
        {
            let bad: Vec<(&String, &Value)> = checks
                .iter()
                .filter(|(_, v)| {
                    !v.get("status")
                        .and_then(|s| s.as_str())
                        .unwrap_or("ok")
                        .eq_ignore_ascii_case("ok")
                })
                .collect();
            if bad.is_empty() && !checks.is_empty() {
                layers.push(ProbeLayer {
                    text: format!("Readiness {}/{}", checks.len(), checks.len()),
                    state: "ok".to_string(),
                });
            } else {
                for (k, v) in bad {
                    let st_val = v.get("status").and_then(|s| s.as_str()).unwrap_or("error");
                    let is_warn = matches!(k.as_str(), "disk" | "background_queues")
                        || matches!(st_val, "warn" | "degraded");
                    layers.push(ProbeLayer {
                        text: format!("{k}: {st_val}"),
                        state: if is_warn { "warn" } else { "down" }.to_string(),
                    });
                    if is_warn {
                        if status == "up" {
                            status = "warn";
                            summary = format!("自检降级: {k} ({st_val})");
                        }
                    } else {
                        status = "down";
                        summary = format!("自检异常: {k} ({st_val})");
                    }
                }
            }
        }

        // 5. Required platform channels
        let req_platforms = def.extra_str_list("require_platforms").unwrap_or_else(|| {
            vec![
                "telegram".to_string(),
                "webhook".to_string(),
                "api_server".to_string(),
            ]
        });
        let plats = rt.get("platforms").and_then(|v| v.as_object());
        for p in req_platforms {
            let p_obj = plats.and_then(|m| m.get(&p));
            let st = p_obj
                .and_then(|o| o.get("state"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let needs_attn = p_obj
                .and_then(|o| o.get("needs_attention"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let retrying = p_obj
                .and_then(|o| o.get("retrying_since"))
                .map(|v| !v.is_null() && v.as_str().map(|s| !s.is_empty()).unwrap_or(true))
                .unwrap_or(false);
            let err_msg: String = p_obj
                .and_then(|o| o.get("error_message"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .chars()
                .take(60)
                .collect();

            if st == "connected" && !needs_attn && !retrying {
                layers.push(ProbeLayer {
                    text: format!("{p}: connected"),
                    state: "ok".to_string(),
                });
            } else if st == "connected" {
                if status == "up" {
                    status = "warn";
                    summary = if !err_msg.is_empty() {
                        format!("{p}: {err_msg}")
                    } else {
                        format!("{p} 需要关注")
                    };
                }
                layers.push(ProbeLayer {
                    text: format!("{p}: attention"),
                    state: "warn".to_string(),
                });
            } else if st == "connecting" || retrying {
                if status == "up" {
                    status = "warn";
                    summary = format!("{p} 连接中");
                }
                layers.push(ProbeLayer {
                    text: format!("{p}: connecting"),
                    state: "warn".to_string(),
                });
            } else {
                status = "down";
                summary = if !err_msg.is_empty() {
                    format!("{p}: {st} ({err_msg})")
                } else {
                    format!("{p}: {st}")
                };
                layers.push(ProbeLayer {
                    text: format!("{p}: {st}"),
                    state: "down".to_string(),
                });
            }
        }

        // 6. Heartbeat staleness detection
        let stale_sec = def.extra_u64("heartbeat_stale_sec").unwrap_or(180) as i64;
        if let Some(hb_raw) = rt
            .get("last_heartbeat")
            .or_else(|| rt.get("updated_at"))
            .and_then(|v| v.as_str())
        {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(hb_raw) {
                let age_sec = Utc::now().timestamp() - dt.timestamp();
                if age_sec > stale_sec {
                    if status == "up" {
                        status = "warn";
                        summary = format!("心跳超时 ({age_sec}s)");
                    }
                    layers.push(ProbeLayer {
                        text: format!("心跳停滞 {age_sec}s"),
                        state: "warn".to_string(),
                    });
                }
            }
        }
    }

    let final_summary = if status == "up" {
        let ver_prefix = if version.is_empty() {
            String::new()
        } else {
            format!("v{version} · ")
        };
        format!("{ver_prefix}全部通道已连接 ({latency_ms} ms)")
    } else {
        summary
    };

    ProbeOutcome {
        status: status.to_string(),
        latency_ms,
        summary: final_summary,
        layers,
    }
}
