use anyhow::Result;
use chrono::{Datelike, Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::models::{
    ProbeLayer, ServiceBucket, ServiceBucketIncident, ServiceCheckHourlyInput,
    ServiceStatusSnapshot,
};
use crate::store::MonitorStore;
use crate::util::{rfc3339_from_millis, round_to};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceHistoryResult {
    pub uptime_pct: Option<f64>,
    pub strip: Vec<String>,
    pub buckets: Vec<ServiceBucket>,
}

pub fn normalize_service_range(raw: Option<&str>) -> &'static str {
    match raw {
        Some("1h") => "1h",
        Some("7d") => "7d",
        Some("30d") => "30d",
        _ => "24h",
    }
}

fn range_spec(range: &str) -> (usize, i64) {
    match range {
        "1h" => (30, 2 * 60_000),
        "7d" => (42, 4 * 3_600_000),
        "30d" => (30, 24 * 3_600_000),
        _ => (48, 30 * 60_000),
    }
}

fn get_aligned_window(now_ms: i64, range: &str) -> (i64, i64, usize, i64) {
    let (bucket_count, bucket_ms) = range_spec(range);
    if range == "30d" {
        let end_ms = Local
            .timestamp_millis_opt(now_ms)
            .single()
            .and_then(|dt| {
                let next_day = dt.date_naive().succ_opt()?;
                let ndt = next_day.and_hms_opt(0, 0, 0)?;
                let resolved = Local.from_local_datetime(&ndt).earliest()?;
                let _ = resolved.year();
                Some(resolved.timestamp_millis())
            })
            .unwrap_or_else(|| ((now_ms / 86_400_000) + 1) * 86_400_000);
        return (
            end_ms - bucket_count as i64 * bucket_ms,
            end_ms,
            bucket_count,
            bucket_ms,
        );
    }

    let local_minus_utc_ms = Local::now().offset().local_minus_utc() as i64 * 1000;
    let tz_offset_ms = -local_minus_utc_ms; // matches JS getTimezoneOffset() * 60_000
    let local_now = now_ms - tz_offset_ms;
    let local_end = (local_now.div_euclid(bucket_ms) + 1) * bucket_ms;
    let window_end = local_end + tz_offset_ms;
    (
        window_end - bucket_count as i64 * bucket_ms,
        window_end,
        bucket_count,
        bucket_ms,
    )
}

fn extract_failed_layers(layers_json: Option<&str>) -> Vec<String> {
    let Some(raw) = layers_json else {
        return Vec::new();
    };
    let Ok(arr) = serde_json::from_str::<Vec<ProbeLayer>>(raw) else {
        return Vec::new();
    };
    arr.into_iter()
        .filter(|l| l.state != "ok" && !l.text.is_empty())
        .map(|l| l.text)
        .collect()
}

fn should_replace_incident(
    cur: Option<&ServiceBucketIncident>,
    cand_status: &str,
    cand_ts: i64,
) -> bool {
    let Some(c) = cur else {
        return true;
    };
    if c.status != "down" && cand_status == "down" {
        return true;
    }
    if c.status == "down" && cand_status != "down" {
        return false;
    }
    cand_ts >= c.ts
}

#[derive(Default)]
struct BucketAcc {
    start_ts: i64,
    end_ts: i64,
    total: i64,
    up_count: i64,
    warn_count: i64,
    down_count: i64,
    lat_sum: i64,
    lat_cnt: i64,
    lat_max: i64,
    incident: Option<ServiceBucketIncident>,
}

pub fn compute_service_history(
    store: &MonitorStore,
    host_id: &str,
    service_id: &str,
    range: &str,
) -> ServiceHistoryResult {
    compute_service_history_at(
        store,
        host_id,
        service_id,
        range,
        Utc::now().timestamp_millis(),
    )
}

pub fn compute_service_history_at(
    store: &MonitorStore,
    host_id: &str,
    service_id: &str,
    range: &str,
    now_ms: i64,
) -> ServiceHistoryResult {
    let range = normalize_service_range(Some(range));
    let (window_start, window_end, bucket_count, bucket_ms) = get_aligned_window(now_ms, range);

    let mut accs: Vec<BucketAcc> = (0..bucket_count)
        .map(|i| BucketAcc {
            start_ts: window_start + i as i64 * bucket_ms,
            end_ts: window_start + (i as i64 + 1) * bucket_ms,
            ..Default::default()
        })
        .collect();

    if range == "30d" {
        if let Ok(rows) = store.query_service_checks_hourly(
            host_id,
            service_id,
            window_start - 3_600_000,
            window_end,
        ) {
            for r in rows {
                if r.hour_ts + 3_600_000 <= window_start || r.hour_ts >= window_end {
                    continue;
                }
                let idx = ((r.hour_ts - window_start).div_euclid(bucket_ms))
                    .clamp(0, bucket_count as i64 - 1) as usize;
                let a = &mut accs[idx];
                a.total += r.total_count;
                a.up_count += r.up_count;
                a.warn_count += r.warn_count;
                a.down_count += r.down_count;
                a.lat_sum += r.latency_sum;
                a.lat_cnt += r.latency_count;
                if r.latency_max > a.lat_max {
                    a.lat_max = r.latency_max;
                }
                if let (Some(inc_ts), Some(inc_st)) =
                    (r.last_incident_ts, r.last_incident_status.as_deref())
                {
                    if (inc_st == "warn" || inc_st == "down")
                        && should_replace_incident(a.incident.as_ref(), inc_st, inc_ts)
                    {
                        a.incident = Some(ServiceBucketIncident {
                            ts: inc_ts,
                            status: inc_st.to_string(),
                            summary: r.last_incident_summary.unwrap_or_default(),
                            failed_layers: extract_failed_layers(
                                r.last_incident_layers_json.as_deref(),
                            ),
                        });
                    }
                }
            }
        }
    } else if let Ok(rows) =
        store.query_service_checks(host_id, service_id, window_start, window_end)
    {
        for r in rows {
            let idx = ((r.ts - window_start).div_euclid(bucket_ms))
                .clamp(0, bucket_count as i64 - 1) as usize;
            let a = &mut accs[idx];
            a.total += 1;
            match r.status.as_str() {
                "down" => a.down_count += 1,
                "warn" => a.warn_count += 1,
                _ => a.up_count += 1,
            }
            if r.latency_ms > 0 {
                a.lat_sum += r.latency_ms;
                a.lat_cnt += 1;
                if r.latency_ms > a.lat_max {
                    a.lat_max = r.latency_ms;
                }
            }
            if (r.status == "warn" || r.status == "down")
                && should_replace_incident(a.incident.as_ref(), &r.status, r.ts)
            {
                a.incident = Some(ServiceBucketIncident {
                    ts: r.ts,
                    status: r.status,
                    summary: r.summary,
                    failed_layers: extract_failed_layers(Some(&r.layers_json)),
                });
            }
        }
    }

    let mut grand_total = 0i64;
    let mut grand_up = 0i64;
    let mut buckets = Vec::with_capacity(bucket_count);
    let mut strip = Vec::with_capacity(bucket_count);

    for a in accs {
        grand_total += a.total;
        grand_up += a.up_count;
        let status = if a.total == 0 {
            "empty"
        } else if a.down_count > 0 {
            "down"
        } else if a.warn_count > 0 {
            "warn"
        } else {
            "up"
        };
        strip.push(status.to_string());
        buckets.push(ServiceBucket {
            start_ts: a.start_ts,
            end_ts: a.end_ts,
            status: status.to_string(),
            total: a.total,
            up_count: a.up_count,
            warn_count: a.warn_count,
            down_count: a.down_count,
            uptime_pct: if a.total == 0 {
                None
            } else {
                Some(round_to((a.up_count as f64 / a.total as f64) * 100.0, 2))
            },
            avg_latency_ms: if a.lat_cnt > 0 {
                (a.lat_sum as f64 / a.lat_cnt as f64).round() as i64
            } else {
                0
            },
            max_latency_ms: a.lat_max,
            incident: a.incident,
        });
    }

    let uptime_pct =
        (grand_total > 0).then(|| round_to((grand_up as f64 / grand_total as f64) * 100.0, 2));

    ServiceHistoryResult {
        uptime_pct,
        strip,
        buckets,
    }
}

pub fn persist_service_check(
    store: &MonitorStore,
    ts: i64,
    snap: &ServiceStatusSnapshot,
) -> Result<()> {
    let layers_json = serde_json::to_string(&snap.layers).unwrap_or_else(|_| "[]".to_string());
    store.record_service_check(&ServiceCheckHourlyInput {
        ts,
        host_id: snap.host.clone(),
        service_id: snap.id.clone(),
        status: snap.status.clone(),
        latency_ms: snap.latency_ms,
        summary: snap.summary.clone(),
        layers_json,
    })
}

pub fn enrich_snapshots_for_range(
    store: &MonitorStore,
    snapshots: Vec<ServiceStatusSnapshot>,
    range: &str,
) -> Vec<ServiceStatusSnapshot> {
    let norm_range = normalize_service_range(Some(range));
    snapshots
        .into_iter()
        .map(|mut item| {
            let hist = compute_service_history(store, &item.host, &item.id, norm_range);
            item.range = Some(norm_range.to_string());
            item.uptime_pct = hist.uptime_pct;
            item.strip = hist.strip;
            item.buckets = Some(hist.buckets);
            item
        })
        .collect()
}

pub fn format_service_overview_item(snap: &ServiceStatusSnapshot, range: &str) -> Value {
    let norm_range = normalize_service_range(Some(range));
    let buckets = snap.buckets.as_deref().unwrap_or(&[]);
    let uptime_pct = snap.uptime_pct;
    let total_probes: i64 = buckets.iter().map(|b| b.total).sum();
    let warn_probes: i64 = buckets.iter().map(|b| b.warn_count).sum();
    let down_probes: i64 = buckets.iter().map(|b| b.down_count).sum();

    let incidents: Vec<Value> = buckets
        .iter()
        .filter(|b| b.status == "warn" || b.status == "down")
        .map(|b| {
            let start_iso = rfc3339_from_millis(b.start_ts).unwrap_or_default();
            let end_iso = rfc3339_from_millis(b.end_ts).unwrap_or_default();
            let inc = b.incident.as_ref().map(|i| {
                let inc_iso = rfc3339_from_millis(i.ts).unwrap_or_default();
                json!({
                    "ts": inc_iso,
                    "status": i.status,
                    "summary": i.summary,
                    "failedLayers": i.failed_layers,
                })
            });
            let mut obj = json!({
                "startTs": start_iso,
                "endTs": end_iso,
                "status": b.status,
                "uptimePct": b.uptime_pct,
                "probes": {
                    "total": b.total,
                    "up": b.up_count,
                    "warn": b.warn_count,
                    "down": b.down_count,
                },
                "avgLatencyMs": b.avg_latency_ms,
                "maxLatencyMs": b.max_latency_ms,
            });
            if let Some(inc_val) = inc {
                obj["incident"] = inc_val;
            }
            obj
        })
        .collect();

    let mut val = json!({
        "id": snap.id,
        "name": snap.name,
        "host": snap.host,
        "group": snap.group,
        "source": snap.source,
        "status": snap.status,
        "latencyMs": snap.latency_ms,
        "summary": snap.summary,
        "layers": snap.layers,
        "logService": snap.log_service,
        "range": norm_range,
        "uptimePct": uptime_pct,
        "probesInRange": {
            "total": total_probes,
            "warn": warn_probes,
            "down": down_probes,
        },
        "incidents": incidents,
    });
    if !snap.badge.is_empty() {
        val["badge"] = json!(snap.badge);
    }
    val
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ServiceCheckHourlyInput;

    #[test]
    fn computes_multirange_sla_buckets_and_incident_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let store = MonitorStore::open(&dir.path().join("data")).unwrap();
        // Fixed timestamp 40s into a 2-minute bucket so [now-30s..now-5s] stay in one bucket.
        let now = 1_700_000_040_000_i64;

        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: now - 30_000,
                host_id: "mac-a".to_string(),
                service_id: "svc-1".to_string(),
                status: "warn".to_string(),
                latency_ms: 80,
                summary: "slow".to_string(),
                layers_json: r#"[{"text":"API slow","state":"warn"}]"#.to_string(),
            })
            .unwrap();
        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: now - 20_000,
                host_id: "mac-a".to_string(),
                service_id: "svc-1".to_string(),
                status: "down".to_string(),
                latency_ms: 0,
                summary: "conn refused".to_string(),
                layers_json: r#"[{"text":"API ERR","state":"down"}]"#.to_string(),
            })
            .unwrap();
        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: now - 10_000,
                host_id: "mac-a".to_string(),
                service_id: "svc-1".to_string(),
                status: "up".to_string(),
                latency_ms: 20,
                summary: "ok".to_string(),
                layers_json: r#"[{"text":"API 200","state":"ok"}]"#.to_string(),
            })
            .unwrap();
        // Follow-up warn must NOT overwrite down incident
        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: now - 5_000,
                host_id: "mac-a".to_string(),
                service_id: "svc-1".to_string(),
                status: "warn".to_string(),
                latency_ms: 40,
                summary: "later warn".to_string(),
                layers_json: r#"[{"text":"API warn","state":"warn"}]"#.to_string(),
            })
            .unwrap();

        let h1 = compute_service_history_at(&store, "mac-a", "svc-1", "1h", now);
        assert_eq!(h1.buckets.len(), 30);
        assert_eq!(h1.uptime_pct, Some(25.0));
        let inc_b = h1.buckets.iter().find(|b| b.incident.is_some()).unwrap();
        assert_eq!(inc_b.status, "down");
        assert_eq!(inc_b.incident.as_ref().unwrap().summary, "conn refused");
        assert_eq!(
            inc_b.incident.as_ref().unwrap().failed_layers,
            vec!["API ERR"]
        );

        assert_eq!(
            compute_service_history_at(&store, "mac-a", "svc-1", "24h", now)
                .buckets
                .len(),
            48
        );
        assert_eq!(
            compute_service_history_at(&store, "mac-a", "svc-1", "7d", now)
                .buckets
                .len(),
            42
        );
        let d30 = compute_service_history_at(&store, "mac-a", "svc-1", "30d", now);
        assert_eq!(d30.buckets.len(), 30);
        assert_eq!(d30.uptime_pct, Some(25.0));
        let d30_inc = d30.buckets.iter().find(|b| b.incident.is_some()).unwrap();
        assert_eq!(d30_inc.incident.as_ref().unwrap().status, "down");
    }

    #[test]
    fn empty_window_returns_none_and_serializes_explicit_null_without_24h_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let store = MonitorStore::open(&dir.path().join("data")).unwrap();
        let now = 1_700_000_040_000_i64;

        // Only checks from 3 hours ago -> 1h window is completely empty
        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: now - 3 * 3_600_000,
                host_id: "sub-a".into(),
                service_id: "api".into(),
                status: "up".into(),
                latency_ms: 15,
                summary: "ok".into(),
                layers_json: "[]".into(),
            })
            .unwrap();

        let h1 = compute_service_history_at(&store, "sub-a", "api", "1h", now);
        assert_eq!(h1.uptime_pct, None);

        let snap = ServiceStatusSnapshot {
            id: "api".into(),
            badge: String::new(),
            host: "sub-a".into(),
            group: "host".into(),
            name: "API".into(),
            status: "up".into(),
            latency_ms: 15,
            summary: "ok".into(),
            layers: vec![],
            log_service: "api".into(),
            force_direct_telegram: false,
            source: "dropin".into(),
            editable: true,
            checked_at: now - 3 * 3_600_000,
            uptime_24h: Some(90.0),
            range: Some("1h".into()),
            uptime_pct: None,
            strip: h1.strip,
            buckets: Some(h1.buckets),
        };

        // Explicit `"uptimePct": null` in serialized ServiceStatusSnapshot (not omitted!)
        let snap_val = serde_json::to_value(&snap).unwrap();
        assert!(snap_val.as_object().unwrap().contains_key("uptimePct"));
        assert!(snap_val["uptimePct"].is_null());

        // format_service_overview_item must NOT fall back to uptime_24h (90.0)
        let ov_item = format_service_overview_item(&snap, "1h");
        assert!(ov_item.as_object().unwrap().contains_key("uptimePct"));
        assert!(ov_item["uptimePct"].is_null());
    }
}
