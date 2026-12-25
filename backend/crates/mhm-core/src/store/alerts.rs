use anyhow::Result;
use chrono::Utc;
use rusqlite::{params, OptionalExtension};

use super::MonitorStore;
use crate::models::{AlertEventRow, AlertRulePatch, AlertRuleRow, NewAlertEvent};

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

    pub fn insert_alert_event(&self, ev: &NewAlertEvent) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.execute(
            "INSERT INTO alert_events (ts, host_id, rule_id, target, severity, title, message, channel_used, delivered)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                Utc::now().timestamp_millis(),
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
        Ok(())
    }

    pub fn get_recent_alert_events(&self, limit: i64) -> Result<Vec<AlertEventRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, ts, host_id, rule_id, target, severity, title, message, channel_used, delivered
             FROM alert_events ORDER BY ts DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit.clamp(1, 500)], |r| {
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
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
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
