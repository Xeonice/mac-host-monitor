use anyhow::Result;
use rusqlite::params;

use super::{MonitorStore, UPSERT_SERVICE_HOURLY_SQL};
use crate::models::{
    LatestServiceCheckRow, ServiceCheckHourlyInput, ServiceCheckHourlyRow, ServiceCheckRow,
};

impl MonitorStore {
    pub fn record_service_check(&self, row: &ServiceCheckHourlyInput) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.execute(
            "INSERT INTO service_checks (ts, host_id, service_id, status, latency_ms, summary, layers_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                row.ts,
                row.host_id,
                row.service_id,
                row.status,
                row.latency_ms,
                row.summary,
                row.layers_json,
            ],
        )?;
        let mut stmt = conn.prepare(UPSERT_SERVICE_HOURLY_SQL)?;
        exec_service_hourly_stmt(&mut stmt, row)?;
        Ok(())
    }

    pub fn query_service_checks(
        &self,
        host_id: &str,
        service_id: &str,
        start_ts: i64,
        end_ts: i64,
    ) -> Result<Vec<ServiceCheckRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT ts, status, latency_ms, summary, layers_json
             FROM service_checks
             WHERE host_id = ?1 AND service_id = ?2 AND ts >= ?3 AND ts < ?4
             ORDER BY ts ASC",
        )?;
        let rows = stmt.query_map(params![host_id, service_id, start_ts, end_ts], |r| {
            Ok(ServiceCheckRow {
                ts: r.get(0)?,
                status: r.get(1)?,
                latency_ms: r.get(2)?,
                summary: r.get(3)?,
                layers_json: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn query_service_checks_hourly(
        &self,
        host_id: &str,
        service_id: &str,
        start_ts: i64,
        end_ts: i64,
    ) -> Result<Vec<ServiceCheckHourlyRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT hour_ts, total_count, up_count, warn_count, down_count,
                    latency_sum, latency_count, latency_max,
                    last_incident_ts, last_incident_status, last_incident_summary, last_incident_layers_json
             FROM service_checks_hourly
             WHERE host_id = ?1 AND service_id = ?2 AND hour_ts >= ?3 AND hour_ts < ?4
             ORDER BY hour_ts ASC",
        )?;
        let rows = stmt.query_map(params![host_id, service_id, start_ts, end_ts], |r| {
            Ok(ServiceCheckHourlyRow {
                hour_ts: r.get(0)?,
                total_count: r.get(1)?,
                up_count: r.get(2)?,
                warn_count: r.get(3)?,
                down_count: r.get(4)?,
                latency_sum: r.get(5)?,
                latency_count: r.get(6)?,
                latency_max: r.get(7)?,
                last_incident_ts: r.get(8)?,
                last_incident_status: r.get(9)?,
                last_incident_summary: r.get(10)?,
                last_incident_layers_json: r.get(11)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_latest_service_checks_for_host(
        &self,
        host_id: &str,
    ) -> Result<Vec<LatestServiceCheckRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT sc.ts, sc.service_id, sc.status, sc.latency_ms, sc.summary, sc.layers_json
             FROM service_checks sc
             INNER JOIN (
               SELECT service_id, MAX(ts) AS max_ts
               FROM service_checks
               WHERE host_id = ?1
               GROUP BY service_id
             ) latest ON sc.service_id = latest.service_id AND sc.ts = latest.max_ts
             WHERE sc.host_id = ?1
             ORDER BY sc.service_id ASC",
        )?;
        let rows = stmt.query_map(params![host_id], |r| {
            Ok(LatestServiceCheckRow {
                ts: r.get(0)?,
                service_id: r.get(1)?,
                status: r.get(2)?,
                latency_ms: r.get(3)?,
                summary: r.get(4)?,
                layers_json: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

pub(super) fn exec_service_hourly_stmt(
    stmt: &mut rusqlite::Statement<'_>,
    row: &ServiceCheckHourlyInput,
) -> rusqlite::Result<()> {
    let hour_ts = (row.ts / 3_600_000) * 3_600_000;
    let is_up = i64::from(row.status == "up");
    let is_warn = i64::from(row.status == "warn");
    let is_down = i64::from(row.status == "down");
    let has_lat = row.latency_ms > 0;
    let is_inc = row.status == "warn" || row.status == "down";
    stmt.execute(params![
        hour_ts,
        row.host_id,
        row.service_id,
        is_up,
        is_warn,
        is_down,
        if has_lat { row.latency_ms } else { 0 },
        i64::from(has_lat),
        if has_lat { row.latency_ms } else { 0 },
        if is_inc { Some(row.ts) } else { None },
        if is_inc {
            Some(row.status.as_str())
        } else {
            None
        },
        if is_inc {
            Some(row.summary.as_str())
        } else {
            None
        },
        if is_inc {
            Some(row.layers_json.as_str())
        } else {
            None
        },
    ])?;
    Ok(())
}
