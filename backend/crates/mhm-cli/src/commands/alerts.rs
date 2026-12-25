use anyhow::{anyhow, Result};
use serde_json::json;

use mhm_core::app::alerts::{
    get_alerts_overview, send_test_alert, set_alert_rule, TestAlertSource,
};
use mhm_core::config::AppConfig;
use mhm_core::models::AlertRulePatch;

use super::open_standalone_ctx;
use crate::args::AlertsAction;
use crate::output::print_json;

pub(crate) async fn run_alerts(cfg: AppConfig, action: AlertsAction) -> Result<()> {
    let ctx = open_standalone_ctx(cfg)?;
    match action {
        AlertsAction::List { limit, json } => {
            let data = get_alerts_overview(&ctx, limit).await?;
            if json {
                print_json(&data)?;
            } else {
                let wh = &data.channels.webhook;
                let tg = &data.channels.telegram_direct;
                println!(
                    "Channels: Webhook={}  TelegramDirect={}",
                    if wh.configured {
                        if wh.healthy {
                            "ONLINE"
                        } else {
                            "UNREACHABLE"
                        }
                    } else {
                        "OFF"
                    },
                    if tg.configured {
                        format!("READY ({})", tg.chat_id_masked.as_deref().unwrap_or(""))
                    } else {
                        "OFF".to_string()
                    }
                );
                println!("Alert Rules ({}):", data.rules.len());
                for r in &data.rules {
                    println!(
                        "  [{}] {:<18} {} (threshold={}, duration={}m)",
                        if r.enabled { "ON " } else { "OFF" },
                        r.id,
                        r.name,
                        r.threshold,
                        r.duration_mins,
                    );
                }
                println!("Recent Events ({}):", data.events.len());
                for ev in data.events.iter().take(10) {
                    println!(
                        "  [{}] {} -> {} ({})",
                        ev.severity.to_uppercase(),
                        ev.target,
                        ev.title,
                        ev.channel,
                    );
                }
            }
        }
        AlertsAction::RuleSet {
            id,
            enabled,
            threshold,
            duration,
            json: as_json,
        } => {
            let patch = AlertRulePatch {
                enabled: enabled.as_deref().map(|s| s == "true" || s == "1"),
                threshold,
                duration_mins: duration,
            };
            let updated = set_alert_rule(&ctx.store, &id, &patch)?
                .ok_or_else(|| anyhow!("未找到告警规则：{id}"))?;
            if as_json {
                print_json(&json!({
                    "updated": true,
                    "rule": updated,
                }))?;
            } else {
                println!(
                    "[OK] 规则已更新：{} (enabled={}, threshold={}, duration={}m)",
                    updated.id, updated.enabled, updated.threshold, updated.duration_mins
                );
            }
        }
        AlertsAction::Test {
            direct,
            json: as_json,
        } => {
            let mode = if direct { "direct" } else { "webhook" };
            let res = send_test_alert(&ctx, mode, TestAlertSource::CliMcp).await;
            if as_json {
                print_json(&res)?;
            } else if res.delivered {
                println!("[OK] 测试通知已送达（通道：{}）", res.channel);
            } else {
                println!("[FAIL] 测试通知发送失败（尝试通道：{}）", res.channel);
            }
            if !res.delivered {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}
