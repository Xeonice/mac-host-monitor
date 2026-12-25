use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

use crate::alerts::channels::{get_alert_channels_status, WebhookChannelStatus};
use crate::alerts::engine::{
    AlertEngine, DispatchNotificationOpts, DispatchResult, HardwareAlertMetrics,
};
use crate::app::context::AppContext;
use crate::app::error::{AppError, AppResult};
use crate::app::hosts::host_overview;
use crate::app::nodes::list_managed_hosts_with_status;
use crate::host::overview::{HostOverview, OverviewRange};
use crate::models::{AlertEventRow, AlertRulePatch, AlertRuleRow, HostSummary};
use crate::store::MonitorStore;
use crate::util::rfc3339_from_millis;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestAlertSource {
    Web,
    CliMcp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertRuleView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub threshold: f64,
    pub duration_mins: i64,
    pub channel: String,
    pub enabled: bool,
    pub description: String,
}

impl From<AlertRuleRow> for AlertRuleView {
    fn from(r: AlertRuleRow) -> Self {
        Self {
            id: r.id,
            name: r.name,
            kind: r.kind,
            threshold: r.threshold,
            duration_mins: r.duration_mins,
            channel: r.channel,
            enabled: r.enabled != 0,
            description: r.description,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertEventView {
    pub id: i64,
    pub ts: String,
    pub host: String,
    pub rule_id: String,
    pub target: String,
    pub severity: String,
    pub title: String,
    pub message: String,
    pub channel: String,
    pub delivered: bool,
}

impl From<AlertEventRow> for AlertEventView {
    fn from(e: AlertEventRow) -> Self {
        let ts = rfc3339_from_millis(e.ts).unwrap_or_default();
        Self {
            id: e.id,
            ts,
            host: e.host_id,
            rule_id: e.rule_id,
            target: e.target,
            severity: e.severity,
            title: e.title,
            message: e.message,
            channel: e.channel_used,
            delivered: e.delivered != 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramDirectOverview {
    pub configured: bool,
    pub chat_id_masked: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertsChannelsOverview {
    pub webhook: WebhookChannelStatus,
    pub telegram_direct: TelegramDirectOverview,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertsOverview {
    pub channels: AlertsChannelsOverview,
    pub rules: Vec<AlertRuleView>,
    pub events: Vec<AlertEventView>,
}

pub async fn get_alerts_overview(ctx: &AppContext, limit: i64) -> Result<AlertsOverview> {
    let safe_limit = limit.clamp(1, 100);
    let channels = get_alert_channels_status(&ctx.http, &ctx.config).await;
    let rules: Vec<AlertRuleView> = ctx
        .store
        .get_alert_rules()?
        .into_iter()
        .map(AlertRuleView::from)
        .collect();
    let events: Vec<AlertEventView> = ctx
        .store
        .get_recent_alert_events(safe_limit)?
        .into_iter()
        .map(AlertEventView::from)
        .collect();

    Ok(AlertsOverview {
        channels: AlertsChannelsOverview {
            webhook: channels.hermes,
            telegram_direct: TelegramDirectOverview {
                configured: channels.telegram_direct.configured,
                chat_id_masked: channels.telegram_direct.chat_id,
            },
        },
        rules,
        events,
    })
}

fn validate_alert_rule_patch(
    kind: &str,
    patch: &AlertRulePatch,
) -> std::result::Result<(), String> {
    if let Some(threshold) = patch.threshold {
        if !threshold.is_finite() {
            return Err("阈值必须是有限数值".to_string());
        }
        match kind {
            "cpu" | "memory" | "disk" => {
                if !(1.0..=100.0).contains(&threshold) {
                    return Err("阈值必须在 1 到 100 之间".to_string());
                }
            }
            "temperature" => {
                if !(30.0..=120.0).contains(&threshold) {
                    return Err("温度阈值必须在 30 到 120 之间".to_string());
                }
            }
            "service" | "hermes" => {
                if threshold.fract() != 0.0 || !(1.0..=60.0).contains(&threshold) {
                    return Err("连续失败次数阈值必须是 1 到 60 之间的整数".to_string());
                }
            }
            "node" => {
                return Err("节点离线规则不支持修改阈值，只能修改持续时长".to_string());
            }
            _ => {}
        }
    }

    if let Some(duration) = patch.duration_mins {
        match kind {
            "service" | "hermes" => {
                return Err("服务存活类规则按连续失败次数触发，不支持修改持续时长".to_string());
            }
            _ => {
                if !(1..=1440).contains(&duration) {
                    return Err("持续时长必须是 1 到 1440 之间的整数分钟".to_string());
                }
            }
        }
    }

    Ok(())
}

/// Validates and updates an alert rule, clearing active alert state when disabled.
/// Shared single entry point for Web, CLI, and MCP.
pub async fn update_alert_rule(
    ctx: &AppContext,
    id: &str,
    patch: &AlertRulePatch,
) -> AppResult<AlertRuleRow> {
    let updated = update_alert_rule_in_store(&ctx.store, id, patch)?;
    if updated.enabled == 0 {
        if let Some(hub) = &ctx.hub {
            hub.alerts.clear_rule(id).await;
        }
    }
    Ok(updated)
}

pub fn update_alert_rule_in_store(
    store: &MonitorStore,
    id: &str,
    patch: &AlertRulePatch,
) -> AppResult<AlertRuleRow> {
    let existing = store
        .get_alert_rule(id)
        .map_err(AppError::Internal)?
        .ok_or_else(|| AppError::not_found(format!("未找到告警规则：{id}")))?;
    validate_alert_rule_patch(&existing.kind, patch).map_err(AppError::InvalidInput)?;
    store
        .update_alert_rule(id, patch)
        .map_err(AppError::Internal)?
        .ok_or_else(|| AppError::not_found(format!("未找到告警规则：{id}")))
}

pub async fn set_alert_rule(
    ctx: &AppContext,
    id: &str,
    patch: &AlertRulePatch,
) -> AppResult<AlertRuleView> {
    update_alert_rule(ctx, id, patch)
        .await
        .map(AlertRuleView::from)
}

pub async fn send_test_alert(
    ctx: &AppContext,
    mode: &str,
    source: TestAlertSource,
) -> DispatchResult {
    let engine = ctx
        .hub
        .as_ref()
        .map(|h| Arc::clone(&h.alerts))
        .unwrap_or_else(|| {
            AlertEngine::ephemeral(ctx.http.clone(), ctx.config.clone(), ctx.store.clone())
        });
    let force_direct = mode == "direct";
    let host_id = ctx.config.local_host_name();
    let target = if force_direct {
        "Telegram 直发通道"
    } else {
        "Webhook 告警通道"
    };
    let title = if force_direct {
        "测试告警（Telegram 直发）"
    } else {
        "Test Alert"
    };
    let message = match (force_direct, source) {
        (true, TestAlertSource::Web) => {
            format!("这是一条来自 {host_id} 主机监控台的 Telegram 直发测试消息。")
        }
        (true, TestAlertSource::CliMcp) => {
            format!("这是一条来自 {host_id} 主机监控台的 Telegram 直发测试消息（via CLI/MCP）。")
        }
        (false, TestAlertSource::Web) => {
            format!("This is a test notification from {host_id} Host Monitor.")
        }
        (false, TestAlertSource::CliMcp) => {
            format!("This is a test notification from {host_id} Host Monitor (via CLI/MCP).")
        }
    };
    engine
        .dispatch_notification(DispatchNotificationOpts {
            host_id: &host_id,
            rule_id: "manual_test",
            target,
            severity: "info",
            title,
            message: &message,
            force_direct,
        })
        .await
}

fn overview_to_hardware_alert_metrics(ov: &HostOverview) -> HardwareAlertMetrics {
    HardwareAlertMetrics {
        host_id: ov.host.name.clone(),
        cpu_pct: ov.cpu.pct,
        mem_pct: ov.memory.pct,
        max_temp: ov.thermal.max_temp,
        disk_pct: ov.disk.pct,
    }
}

pub async fn evaluate_hardware_alerts_for_hosts_at(
    ctx: &AppContext,
    hosts: &[HostSummary],
    hosts_complete: bool,
    now_ms: i64,
) {
    let Some(hub) = &ctx.hub else {
        return;
    };
    // Only clean up removed hosts when both SQLite paired nodes and Beszel DB reads succeeded.
    if hosts_complete {
        let mut known_hosts: std::collections::HashSet<String> =
            hosts.iter().map(|h| h.name.clone()).collect();
        known_hosts.insert(ctx.config.local_host_name());
        hub.alerts.cleanup_removed_hosts(&known_hosts).await;
    }
    let online_names: Vec<String> = hosts
        .iter()
        .filter(|h| h.status == "up")
        .map(|h| h.name.clone())
        .collect();
    let names = if online_names.is_empty() {
        vec![ctx.config.local_host_name()]
    } else {
        online_names
    };
    for name in names {
        let Ok(ov) = host_overview(ctx, Some(&name), OverviewRange::OneHour).await else {
            continue;
        };
        let metrics = overview_to_hardware_alert_metrics(&ov);
        hub.alerts
            .evaluate_hardware_alerts_at(&metrics, now_ms)
            .await;
    }
}

pub async fn evaluate_hardware_alerts_once(ctx: &AppContext) {
    let (hosts, complete) = list_managed_hosts_with_status(ctx).await;
    evaluate_hardware_alerts_for_hosts_at(ctx, &hosts, complete, Utc::now().timestamp_millis())
        .await;
}

pub fn start_hardware_alert_loop(ctx: Arc<AppContext>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            evaluate_hardware_alerts_once(&ctx).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::context::{HubRuntime, LocalRuntime};
    use crate::config::test_config;
    use crate::fleet::registry::NodeRegistry;
    use crate::host::collector::LocalCollector;
    use crate::services::scheduler::ProbeScheduler;
    use serde_json::{json, Value};
    use std::sync::Mutex as StdMutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_sink() -> (
        String,
        Arc<StdMutex<Vec<(String, Value)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let captured = Arc::new(StdMutex::new(Vec::new()));
        let cap_c = Arc::clone(&captured);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let cap_req = Arc::clone(&cap_c);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16384];
                    let Ok(n) = sock.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = raw
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_string();
                    let body = raw
                        .split_once("\r\n\r\n")
                        .map(|(_, b)| b)
                        .unwrap_or("")
                        .trim();
                    let json_body = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
                    cap_req.lock().unwrap().push((path, json_body));
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}";
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (base, captured, handle)
    }

    #[tokio::test]
    async fn test_alerts_preserve_exact_web_cli_mcp_wording_and_single_masked_chat_id() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::create_dir_all(&cfg.config_dir).unwrap();
        std::fs::write(
            cfg.config_dir.join("monitor.env"),
            "LOCAL_HOST_NAME=my-hub\n",
        )
        .unwrap();
        let (base, captured, srv) = spawn_mock_sink().await;
        std::fs::write(
            &cfg.alerts_env_file,
            format!(
                "ALERT_WEBHOOK_URL={base}/webhook\nTELEGRAM_BOT_TOKEN=tok\nTELEGRAM_CHAT_ID=1234567890\n"
            ),
        )
        .unwrap();

        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let http = reqwest::Client::new();
        let engine =
            AlertEngine::with_telegram_api_base(http.clone(), cfg.clone(), store.clone(), &base);
        let ctx = AppContext::hub(
            cfg.clone(),
            store.clone(),
            http,
            LocalRuntime {
                collector: LocalCollector::new(),
                probes: ProbeScheduler::new(),
            },
            HubRuntime {
                fleet: NodeRegistry::new(),
                alerts: Arc::clone(&engine),
                boot_meta: crate::version::get_build_meta(&cfg.data_dir),
            },
        );

        // Verify chatIdMasked is single-masked (123***890) and serialized JSON keys match contract
        let ov = get_alerts_overview(&ctx, 10).await.unwrap();
        assert_eq!(
            ov.channels.telegram_direct.chat_id_masked.as_deref(),
            Some("123***890")
        );
        let ov_json = serde_json::to_value(&ov).unwrap();
        assert_eq!(
            ov_json["channels"]["telegramDirect"]["chatIdMasked"],
            "123***890"
        );
        assert!(ov_json["rules"][0].get("duration_mins").is_some());
        assert!(ov_json["rules"][0]["enabled"].is_boolean());

        // 1. Web webhook + direct
        assert!(
            send_test_alert(&ctx, "webhook", TestAlertSource::Web)
                .await
                .delivered
        );
        assert!(
            send_test_alert(&ctx, "direct", TestAlertSource::Web)
                .await
                .delivered
        );
        // 2. CLI / MCP webhook + direct
        assert!(
            send_test_alert(&ctx, "webhook", TestAlertSource::CliMcp)
                .await
                .delivered
        );
        assert!(
            send_test_alert(&ctx, "direct", TestAlertSource::CliMcp)
                .await
                .delivered
        );

        srv.abort();

        let events = store.get_recent_alert_events(10).unwrap();
        assert_eq!(events.len(), 4);
        let find_ev = |idx: usize| &events[events.len() - 1 - idx];

        assert_eq!(find_ev(0).title, "Test Alert");
        assert_eq!(
            find_ev(0).message,
            "This is a test notification from my-hub Host Monitor."
        );
        assert_eq!(find_ev(1).title, "测试告警（Telegram 直发）");
        assert_eq!(
            find_ev(1).message,
            "这是一条来自 my-hub 主机监控台的 Telegram 直发测试消息。"
        );
        assert_eq!(find_ev(2).title, "Test Alert");
        assert_eq!(
            find_ev(2).message,
            "This is a test notification from my-hub Host Monitor (via CLI/MCP)."
        );
        assert_eq!(find_ev(3).title, "测试告警（Telegram 直发）");
        assert_eq!(
            find_ev(3).message,
            "这是一条来自 my-hub 主机监控台的 Telegram 直发测试消息（via CLI/MCP）。"
        );

        // Verify AlertEventView serialized JSON contract
        let ev_view = AlertEventView::from(find_ev(0).clone());
        let ev_json = serde_json::to_value(&ev_view).unwrap();
        assert_eq!(ev_json["ruleId"], "manual_test");
        assert_eq!(ev_json["host"], "my-hub");
        assert_eq!(ev_json["delivered"], true);
        assert!(ev_json.get("channel").is_some());

        // Verify AlertRuleView serialized JSON contract via set_alert_rule
        let updated = set_alert_rule(
            &ctx,
            "cpu_high",
            &AlertRulePatch {
                enabled: Some(false),
                threshold: Some(92.0),
                duration_mins: Some(4),
            },
        )
        .await
        .unwrap();
        let rule_json = serde_json::to_value(&updated).unwrap();
        assert_eq!(rule_json["id"], "cpu_high");
        assert_eq!(rule_json["enabled"], false);
        assert_eq!(rule_json["threshold"], 92.0);
        assert_eq!(rule_json["duration_mins"], 4);

        let reqs = captured.lock().unwrap();
        let webhook_hits = reqs.iter().filter(|(p, _)| p == "/webhook").count();
        let tg_hits = reqs
            .iter()
            .filter(|(p, _)| p.contains("/bottok/sendMessage"))
            .count();
        assert_eq!(webhook_hits, 2);
        assert_eq!(tg_hits, 2);
    }

    #[tokio::test]
    async fn hardware_alert_step_checks_local_host_when_no_hosts_are_online() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::create_dir_all(&cfg.config_dir).unwrap();
        std::fs::write(
            cfg.config_dir.join("monitor.env"),
            "LOCAL_HOST_NAME=fallback-mac\n",
        )
        .unwrap();
        let (base, _captured, srv) = spawn_mock_sink().await;
        std::fs::write(
            &cfg.alerts_env_file,
            format!("ALERT_WEBHOOK_URL={base}/webhook\n"),
        )
        .unwrap();

        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let now_ms = Utc::now().timestamp_millis();
        store
            .record_macmon_sample(&crate::models::MacmonSampleRecord {
                ts: now_ms - 5_000,
                host_id: "fallback-mac".into(),
                cpu_pct: 95.0,
                mem_pct: 40.0,
                mem_pressure: 20.0,
                gpu_pct: 5.0,
                cpu_temp: 50.0,
                gpu_temp: 45.0,
                fan_rpm: 1200,
                sys_power: 10.0,
                chip_power: 5.0,
                disk_read_mb: 0.0,
                disk_write_mb: 0.0,
                net_in_mb: 0.0,
                net_out_mb: 0.0,
            })
            .unwrap();
        store
            .update_alert_rule(
                "cpu_high",
                &AlertRulePatch {
                    enabled: Some(true),
                    threshold: Some(90.0),
                    duration_mins: Some(1),
                },
            )
            .unwrap();

        let http = reqwest::Client::new();
        let engine =
            AlertEngine::with_telegram_api_base(http.clone(), cfg.clone(), store.clone(), &base);
        let boot_meta = crate::version::get_build_meta(&cfg.data_dir);
        let ctx = AppContext::hub(
            cfg,
            store.clone(),
            http,
            LocalRuntime {
                collector: LocalCollector::new(),
                probes: ProbeScheduler::new(),
            },
            HubRuntime {
                fleet: NodeRegistry::new(),
                alerts: engine,
                boot_meta,
            },
        );

        let offline_only = vec![HostSummary {
            id: "node-1".into(),
            name: "offline-node".into(),
            host: "10.0.0.2".into(),
            port: "node".into(),
            status: "off".into(),
            is_local: false,
            info: json!({}),
            role: Some("node".into()),
            source: Some("paired".into()),
            chip: None,
            memory_gb: None,
            os_version: None,
            arch: None,
            core_count: None,
            lan_ip: None,
            tailscale_ip: None,
            agent_version: None,
            last_seen_at: None,
            rpc_connected: Some(false),
            cpu_pct: None,
        }];

        evaluate_hardware_alerts_for_hosts_at(&ctx, &offline_only, true, 1_000_000).await;
        evaluate_hardware_alerts_for_hosts_at(&ctx, &offline_only, true, 1_000_000 + 60_000).await;

        srv.abort();

        let events = store.get_recent_alert_events(10).unwrap();
        assert!(
            events
                .iter()
                .any(|e| e.host_id == "fallback-mac" && e.rule_id == "cpu_high"),
            "expected local host fallback-mac cpu_high alert when all hosts are offline, got {:?}",
            events
        );
    }

    #[tokio::test]
    async fn alerts_overview_errors_and_triage_reports_finding_when_alert_rules_table_missing() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        // Drop alert_rules table to simulate DB read failure
        {
            let conn = rusqlite::Connection::open(cfg.data_dir.join("monitor.db")).unwrap();
            conn.execute("DROP TABLE alert_rules", []).unwrap();
        }
        let ctx = AppContext::standalone(cfg, store);

        assert!(
            get_alerts_overview(&ctx, 10).await.is_err(),
            "get_alerts_overview must propagate DB read errors"
        );

        let triage = crate::app::triage::triage_incident(&ctx, None, None, "1h")
            .await
            .unwrap();
        assert_eq!(triage["recentAlerts"], json!([]));
        let findings: Vec<&str> = triage["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(
            findings.iter().any(|f| f.contains("Failed to read alerts")),
            "triage findings must explain alert DB read failure, got {:?}",
            findings
        );
        assert!(
            !findings.iter().any(|f| f.contains("look nominal")),
            "triage must not claim nominal when alert read failed"
        );
    }
}
