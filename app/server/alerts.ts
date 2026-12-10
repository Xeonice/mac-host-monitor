import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { getAlertRules, insertAlertEvent } from './db.js';
import type { ServiceStatusSnapshot } from './probes.js';

const HERMES_SUBS = path.join(os.homedir(), '.hermes/webhook_subscriptions.json');
const HERMES_ENV = path.join(os.homedir(), '.hermes/.env');
const HERMES_WEBHOOK_URL = process.env.HERMES_WEBHOOK_URL || 'http://127.0.0.1:8644/webhooks/beszel-alert';

function readHermesWebhookSecret(): string | null {
  try {
    if (!fs.existsSync(HERMES_SUBS)) return null;
    const data = JSON.parse(fs.readFileSync(HERMES_SUBS, 'utf-8')) as Record<string, any>;
    return data?.['beszel-alert']?.secret || null;
  } catch {
    return null;
  }
}

function readTelegramCreds(): { token: string; chatId: string } | null {
  try {
    if (!fs.existsSync(HERMES_ENV)) return null;
    const raw = fs.readFileSync(HERMES_ENV, 'utf-8');
    const env: Record<string, string> = {};
    for (const line of raw.split('\n')) {
      const t = line.trim();
      if (!t || t.startsWith('#') || !t.includes('=')) continue;
      const idx = t.indexOf('=');
      const k = t.slice(0, idx).trim();
      let v = t.slice(idx + 1).trim();
      if ((v.startsWith('"') && v.endsWith('"')) || (v.startsWith("'") && v.endsWith("'"))) {
        v = v.slice(1, -1);
      }
      env[k] = v;
    }
    if (env.TELEGRAM_BOT_TOKEN && env.TELEGRAM_HOME_CHANNEL) {
      return { token: env.TELEGRAM_BOT_TOKEN, chatId: env.TELEGRAM_HOME_CHANNEL };
    }
    return null;
  } catch {
    return null;
  }
}

export async function sendViaHermes(title: string, message: string): Promise<boolean> {
  const secret = readHermesWebhookSecret();
  if (!secret) return false;
  try {
    const res = await fetch(HERMES_WEBHOOK_URL, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        'X-Gitlab-Token': secret,
      },
      body: JSON.stringify({ title, message }),
      signal: AbortSignal.timeout(5000),
    });
    return res.ok;
  } catch {
    return false;
  }
}

export async function sendViaTelegramDirect(title: string, message: string): Promise<boolean> {
  const creds = readTelegramCreds();
  if (!creds) return false;
  try {
    const text = `【Mac mini 监控】${title}\n${message}`;
    const res = await fetch(`https://api.telegram.org/bot${creds.token}/sendMessage`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        chat_id: creds.chatId,
        text,
        disable_web_page_preview: true,
      }),
      signal: AbortSignal.timeout(8000),
    });
    return res.ok;
  } catch {
    return false;
  }
}

export async function dispatchNotification(opts: {
  hostId: string;
  ruleId: string;
  target: string;
  severity: 'alert' | 'warn' | 'resolved' | 'info';
  title: string;
  message: string;
  forceDirect?: boolean;
}): Promise<{ delivered: boolean; channel: string }> {
  let delivered = false;
  let channel = 'telegram_direct';

  if (!opts.forceDirect) {
    delivered = await sendViaHermes(opts.title, opts.message);
    if (delivered) {
      channel = 'hermes_webhook';
    } else {
      delivered = await sendViaTelegramDirect(opts.title, `${opts.message}\n(Hermes Webhook 暂不可用，已自动降级直发)`);
      channel = 'telegram_direct_fallback';
    }
  } else {
    delivered = await sendViaTelegramDirect(opts.title, opts.message);
    channel = 'telegram_direct';
  }

  insertAlertEvent({
    host_id: opts.hostId,
    rule_id: opts.ruleId,
    target: opts.target,
    severity: opts.severity,
    title: opts.title,
    message: opts.message,
    channel_used: channel,
    delivered,
  });

  return { delivered, channel };
}

export async function getAlertChannelsStatus() {
  let hermesHealthy = false;
  try {
    const res = await fetch('http://127.0.0.1:8644/health', { signal: AbortSignal.timeout(2000) });
    hermesHealthy = res.ok;
  } catch {
    hermesHealthy = false;
  }
  const hasSecret = Boolean(readHermesWebhookSecret());
  const tg = readTelegramCreds();
  return {
    hermes: {
      configured: hasSecret,
      healthy: hermesHealthy && hasSecret,
      endpoint: HERMES_WEBHOOK_URL,
    },
    telegramDirect: {
      configured: Boolean(tg),
      chatId: tg ? `${tg.chatId.slice(0, 3)}***${tg.chatId.slice(-3)}` : null,
    },
  };
}

// In-memory debounce state for service & hardware alerts
const serviceFailCounts = new Map<string, number>();
const serviceAlerting = new Map<string, { status: string; since: number }>();
const metricBreachSince = new Map<string, number>();
const metricAlerting = new Set<string>();

export async function evaluateServiceAlerts(snapshots: ServiceStatusSnapshot[]) {
  const rules = getAlertRules();
  const svcRule = rules.find((r) => r.id === 'core_services');
  const hermesRule = rules.find((r) => r.id === 'hermes_telegram');

  for (const s of snapshots) {
    const key = `${s.host}:${s.id}`;
    const isHermes = s.id === 'hermes-gateway';
    const rule = isHermes ? hermesRule : svcRule;
    if (!rule || !rule.enabled) continue;

    const failThreshold = Math.max(1, Math.round(rule.threshold || 2));

    if (s.status === 'up') {
      serviceFailCounts.set(key, 0);
      if (serviceAlerting.has(key)) {
        serviceAlerting.delete(key);
        await dispatchNotification({
          hostId: s.host,
          ruleId: rule.id,
          target: s.name,
          severity: 'resolved',
          title: `已恢复：${s.name}`,
          message: `主机 ${s.host} 上的服务 ${s.name} 已恢复正常（${s.summary}）。`,
          forceDirect: isHermes || s.forceDirectTelegram,
        });
      }
      continue;
    }

    const fails = (serviceFailCounts.get(key) || 0) + 1;
    serviceFailCounts.set(key, fails);

    const prev = serviceAlerting.get(key);
    if (fails >= failThreshold && (!prev || prev.status !== s.status)) {
      serviceAlerting.set(key, { status: s.status, since: Date.now() });
      const detail = s.layers.map((l) => `${l.text} (${l.state})`).join(' | ');
      await dispatchNotification({
        hostId: s.host,
        ruleId: rule.id,
        target: s.name,
        severity: s.status === 'down' ? 'alert' : 'warn',
        title: `${s.status === 'down' ? '服务异常' : '服务降级'}：${s.name}`,
        message: `主机：${s.host}\n服务：${s.name} (${s.badge})\n状态：${s.summary}\n明细：${detail}`,
        forceDirect: isHermes || s.forceDirectTelegram,
      });
    }
  }
}

export async function evaluateHardwareAlerts(metrics: {
  hostId: string;
  cpuPct: number;
  memPct: number;
  maxTemp: number;
  diskPct: number;
}) {
  const rules = getAlertRules();
  const checks: Array<{ ruleId: string; label: string; value: number; unit: string }> = [
    { ruleId: 'cpu_high', label: 'CPU 使用率', value: metrics.cpuPct, unit: '%' },
    { ruleId: 'mem_high', label: '统一内存占用', value: metrics.memPct, unit: '%' },
    { ruleId: 'temp_high', label: '芯片 / GPU 温度', value: metrics.maxTemp, unit: '°C' },
    { ruleId: 'disk_high', label: '磁盘空间占用', value: metrics.diskPct, unit: '%' },
  ];

  const now = Date.now();
  for (const c of checks) {
    const rule = rules.find((r) => r.id === c.ruleId);
    if (!rule || !rule.enabled) continue;
    const key = `${metrics.hostId}:${c.ruleId}`;
    const holdMs = Math.max(1, rule.duration_mins) * 60_000;

    if (c.value >= rule.threshold) {
      const started = metricBreachSince.get(key) ?? now;
      if (!metricBreachSince.has(key)) metricBreachSince.set(key, started);
      if (now - started >= holdMs && !metricAlerting.has(key)) {
        metricAlerting.add(key);
        await dispatchNotification({
          hostId: metrics.hostId,
          ruleId: rule.id,
          target: c.label,
          severity: 'alert',
          title: `${c.label}告警：${c.value.toFixed(1)}${c.unit}`,
          message: `主机 ${metrics.hostId} 的 ${c.label} 达到 ${c.value.toFixed(1)}${c.unit}（阈值 ${rule.threshold}${c.unit}，已持续 ${rule.duration_mins} 分钟）。`,
        });
      }
    } else {
      metricBreachSince.delete(key);
      if (metricAlerting.has(key)) {
        metricAlerting.delete(key);
        await dispatchNotification({
          hostId: metrics.hostId,
          ruleId: rule.id,
          target: c.label,
          severity: 'resolved',
          title: `${c.label}已恢复正常`,
          message: `主机 ${metrics.hostId} 的 ${c.label} 已回落至 ${c.value.toFixed(1)}${c.unit}。`,
        });
      }
    }
  }
}
