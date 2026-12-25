use anyhow::Result;
use rusqlite::{params, OptionalExtension};

use super::MonitorStore;
use crate::models::{AlertEventRow, AlertRulePatch, AlertRuleRow, AlertStateRow, NewAlertEvent};

impl MonitorStore {
    pub fn get_alert_rules(&self) -> Result<Vec<AlertRuleRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, name, kind, threshold, duration_mins, channel, enabled, description
             FROM alert_rules ORDER BY rowid ASC",
        )?;
        let rows = stmt.query_map([], map_alert_rule_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_alert_rule(&self, id: &str) -> Result<Option<AlertRuleRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let row = conn
            .query_row(
                "SELECT id, name, kind, threshold, duration_mins, channel, enabled, description
                 FROM alert_rules WHERE id = ?1",
                params![id],
                map_alert_rule_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn update_alert_rule(
        &self,
        id: &str,
        patch: &AlertRulePatch,
    ) -> Result<Option<AlertRuleRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let existing: Option<AlertRuleRow> = conn
            .query_row(
                "SELECT id, name, kind, threshold, duration_mins, channel, enabled, description
                 FROM alert_rules WHERE id = ?1",
                params![id],
                map_alert_rule_row,
            )
            .optional()?;
        let Some(existing) = existing else {
            return Ok(None);
        };
        let enabled = patch
            .enabled
            .map(|b| if b { 1 } else { 0 })
            .unwrap_or(existing.enabled);
        let threshold = patch.threshold.unwrap_or(existing.threshold);
        let duration_mins = patch.duration_mins.unwrap_or(existing.duration_mins);
        conn.execute(
            "UPDATE alert_rules SET enabled = ?1, threshold = ?2, duration_mins = ?3 WHERE id = ?4",
            params![enabled, threshold, duration_mins, id],
        )?;
        Ok(Some(AlertRuleRow {
            enabled,
            threshold,
            duration_mins,
            ..existing
        }))
    }

    #[cfg(test)]
    pub(crate) fn insert_alert_event(&self, ev: &NewAlertEvent) -> Result<i64> {
        self.insert_alert_event_at(ev, chrono::Utc::now().timestamp_millis())
    }

    pub fn insert_alert_event_at(&self, ev: &NewAlertEvent, ts_ms: i64) -> Result<i64> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.execute(
            "INSERT INTO alert_events (ts, host_id, rule_id, target, severity, title, message, channel_used, delivered)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                ts_ms,
                ev.host_id,
                ev.rule_id,
                ev.target,
                ev.severity,
                ev.title,
                ev.message,
                ev.channel_used,
                if ev.delivered { 1 } else { 0 },
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn update_alert_event_delivery(
        &self,
        id: i64,
        channel_used: &str,
        delivered: bool,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.execute(
            "UPDATE alert_events SET channel_used = ?1, delivered = ?2 WHERE id = ?3",
            params![channel_used, if delivered { 1 } else { 0 }, id],
        )?;
        Ok(())
    }

    pub fn get_alert_event_by_id(&self, id: i64) -> Result<Option<AlertEventRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let row = conn
            .query_row(
                "SELECT id, ts, host_id, rule_id, target, severity, title, message, channel_used, delivered
                 FROM alert_events WHERE id = ?1",
                params![id],
                map_alert_event_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn get_recent_alert_events(&self, limit: i64) -> Result<Vec<AlertEventRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, ts, host_id, rule_id, target, severity, title, message, channel_used, delivered
             FROM alert_events ORDER BY ts DESC, id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit.clamp(1, 500)], map_alert_event_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn list_alert_states(&self) -> Result<Vec<AlertStateRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT rule_id, host_id, target, source, phase, level, since_ms, event_id,
                    delivered, ever_delivered, attempts, next_retry_at, force_direct, updated_at
             FROM alert_states",
        )?;
        let rows = stmt.query_map([], map_alert_state_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn upsert_alert_state(&self, row: &AlertStateRow) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.execute(
            "INSERT INTO alert_states (
               rule_id, host_id, target, source, phase, level, since_ms, event_id,
               delivered, ever_delivered, attempts, next_retry_at, force_direct, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(rule_id, host_id, target) DO UPDATE SET
               source = excluded.source,
               phase = excluded.phase,
               level = excluded.level,
               since_ms = excluded.since_ms,
               event_id = excluded.event_id,
               delivered = excluded.delivered,
               ever_delivered = excluded.ever_delivered,
               attempts = excluded.attempts,
               next_retry_at = excluded.next_retry_at,
               force_direct = excluded.force_direct,
               updated_at = excluded.updated_at",
            params![
                row.rule_id,
                row.host_id,
                row.target,
                row.source,
                row.phase,
                row.level,
                row.since_ms,
                row.event_id,
                if row.delivered { 1 } else { 0 },
                if row.ever_delivered { 1 } else { 0 },
                row.attempts as i64,
                row.next_retry_at,
                if row.force_direct { 1 } else { 0 },
                row.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn delete_alert_state(&self, rule_id: &str, host_id: &str, target: &str) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.execute(
            "DELETE FROM alert_states WHERE rule_id = ?1 AND host_id = ?2 AND target = ?3",
            params![rule_id, host_id, target],
        )?;
        Ok(())
    }

    pub fn delete_alert_states_by_rule(&self, rule_id: &str) -> Result<usize> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let n = conn.execute(
            "DELETE FROM alert_states WHERE rule_id = ?1",
            params![rule_id],
        )?;
        Ok(n)
    }

    pub fn delete_alert_states_by_host_or_source(
        &self,
        host_id: &str,
        source: &str,
    ) -> Result<usize> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let n = conn.execute(
            "DELETE FROM alert_states WHERE host_id = ?1 OR source = ?2",
            params![host_id, source],
        )?;
        Ok(n)
    }
}

fn map_alert_rule_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AlertRuleRow> {
    Ok(AlertRuleRow {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        threshold: r.get(3)?,
        duration_mins: r.get(4)?,
        channel: r.get(5)?,
        enabled: r.get(6)?,
        description: r.get(7)?,
    })
}

fn map_alert_event_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AlertEventRow> {
    Ok(AlertEventRow {
        id: r.get(0)?,
        ts: r.get(1)?,
        host_id: r.get(2)?,
        rule_id: r.get(3)?,
        target: r.get(4)?,
        severity: r.get(5)?,
        title: r.get(6)?,
        message: r.get(7)?,
        channel_used: r.get(8)?,
        delivered: r.get(9)?,
    })
}

fn map_alert_state_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AlertStateRow> {
    Ok(AlertStateRow {
        rule_id: r.get(0)?,
        host_id: r.get(1)?,
        target: r.get(2)?,
        source: r.get(3)?,
        phase: r.get(4)?,
        level: r.get(5)?,
        since_ms: r.get(6)?,
        event_id: r.get(7)?,
        delivered: r.get::<_, i64>(8)? != 0,
        ever_delivered: r.get::<_, i64>(9)? != 0,
        attempts: r.get::<_, i64>(10)?.max(0) as u32,
        next_retry_at: r.get(11)?,
        force_direct: r.get::<_, i64>(12)? != 0,
        updated_at: r.get(13)?,
    })
}
