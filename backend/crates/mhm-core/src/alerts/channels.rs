use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

use crate::config::{env_non_empty, env_or_file, read_env_file, AppConfig};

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
    let url = env_non_empty("HERMES_WEBHOOK_URL")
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotificationRoute {
    WebhookWithFallback { has_telegram: bool },
    TelegramDirect,
    Unavailable,
}

/// Single source of truth for selecting the notification channel and checking
/// whether any usable delivery channel is configured.
pub(crate) fn resolve_notification_route(cfg: &AppConfig, force_direct: bool) -> NotificationRoute {
    let has_telegram = read_telegram_creds(cfg).is_some();
    if !force_direct && read_webhook_config(cfg).is_some() {
        return NotificationRoute::WebhookWithFallback { has_telegram };
    }
    if has_telegram {
        NotificationRoute::TelegramDirect
    } else {
        NotificationRoute::Unavailable
    }
}

/// Notification content passed through alert delivery channels.
pub(super) struct AlertPayload<'a> {
    pub(super) row_id: i64,
    pub(super) ts_ms: i64,
    pub(super) host_id: &'a str,
    pub(super) title: &'a str,
    pub(super) message: &'a str,
}

impl AlertPayload<'_> {
    /// Combines event timestamp and row ID into a stable delivery ID so webhook receivers
    /// that deduplicate by request body hash distinguish separate alerts while matching retries.
    fn event_id(&self) -> String {
        format!("{}-{}", self.ts_ms, self.row_id)
    }
}

pub(super) fn telegram_api_base() -> String {
    env_non_empty("TELEGRAM_API_BASE")
        .map(|s| s.trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_TELEGRAM_API_BASE.to_string())
}

pub(super) async fn send_via_telegram_direct(
    http: &reqwest::Client,
    cfg: &AppConfig,
    telegram_api_base: &str,
    payload: &AlertPayload<'_>,
) -> bool {
    let Some(creds) = read_telegram_creds(cfg) else {
        return false;
    };
    let base = telegram_api_base.trim_end_matches('/');
    let url = format!("{base}/bot{}/sendMessage", creds.token);
    let text = format!(
        "【{} 监控】{}\n{}",
        payload.host_id, payload.title, payload.message
    );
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

pub(super) async fn send_via_route(
    http: &reqwest::Client,
    cfg: &AppConfig,
    telegram_api_base: &str,
    route: NotificationRoute,
    payload: &AlertPayload<'_>,
) -> (bool, String) {
    match route {
        NotificationRoute::WebhookWithFallback { has_telegram } => {
            let (ok, kind) = send_via_webhook(http, cfg, payload).await;
            if ok {
                let ch = if kind == Some("hermes") {
                    "hermes_webhook"
                } else {
                    "custom_webhook"
                };
                (true, ch.to_string())
            } else {
                let fb_ok = if has_telegram {
                    let fallback_msg = format!(
                        "{}\n(Webhook 通道暂不可用，已自动降级直发)",
                        payload.message
                    );
                    let fb_payload = AlertPayload {
                        message: &fallback_msg,
                        ..*payload
                    };
                    send_via_telegram_direct(http, cfg, telegram_api_base, &fb_payload).await
                } else {
                    false
                };
                (fb_ok, "telegram_direct_fallback".to_string())
            }
        }
        NotificationRoute::TelegramDirect => {
            let ok = send_via_telegram_direct(http, cfg, telegram_api_base, payload).await;
            (ok, "telegram_direct".to_string())
        }
        NotificationRoute::Unavailable => (false, "telegram_direct".to_string()),
    }
}

async fn send_via_webhook(
    http: &reqwest::Client,
    cfg: &AppConfig,
    payload: &AlertPayload<'_>,
) -> (bool, Option<&'static str>) {
    let Some(wh) = read_webhook_config(cfg) else {
        return (false, None);
    };
    let mut req = http
        .post(&wh.url)
        .timeout(Duration::from_secs(5))
        .header("Content-Type", "application/json")
        .json(&json!({
            "event_id": payload.event_id(),
            "title": payload.title,
            "message": payload.message,
        }));
    if !wh.secret.is_empty() {
        req = req.header(&wh.header_name, &wh.secret);
    }
    match req.send().await {
        Ok(res) => (res.status().is_success(), Some(wh.kind)),
        Err(_) => (false, Some(wh.kind)),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_chat_id_safely() {
        assert_eq!(mask_chat_id("1234567890"), "123***890");
        assert_eq!(mask_chat_id("99"), "99***99");
    }
}
