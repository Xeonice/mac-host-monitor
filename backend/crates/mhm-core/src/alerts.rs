use chrono::Utc;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::sync::Mutex;

use crate::config::{read_env_file, AppConfig};
use crate::logs::{query_logs, LogQueryParams};
use crate::models::{NewAlertEvent, ServiceStatusSnapshot};
use crate::store::MonitorStore;

const DEFAULT_WEBHOOK_UNCONFIGURED_MSG: &str =
    "未配置（可在 ~/.config/macmini-monitor/alerts.env 选配）";
const DEFAULT_TELEGRAM_API_BASE: &str = "https://api.telegram.org";

#[derive(Debug, Clone)]
pub struct WebhookConfig {
    pub url: String,
    pub header_name: String,
    pub secret: String,
    pub health_url: String,
    pub kind: &'static str, // "custom" | "hermes"
}

#[derive(Debug, Clone)]
pub struct TelegramCreds {
    pub token: String,
    pub chat_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookChannelStatus {
    pub configured: bool,
    pub healthy: bool,
    pub endpoint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramChannelStatus {
    pub configured: bool,
    pub chat_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertChannelsStatus {
    pub hermes: WebhookChannelStatus,
    pub telegram_direct: TelegramChannelStatus,
}

#[derive(Debug, Clone)]
pub struct DispatchNotificationOpts<'a> {
    pub host_id: &'a str,
    pub rule_id: &'a str,
    pub target: &'a str,
    pub severity: &'a str, // "alert" | "warn" | "resolved" | "info"
    pub title: &'a str,
    pub message: &'a str,
    pub force_direct: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchResult {
    pub delivered: bool,
    pub channel: String,
}

#[derive(Debug, Clone)]
pub struct HardwareAlertMetrics {
    pub host_id: String,
    pub cpu_pct: f64,
    pub mem_pct: f64,
    pub max_temp: f64,
    pub disk_pct: f64,
}

#[derive(Debug, Clone)]
struct ServiceAlertEntry {
    status: String,
    _since: i64,
}

#[derive(Debug, Default)]
struct AlertEngineState {
    service_fail_counts: HashMap<String, u32>,
    service_alerting: HashMap<String, ServiceAlertEntry>,
    metric_breach_since: HashMap<String, i64>,
    metric_alerting: HashSet<String>,
    node_offline_since: HashMap<String, i64>,
    node_offline_alerting: HashSet<String>,
}

#[derive(Debug, Default)]
pub struct AlertEngine {
    state: Mutex<AlertEngineState>,
}

fn env_or_file(key: &str, file_env: &HashMap<String, String>) -> String {
    if let Ok(v) = std::env::var(key) {
        let t = v.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    file_env
        .get(key)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub fn read_webhook_config(cfg: &AppConfig) -> Option<WebhookConfig> {
    let file_env = read_env_file(&cfg.alerts_env_file);
    let custom_url = env_or_file("ALERT_WEBHOOK_URL", &file_env);
    if !custom_url.is_empty() {
        let mut header_name = env_or_file("ALERT_WEBHOOK_HEADER", &file_env);
        if header_name.is_empty() {
            header_name = "X-Webhook-Token".to_string();
        }
        let secret = env_or_file("ALERT_WEBHOOK_SECRET", &file_env);
        let mut health_url = env_or_file("ALERT_WEBHOOK_HEALTH_URL", &file_env);
        if health_url.is_empty() {
            health_url = Url::parse(&custom_url)
                .ok()
                .map(|u| {
                    let origin = u.origin().ascii_serialization();
                    if origin == "null" {
                        String::new()
                    } else {
                        format!("{origin}/health")
                    }
                })
                .unwrap_or_default();
        }
        return Some(WebhookConfig {
            url: custom_url,
            header_name,
            secret,
            health_url,
            kind: "custom",
        });
    }

    // Optional fallback: local Hermes Gateway webhook if installed (guarded for isolated tests)
    let hermes_dir = cfg.hermes_dir()?;
    let subs_path = hermes_dir.join("webhook_subscriptions.json");
    let raw = std::fs::read_to_string(subs_path).ok()?;
    let data: Value = serde_json::from_str(&raw).ok()?;
    let secret = data
        .get("beszel-alert")
        .and_then(|v| v.get("secret"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if secret.is_empty() {
        return None;
    }
    let url = std::env::var("HERMES_WEBHOOK_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:8644/webhooks/beszel-alert".to_string());
    Some(WebhookConfig {
        url,
        header_name: "X-Gitlab-Token".to_string(),
        secret,
        health_url: "http://127.0.0.1:8644/health".to_string(),
        kind: "hermes",
    })
}

pub fn read_telegram_creds(cfg: &AppConfig) -> Option<TelegramCreds> {
    let file_env = read_env_file(&cfg.alerts_env_file);
    let token = env_or_file("TELEGRAM_BOT_TOKEN", &file_env);
    let mut chat_id = env_or_file("TELEGRAM_CHAT_ID", &file_env);
    if chat_id.is_empty() {
        chat_id = file_env
            .get("TELEGRAM_HOME_CHANNEL")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
    }
    if !token.is_empty() && !chat_id.is_empty() {
        return Some(TelegramCreds { token, chat_id });
    }

    let hermes_dir = cfg.hermes_dir()?;
    let hermes_env = read_env_file(&hermes_dir.join(".env"));
    let h_token = hermes_env
        .get("TELEGRAM_BOT_TOKEN")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let h_chat = hermes_env
        .get("TELEGRAM_HOME_CHANNEL")
        .or_else(|| hermes_env.get("TELEGRAM_CHAT_ID"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if !h_token.is_empty() && !h_chat.is_empty() {
        return Some(TelegramCreds {
            token: h_token,
            chat_id: h_chat,
        });
    }
    None
}

pub fn mask_chat_id(chat_id: &str) -> String {
    let chars: Vec<char> = chat_id.chars().collect();
    let head: String = chars.iter().take(3).collect();
    let tail_start = chars.len().saturating_sub(3);
    let tail: String = chars.iter().skip(tail_start).collect();
    format!("{head}***{tail}")
}

fn telegram_api_base() -> String {
    std::env::var("TELEGRAM_API_BASE")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_TELEGRAM_API_BASE.to_string())
}

pub async fn send_via_webhook(
    http: &reqwest::Client,
    cfg: &AppConfig,
    title: &str,
    message: &str,
) -> (bool, Option<&'static str>) {
    let Some(wh) = read_webhook_config(cfg) else {
        return (false, None);
    };
    let mut req = http
        .post(&wh.url)
        .timeout(Duration::from_secs(5))
        .header("Content-Type", "application/json")
        .json(&json!({ "title": title, "message": message }));
    if !wh.secret.is_empty() {
        req = req.header(&wh.header_name, &wh.secret);
    }
    match req.send().await {
        Ok(res) => (res.status().is_success(), Some(wh.kind)),
        Err(_) => (false, Some(wh.kind)),
    }
}

async fn send_via_telegram_direct_with_base(
    http: &reqwest::Client,
    cfg: &AppConfig,
    api_base: &str,
    host_id: &str,
    title: &str,
    message: &str,
) -> bool {
    let Some(creds) = read_telegram_creds(cfg) else {
        return false;
    };
    let base = api_base.trim_end_matches('/');
    let url = format!("{base}/bot{}/sendMessage", creds.token);
    let text = format!("【{host_id} 监控】{title}\n{message}");
    let res = http
        .post(url)
        .timeout(Duration::from_secs(8))
        .header("Content-Type", "application/json")
        .json(&json!({
            "chat_id": creds.chat_id,
            "text": text,
            "disable_web_page_preview": true,
        }))
        .send()
        .await;
    matches!(res, Ok(r) if r.status().is_success())
}

pub async fn send_via_telegram_direct(
    http: &reqwest::Client,
    cfg: &AppConfig,
    host_id: &str,
    title: &str,
    message: &str,
) -> bool {
    let base = telegram_api_base();
    send_via_telegram_direct_with_base(http, cfg, &base, host_id, title, message).await
}

async fn dispatch_notification_with_tg_base(
    http: &reqwest::Client,
    cfg: &AppConfig,
    store: &MonitorStore,
    tg_base: &str,
    opts: DispatchNotificationOpts<'_>,
) -> DispatchResult {
    let webhook_cfg = read_webhook_config(cfg);
    let (delivered, channel) = if !opts.force_direct && webhook_cfg.is_some() {
        let (ok, kind) = send_via_webhook(http, cfg, opts.title, opts.message).await;
        if ok {
            let ch = if kind == Some("hermes") {
                "hermes_webhook"
            } else {
                "custom_webhook"
            };
            (true, ch.to_string())
        } else {
            let fallback_msg = format!("{}\n(Webhook 通道暂不可用，已自动降级直发)", opts.message);
            let fb_ok = send_via_telegram_direct_with_base(
                http,
                cfg,
                tg_base,
                opts.host_id,
                opts.title,
                &fallback_msg,
            )
            .await;
            (fb_ok, "telegram_direct_fallback".to_string())
        }
    } else {
        let ok = send_via_telegram_direct_with_base(
            http,
            cfg,
            tg_base,
            opts.host_id,
            opts.title,
            opts.message,
        )
        .await;
        (ok, "telegram_direct".to_string())
    };

    if let Err(err) = store.insert_alert_event(&NewAlertEvent {
        host_id: opts.host_id.to_string(),
        rule_id: opts.rule_id.to_string(),
        target: opts.target.to_string(),
        severity: opts.severity.to_string(),
        title: opts.title.to_string(),
        message: opts.message.to_string(),
        channel_used: channel.clone(),
        delivered,
    }) {
        tracing::warn!("failed to record alert_event: {err}");
    }

    DispatchResult { delivered, channel }
}

pub async fn dispatch_notification(
    http: &reqwest::Client,
    cfg: &AppConfig,
    store: &MonitorStore,
    opts: DispatchNotificationOpts<'_>,
) -> DispatchResult {
    let base = telegram_api_base();
    dispatch_notification_with_tg_base(http, cfg, store, &base, opts).await
}

pub async fn get_alert_channels_status(
    http: &reqwest::Client,
    cfg: &AppConfig,
) -> AlertChannelsStatus {
    let webhook_cfg = read_webhook_config(cfg);
    let webhook_healthy = match &webhook_cfg {
        Some(wh) if !wh.health_url.is_empty() => http
            .get(&wh.health_url)
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false),
        Some(_) => true,
        None => false,
    };

    let tg = read_telegram_creds(cfg);
    AlertChannelsStatus {
        hermes: WebhookChannelStatus {
            configured: webhook_cfg.is_some(),
            healthy: webhook_cfg.is_some() && webhook_healthy,
            endpoint: webhook_cfg
                .map(|w| w.url)
                .unwrap_or_else(|| DEFAULT_WEBHOOK_UNCONFIGURED_MSG.to_string()),
        },
        telegram_direct: TelegramChannelStatus {
            configured: tg.is_some(),
            chat_id: tg.map(|c| mask_chat_id(&c.chat_id)),
        },
    }
}

async fn fetch_recent_error_snippet(
    http: &reqwest::Client,
    cfg: &AppConfig,
    log_service: &str,
) -> String {
    if log_service.is_empty() || log_service == "all" {
        return String::new();
    }
    let mut entries = tokio::time::timeout(
        Duration::from_secs(2),
        query_logs(
            http,
            cfg,
            &LogQueryParams {
                service: Some(log_service),
                level: Some("error"),
                since: Some("5m"),
                limit: Some(4),
                ..Default::default()
            },
        ),
    )
    .await
    .ok()
    .and_then(|r| r.ok())
    .map(|r| r.entries)
    .unwrap_or_default();

    if entries.is_empty() {
        entries = tokio::time::timeout(
            Duration::from_millis(1500),
            query_logs(
                http,
                cfg,
                &LogQueryParams {
                    service: Some(log_service),
                    since: Some("5m"),
                    limit: Some(3),
                    ..Default::default()
                },
            ),
        )
        .await
        .ok()
        .and_then(|r| r.ok())
        .map(|r| r.entries)
        .unwrap_or_default();
    }

    if entries.is_empty() {
        return String::new();
    }

    let lines: Vec<String> = entries
        .into_iter()
        .take(4)
        .map(|e| {
            let t: String = if e.ts.len() >= 19 {
                e.ts[11..19].to_string()
            } else {
                e.ts
            };
            let lvl = if e.level.is_empty() {
                "INFO".to_string()
            } else {
                e.level.to_uppercase()
            };
            let msg: String = e
                .msg
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(140)
                .collect();
            format!("[{t} {lvl}] {msg}")
        })
        .collect();
    format!("\n最近日志 ({log_service})：\n{}", lines.join("\n"))
}

impl AlertEngine {
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    pub async fn evaluate_service_alerts(
        &self,
        http: &reqwest::Client,
        cfg: &AppConfig,
        store: &MonitorStore,
        snapshots: &[ServiceStatusSnapshot],
    ) {
        let tg_base = telegram_api_base();
        self.evaluate_service_alerts_with_tg_base(http, cfg, store, &tg_base, snapshots)
            .await;
    }

    async fn evaluate_service_alerts_with_tg_base(
        &self,
        http: &reqwest::Client,
        cfg: &AppConfig,
        store: &MonitorStore,
        tg_base: &str,
        snapshots: &[ServiceStatusSnapshot],
    ) {
        let Ok(rules) = store.get_alert_rules() else {
            return;
        };
        let svc_rule = rules.iter().find(|r| r.id == "core_services");
        let hermes_rule = rules.iter().find(|r| r.id == "hermes_telegram");

        for s in snapshots {
            let is_hermes = s.id == "hermes-gateway";
            let rule = if is_hermes { hermes_rule } else { svc_rule };
            let Some(rule) = rule else {
                continue;
            };
            if rule.enabled == 0 {
                continue;
            }
            let fail_threshold = rule.threshold.round().max(1.0) as u32;
            let key = format!("{}:{}", s.host, s.id);
            let force_direct = is_hermes || s.force_direct_telegram;

            enum Action {
                None,
                Resolved,
                Alert,
            }

            let action = {
                let mut st = self.state.lock().await;
                if s.status == "up" {
                    st.service_fail_counts.insert(key.clone(), 0);
                    if st.service_alerting.remove(&key).is_some() {
                        Action::Resolved
                    } else {
                        Action::None
                    }
                } else {
                    let fails = {
                        let cnt = st.service_fail_counts.entry(key.clone()).or_insert(0);
                        *cnt += 1;
                        *cnt
                    };
                    let should_fire = fails >= fail_threshold
                        && st
                            .service_alerting
                            .get(&key)
                            .map(|prev| prev.status != s.status)
                            .unwrap_or(true);
                    if should_fire {
                        st.service_alerting.insert(
                            key.clone(),
                            ServiceAlertEntry {
                                status: s.status.clone(),
                                _since: Utc::now().timestamp_millis(),
                            },
                        );
                        Action::Alert
                    } else {
                        Action::None
                    }
                }
            };

            match action {
                Action::None => {}
                Action::Resolved => {
                    let title = format!("已恢复：{}", s.name);
                    let message = format!(
                        "主机 {} 上的服务 {} 已恢复正常（{}）。",
                        s.host, s.name, s.summary
                    );
                    dispatch_notification_with_tg_base(
                        http,
                        cfg,
                        store,
                        tg_base,
                        DispatchNotificationOpts {
                            host_id: &s.host,
                            rule_id: &rule.id,
                            target: &s.name,
                            severity: "resolved",
                            title: &title,
                            message: &message,
                            force_direct,
                        },
                    )
                    .await;
                }
                Action::Alert => {
                    let detail = s
                        .layers
                        .iter()
                        .map(|l| format!("{} ({})", l.text, l.state))
                        .collect::<Vec<_>>()
                        .join(" | ");
                    let log_snippet = fetch_recent_error_snippet(http, cfg, &s.log_service).await;
                    let badge_suffix = if s.badge.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", s.badge)
                    };
                    let severity = if s.status == "down" { "alert" } else { "warn" };
                    let title_prefix = if s.status == "down" {
                        "服务异常"
                    } else {
                        "服务降级"
                    };
                    let title = format!("{title_prefix}：{}", s.name);
                    let message = format!(
                        "主机：{}\n服务：{}{}\n状态：{}\n明细：{}{}",
                        s.host, s.name, badge_suffix, s.summary, detail, log_snippet
                    );
                    dispatch_notification_with_tg_base(
                        http,
                        cfg,
                        store,
                        tg_base,
                        DispatchNotificationOpts {
                            host_id: &s.host,
                            rule_id: &rule.id,
                            target: &s.name,
                            severity,
                            title: &title,
                            message: &message,
                            force_direct,
                        },
                    )
                    .await;
                }
            }
        }
    }

    pub async fn evaluate_hardware_alerts(
        &self,
        http: &reqwest::Client,
        cfg: &AppConfig,
        store: &MonitorStore,
        metrics: &HardwareAlertMetrics,
    ) {
        let tg_base = telegram_api_base();
        let now = Utc::now().timestamp_millis();
        self.evaluate_hardware_alerts_at(http, cfg, store, &tg_base, metrics, now)
            .await;
    }

    async fn evaluate_hardware_alerts_at(
        &self,
        http: &reqwest::Client,
        cfg: &AppConfig,
        store: &MonitorStore,
        tg_base: &str,
        metrics: &HardwareAlertMetrics,
        now_ms: i64,
    ) {
        let Ok(rules) = store.get_alert_rules() else {
            return;
        };
        let checks = [
            ("cpu_high", "CPU 使用率", metrics.cpu_pct, "%"),
            ("mem_high", "统一内存占用", metrics.mem_pct, "%"),
            ("temp_high", "芯片 / GPU 温度", metrics.max_temp, "°C"),
            ("disk_high", "磁盘空间占用", metrics.disk_pct, "%"),
        ];

        for (rule_id, label, value, unit) in checks {
            let Some(rule) = rules.iter().find(|r| r.id == rule_id) else {
                continue;
            };
            if rule.enabled == 0 {
                continue;
            }
            let key = format!("{}:{rule_id}", metrics.host_id);
            let hold_ms = rule.duration_mins.max(1) * 60_000;

            enum Action {
                None,
                Alert,
                Resolved,
            }

            let action = {
                let mut st = self.state.lock().await;
                if value >= rule.threshold {
                    let started = *st.metric_breach_since.entry(key.clone()).or_insert(now_ms);
                    if now_ms - started >= hold_ms && st.metric_alerting.insert(key.clone()) {
                        Action::Alert
                    } else {
                        Action::None
                    }
                } else {
                    st.metric_breach_since.remove(&key);
                    if st.metric_alerting.remove(&key) {
                        Action::Resolved
                    } else {
                        Action::None
                    }
                }
            };

            match action {
                Action::None => {}
                Action::Alert => {
                    let title = format!("{label}告警：{value:.1}{unit}");
                    let message = format!(
                        "主机 {} 的 {label} 达到 {value:.1}{unit}（阈值 {}{unit}，已持续 {} 分钟）。",
                        metrics.host_id, rule.threshold, rule.duration_mins
                    );
                    dispatch_notification_with_tg_base(
                        http,
                        cfg,
                        store,
                        tg_base,
                        DispatchNotificationOpts {
                            host_id: &metrics.host_id,
                            rule_id: &rule.id,
                            target: label,
                            severity: "alert",
                            title: &title,
                            message: &message,
                            force_direct: false,
                        },
                    )
                    .await;
                }
                Action::Resolved => {
                    let title = format!("{label}已恢复正常");
                    let message = format!(
                        "主机 {} 的 {label} 已回落至 {value:.1}{unit}。",
                        metrics.host_id
                    );
                    dispatch_notification_with_tg_base(
                        http,
                        cfg,
                        store,
                        tg_base,
                        DispatchNotificationOpts {
                            host_id: &metrics.host_id,
                            rule_id: &rule.id,
                            target: label,
                            severity: "resolved",
                            title: &title,
                            message: &message,
                            force_direct: false,
                        },
                    )
                    .await;
                }
            }
        }
    }

    pub async fn evaluate_node_offline_alerts(
        &self,
        http: &reqwest::Client,
        cfg: &AppConfig,
        store: &MonitorStore,
        node_name: &str,
        online: bool,
        last_seen_at: i64,
    ) {
        let tg_base = telegram_api_base();
        let now = Utc::now().timestamp_millis();
        self.evaluate_node_offline_alerts_at(
            http,
            cfg,
            store,
            &tg_base,
            node_name,
            online,
            last_seen_at,
            now,
        )
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn evaluate_node_offline_alerts_at(
        &self,
        http: &reqwest::Client,
        cfg: &AppConfig,
        store: &MonitorStore,
        tg_base: &str,
        node_name: &str,
        online: bool,
        last_seen_at: i64,
        now_ms: i64,
    ) {
        let Ok(rules) = store.get_alert_rules() else {
            return;
        };
        let Some(rule) = rules.iter().find(|r| r.id == "node_offline") else {
            return;
        };
        if rule.enabled == 0 {
            return;
        }

        let key = node_name.to_string();
        enum Action {
            None,
            Resolved,
            Offline(i64),
        }

        let action = {
            let mut st = self.state.lock().await;
            if online {
                st.node_offline_since.remove(&key);
                if st.node_offline_alerting.remove(&key) {
                    Action::Resolved
                } else {
                    Action::None
                }
            } else {
                let init_ts = if last_seen_at > 0 {
                    last_seen_at
                } else {
                    now_ms
                };
                let started = *st.node_offline_since.entry(key.clone()).or_insert(init_ts);
                let hold_ms = rule.duration_mins.max(1) * 60_000;
                if now_ms - started >= hold_ms && st.node_offline_alerting.insert(key.clone()) {
                    let mins = ((now_ms - started) as f64 / 60_000.0).round().max(1.0) as i64;
                    Action::Offline(mins)
                } else {
                    Action::None
                }
            }
        };

        match action {
            Action::None => {}
            Action::Resolved => {
                let title = format!("节点已恢复上线：{node_name}");
                let message = format!("子 Mac 节点 {node_name} 已重新连接并恢复心跳上报。");
                dispatch_notification_with_tg_base(
                    http,
                    cfg,
                    store,
                    tg_base,
                    DispatchNotificationOpts {
                        host_id: node_name,
                        rule_id: &rule.id,
                        target: node_name,
                        severity: "resolved",
                        title: &title,
                        message: &message,
                        force_direct: false,
                    },
                )
                .await;
            }
            Action::Offline(offline_mins) => {
                let title = format!("子节点离线：{node_name}");
                let message = format!(
                    "子 Mac 节点 {node_name} 已连续 {offline_mins} 分钟未向 Hub 上报心跳，请检查电源、网络或 local.monitor.node 服务状态。"
                );
                dispatch_notification_with_tg_base(
                    http,
                    cfg,
                    store,
                    tg_base,
                    DispatchNotificationOpts {
                        host_id: node_name,
                        rule_id: &rule.id,
                        target: node_name,
                        severity: "alert",
                        title: &title,
                        message: &message,
                        force_direct: false,
                    },
                )
                .await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex as StdMutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_config(dir: &std::path::Path, alerts_env: &str, vl_url: &str) -> AppConfig {
        let alerts_env_file = dir.join("alerts.env");
        std::fs::write(&alerts_env_file, alerts_env).unwrap();
        AppConfig {
            config_dir: dir.to_path_buf(),
            data_dir: dir.join("data"),
            node_env_file: dir.join("node.env"),
            access_env_file: dir.join("access.env"),
            mcp_env_file: dir.join("mcp.env"),
            alerts_env_file,
            services_config_file: None,
            services_d_dir: dir.join("services.d"),
            victoria_logs_url: vl_url.to_string(),
            beszel_db_path: dir.join("beszel/data.db"),
        }
    }

    async fn spawn_mock_alert_server(
        webhook_status: u16,
    ) -> (
        String,
        Arc<StdMutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let log = Arc::new(StdMutex::new(Vec::new()));
        let log_clone = Arc::clone(&log);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let log_req = Arc::clone(&log_clone);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let first_line = req.lines().next().unwrap_or("");
                    let body = req.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
                    log_req
                        .lock()
                        .unwrap()
                        .push(format!("{first_line} | {body}"));

                    let (code, reason, resp_body) = if first_line.starts_with("GET /health ") {
                        (200, "OK", r#"{"status":"ok"}"#)
                    } else if first_line.starts_with("POST /webhook ") {
                        (
                            webhook_status,
                            if webhook_status < 400 { "OK" } else { "ERR" },
                            r#"{"ok":true}"#,
                        )
                    } else if first_line.contains("/sendMessage") {
                        (200, "OK", r#"{"ok":true}"#)
                    } else {
                        (404, "Not Found", r#"{"error":"not found"}"#)
                    };
                    let resp = format!(
                        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });

        (base, log, handle)
    }

    #[test]
    fn masks_chat_id_safely() {
        assert_eq!(mask_chat_id("1234567890"), "123***890");
        assert_eq!(mask_chat_id("99"), "99***99");
    }

    #[tokio::test]
    async fn webhook_delivery_and_telegram_fallback_persist_events() {
        let dir = tempfile::tempdir().unwrap();
        let store = MonitorStore::open(&dir.path().join("data")).unwrap();
        let http = reqwest::Client::new();

        // 1. Healthy webhook
        let (ok_base, ok_log, ok_srv) = spawn_mock_alert_server(200).await;
        let cfg_ok = test_config(
            dir.path(),
            &format!(
                "ALERT_WEBHOOK_URL={ok_base}/webhook\nALERT_WEBHOOK_HEADER=X-Test-Token\nALERT_WEBHOOK_SECRET=sec123\nTELEGRAM_BOT_TOKEN=tok\nTELEGRAM_CHAT_ID=1234567890\n"
            ),
            "http://127.0.0.1:9",
        );

        let status = get_alert_channels_status(&http, &cfg_ok).await;
        assert!(status.hermes.configured);
        assert!(status.hermes.healthy);
        assert!(status.telegram_direct.configured);
        assert_eq!(status.telegram_direct.chat_id.as_deref(), Some("123***890"));

        let res1 = dispatch_notification_with_tg_base(
            &http,
            &cfg_ok,
            &store,
            &ok_base,
            DispatchNotificationOpts {
                host_id: "test-mac",
                rule_id: "manual_test",
                target: "Webhook",
                severity: "info",
                title: "Test Alert",
                message: "hello",
                force_direct: false,
            },
        )
        .await;
        assert!(res1.delivered);
        assert_eq!(res1.channel, "custom_webhook");
        ok_srv.abort();
        {
            let reqs = ok_log.lock().unwrap();
            assert!(reqs.iter().any(|r| r.starts_with("POST /webhook ")));
        }

        // 2. Failing webhook -> falls back to Telegram direct
        let (err_base, err_log, err_srv) = spawn_mock_alert_server(500).await;
        let cfg_err = test_config(
            dir.path(),
            &format!(
                "ALERT_WEBHOOK_URL={err_base}/webhook\nTELEGRAM_BOT_TOKEN=tok\nTELEGRAM_CHAT_ID=1234567890\n"
            ),
            "http://127.0.0.1:9",
        );
        let res2 = dispatch_notification_with_tg_base(
            &http,
            &cfg_err,
            &store,
            &err_base,
            DispatchNotificationOpts {
                host_id: "test-mac",
                rule_id: "manual_test",
                target: "Webhook",
                severity: "alert",
                title: "Fallback Test",
                message: "oops",
                force_direct: false,
            },
        )
        .await;
        assert!(res2.delivered);
        assert_eq!(res2.channel, "telegram_direct_fallback");
        err_srv.abort();
        let err_reqs = err_log.lock().unwrap();
        assert!(err_reqs.iter().any(|r| r.contains("/bottok/sendMessage")));
        assert!(err_reqs.iter().any(|r| r.contains("已自动降级直发")));

        let events = store.get_recent_alert_events(10).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].channel_used, "telegram_direct_fallback");
        assert_eq!(events[1].channel_used, "custom_webhook");
    }

    #[tokio::test]
    async fn service_debounce_and_hardware_sustain_windows() {
        let dir = tempfile::tempdir().unwrap();
        let store = MonitorStore::open(&dir.path().join("data")).unwrap();
        let http = reqwest::Client::new();
        let (base, _log, srv) = spawn_mock_alert_server(200).await;
        let cfg = test_config(
            dir.path(),
            &format!(
                "ALERT_WEBHOOK_URL={base}/webhook\nTELEGRAM_BOT_TOKEN=tok\nTELEGRAM_CHAT_ID=1234567890\n"
            ),
            "http://127.0.0.1:9",
        );
        let engine = AlertEngine::new();

        let make_snap = |status: &str| ServiceStatusSnapshot {
            id: "api-svc".to_string(),
            badge: "#1".to_string(),
            host: "mac-test".to_string(),
            group: "host".to_string(),
            name: "API Service".to_string(),
            status: status.to_string(),
            latency_ms: 12,
            summary: format!("state={status}"),
            layers: vec![],
            log_service: "all".to_string(),
            force_direct_telegram: false,
            source: "config".to_string(),
            editable: false,
            checked_at: 1000,
            uptime_24h: 100.0,
            range: None,
            uptime_pct: None,
            strip: vec![],
            buckets: None,
        };

        // 1st failure (threshold=2) -> silent
        engine
            .evaluate_service_alerts_with_tg_base(&http, &cfg, &store, &base, &[make_snap("down")])
            .await;
        assert_eq!(store.get_recent_alert_events(10).unwrap().len(), 0);

        // 2nd failure -> fires alert
        engine
            .evaluate_service_alerts_with_tg_base(&http, &cfg, &store, &base, &[make_snap("down")])
            .await;
        assert_eq!(store.get_recent_alert_events(10).unwrap().len(), 1);
        assert_eq!(
            store.get_recent_alert_events(10).unwrap()[0].severity,
            "alert"
        );

        // Recovery -> fires resolved
        engine
            .evaluate_service_alerts_with_tg_base(&http, &cfg, &store, &base, &[make_snap("up")])
            .await;
        let evs = store.get_recent_alert_events(10).unwrap();
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].severity, "resolved");

        // Hardware CPU alert (default threshold 90, duration 5m)
        let high = HardwareAlertMetrics {
            host_id: "mac-test".to_string(),
            cpu_pct: 95.0,
            mem_pct: 50.0,
            max_temp: 60.0,
            disk_pct: 40.0,
        };
        engine
            .evaluate_hardware_alerts_at(&http, &cfg, &store, &base, &high, 1_000_000)
            .await;
        assert_eq!(store.get_recent_alert_events(10).unwrap().len(), 2);
        engine
            .evaluate_hardware_alerts_at(&http, &cfg, &store, &base, &high, 1_000_000 + 5 * 60_000)
            .await;
        assert_eq!(store.get_recent_alert_events(10).unwrap().len(), 3);
        assert_eq!(
            store.get_recent_alert_events(10).unwrap()[0].rule_id,
            "cpu_high"
        );

        let low = HardwareAlertMetrics {
            cpu_pct: 25.0,
            ..high
        };
        engine
            .evaluate_hardware_alerts_at(&http, &cfg, &store, &base, &low, 1_000_000 + 6 * 60_000)
            .await;
        let evs = store.get_recent_alert_events(10).unwrap();
        assert_eq!(evs.len(), 4);
        assert_eq!(evs[0].severity, "resolved");

        srv.abort();
    }
}
