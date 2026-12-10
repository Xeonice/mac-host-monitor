import { DatabaseSync } from 'node:sqlite';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const DATA_DIR = process.env.MONITOR_DATA_DIR || path.join(os.homedir(), '.local/share/macmini-monitor');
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
    name: '核心服务存活（11 项）',
    kind: 'service',
    threshold: 2,
    duration_mins: 1,
    channel: 'hermes_with_fallback',
    enabled: 1,
    description: '连续失败 2 次（约 30–60 秒）告警，恢复后发恢复通知',
  },
  {
    id: 'hermes_telegram',
    name: 'Hermes Telegram 通道健康',
    kind: 'hermes',
    threshold: 2,
    duration_mins: 1,
    channel: 'telegram_direct',
    enabled: 1,
    description: '官方 /health/detailed 检测到 Telegram 非 connected 时强制直发',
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

export function pruneOldData() {
  const cutoff7d = Date.now() - 7 * 24 * 3600 * 1000;
  const cutoff30d = Date.now() - 30 * 24 * 3600 * 1000;
  db.prepare('DELETE FROM macmon_samples WHERE ts < ?').run(cutoff7d);
  db.prepare('DELETE FROM service_checks WHERE ts < ?').run(cutoff7d);
  db.prepare('DELETE FROM alert_events WHERE ts < ?').run(cutoff30d);
}
