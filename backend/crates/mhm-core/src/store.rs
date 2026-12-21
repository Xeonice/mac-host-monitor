use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::models::{
    AlertEventRow, AlertRulePatch, AlertRuleRow, CompletePairingDbInput, LatestServiceCheckRow,
    MacmonHourlyPoint, MacmonSampleInput, NewAlertEvent, PairedNodeRow, PairedNodeTelemetryDbPatch,
    PairingTokenRow, ServiceCheckHourlyInput, ServiceCheckHourlyRow, ServiceCheckRow,
};

const SCHEMA_SQL: &str = r#"
  PRAGMA journal_mode = WAL;
  PRAGMA synchronous = NORMAL;
  PRAGMA busy_timeout = 5000;

  CREATE TABLE IF NOT EXISTS macmon_samples (
    ts INTEGER NOT NULL,
    host_id TEXT NOT NULL,
    cpu_pct REAL NOT NULL,
    mem_pct REAL NOT NULL,
    mem_pressure REAL NOT NULL,
    gpu_pct REAL NOT NULL,
    cpu_temp REAL NOT NULL,
    gpu_temp REAL NOT NULL,
    fan_rpm INTEGER NOT NULL,
    sys_power REAL NOT NULL,
    chip_power REAL NOT NULL,
    disk_read_mb REAL NOT NULL,
    disk_write_mb REAL NOT NULL,
    net_in_mb REAL NOT NULL,
    net_out_mb REAL NOT NULL
  );
  CREATE INDEX IF NOT EXISTS idx_macmon_host_ts ON macmon_samples (host_id, ts);

  CREATE TABLE IF NOT EXISTS service_checks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts INTEGER NOT NULL,
    host_id TEXT NOT NULL,
    service_id TEXT NOT NULL,
    status TEXT NOT NULL,
    latency_ms INTEGER NOT NULL,
    summary TEXT NOT NULL,
    layers_json TEXT NOT NULL
  );
  CREATE INDEX IF NOT EXISTS idx_svc_checks_lookup ON service_checks (host_id, service_id, ts);

  CREATE TABLE IF NOT EXISTS service_checks_hourly (
    hour_ts INTEGER NOT NULL,
    host_id TEXT NOT NULL,
    service_id TEXT NOT NULL,
    total_count INTEGER NOT NULL DEFAULT 0,
    up_count INTEGER NOT NULL DEFAULT 0,
    warn_count INTEGER NOT NULL DEFAULT 0,
    down_count INTEGER NOT NULL DEFAULT 0,
    latency_sum INTEGER NOT NULL DEFAULT 0,
    latency_count INTEGER NOT NULL DEFAULT 0,
    latency_max INTEGER NOT NULL DEFAULT 0,
    last_incident_ts INTEGER,
    last_incident_status TEXT,
    last_incident_summary TEXT,
    last_incident_layers_json TEXT,
    PRIMARY KEY (host_id, service_id, hour_ts)
  );
  CREATE INDEX IF NOT EXISTS idx_svc_hourly_lookup ON service_checks_hourly (host_id, service_id, hour_ts);

  CREATE TABLE IF NOT EXISTS alert_rules (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    threshold REAL NOT NULL,
    duration_mins INTEGER NOT NULL,
    channel TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    description TEXT NOT NULL DEFAULT ''
  );

  CREATE TABLE IF NOT EXISTS alert_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts INTEGER NOT NULL,
    host_id TEXT NOT NULL,
    rule_id TEXT NOT NULL,
    target TEXT NOT NULL,
    severity TEXT NOT NULL,
    title TEXT NOT NULL,
    message TEXT NOT NULL,
    channel_used TEXT NOT NULL,
    delivered INTEGER NOT NULL DEFAULT 1
  );
  CREATE INDEX IF NOT EXISTS idx_alert_events_ts ON alert_events (ts DESC);

  CREATE TABLE IF NOT EXISTS macmon_samples_hourly (
    hour_ts INTEGER NOT NULL,
    host_id TEXT NOT NULL,
    samples INTEGER NOT NULL DEFAULT 0,
    cpu_sum REAL NOT NULL DEFAULT 0,
    cpu_max REAL NOT NULL DEFAULT 0,
    mem_sum REAL NOT NULL DEFAULT 0,
    mem_max REAL NOT NULL DEFAULT 0,
    mem_pressure_sum REAL NOT NULL DEFAULT 0,
    gpu_sum REAL NOT NULL DEFAULT 0,
    temp_max REAL NOT NULL DEFAULT 0,
    sys_power_sum REAL NOT NULL DEFAULT 0,
    disk_read_sum REAL NOT NULL DEFAULT 0,
    disk_write_sum REAL NOT NULL DEFAULT 0,
    net_in_sum REAL NOT NULL DEFAULT 0,
    net_out_sum REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (host_id, hour_ts)
  );
  CREATE INDEX IF NOT EXISTS idx_macmon_hourly_lookup ON macmon_samples_hourly (host_id, hour_ts);

  CREATE TABLE IF NOT EXISTS pairing_tokens (
    id TEXT PRIMARY KEY,
    token_hash TEXT NOT NULL UNIQUE,
    code_hint TEXT NOT NULL,
    hub_url TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at INTEGER,
    used_by_node_id TEXT,
    revoked_at INTEGER
  );
  CREATE INDEX IF NOT EXISTS idx_pairing_tokens_expires ON pairing_tokens (expires_at);

  CREATE TABLE IF NOT EXISTS paired_nodes (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    token_hash TEXT NOT NULL,
    chip TEXT NOT NULL DEFAULT '',
    os_version TEXT NOT NULL DEFAULT '',
    arch TEXT NOT NULL DEFAULT '',
    core_count INTEGER NOT NULL DEFAULT 0,
    memory_gb REAL NOT NULL DEFAULT 0,
    lan_ip TEXT NOT NULL DEFAULT '',
    tailscale_ip TEXT NOT NULL DEFAULT '',
    agent_version TEXT NOT NULL DEFAULT '',
    agent_commit TEXT NOT NULL DEFAULT '',
    agent_built_at TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'offline',
    last_seen_at INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    meta_json TEXT NOT NULL DEFAULT '{}'
  );
  CREATE INDEX IF NOT EXISTS idx_paired_nodes_token ON paired_nodes (token_hash);
"#;

struct DefaultRule {
    id: &'static str,
    name: &'static str,
    kind: &'static str,
    threshold: f64,
    duration_mins: i64,
    channel: &'static str,
    enabled: i64,
    description: &'static str,
}

const DEFAULT_RULES: &[DefaultRule] = &[
    DefaultRule {
        id: "core_services",
        name: "核心服务存活",
        kind: "service",
        threshold: 2.0,
        duration_mins: 1,
        channel: "hermes_with_fallback",
        enabled: 1,
        description: "连续失败 2 次（约 30–60 秒）告警，恢复后发恢复通知",
    },
    DefaultRule {
        id: "hermes_telegram",
        name: "网关通道健康（强制直发）",
        kind: "hermes",
        threshold: 2.0,
        duration_mins: 1,
        channel: "telegram_direct",
        enabled: 1,
        description: "检测到网关通道异常时绕过 Webhook 强制直发 Telegram",
    },
    DefaultRule {
        id: "cpu_high",
        name: "CPU 持续高负载",
        kind: "cpu",
        threshold: 90.0,
        duration_mins: 5,
        channel: "hermes_with_fallback",
        enabled: 1,
        description: "CPU 使用率持续高于阈值",
    },
    DefaultRule {
        id: "mem_high",
        name: "统一内存高占用",
        kind: "memory",
        threshold: 90.0,
        duration_mins: 5,
        channel: "hermes_with_fallback",
        enabled: 1,
        description: "内存使用率持续高于阈值",
    },
    DefaultRule {
        id: "temp_high",
        name: "芯片 / GPU 高温",
        kind: "temperature",
        threshold: 92.0,
        duration_mins: 5,
        channel: "hermes_with_fallback",
        enabled: 1,
        description: "CPU 或 GPU 最高温度持续高于阈值",
    },
    DefaultRule {
        id: "disk_high",
        name: "磁盘空间不足",
        kind: "disk",
        threshold: 85.0,
        duration_mins: 5,
        channel: "hermes_with_fallback",
        enabled: 1,
        description: "主磁盘占用率高于阈值",
    },
    DefaultRule {
        id: "node_offline",
        name: "子节点离线告警",
        kind: "node",
        threshold: 1.0,
        duration_mins: 2,
        channel: "hermes_with_fallback",
        enabled: 1,
        description: "已配对子 Mac 心跳超时离线时告警，重连上线后发恢复通知",
    },
];

const UPSERT_SERVICE_HOURLY_SQL: &str = r#"
  INSERT INTO service_checks_hourly (
    hour_ts, host_id, service_id,
    total_count, up_count, warn_count, down_count,
    latency_sum, latency_count, latency_max,
    last_incident_ts, last_incident_status, last_incident_summary, last_incident_layers_json
  ) VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
  ON CONFLICT(host_id, service_id, hour_ts) DO UPDATE SET
    total_count = service_checks_hourly.total_count + 1,
    up_count = service_checks_hourly.up_count + excluded.up_count,
    warn_count = service_checks_hourly.warn_count + excluded.warn_count,
    down_count = service_checks_hourly.down_count + excluded.down_count,
    latency_sum = service_checks_hourly.latency_sum + excluded.latency_sum,
    latency_count = service_checks_hourly.latency_count + excluded.latency_count,
    latency_max = MAX(service_checks_hourly.latency_max, excluded.latency_max),
    last_incident_ts = CASE
      WHEN excluded.last_incident_ts IS NOT NULL AND (
        service_checks_hourly.last_incident_status IS NULL
        OR excluded.last_incident_status = 'down'
        OR service_checks_hourly.last_incident_status != 'down'
      ) THEN excluded.last_incident_ts
      ELSE service_checks_hourly.last_incident_ts
    END,
    last_incident_status = CASE
      WHEN excluded.last_incident_ts IS NOT NULL AND (
        service_checks_hourly.last_incident_status IS NULL
        OR excluded.last_incident_status = 'down'
        OR service_checks_hourly.last_incident_status != 'down'
      ) THEN excluded.last_incident_status
      ELSE service_checks_hourly.last_incident_status
    END,
    last_incident_summary = CASE
      WHEN excluded.last_incident_ts IS NOT NULL AND (
        service_checks_hourly.last_incident_status IS NULL
        OR excluded.last_incident_status = 'down'
        OR service_checks_hourly.last_incident_status != 'down'
      ) THEN excluded.last_incident_summary
      ELSE service_checks_hourly.last_incident_summary
    END,
    last_incident_layers_json = CASE
      WHEN excluded.last_incident_ts IS NOT NULL AND (
        service_checks_hourly.last_incident_status IS NULL
        OR excluded.last_incident_status = 'down'
        OR service_checks_hourly.last_incident_status != 'down'
      ) THEN excluded.last_incident_layers_json
      ELSE service_checks_hourly.last_incident_layers_json
    END
"#;

#[derive(Clone)]
pub struct MonitorStore {
    conn: Arc<Mutex<Connection>>,
}

fn round_to(val: f64, places: i32) -> f64 {
    let factor = 10_f64.powi(places);
    (val * factor).round() / factor
}

impl MonitorStore {
    pub fn open(data_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("failed to create data dir {}", data_dir.display()))?;
        let db_path = data_dir.join("monitor.db");
        let conn = Connection::open(&db_path)
            .with_context(|| format!("failed to open SQLite DB {}", db_path.display()))?;
        conn.execute_batch(SCHEMA_SQL)
            .context("failed to initialize SQLite schema")?;

        {
            let mut stmt = conn.prepare(
                "INSERT OR IGNORE INTO alert_rules (id, name, kind, threshold, duration_mins, channel, enabled, description)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for r in DEFAULT_RULES {
                stmt.execute(params![
                    r.id,
                    r.name,
                    r.kind,
                    r.threshold,
                    r.duration_mins,
                    r.channel,
                    r.enabled,
                    r.description
                ])?;
            }
        }

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.backfill_service_checks_hourly()?;
        Ok(store)
    }

    fn backfill_service_checks_hourly(&self) -> Result<()> {
        let mut conn = self.conn.lock().expect("monitor db mutex poisoned");
        let existing: i64 =
            conn.query_row("SELECT COUNT(*) FROM service_checks_hourly", [], |r| {
                r.get(0)
            })?;
        if existing > 0 {
            return Ok(());
        }
        let rows: Vec<ServiceCheckHourlyInput> = {
            let mut stmt = conn.prepare(
                "SELECT ts, host_id, service_id, status, latency_ms, summary, layers_json
                 FROM service_checks ORDER BY ts ASC",
            )?;
            let mapped = stmt.query_map([], |r| {
                Ok(ServiceCheckHourlyInput {
                    ts: r.get(0)?,
                    host_id: r.get(1)?,
                    service_id: r.get(2)?,
                    status: r.get(3)?,
                    latency_ms: r.get(4)?,
                    summary: r.get(5)?,
                    layers_json: r.get(6)?,
                })
            })?;
            mapped.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if rows.is_empty() {
            return Ok(());
        }
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(UPSERT_SERVICE_HOURLY_SQL)?;
            for row in &rows {
                exec_service_hourly_stmt(&mut stmt, row)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_alert_rules(&self) -> Result<Vec<AlertRuleRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, name, kind, threshold, duration_mins, channel, enabled, description
             FROM alert_rules ORDER BY rowid ASC",
        )?;
        let rows = stmt.query_map([], |r| {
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
        })?;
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
                |r| {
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
                },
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

    pub fn record_service_check_hourly(&self, row: &ServiceCheckHourlyInput) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(UPSERT_SERVICE_HOURLY_SQL)?;
        exec_service_hourly_stmt(&mut stmt, row)?;
        Ok(())
    }

    pub fn record_macmon_sample(&self, row: &MacmonSampleInput) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.execute(
            "INSERT INTO macmon_samples (
               ts, host_id, cpu_pct, mem_pct, mem_pressure, gpu_pct,
               cpu_temp, gpu_temp, fan_rpm, sys_power, chip_power,
               disk_read_mb, disk_write_mb, net_in_mb, net_out_mb
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                row.ts,
                row.host_id,
                round_to(row.cpu_pct, 2),
                round_to(row.mem_pct, 2),
                round_to(row.mem_pressure, 2),
                round_to(row.gpu_pct, 2),
                round_to(row.cpu_temp, 2),
                round_to(row.gpu_temp, 2),
                row.fan_rpm,
                round_to(row.sys_power, 2),
                round_to(row.chip_power, 2),
                round_to(row.disk_read_mb, 3),
                round_to(row.disk_write_mb, 3),
                round_to(row.net_in_mb, 3),
                round_to(row.net_out_mb, 3),
            ],
        )?;
        let hour_ts = (row.ts / 3_600_000) * 3_600_000;
        let max_temp = row.cpu_temp.max(row.gpu_temp);
        conn.execute(
            "INSERT INTO macmon_samples_hourly (
               hour_ts, host_id, samples,
               cpu_sum, cpu_max, mem_sum, mem_max, mem_pressure_sum,
               gpu_sum, temp_max, sys_power_sum,
               disk_read_sum, disk_write_sum, net_in_sum, net_out_sum
             ) VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(host_id, hour_ts) DO UPDATE SET
               samples = macmon_samples_hourly.samples + 1,
               cpu_sum = macmon_samples_hourly.cpu_sum + excluded.cpu_sum,
               cpu_max = MAX(macmon_samples_hourly.cpu_max, excluded.cpu_max),
               mem_sum = macmon_samples_hourly.mem_sum + excluded.mem_sum,
               mem_max = MAX(macmon_samples_hourly.mem_max, excluded.mem_max),
               mem_pressure_sum = macmon_samples_hourly.mem_pressure_sum + excluded.mem_pressure_sum,
               gpu_sum = macmon_samples_hourly.gpu_sum + excluded.gpu_sum,
               temp_max = MAX(macmon_samples_hourly.temp_max, excluded.temp_max),
               sys_power_sum = macmon_samples_hourly.sys_power_sum + excluded.sys_power_sum,
               disk_read_sum = macmon_samples_hourly.disk_read_sum + excluded.disk_read_sum,
               disk_write_sum = macmon_samples_hourly.disk_write_sum + excluded.disk_write_sum,
               net_in_sum = macmon_samples_hourly.net_in_sum + excluded.net_in_sum,
               net_out_sum = macmon_samples_hourly.net_out_sum + excluded.net_out_sum",
            params![
                hour_ts,
                row.host_id,
                row.cpu_pct,
                row.cpu_pct,
                row.mem_pct,
                row.mem_pct,
                row.mem_pressure,
                row.gpu_pct,
                max_temp,
                row.sys_power,
                row.disk_read_mb,
                row.disk_write_mb,
                row.net_in_mb,
                row.net_out_mb,
            ],
        )?;
        Ok(())
    }

    pub fn get_macmon_hourly_history(
        &self,
        host_id: &str,
        since_ts: i64,
    ) -> Result<Vec<MacmonHourlyPoint>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT hour_ts, host_id, samples, cpu_sum, mem_sum, mem_pressure_sum,
                    gpu_sum, temp_max, sys_power_sum, disk_read_sum, disk_write_sum,
                    net_in_sum, net_out_sum
             FROM macmon_samples_hourly
             WHERE host_id = ?1 AND hour_ts >= ?2
             ORDER BY hour_ts ASC",
        )?;
        let rows = stmt.query_map(params![host_id, since_ts], |r| {
            let samples: f64 = r.get::<_, i64>(2)?.max(1) as f64;
            let temp_max: f64 = r.get(7)?;
            Ok(MacmonHourlyPoint {
                ts: r.get(0)?,
                host_id: r.get(1)?,
                cpu_pct: round_to(r.get::<_, f64>(3)? / samples, 2),
                mem_pct: round_to(r.get::<_, f64>(4)? / samples, 2),
                mem_pressure: round_to(r.get::<_, f64>(5)? / samples, 1),
                gpu_pct: round_to(r.get::<_, f64>(6)? / samples, 2),
                cpu_temp: round_to(temp_max, 1),
                gpu_temp: round_to(temp_max, 1),
                fan_rpm: 0,
                sys_power: round_to(r.get::<_, f64>(8)? / samples, 2),
                chip_power: 0.0,
                disk_read_mb: round_to(r.get::<_, f64>(9)? / samples, 2),
                disk_write_mb: round_to(r.get::<_, f64>(10)? / samples, 2),
                net_in_mb: round_to(r.get::<_, f64>(11)? / samples, 2),
                net_out_mb: round_to(r.get::<_, f64>(12)? / samples, 2),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_macmon_raw_samples(
        &self,
        host_id: &str,
        since_ts: i64,
    ) -> Result<Vec<MacmonHourlyPoint>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT ts, host_id, cpu_pct, mem_pct, mem_pressure, gpu_pct,
                    cpu_temp, gpu_temp, fan_rpm, sys_power, chip_power,
                    disk_read_mb, disk_write_mb, net_in_mb, net_out_mb
             FROM macmon_samples
             WHERE host_id = ?1 AND ts >= ?2
             ORDER BY ts ASC",
        )?;
        let rows = stmt.query_map(params![host_id, since_ts], |r| {
            Ok(MacmonHourlyPoint {
                ts: r.get(0)?,
                host_id: r.get(1)?,
                cpu_pct: r.get(2)?,
                mem_pct: r.get(3)?,
                mem_pressure: r.get(4)?,
                gpu_pct: r.get(5)?,
                cpu_temp: r.get(6)?,
                gpu_temp: r.get(7)?,
                fan_rpm: r.get(8)?,
                sys_power: r.get(9)?,
                chip_power: r.get(10)?,
                disk_read_mb: r.get(11)?,
                disk_write_mb: r.get(12)?,
                net_in_mb: r.get(13)?,
                net_out_mb: r.get(14)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_latest_macmon_sample(&self, host_id: &str) -> Result<Option<MacmonHourlyPoint>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let map_row = |r: &rusqlite::Row<'_>| {
            Ok(MacmonHourlyPoint {
                ts: r.get(0)?,
                host_id: r.get(1)?,
                cpu_pct: r.get(2)?,
                mem_pct: r.get(3)?,
                mem_pressure: r.get(4)?,
                gpu_pct: r.get(5)?,
                cpu_temp: r.get(6)?,
                gpu_temp: r.get(7)?,
                fan_rpm: r.get(8)?,
                sys_power: r.get(9)?,
                chip_power: r.get(10)?,
                disk_read_mb: r.get(11)?,
                disk_write_mb: r.get(12)?,
                net_in_mb: r.get(13)?,
                net_out_mb: r.get(14)?,
            })
        };
        let row = conn
            .query_row(
                "SELECT ts, host_id, cpu_pct, mem_pct, mem_pressure, gpu_pct,
                        cpu_temp, gpu_temp, fan_rpm, sys_power, chip_power,
                        disk_read_mb, disk_write_mb, net_in_mb, net_out_mb
                 FROM macmon_samples
                 WHERE host_id = ?1
                 ORDER BY ts DESC LIMIT 1",
                params![host_id],
                map_row,
            )
            .optional()?;
        if row.is_some() {
            return Ok(row);
        }
        let any_row = conn
            .query_row(
                "SELECT ts, host_id, cpu_pct, mem_pct, mem_pressure, gpu_pct,
                        cpu_temp, gpu_temp, fan_rpm, sys_power, chip_power,
                        disk_read_mb, disk_write_mb, net_in_mb, net_out_mb
                 FROM macmon_samples
                 ORDER BY ts DESC LIMIT 1",
                [],
                map_row,
            )
            .optional()?;
        Ok(any_row)
    }

    pub fn prune_old_data(&self) -> Result<()> {
        let now = Utc::now().timestamp_millis();
        let cutoff_7d = now - 7 * 24 * 3_600 * 1_000;
        let cutoff_30d = now - 30 * 24 * 3_600 * 1_000;
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.execute(
            "DELETE FROM macmon_samples WHERE ts < ?1",
            params![cutoff_7d],
        )?;
        conn.execute(
            "DELETE FROM macmon_samples_hourly WHERE hour_ts < ?1",
            params![cutoff_30d],
        )?;
        conn.execute(
            "DELETE FROM service_checks WHERE ts < ?1",
            params![cutoff_7d],
        )?;
        conn.execute(
            "DELETE FROM service_checks_hourly WHERE hour_ts < ?1",
            params![cutoff_30d],
        )?;
        conn.execute(
            "DELETE FROM alert_events WHERE ts < ?1",
            params![cutoff_30d],
        )?;
        conn.execute(
            "DELETE FROM pairing_tokens WHERE expires_at < ?1",
            params![cutoff_7d],
        )?;
        Ok(())
    }

    pub fn list_paired_nodes(&self) -> Result<Vec<PairedNodeRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, name, token_hash, chip, os_version, arch, core_count, memory_gb,
                    lan_ip, tailscale_ip, agent_version, agent_commit, agent_built_at,
                    status, last_seen_at, created_at, meta_json
             FROM paired_nodes ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], map_paired_node_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_paired_node_by_token_hash(&self, token_hash: &str) -> Result<Option<PairedNodeRow>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let row = conn
            .query_row(
                "SELECT id, name, token_hash, chip, os_version, arch, core_count, memory_gb,
                        lan_ip, tailscale_ip, agent_version, agent_commit, agent_built_at,
                        status, last_seen_at, created_at, meta_json
                 FROM paired_nodes WHERE token_hash = ?1",
                params![token_hash],
                map_paired_node_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_active_pairing_tokens(&self) -> Result<Vec<PairingTokenRow>> {
        let now = Utc::now().timestamp_millis();
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, code_hint, hub_url, created_at, expires_at
             FROM pairing_tokens
             WHERE used_at IS NULL AND revoked_at IS NULL AND expires_at > ?1
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![now], |r| {
            Ok(PairingTokenRow {
                id: r.get(0)?,
                code_hint: r.get(1)?,
                hub_url: r.get(2)?,
                created_at: r.get(3)?,
                expires_at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn insert_pairing_token(
        &self,
        id: &str,
        token_hash: &str,
        code_hint: &str,
        hub_url: &str,
        created_at: i64,
        expires_at: i64,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.execute(
            "INSERT INTO pairing_tokens (id, token_hash, code_hint, hub_url, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, token_hash, code_hint, hub_url, created_at, expires_at],
        )?;
        Ok(())
    }

    pub fn list_active_pairing_token_hashes(&self, now_ms: i64) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, token_hash
             FROM pairing_tokens
             WHERE used_at IS NULL AND revoked_at IS NULL AND expires_at > ?1",
        )?;
        let rows = stmt.query_map(params![now_ms], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn revoke_pairing_token(&self, id: &str, now_ms: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let changes = conn.execute(
            "UPDATE pairing_tokens SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
            params![now_ms, id],
        )?;
        Ok(changes > 0)
    }

    pub fn complete_pairing_tx(&self, input: &CompletePairingDbInput) -> Result<String> {
        let mut conn = self.conn.lock().expect("monitor db mutex poisoned");
        let tx = conn.transaction()?;

        let existing_id: Option<String> = tx
            .query_row(
                "SELECT id FROM paired_nodes WHERE lower(name) = lower(?1)",
                params![input.node_name],
                |r| r.get(0),
            )
            .optional()?;
        let node_id = existing_id
            .clone()
            .unwrap_or_else(|| input.default_node_id.clone());

        let consumed = tx.execute(
            "UPDATE pairing_tokens
             SET used_at = ?1, used_by_node_id = ?2
             WHERE id = ?3 AND used_at IS NULL AND revoked_at IS NULL",
            params![input.now_ms, node_id, input.token_row_id],
        )?;
        if consumed == 0 {
            return Err(anyhow::anyhow!("Pairing token has already been used"));
        }

        if existing_id.is_some() {
            tx.execute(
                "UPDATE paired_nodes SET
                   name = ?1, token_hash = ?2, chip = ?3, os_version = ?4, arch = ?5,
                   core_count = ?6, memory_gb = ?7, lan_ip = ?8, tailscale_ip = ?9,
                   agent_version = ?10, agent_commit = ?11, agent_built_at = ?12,
                   status = 'online', last_seen_at = ?13
                 WHERE id = ?14",
                params![
                    input.node_name,
                    input.node_token_hash,
                    input.chip,
                    input.os_version,
                    input.arch,
                    input.core_count,
                    input.memory_gb,
                    input.lan_ip,
                    input.tailscale_ip,
                    input.agent_version,
                    input.agent_commit,
                    input.agent_built_at,
                    input.now_ms,
                    node_id,
                ],
            )?;
        } else {
            tx.execute(
                "INSERT INTO paired_nodes (
                   id, name, token_hash, chip, os_version, arch, core_count, memory_gb,
                   lan_ip, tailscale_ip, agent_version, agent_commit, agent_built_at,
                   status, last_seen_at, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'online', ?14, ?14)",
                params![
                    node_id,
                    input.node_name,
                    input.node_token_hash,
                    input.chip,
                    input.os_version,
                    input.arch,
                    input.core_count,
                    input.memory_gb,
                    input.lan_ip,
                    input.tailscale_ip,
                    input.agent_version,
                    input.agent_commit,
                    input.agent_built_at,
                    input.now_ms,
                ],
            )?;
        }
        tx.commit()?;
        Ok(node_id)
    }

    pub fn update_paired_node_telemetry(
        &self,
        node_id: &str,
        patch: &PairedNodeTelemetryDbPatch,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.execute(
            "UPDATE paired_nodes SET
               chip = ?1, os_version = ?2, arch = ?3, core_count = ?4, memory_gb = ?5,
               lan_ip = ?6, tailscale_ip = ?7, agent_version = ?8, agent_commit = ?9, agent_built_at = ?10,
               status = 'online', last_seen_at = ?11
             WHERE id = ?12",
            params![
                patch.chip,
                patch.os_version,
                patch.arch,
                patch.core_count,
                patch.memory_gb,
                patch.lan_ip,
                patch.tailscale_ip,
                patch.agent_version,
                patch.agent_commit,
                patch.agent_built_at,
                patch.last_seen_at,
                node_id,
            ],
        )?;
        Ok(())
    }

    pub fn mark_paired_node_offline(&self, node_id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let changes = conn.execute(
            "UPDATE paired_nodes SET status = 'offline' WHERE id = ?1 AND status = 'online'",
            params![node_id],
        )?;
        Ok(changes > 0)
    }

    pub fn update_paired_node_token_hash(&self, node_id: &str, next_hash: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let changes = conn.execute(
            "UPDATE paired_nodes SET token_hash = ?1 WHERE id = ?2",
            params![next_hash, node_id],
        )?;
        Ok(changes > 0)
    }

    pub fn delete_paired_node(&self, node_id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let changes = conn.execute("DELETE FROM paired_nodes WHERE id = ?1", params![node_id])?;
        Ok(changes > 0)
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

fn map_paired_node_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PairedNodeRow> {
    Ok(PairedNodeRow {
        id: r.get(0)?,
        name: r.get(1)?,
        token_hash: r.get(2)?,
        chip: r.get(3)?,
        os_version: r.get(4)?,
        arch: r.get(5)?,
        core_count: r.get(6)?,
        memory_gb: r.get(7)?,
        lan_ip: r.get(8)?,
        tailscale_ip: r.get(9)?,
        agent_version: r.get(10)?,
        agent_commit: r.get(11)?,
        agent_built_at: r.get(12)?,
        status: r.get(13)?,
        last_seen_at: r.get(14)?,
        created_at: r.get(15)?,
        meta_json: r.get(16)?,
    })
}

fn exec_service_hourly_stmt(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initializes_schema_rules_rollups_and_prunes() {
        let dir = tempfile::tempdir().unwrap();
        let store = MonitorStore::open(dir.path()).unwrap();

        let rules = store.get_alert_rules().unwrap();
        assert_eq!(rules.len(), 7);
        assert!(rules.iter().any(|r| r.id == "node_offline"));

        let patched = store
            .update_alert_rule(
                "cpu_high",
                &AlertRulePatch {
                    enabled: Some(false),
                    threshold: Some(88.0),
                    duration_mins: Some(10),
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(patched.enabled, 0);
        assert_eq!(patched.threshold, 88.0);
        assert_eq!(patched.duration_mins, 10);

        let now = Utc::now().timestamp_millis();
        store
            .record_macmon_sample(&MacmonSampleInput {
                ts: now,
                host_id: "mac-mini-hub".into(),
                cpu_pct: 20.0,
                mem_pct: 60.0,
                mem_pressure: 40.0,
                gpu_pct: 12.0,
                cpu_temp: 55.0,
                gpu_temp: 60.0,
                fan_rpm: 1100,
                sys_power: 22.0,
                chip_power: 10.0,
                disk_read_mb: 1.5,
                disk_write_mb: 0.5,
                net_in_mb: 2.0,
                net_out_mb: 1.0,
            })
            .unwrap();
        store
            .record_macmon_sample(&MacmonSampleInput {
                ts: now + 1000,
                host_id: "mac-mini-hub".into(),
                cpu_pct: 40.0,
                mem_pct: 64.0,
                mem_pressure: 44.0,
                gpu_pct: 18.0,
                cpu_temp: 62.0,
                gpu_temp: 68.0,
                fan_rpm: 1200,
                sys_power: 26.0,
                chip_power: 12.0,
                disk_read_mb: 2.5,
                disk_write_mb: 1.5,
                net_in_mb: 4.0,
                net_out_mb: 2.0,
            })
            .unwrap();

        let hourly = store
            .get_macmon_hourly_history("mac-mini-hub", now - 7_200_000)
            .unwrap();
        assert_eq!(hourly.len(), 1);
        assert_eq!(hourly[0].cpu_pct, 30.0);
        assert_eq!(hourly[0].cpu_temp, 68.0);

        store
            .record_service_check_hourly(&ServiceCheckHourlyInput {
                ts: now,
                host_id: "mac-mini-hub".into(),
                service_id: "api".into(),
                status: "down".into(),
                latency_ms: 120,
                summary: "HTTP 500".into(),
                layers_json: "[]".into(),
            })
            .unwrap();

        store
            .insert_alert_event(&NewAlertEvent {
                host_id: "mac-mini-hub".into(),
                rule_id: "core_services".into(),
                target: "api".into(),
                severity: "alert".into(),
                title: "api down".into(),
                message: "HTTP 500".into(),
                channel_used: "telegram_direct".into(),
                delivered: true,
            })
            .unwrap();
        assert_eq!(store.get_recent_alert_events(10).unwrap().len(), 1);

        // Old data pruning should keep recent rows intact
        store.prune_old_data().unwrap();
        assert_eq!(store.get_recent_alert_events(10).unwrap().len(), 1);
    }
}
