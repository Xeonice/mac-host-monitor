mod alerts;
mod nodes;
mod samples;
mod service_checks;

use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::models::ServiceCheckHourlyInput;
use service_checks::exec_service_hourly_stmt;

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

  CREATE TABLE IF NOT EXISTS monitor_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
  );

  CREATE TABLE IF NOT EXISTS alert_states (
    rule_id TEXT NOT NULL,
    host_id TEXT NOT NULL,
    target TEXT NOT NULL,
    source TEXT NOT NULL,
    phase TEXT NOT NULL,
    level TEXT NOT NULL,
    since_ms INTEGER NOT NULL,
    event_id INTEGER NOT NULL,
    delivered INTEGER NOT NULL DEFAULT 0,
    ever_delivered INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at INTEGER,
    force_direct INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (rule_id, host_id, target)
  );
  CREATE INDEX IF NOT EXISTS idx_alert_states_retry ON alert_states (next_retry_at);
  CREATE INDEX IF NOT EXISTS idx_alert_states_source ON alert_states (source);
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
        threshold: 85.0,
        duration_mins: 5,
        channel: "hermes_with_fallback",
        enabled: 1,
        description: "CPU 与 GPU 平均温度中较高的一个持续高于阈值",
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

macro_rules! service_hourly_incident_column_sql {
    ($col:literal) => {
        concat!(
            $col,
            " = CASE WHEN excluded.last_incident_ts IS NOT NULL AND (",
            " service_checks_hourly.last_incident_status IS NULL",
            " OR (excluded.last_incident_status = 'down' AND service_checks_hourly.last_incident_status != 'down')",
            " OR ((excluded.last_incident_status = 'down') = (service_checks_hourly.last_incident_status = 'down')",
            " AND excluded.last_incident_ts >= COALESCE(service_checks_hourly.last_incident_ts, 0))",
            " ) THEN excluded.",
            $col,
            " ELSE service_checks_hourly.",
            $col,
            " END"
        )
    };
}

macro_rules! service_hourly_on_conflict_sql {
    () => {
        concat!(
            r#"
  ON CONFLICT(host_id, service_id, hour_ts) DO UPDATE SET
    total_count = service_checks_hourly.total_count + excluded.total_count,
    up_count = service_checks_hourly.up_count + excluded.up_count,
    warn_count = service_checks_hourly.warn_count + excluded.warn_count,
    down_count = service_checks_hourly.down_count + excluded.down_count,
    latency_sum = service_checks_hourly.latency_sum + excluded.latency_sum,
    latency_count = service_checks_hourly.latency_count + excluded.latency_count,
    latency_max = MAX(service_checks_hourly.latency_max, excluded.latency_max),
    "#,
            service_hourly_incident_column_sql!("last_incident_ts"),
            ",\n    ",
            service_hourly_incident_column_sql!("last_incident_status"),
            ",\n    ",
            service_hourly_incident_column_sql!("last_incident_summary"),
            ",\n    ",
            service_hourly_incident_column_sql!("last_incident_layers_json"),
            "\n"
        )
    };
}

macro_rules! macmon_hourly_on_conflict_sql {
    () => {
        r#"
  ON CONFLICT(host_id, hour_ts) DO UPDATE SET
    samples = macmon_samples_hourly.samples + excluded.samples,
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
    net_out_sum = macmon_samples_hourly.net_out_sum + excluded.net_out_sum
"#
    };
}

const UPSERT_SERVICE_HOURLY_SQL: &str = concat!(
    r#"
  INSERT INTO service_checks_hourly (
    hour_ts, host_id, service_id,
    total_count, up_count, warn_count, down_count,
    latency_sum, latency_count, latency_max,
    last_incident_ts, last_incident_status, last_incident_summary, last_incident_layers_json
  ) VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
"#,
    service_hourly_on_conflict_sql!()
);

const MERGE_RENAME_SERVICE_HOURLY_SQL: &str = concat!(
    r#"
  INSERT INTO service_checks_hourly (
    hour_ts, host_id, service_id,
    total_count, up_count, warn_count, down_count,
    latency_sum, latency_count, latency_max,
    last_incident_ts, last_incident_status, last_incident_summary, last_incident_layers_json
  )
  SELECT
    hour_ts, ?2, service_id,
    total_count, up_count, warn_count, down_count,
    latency_sum, latency_count, latency_max,
    last_incident_ts, last_incident_status, last_incident_summary, last_incident_layers_json
  FROM service_checks_hourly
  WHERE host_id = ?1
"#,
    service_hourly_on_conflict_sql!()
);

const UPSERT_MACMON_HOURLY_SQL: &str = concat!(
    r#"
  INSERT INTO macmon_samples_hourly (
    hour_ts, host_id, samples,
    cpu_sum, cpu_max, mem_sum, mem_max, mem_pressure_sum,
    gpu_sum, temp_max, sys_power_sum,
    disk_read_sum, disk_write_sum, net_in_sum, net_out_sum
  ) VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
"#,
    macmon_hourly_on_conflict_sql!()
);

const MERGE_RENAME_MACMON_HOURLY_SQL: &str = concat!(
    r#"
  INSERT INTO macmon_samples_hourly (
    hour_ts, host_id, samples,
    cpu_sum, cpu_max, mem_sum, mem_max, mem_pressure_sum,
    gpu_sum, temp_max, sys_power_sum,
    disk_read_sum, disk_write_sum, net_in_sum, net_out_sum
  )
  SELECT
    hour_ts, ?2, samples,
    cpu_sum, cpu_max, mem_sum, mem_max, mem_pressure_sum,
    gpu_sum, temp_max, sys_power_sum,
    disk_read_sum, disk_write_sum, net_in_sum, net_out_sum
  FROM macmon_samples_hourly
  WHERE host_id = ?1
"#,
    macmon_hourly_on_conflict_sql!()
);

#[derive(Clone)]
pub struct MonitorStore {
    pub(super) conn: Arc<Mutex<Connection>>,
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
        store.migrate_temp_high_default_once()?;
        store.backfill_service_checks_hourly()?;
        Ok(store)
    }

    fn migrate_temp_high_default_once(&self) -> Result<()> {
        const META_KEY: &str = "migration_temp_high_default_85";
        const OLD_DESC: &str = "CPU 或 GPU 最高温度持续高于阈值";
        const NEW_DESC: &str = "CPU 与 GPU 平均温度中较高的一个持续高于阈值";

        let mut conn = self.conn.lock().expect("monitor db mutex poisoned");
        let already: Option<String> = rusqlite::OptionalExtension::optional(conn.query_row(
            "SELECT value FROM monitor_meta WHERE key = ?1",
            params![META_KEY],
            |r| r.get(0),
        ))?;
        if already.is_some() {
            return Ok(());
        }

        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE alert_rules SET threshold = 85.0 WHERE id = 'temp_high' AND threshold = 92.0 AND duration_mins = 5",
            [],
        )?;
        tx.execute(
            "UPDATE alert_rules SET description = ?1 WHERE id = 'temp_high' AND description = ?2",
            params![NEW_DESC, OLD_DESC],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO monitor_meta (key, value) VALUES (?1, '1')",
            params![META_KEY],
        )?;
        tx.commit()?;
        Ok(())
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

    pub fn user_version(&self) -> Result<i64> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Ok(version)
    }

    pub fn set_user_version(&self, version: i64) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.pragma_update(None, "user_version", version)?;
        Ok(())
    }

    pub fn rename_host(&self, from: &str, to: &str) -> Result<usize> {
        if from.trim().is_empty() || to.trim().is_empty() {
            return Err(anyhow::anyhow!("host_id must not be empty"));
        }
        if from == to {
            return Ok(0);
        }
        let mut conn = self.conn.lock().expect("monitor db mutex poisoned");
        let tx = conn.transaction()?;

        let mut affected = 0usize;
        affected += tx.execute(
            "UPDATE macmon_samples SET host_id = ?2 WHERE host_id = ?1",
            params![from, to],
        )?;
        affected += tx.execute(
            "UPDATE service_checks SET host_id = ?2 WHERE host_id = ?1",
            params![from, to],
        )?;
        affected += tx.execute(
            "UPDATE alert_events SET host_id = ?2 WHERE host_id = ?1",
            params![from, to],
        )?;

        tx.execute(MERGE_RENAME_MACMON_HOURLY_SQL, params![from, to])?;
        affected += tx.execute(
            "DELETE FROM macmon_samples_hourly WHERE host_id = ?1",
            params![from],
        )?;

        tx.execute(MERGE_RENAME_SERVICE_HOURLY_SQL, params![from, to])?;
        affected += tx.execute(
            "DELETE FROM service_checks_hourly WHERE host_id = ?1",
            params![from],
        )?;

        tx.execute(
            "INSERT OR REPLACE INTO alert_states (
               rule_id, host_id, target, source, phase, level, since_ms, event_id,
               delivered, ever_delivered, attempts, next_retry_at, force_direct, updated_at
             )
             SELECT
               rule_id, ?2, target, source, phase, level, since_ms, event_id,
               delivered, ever_delivered, attempts, next_retry_at, force_direct, updated_at
             FROM alert_states
             WHERE host_id = ?1",
            params![from, to],
        )?;
        affected += tx.execute("DELETE FROM alert_states WHERE host_id = ?1", params![from])?;

        tx.commit()?;
        Ok(affected)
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AlertRulePatch, MacmonSampleRecord, NewAlertEvent};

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
            .record_macmon_sample(&MacmonSampleRecord {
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
            .record_macmon_sample(&MacmonSampleRecord {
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
            .record_service_check(&ServiceCheckHourlyInput {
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

    #[test]
    fn rename_host_migrates_all_tables_and_merges_hourly_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let store = MonitorStore::open(dir.path()).unwrap();
        let hour = (Utc::now().timestamp_millis() / 3_600_000) * 3_600_000;

        // Seed colliding hour + non-colliding hour for macmon_samples & macmon_samples_hourly
        store
            .record_macmon_sample(&MacmonSampleRecord {
                ts: hour + 1_000,
                host_id: "old-host".into(),
                cpu_pct: 20.0,
                mem_pct: 50.0,
                mem_pressure: 30.0,
                gpu_pct: 10.0,
                cpu_temp: 70.0,
                gpu_temp: 60.0,
                fan_rpm: 1000,
                sys_power: 20.0,
                chip_power: 10.0,
                disk_read_mb: 2.0,
                disk_write_mb: 4.0,
                net_in_mb: 6.0,
                net_out_mb: 8.0,
            })
            .unwrap();
        store
            .record_macmon_sample(&MacmonSampleRecord {
                ts: hour + 2_000,
                host_id: "new-host".into(),
                cpu_pct: 40.0,
                mem_pct: 70.0,
                mem_pressure: 50.0,
                gpu_pct: 30.0,
                cpu_temp: 55.0,
                gpu_temp: 65.0,
                fan_rpm: 1200,
                sys_power: 30.0,
                chip_power: 15.0,
                disk_read_mb: 4.0,
                disk_write_mb: 6.0,
                net_in_mb: 8.0,
                net_out_mb: 10.0,
            })
            .unwrap();
        store
            .record_macmon_sample(&MacmonSampleRecord {
                ts: hour - 3_600_000 + 1_000,
                host_id: "old-host".into(),
                cpu_pct: 15.0,
                mem_pct: 45.0,
                mem_pressure: 20.0,
                gpu_pct: 5.0,
                cpu_temp: 50.0,
                gpu_temp: 52.0,
                fan_rpm: 900,
                sys_power: 18.0,
                chip_power: 9.0,
                disk_read_mb: 1.0,
                disk_write_mb: 1.0,
                net_in_mb: 1.0,
                net_out_mb: 1.0,
            })
            .unwrap();

        // Seed colliding hour for service_checks & service_checks_hourly:
        // old-host has 'down' (more severe), new-host has 'warn' (newer ts, less severe)
        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: hour + 1_000,
                host_id: "old-host".into(),
                service_id: "api".into(),
                status: "down".into(),
                latency_ms: 250,
                summary: "old down".into(),
                layers_json: r#"[{"state":"down"}]"#.into(),
            })
            .unwrap();
        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: hour + 5_000,
                host_id: "new-host".into(),
                service_id: "api".into(),
                status: "warn".into(),
                latency_ms: 120,
                summary: "new warn".into(),
                layers_json: r#"[{"state":"warn"}]"#.into(),
            })
            .unwrap();
        store
            .record_service_check(&ServiceCheckHourlyInput {
                ts: hour + 6_000,
                host_id: "new-host".into(),
                service_id: "api".into(),
                status: "up".into(),
                latency_ms: 30,
                summary: "ok".into(),
                layers_json: "[]".into(),
            })
            .unwrap();

        // Seed alert_events
        store
            .insert_alert_event(&NewAlertEvent {
                host_id: "old-host".into(),
                rule_id: "core_services".into(),
                target: "api".into(),
                severity: "alert".into(),
                title: "api down".into(),
                message: "down".into(),
                channel_used: "telegram_direct".into(),
                delivered: true,
            })
            .unwrap();

        let affected = store.rename_host("old-host", "new-host").unwrap();
        // 2 macmon_samples + 1 service_checks + 1 alert_events + 2 macmon_samples_hourly + 1 service_checks_hourly
        assert_eq!(affected, 7);

        // No rows remain under old-host
        assert!(store
            .get_macmon_raw_samples("old-host", hour - 7_200_000)
            .unwrap()
            .is_empty());
        assert!(store
            .get_macmon_hourly_history("old-host", hour - 7_200_000)
            .unwrap()
            .is_empty());
        assert!(store
            .query_service_checks("old-host", "api", hour - 3_600_000, hour + 3_600_000)
            .unwrap()
            .is_empty());
        assert!(store
            .query_service_checks_hourly("old-host", "api", hour - 3_600_000, hour + 3_600_000)
            .unwrap()
            .is_empty());

        // Merged macmon hourly history under new-host
        let mac_hourly = store
            .get_macmon_hourly_history("new-host", hour - 7_200_000)
            .unwrap();
        assert_eq!(mac_hourly.len(), 2);
        assert_eq!(mac_hourly[0].ts, hour - 3_600_000);
        assert_eq!(mac_hourly[0].cpu_pct, 15.0);
        assert_eq!(mac_hourly[1].ts, hour);
        assert_eq!(mac_hourly[1].cpu_pct, 30.0); // (20 + 40) / 2
        assert_eq!(mac_hourly[1].mem_pct, 60.0); // (50 + 70) / 2
        assert_eq!(mac_hourly[1].cpu_temp, 70.0); // max(70, 65)

        // Raw macmon samples all moved
        let mac_raw = store
            .get_macmon_raw_samples("new-host", hour - 7_200_000)
            .unwrap();
        assert_eq!(mac_raw.len(), 3);

        // Merged service_checks_hourly under new-host
        let svc_hourly = store
            .query_service_checks_hourly("new-host", "api", hour - 3_600_000, hour + 3_600_000)
            .unwrap();
        assert_eq!(svc_hourly.len(), 1);
        assert_eq!(svc_hourly[0].total_count, 3);
        assert_eq!(svc_hourly[0].up_count, 1);
        assert_eq!(svc_hourly[0].warn_count, 1);
        assert_eq!(svc_hourly[0].down_count, 1);
        assert_eq!(svc_hourly[0].latency_sum, 400);
        assert_eq!(svc_hourly[0].latency_count, 3);
        assert_eq!(svc_hourly[0].latency_max, 250);
        assert_eq!(svc_hourly[0].last_incident_status.as_deref(), Some("down"));
        assert_eq!(
            svc_hourly[0].last_incident_summary.as_deref(),
            Some("old down")
        );

        // Raw service_checks and alert_events moved
        let svc_raw = store
            .query_service_checks("new-host", "api", hour - 3_600_000, hour + 3_600_000)
            .unwrap();
        assert_eq!(svc_raw.len(), 3);
        let events = store.get_recent_alert_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].host_id, "new-host");
    }
}
