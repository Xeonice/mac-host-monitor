import { DatabaseSync } from 'node:sqlite';
import fs from 'node:fs';
import path from 'node:path';
import { DATA_DIR } from './env.js';

fs.mkdirSync(DATA_DIR, { recursive: true });

export const MONITOR_DB_PATH = path.join(DATA_DIR, 'monitor.db');
export const db = new DatabaseSync(MONITOR_DB_PATH);

db.exec(`
  PRAGMA journal_mode = WAL;
  PRAGMA synchronous = NORMAL;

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
`);

export interface AlertRuleRow {
  id: string;
  name: string;
  kind: string;
  threshold: number;
  duration_mins: number;
  channel: string;
  enabled: number;
  description: string;
}

const DEFAULT_RULES: AlertRuleRow[] = [
  {
    id: 'core_services',
    name: '核心服务存活',
    kind: 'service',
    threshold: 2,
    duration_mins: 1,
    channel: 'hermes_with_fallback',
    enabled: 1,
    description: '连续失败 2 次（约 30–60 秒）告警，恢复后发恢复通知',
  },
  {
    id: 'hermes_telegram',
    name: '网关通道健康（强制直发）',
    kind: 'hermes',
    threshold: 2,
    duration_mins: 1,
    channel: 'telegram_direct',
    enabled: 1,
    description: '检测到网关通道异常时绕过 Webhook 强制直发 Telegram',
  },
  {
    id: 'cpu_high',
    name: 'CPU 持续高负载',
    kind: 'cpu',
    threshold: 90,
    duration_mins: 5,
    channel: 'hermes_with_fallback',
    enabled: 1,
    description: 'CPU 使用率持续高于阈值',
  },
  {
    id: 'mem_high',
    name: '统一内存高占用',
    kind: 'memory',
    threshold: 90,
    duration_mins: 5,
    channel: 'hermes_with_fallback',
    enabled: 1,
    description: '内存使用率持续高于阈值',
  },
  {
    id: 'temp_high',
    name: '芯片 / GPU 高温',
    kind: 'temperature',
    threshold: 92,
    duration_mins: 5,
    channel: 'hermes_with_fallback',
    enabled: 1,
    description: 'CPU 或 GPU 最高温度持续高于阈值',
  },
  {
    id: 'disk_high',
    name: '磁盘空间不足',
    kind: 'disk',
    threshold: 85,
    duration_mins: 5,
    channel: 'hermes_with_fallback',
    enabled: 1,
    description: '主磁盘占用率高于阈值',
  },
];

const insertRuleStmt = db.prepare(`
  INSERT OR IGNORE INTO alert_rules (id, name, kind, threshold, duration_mins, channel, enabled, description)
  VALUES (?, ?, ?, ?, ?, ?, ?, ?)
`);
for (const r of DEFAULT_RULES) {
  insertRuleStmt.run(r.id, r.name, r.kind, r.threshold, r.duration_mins, r.channel, r.enabled, r.description);
}

export function getAlertRules(): AlertRuleRow[] {
  return db.prepare('SELECT * FROM alert_rules ORDER BY rowid ASC').all() as unknown as AlertRuleRow[];
}

export function updateAlertRule(
  id: string,
  patch: { enabled?: boolean; threshold?: number; duration_mins?: number },
): AlertRuleRow | null {
  const existing = db.prepare('SELECT * FROM alert_rules WHERE id = ?').get(id) as unknown as AlertRuleRow | undefined;
  if (!existing) return null;
  const enabled = patch.enabled !== undefined ? (patch.enabled ? 1 : 0) : existing.enabled;
  const threshold = patch.threshold !== undefined ? patch.threshold : existing.threshold;
  const duration_mins = patch.duration_mins !== undefined ? patch.duration_mins : existing.duration_mins;
  db.prepare('UPDATE alert_rules SET enabled = ?, threshold = ?, duration_mins = ? WHERE id = ?').run(
    enabled,
    threshold,
    duration_mins,
    id,
  );
  return db.prepare('SELECT * FROM alert_rules WHERE id = ?').get(id) as unknown as AlertRuleRow;
}

export function insertAlertEvent(ev: {
  host_id: string;
  rule_id: string;
  target: string;
  severity: 'alert' | 'warn' | 'resolved' | 'info';
  title: string;
  message: string;
  channel_used: string;
  delivered: boolean;
}) {
  db.prepare(`
    INSERT INTO alert_events (ts, host_id, rule_id, target, severity, title, message, channel_used, delivered)
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
  `).run(
    Date.now(),
    ev.host_id,
    ev.rule_id,
    ev.target,
    ev.severity,
    ev.title,
    ev.message,
    ev.channel_used,
    ev.delivered ? 1 : 0,
  );
}

export function getRecentAlertEvents(limit = 40) {
  return db
    .prepare('SELECT * FROM alert_events ORDER BY ts DESC LIMIT ?')
    .all(limit) as Array<{
      id: number;
      ts: number;
      host_id: string;
      rule_id: string;
      target: string;
      severity: string;
      title: string;
      message: string;
      channel_used: string;
      delivered: number;
    }>;
}

const upsertServiceHourlyStmt = db.prepare(`
  INSERT INTO service_checks_hourly (
    hour_ts, host_id, service_id,
    total_count, up_count, warn_count, down_count,
    latency_sum, latency_count, latency_max,
    last_incident_ts, last_incident_status, last_incident_summary, last_incident_layers_json
  ) VALUES (?, ?, ?, 1, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
`);

export function recordServiceCheckHourly(row: {
  ts: number;
  hostId: string;
  serviceId: string;
  status: string;
  latencyMs: number;
  summary: string;
  layersJson: string;
}) {
  const hourTs = Math.floor(row.ts / 3600_000) * 3600_000;
  const isUp = row.status === 'up' ? 1 : 0;
  const isWarn = row.status === 'warn' ? 1 : 0;
  const isDown = row.status === 'down' ? 1 : 0;
  const hasLat = row.latencyMs > 0;
  const isIncident = row.status === 'warn' || row.status === 'down';
  upsertServiceHourlyStmt.run(
    hourTs,
    row.hostId,
    row.serviceId,
    isUp,
    isWarn,
    isDown,
    hasLat ? row.latencyMs : 0,
    hasLat ? 1 : 0,
    hasLat ? row.latencyMs : 0,
    isIncident ? row.ts : null,
    isIncident ? row.status : null,
    isIncident ? row.summary : null,
    isIncident ? row.layersJson : null,
  );
}

// One-time startup backfill so 30d view immediately inherits existing service_checks history
(function backfillServiceChecksHourly() {
  const existing = db.prepare('SELECT COUNT(*) AS c FROM service_checks_hourly').get() as { c: number } | undefined;
  if (existing && existing.c > 0) return;
  const rows = db
    .prepare('SELECT ts, host_id, service_id, status, latency_ms, summary, layers_json FROM service_checks ORDER BY ts ASC')
    .all() as Array<{
      ts: number;
      host_id: string;
      service_id: string;
      status: string;
      latency_ms: number;
      summary: string;
      layers_json: string;
    }>;
  if (!rows.length) return;
  db.exec('BEGIN');
  try {
    for (const r of rows) {
      recordServiceCheckHourly({
        ts: r.ts,
        hostId: r.host_id,
        serviceId: r.service_id,
        status: r.status,
        latencyMs: r.latency_ms,
        summary: r.summary,
        layersJson: r.layers_json,
      });
    }
    db.exec('COMMIT');
  } catch (err) {
    db.exec('ROLLBACK');
    throw err;
  }
})();

export function pruneOldData() {
  const cutoff7d = Date.now() - 7 * 24 * 3600 * 1000;
  const cutoff30d = Date.now() - 30 * 24 * 3600 * 1000;
  db.prepare('DELETE FROM macmon_samples WHERE ts < ?').run(cutoff7d);
  db.prepare('DELETE FROM service_checks WHERE ts < ?').run(cutoff7d);
  db.prepare('DELETE FROM service_checks_hourly WHERE hour_ts < ?').run(cutoff30d);
  db.prepare('DELETE FROM alert_events WHERE ts < ?').run(cutoff30d);
}
