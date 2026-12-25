use chrono::Utc;
use std::collections::HashSet;
use std::time::Duration;

use crate::alerts::engine::{AlertEngine, HardwareAlertMetrics, NotificationContent};
use crate::alerts::state::{AlertDecision, AlertKey, AlertObservation, TriggerMode};
use crate::config::AppConfig;
use crate::logs::{query_logs, LogQueryParams};
use crate::models::ServiceStatusSnapshot;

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
    pub async fn evaluate_service_alerts(&self, snapshots: &[ServiceStatusSnapshot]) {
        self.evaluate_service_alerts_for_source_at(
            "hub",
            snapshots,
            true,
            Utc::now().timestamp_millis(),
        )
        .await;
    }

    pub async fn evaluate_service_alerts_for_source(
        &self,
        source: &str,
        snapshots: &[ServiceStatusSnapshot],
        is_complete_list: bool,
    ) {
        self.evaluate_service_alerts_for_source_at(
            source,
            snapshots,
            is_complete_list,
            Utc::now().timestamp_millis(),
        )
        .await;
    }

    pub async fn evaluate_service_alerts_for_source_at(
        &self,
        source: &str,
        snapshots: &[ServiceStatusSnapshot],
        is_complete_list: bool,
        now_ms: i64,
    ) {
        let Ok(rules) = self.store.get_alert_rules() else {
            return;
        };
        self.sync_disabled_rules(&rules).await;
        let svc_rule = rules.iter().find(|r| r.kind == "service");
        let hermes_rule = rules.iter().find(|r| r.kind == "hermes");
        let service_rule_ids: HashSet<String> = rules
            .iter()
            .filter(|r| matches!(r.kind.as_str(), "service" | "hermes"))
            .map(|r| r.id.clone())
            .collect();

        let present: HashSet<(String, String)> = snapshots
            .iter()
            .map(|s| (s.host.clone(), s.id.clone()))
            .collect();
        {
            let mut st = self.state.lock().await;
            if !self.ensure_loaded(&mut st) {
                return;
            }
            let expired = st.sweep_missing_services(
                source,
                &service_rule_ids,
                &present,
                is_complete_list,
                now_ms,
            );
            for key in &expired {
                self.delete_persisted_state(key);
            }
        }

        for s in snapshots {
            let is_hermes = s.id == "hermes-gateway";
            let Some(rule) = (if is_hermes { hermes_rule } else { svc_rule }) else {
                continue;
            };
            if rule.enabled == 0 {
                continue;
            }
            let fail_threshold = rule.threshold.round().max(1.0) as u32;
            let force_direct = is_hermes || s.force_direct_telegram;
            let obs = AlertObservation {
                key: AlertKey::new(&rule.id, &s.host, &s.id),
                source: source.to_string(),
                abnormal: s.status != "up",
                level: s.status.clone(),
                trigger: TriggerMode::ConsecutiveCount(fail_threshold),
                force_direct,
                event_target: s.name.clone(),
                now_ms,
            };
            self.evaluate_observation(obs, |decision| async move {
                match decision {
                    AlertDecision::Recover | AlertDecision::SuppressedRecover => {
                        NotificationContent {
                            severity: "resolved",
                            title: format!("已恢复：{}", s.name),
                            message: format!(
                                "主机 {} 上的服务 {} 已恢复正常（{}）。",
                                s.host, s.name, s.summary
                            ),
                        }
                    }
                    _ => {
                        let detail = s
                            .layers
                            .iter()
                            .map(|l| format!("{} ({})", l.text, l.state))
                            .collect::<Vec<_>>()
                            .join(" | ");
                        let log_snippet =
                            fetch_recent_error_snippet(&self.http, &self.config, &s.log_service)
                                .await;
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
                        NotificationContent {
                            severity,
                            title: format!("{title_prefix}：{}", s.name),
                            message: format!(
                                "主机：{}\n服务：{}{}\n状态：{}\n明细：{}{}",
                                s.host, s.name, badge_suffix, s.summary, detail, log_snippet
                            ),
                        }
                    }
                }
            })
            .await;
        }
    }

    pub async fn evaluate_hardware_alerts_at(&self, metrics: &HardwareAlertMetrics, now_ms: i64) {
        let Ok(rules) = self.store.get_alert_rules() else {
            return;
        };
        self.sync_disabled_rules(&rules).await;
        let checks = [
            ("cpu", "CPU 使用率", metrics.cpu_pct, "%"),
            ("memory", "统一内存占用", metrics.mem_pct, "%"),
            ("temperature", "芯片 / GPU 温度", metrics.max_temp, "°C"),
            ("disk", "磁盘空间占用", metrics.disk_pct, "%"),
        ];

        for (kind, label, value_opt, unit) in checks {
            let Some(rule) = rules.iter().find(|r| r.kind == kind) else {
                continue;
            };
            if rule.enabled == 0 {
                continue;
            }
            // Unknown metric: neither trigger nor recover; preserve current alert state.
            let Some(value) = value_opt else {
                continue;
            };
            let hold_ms = rule.duration_mins.max(1) * 60_000;
            let obs = AlertObservation {
                key: AlertKey::new(&rule.id, &metrics.host_id, ""),
                source: "hub".to_string(),
                abnormal: value >= rule.threshold,
                level: "alert".to_string(),
                trigger: TriggerMode::SustainedMs {
                    hold_ms,
                    initial_since_ms: None,
                },
                force_direct: false,
                event_target: label.to_string(),
                now_ms,
            };
            let host_id = metrics.host_id.clone();
            let threshold = rule.threshold;
            let duration_mins = rule.duration_mins;
            self.evaluate_observation(obs, |decision| async move {
                match decision {
                    AlertDecision::Recover | AlertDecision::SuppressedRecover => {
                        NotificationContent {
                            severity: "resolved",
                            title: format!("{label}已恢复正常"),
                            message: format!("主机 {host_id} 的 {label} 已回落至 {value:.1}{unit}。"),
                        }
                    }
                    _ => NotificationContent {
                        severity: "alert",
                        title: format!("{label}告警：{value:.1}{unit}"),
                        message: format!(
                            "主机 {host_id} 的 {label} 达到 {value:.1}{unit}（阈值 {threshold}{unit}，已持续 {duration_mins} 分钟）。"
                        ),
                    },
                }
            })
            .await;
        }
    }

    pub async fn evaluate_node_offline_alerts(
        &self,
        node_name: &str,
        online: bool,
        last_seen_at: i64,
    ) {
        self.evaluate_node_offline_alerts_at(
            node_name,
            online,
            last_seen_at,
            Utc::now().timestamp_millis(),
        )
        .await;
    }

    pub async fn evaluate_node_offline_alerts_at(
        &self,
        node_name: &str,
        online: bool,
        last_seen_at: i64,
        now_ms: i64,
    ) {
        let Ok(rules) = self.store.get_alert_rules() else {
            return;
        };
        self.sync_disabled_rules(&rules).await;
        let Some(rule) = rules.iter().find(|r| r.kind == "node") else {
            return;
        };
        if rule.enabled == 0 {
            return;
        }

        let hold_ms = rule.duration_mins.max(1) * 60_000;
        let obs = AlertObservation {
            key: AlertKey::new(&rule.id, node_name, ""),
            source: "hub".to_string(),
            abnormal: !online,
            level: "alert".to_string(),
            trigger: TriggerMode::SustainedMs {
                hold_ms,
                initial_since_ms: (last_seen_at > 0).then_some(last_seen_at),
            },
            force_direct: false,
            event_target: node_name.to_string(),
            now_ms,
        };
        let node_name_owned = node_name.to_string();
        self.evaluate_observation(obs, |decision| async move {
            match decision {
                AlertDecision::Recover | AlertDecision::SuppressedRecover => NotificationContent {
                    severity: "resolved",
                    title: format!("节点已恢复上线：{node_name_owned}"),
                    message: format!("子 Mac 节点 {node_name_owned} 已重新连接并恢复心跳上报。"),
                },
                AlertDecision::Fire { elapsed_ms, .. } => {
                    let offline_mins = (elapsed_ms as f64 / 60_000.0).round().max(1.0) as i64;
                    NotificationContent {
                        severity: "alert",
                        title: format!("子节点离线：{node_name_owned}"),
                        message: format!(
                            "子 Mac 节点 {node_name_owned} 已连续 {offline_mins} 分钟未向 Hub 上报心跳，请检查电源、网络或 local.monitor.node 服务状态。"
                        ),
                    }
                }
                _ => NotificationContent {
                    severity: "alert",
                    title: format!("子节点离线：{node_name_owned}"),
                    message: format!(
                        "子 Mac 节点 {node_name_owned} 未向 Hub 上报心跳，请检查电源、网络或 local.monitor.node 服务状态。"
                    ),
                },
            }
        })
        .await;
    }
}
