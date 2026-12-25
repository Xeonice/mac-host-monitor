use chrono::Utc;
use serde_json::{json, Value};

use crate::app::alerts::get_alerts_overview;
use crate::app::context::AppContext;
use crate::app::hosts::get_host_metrics;
use crate::app::services::get_services_overview;
use crate::app::workloads::list_workloads;
use crate::logs::{query_logs, LogQueryParams};

pub async fn triage_incident(
    ctx: &AppContext,
    host: Option<&str>,
    service: Option<&str>,
    since: &str,
) -> Value {
    let range = match since {
        "7d" => "7d",
        "24h" => "24h",
        _ => "1h",
    };

    let (metrics, workloads, services_all, alerts_res) = tokio::join!(
        get_host_metrics(ctx, host, range, false),
        list_workloads(ctx, host, "all", "cpu", None, 8),
        get_services_overview(ctx, host, range, false),
        get_alerts_overview(ctx, 10),
    );
    let (recent_alerts, alerts_err) = match alerts_res {
        Ok(ov) => (ov.events, None),
        Err(err) => (Vec::new(), Some(err.to_string())),
    };

    let target_q = service.unwrap_or("").trim().to_lowercase();
    let empty_svcs = Vec::new();
    let svcs_arr = services_all["services"].as_array().unwrap_or(&empty_svcs);
    let matched_service = if !target_q.is_empty() {
        svcs_arr
            .iter()
            .find(|s| {
                s["id"].as_str().unwrap_or("").to_lowercase() == target_q
                    || s["name"]
                        .as_str()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&target_q)
                    || s["logService"].as_str().unwrap_or("").to_lowercase() == target_q
            })
            .cloned()
    } else {
        None
    };

    let log_filter = matched_service
        .as_ref()
        .and_then(|s| s["logService"].as_str())
        .filter(|s| !s.is_empty() && *s != "all")
        .map(String::from)
        .unwrap_or_else(|| {
            if target_q.is_empty() {
                "all".to_string()
            } else {
                target_q.clone()
            }
        });

    let (error_entries, error_msg) = match query_logs(
        &ctx.http,
        &ctx.config,
        &LogQueryParams {
            host,
            service: Some(&log_filter),
            level: Some("error"),
            since: Some(since),
            limit: Some(25),
            ..Default::default()
        },
    )
    .await
    {
        Ok(res) => (
            res.entries
                .into_iter()
                .map(|e| json!(e))
                .collect::<Vec<_>>(),
            None,
        ),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };

    let mut findings: Vec<String> = Vec::new();
    let cpu_pct = metrics["current"]["cpuPct"].as_f64().unwrap_or(0.0);
    let mem_pct = metrics["current"]["memory"]["usedPct"]
        .as_f64()
        .unwrap_or(0.0);
    let pressure = metrics["current"]["memory"]["pressurePct"]
        .as_f64()
        .unwrap_or(0.0);
    let max_temp = metrics["current"]["thermal"]["maxTempC"]
        .as_f64()
        .unwrap_or(0.0);
    let disk_pct = metrics["current"]["disk"]["usedPct"]
        .as_f64()
        .unwrap_or(0.0);

    if cpu_pct >= 80.0 {
        findings.push(format!("High CPU usage: {cpu_pct}%"));
    }
    if mem_pct >= 85.0 || pressure >= 75.0 {
        let p_note = if metrics["current"]["memory"]["pressurePct"].is_null() {
            "n/a".to_string()
        } else {
            format!("{pressure}%")
        };
        findings.push(format!(
            "Elevated memory usage: {mem_pct}% (pressure {p_note})"
        ));
    }
    if max_temp >= 85.0 {
        findings.push(format!("High temperature: {max_temp}°C"));
    }
    if disk_pct >= 85.0 {
        findings.push(format!("Disk usage high: {disk_pct}%"));
    }

    for s in svcs_arr {
        let st = s["status"].as_str().unwrap_or("up");
        let name = s["name"].as_str().unwrap_or("");
        let summary = s["summary"].as_str().unwrap_or("");
        let inc_len = s["incidents"].as_array().map(|a| a.len()).unwrap_or(0);
        if st != "up" {
            findings.push(format!(
                "Service {name} is {}: {summary}",
                st.to_uppercase()
            ));
        } else if inc_len > 0 {
            let up_pct = s["uptimePct"].as_f64().unwrap_or(100.0);
            findings.push(format!(
                "Service {name} had {inc_len} degraded/down bucket(s) in {range} (uptime {up_pct}%)"
            ));
        }
    }
    if !error_entries.is_empty() {
        findings.push(format!(
            "Found {} ERROR/FATAL log entries in last {since} (service={log_filter})",
            error_entries.len()
        ));
    }
    if let Some(err) = alerts_err {
        findings.push(format!("Failed to read alerts from database: {err}"));
    }
    if findings.is_empty() {
        findings.push(
            "All hardware metrics, monitored services, and error logs look nominal.".to_string(),
        );
    }

    let unhealthy_or_inc: Vec<Value> = svcs_arr
        .iter()
        .filter(|s| {
            s["status"].as_str() != Some("up")
                || s["incidents"]
                    .as_array()
                    .map(|a| !a.is_empty())
                    .unwrap_or(false)
        })
        .cloned()
        .collect();

    let mut err_logs_obj = json!({
        "serviceFilter": log_filter,
        "count": error_entries.len(),
        "entries": error_entries,
    });
    if let Some(em) = error_msg {
        err_logs_obj["error"] = json!(em);
    }

    json!({
        "ts": Utc::now().to_rfc3339(),
        "since": since,
        "host": metrics["host"]["name"],
        "findings": findings,
        "hardware": {
            "current": metrics["current"],
            "trend": metrics["trend"],
        },
        "topWorkloads": workloads,
        "servicesSummary": services_all["summary"],
        "targetService": matched_service,
        "unhealthyOrIncidentServices": unhealthy_or_inc,
        "recentErrorLogs": err_logs_obj,
        "recentAlerts": recent_alerts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use crate::store::MonitorStore;

    #[tokio::test]
    async fn triage_incident_returns_nominal_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let ctx = AppContext::standalone(cfg, store);
        let bundle = triage_incident(&ctx, None, None, "1h").await;
        assert!(bundle["findings"].as_array().is_some());
        assert!(bundle["hardware"]["current"].is_object());
        assert!(bundle["recentErrorLogs"].is_object());
    }
}
