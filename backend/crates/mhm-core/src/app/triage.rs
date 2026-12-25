use chrono::Utc;
use serde_json::{json, Value};

use crate::app::alerts::get_alerts_overview;
use crate::app::context::AppContext;
use crate::app::error::AppResult;
use crate::app::hosts::{format_offline_node_notice, get_host_metrics, resolve_host, HostTarget};
use crate::app::services::get_services_overview;
use crate::app::workloads::list_workloads;
use crate::logs::{query_logs, LogQueryParams};
use crate::services::definitions::ServiceConfigIssue;
use crate::util::local_rfc3339_from_millis;

const NOMINAL_FINDING: &str =
    "All hardware metrics, monitored services, and error logs look nominal.";
const AVAILABLE_DATA_CLEAN_FINDING: &str = "No issues were found in the available data.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OfflineHostKind {
    Online,
    PairedNode,
    BeszelNas,
}

struct TriageFindingsInput<'a> {
    host_name: &'a str,
    offline_kind: OfflineHostKind,
    last_seen_at: Option<&'a str>,
    range: &'a str,
    since: &'a str,
    log_filter: &'a str,
    cpu_pct: Option<f64>,
    mem_pct: Option<f64>,
    pressure: Option<f64>,
    max_temp: Option<f64>,
    disk_pct: Option<f64>,
    services: &'a [Value],
    error_log_count: usize,
    log_error: Option<&'a str>,
    alerts_error: Option<&'a str>,
    config_issues: &'a [ServiceConfigIssue],
}

fn build_triage_findings(input: &TriageFindingsInput<'_>) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    let mut unavailable: Vec<String> = Vec::new();

    if let Some(cpu) = input.cpu_pct.filter(|&v| v >= 80.0) {
        problems.push(format!("High CPU usage: {cpu}%"));
    }
    if input.mem_pct.is_some_and(|v| v >= 85.0) || input.pressure.is_some_and(|v| v >= 75.0) {
        let m_note = input
            .mem_pct
            .map(|v| format!("{v}%"))
            .unwrap_or_else(|| "n/a".to_string());
        let p_note = input
            .pressure
            .map(|v| format!("{v}%"))
            .unwrap_or_else(|| "n/a".to_string());
        problems.push(format!(
            "Elevated memory usage: {m_note} (pressure {p_note})"
        ));
    }
    if let Some(temp) = input.max_temp.filter(|&v| v >= 85.0) {
        problems.push(format!("High temperature: {temp}°C"));
    }
    if let Some(disk) = input.disk_pct.filter(|&v| v >= 85.0) {
        problems.push(format!("Disk usage high: {disk}%"));
    }

    for s in input.services {
        let st = s["status"].as_str().unwrap_or("up");
        let name = s["name"].as_str().unwrap_or("");
        let summary = s["summary"].as_str().unwrap_or("");
        let inc_len = s["incidents"].as_array().map(|a| a.len()).unwrap_or(0);
        if st != "up" {
            problems.push(format!(
                "Service {name} is {}: {summary}",
                st.to_uppercase()
            ));
        } else if inc_len > 0 {
            let up_str = s["uptimePct"]
                .as_f64()
                .map(|v| format!("{v}%"))
                .unwrap_or_else(|| "unknown".to_string());
            problems.push(format!(
                "Service {name} had {inc_len} degraded/down bucket(s) in {} (uptime {up_str})",
                input.range
            ));
        }
    }

    if input.error_log_count > 0 {
        problems.push(format!(
            "Found {} ERROR/FATAL log entries in last {} (service={})",
            input.error_log_count, input.since, input.log_filter
        ));
    }

    match input.offline_kind {
        OfflineHostKind::PairedNode => {
            unavailable.push(format_offline_node_notice(
                input.host_name,
                input.last_seen_at,
                "hardware metrics are unavailable and service results are from before it went offline",
            ));
        }
        OfflineHostKind::BeszelNas => {
            unavailable.push(format!(
                "Host {} is offline; hardware metrics are unavailable (its services are probed directly by the Hub and remain current).",
                input.host_name
            ));
        }
        OfflineHostKind::Online => {
            let mut missing_metrics: Vec<&str> = Vec::new();
            if input.cpu_pct.is_none() {
                missing_metrics.push("CPU");
            }
            if input.mem_pct.is_none() {
                missing_metrics.push("memory");
            }
            if input.disk_pct.is_none() {
                missing_metrics.push("disk");
            }
            if input.max_temp.is_none() {
                missing_metrics.push("temperature");
            }
            if !missing_metrics.is_empty() {
                unavailable.push(format!(
                    "Hardware metrics unavailable: {}",
                    missing_metrics.join(", ")
                ));
            }
        }
    }

    if let Some(em) = input.log_error {
        unavailable.push(format!("Failed to query logs: {em}"));
    }
    if let Some(err) = input.alerts_error {
        unavailable.push(format!("Failed to read alerts from database: {err}"));
    }
    for issue in input.config_issues {
        unavailable.push(issue.format_line());
    }

    let mut findings = Vec::new();
    match (problems.is_empty(), unavailable.is_empty()) {
        (true, true) => findings.push(NOMINAL_FINDING.to_string()),
        (true, false) => {
            findings.extend(unavailable);
            findings.push(AVAILABLE_DATA_CLEAN_FINDING.to_string());
        }
        (false, true) => findings.extend(problems),
        (false, false) => {
            findings.extend(problems);
            findings.extend(unavailable);
        }
    }
    findings
}

pub async fn triage_incident(
    ctx: &AppContext,
    host: Option<&str>,
    service: Option<&str>,
    since: &str,
) -> AppResult<Value> {
    // Validate host first so unknown hosts fail immediately without touching local commands.
    let target = resolve_host(ctx, host)?;
    let range = match since {
        "7d" => "7d",
        "24h" => "24h",
        _ => "1h",
    };

    // Box futures so debug-mode async state machines do not overflow the stack when invoked via MCP.
    let (metrics_res, workloads_res, services_res, alerts_res) = tokio::join!(
        Box::pin(get_host_metrics(ctx, host, range, false)),
        Box::pin(list_workloads(ctx, host, "all", "cpu", None, 8)),
        Box::pin(get_services_overview(ctx, host, range, false)),
        Box::pin(get_alerts_overview(ctx, 10)),
    );
    let metrics = metrics_res?;
    let workloads = workloads_res?;
    let services_all = services_res?;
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

    let host_name = metrics["host"]["name"].as_str().unwrap_or("");
    let host_offline = metrics["host"]["status"]
        .as_str()
        .is_some_and(|s| s != "up");
    let (offline_kind, last_seen_owned) = if host_offline {
        match &target {
            HostTarget::Paired(node) => (
                OfflineHostKind::PairedNode,
                local_rfc3339_from_millis(node.last_seen_at),
            ),
            HostTarget::Beszel(_) => (OfflineHostKind::BeszelNas, None),
            HostTarget::Local => (OfflineHostKind::Online, None),
        }
    } else {
        (OfflineHostKind::Online, None)
    };

    let config_issues: Vec<ServiceConfigIssue> =
        serde_json::from_value(services_all["configIssues"].clone()).unwrap_or_default();

    let findings = build_triage_findings(&TriageFindingsInput {
        host_name,
        offline_kind,
        last_seen_at: last_seen_owned.as_deref(),
        range,
        since,
        log_filter: &log_filter,
        cpu_pct: metrics["current"]["cpuPct"].as_f64(),
        mem_pct: metrics["current"]["memory"]["usedPct"].as_f64(),
        pressure: metrics["current"]["memory"]["pressurePct"].as_f64(),
        max_temp: metrics["current"]["thermal"]["maxTempC"].as_f64(),
        disk_pct: metrics["current"]["disk"]["usedPct"].as_f64(),
        services: svcs_arr,
        error_log_count: error_entries.len(),
        log_error: error_msg.as_deref(),
        alerts_error: alerts_err.as_deref(),
        config_issues: &config_issues,
    });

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

    let count_val = if error_msg.is_some() {
        Value::Null
    } else {
        json!(error_entries.len())
    };
    let mut err_logs_obj = json!({
        "serviceFilter": log_filter,
        "count": count_val,
        "entries": error_entries,
    });
    if let Some(em) = error_msg {
        err_logs_obj["error"] = json!(em);
    }

    Ok(json!({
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
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use crate::fleet::registry::NodeRegistry;
    use crate::fleet::CompletePairingInput;
    use crate::host::collector::LocalCollector;
    use crate::services::definitions::ServiceConfigIssueCode;
    use crate::services::scheduler::ProbeScheduler;
    use crate::store::MonitorStore;
    use std::sync::Arc;

    #[test]
    fn triage_findings_cover_all_four_matrix_cells_and_all_unavailable_sources() {
        let base = |offline: OfflineHostKind| TriageFindingsInput {
            host_name: "lab-mac",
            offline_kind: offline,
            last_seen_at: Some("2026-01-01T12:00:00+08:00"),
            range: "1h",
            since: "1h",
            log_filter: "all",
            cpu_pct: Some(18.0),
            mem_pct: Some(42.0),
            pressure: Some(25.0),
            max_temp: Some(54.0),
            disk_pct: Some(48.0),
            services: &[],
            error_log_count: 0,
            log_error: None,
            alerts_error: None,
            config_issues: &[],
        };

        // Cell 1: No problems, nothing unavailable -> exact nominal line
        let c1 = build_triage_findings(&base(OfflineHostKind::Online));
        assert_eq!(c1, vec![NOMINAL_FINDING]);

        // Cell 2a: No problems, online missing metrics (e.g. no macmon temp + missing disk) + log error + alert error + config issue
        let issue = ServiceConfigIssue::new(
            "lab-mac",
            "services.yaml",
            ServiceConfigIssueCode::ParseFailed,
            None,
            "bad yaml",
            false,
        );
        let issues = vec![issue.clone()];
        let mut in_c2 = base(OfflineHostKind::Online);
        in_c2.max_temp = None;
        in_c2.disk_pct = None;
        in_c2.log_error = Some("connection refused");
        in_c2.alerts_error = Some("no such table: alert_rules");
        in_c2.config_issues = &issues;
        let c2 = build_triage_findings(&in_c2);
        assert!(!c2.iter().any(|s| s == NOMINAL_FINDING));
        assert_eq!(c2[0], "Hardware metrics unavailable: disk, temperature");
        assert!(c2[1].contains("Failed to query logs: connection refused"));
        assert_eq!(
            c2[2],
            "Failed to read alerts from database: no such table: alert_rules"
        );
        assert_eq!(c2[3], issue.format_line());
        assert_eq!(c2[4], AVAILABLE_DATA_CLEAN_FINDING);

        // Cell 2b: Offline paired sub-node -> names host, lastSeenAt, unavailable hw + pre-offline services, NO per-metric line
        let mut in_off_node = base(OfflineHostKind::PairedNode);
        in_off_node.cpu_pct = None;
        in_off_node.mem_pct = None;
        in_off_node.disk_pct = None;
        in_off_node.max_temp = None;
        let c2_node = build_triage_findings(&in_off_node);
        assert_eq!(c2_node.len(), 2);
        assert!(c2_node[0].contains("lab-mac"));
        assert!(c2_node[0].contains("2026-01-01T12:00:00+08:00"));
        assert!(c2_node[0].contains("hardware metrics are unavailable"));
        assert!(c2_node[0].contains("before it went offline"));
        assert!(!c2_node
            .iter()
            .any(|s| s.starts_with("Hardware metrics unavailable:")));
        assert_eq!(c2_node[1], AVAILABLE_DATA_CLEAN_FINDING);

        // Cell 2c: Offline NAS -> only hardware unavailable, Hub-probed services remain current, NO per-metric line
        let mut in_off_nas = base(OfflineHostKind::BeszelNas);
        in_off_nas.cpu_pct = None;
        in_off_nas.mem_pct = None;
        in_off_nas.disk_pct = None;
        in_off_nas.max_temp = None;
        let c2_nas = build_triage_findings(&in_off_nas);
        assert_eq!(c2_nas.len(), 2);
        assert!(c2_nas[0].contains("hardware metrics are unavailable"));
        assert!(c2_nas[0].contains("probed directly by the Hub"));
        assert!(!c2_nas[0].contains("before it went offline"));
        assert!(!c2_nas
            .iter()
            .any(|s| s.starts_with("Hardware metrics unavailable:")));
        assert_eq!(c2_nas[1], AVAILABLE_DATA_CLEAN_FINDING);

        // Cell 3: Has problems (including incident with null uptimePct), nothing unavailable -> ONLY problems
        let inc_svcs = vec![json!({
            "name": "API",
            "status": "up",
            "summary": "ok",
            "uptimePct": null,
            "incidents": [{ "status": "down" }],
        })];
        let mut in_c3 = base(OfflineHostKind::Online);
        in_c3.cpu_pct = Some(91.5);
        in_c3.services = &inc_svcs;
        let c3 = build_triage_findings(&in_c3);
        assert_eq!(c3.len(), 2);
        assert_eq!(c3[0], "High CPU usage: 91.5%");
        assert!(c3[1].contains("uptime unknown"), "got {}", c3[1]);
        assert!(!c3[1].contains("100%"));
        assert!(!c3.iter().any(|s| s == AVAILABLE_DATA_CLEAN_FINDING));

        // Cell 4: Has problems AND unavailable -> problems first, then unavailable, NO clean-data line
        let mut in_c4 = base(OfflineHostKind::Online);
        in_c4.cpu_pct = Some(88.0);
        in_c4.max_temp = None;
        in_c4.log_error = Some("timeout");
        let c4 = build_triage_findings(&in_c4);
        assert_eq!(c4.len(), 3);
        assert_eq!(c4[0], "High CPU usage: 88%");
        assert_eq!(c4[1], "Hardware metrics unavailable: temperature");
        assert!(c4[2].contains("Failed to query logs: timeout"));
        assert!(!c4.iter().any(|s| s == NOMINAL_FINDING));
        assert!(!c4.iter().any(|s| s == AVAILABLE_DATA_CLEAN_FINDING));
    }

    #[tokio::test]
    async fn triage_end_to_end_reports_log_failure_broken_services_yaml_and_offline_node() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        std::fs::create_dir_all(&cfg.config_dir).unwrap();
        std::fs::write(cfg.config_dir.join("services.yaml"), "services: [\n").unwrap();
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let http = reqwest::Client::new();
        let fleet = NodeRegistry::new();
        let tok = fleet.create_pairing_token(&store, "", Some(15)).unwrap();
        let paired = fleet
            .complete_pairing(
                &cfg,
                &store,
                CompletePairingInput {
                    token: tok.code,
                    name: Some("sub-off".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        // Force offline paired node with an old last_seen_at
        let old_ts = Utc::now().timestamp_millis() - 3 * 3_600_000;
        let _ = store.update_paired_node_telemetry(
            &paired.node_id,
            &crate::models::PairedNodeTelemetryDbPatch {
                machine: Default::default(),
                agent: Default::default(),
                last_seen_at: old_ts,
            },
        );
        let _ = store.mark_paired_node_offline(&paired.node_id);

        let probes = ProbeScheduler::new();
        let alerts =
            crate::alerts::engine::AlertEngine::new(http.clone(), cfg.clone(), store.clone());
        let ctx = AppContext::hub(
            cfg.clone(),
            store.clone(),
            http,
            crate::app::context::LocalRuntime {
                collector: LocalCollector::new(),
                probes: Arc::clone(&probes),
            },
            crate::app::context::HubRuntime {
                fleet: Arc::clone(&fleet),
                alerts,
                boot_meta: crate::version::get_build_meta(&cfg.data_dir),
            },
        );
        probes.refresh_now(&ctx.http, &ctx.config, &ctx.store).await;

        // Local triage: unreachable VL (count is null) + broken services.yaml
        let local_bundle = triage_incident(&ctx, None, None, "1h").await.unwrap();
        assert!(local_bundle["recentErrorLogs"]["count"].is_null());
        let local_findings: Vec<&str> = local_bundle["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(!local_findings.contains(&NOMINAL_FINDING));
        assert!(local_findings
            .iter()
            .any(|s| s.contains("Failed to query logs")));
        assert!(local_findings.iter().any(|s| s.contains("services.yaml")));

        // Offline sub-node triage: mentions offline host with timezone timestamp, no per-metric spam
        let sub_bundle = triage_incident(&ctx, Some("sub-off"), None, "1h")
            .await
            .unwrap();
        let sub_findings: Vec<&str> = sub_bundle["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(!sub_findings.contains(&NOMINAL_FINDING));
        assert!(sub_findings.iter().any(|s| s.contains("sub-off")
            && s.contains("offline")
            && s.contains("before it went offline")));
        assert!(!sub_findings
            .iter()
            .any(|s| s.starts_with("Hardware metrics unavailable:")));
    }

    #[tokio::test]
    async fn triage_incident_returns_nominal_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let store = MonitorStore::open(&cfg.data_dir).unwrap();
        let ctx = AppContext::standalone(cfg, store);
        let bundle = triage_incident(&ctx, None, None, "1h").await.unwrap();
        assert!(bundle["findings"].as_array().is_some());
        assert!(bundle["hardware"]["current"].is_object());
        assert!(bundle["recentErrorLogs"].is_object());
    }
}
