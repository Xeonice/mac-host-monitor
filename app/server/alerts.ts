import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { getAlertRules, insertAlertEvent } from './db.js';
import { CONFIG_DIR, readEnvFile } from './env.js';
import { queryLogs } from './logs.js';
import type { ServiceStatusSnapshot } from './probes.js';

const ALERTS_ENV = process.env.ALERTS_ENV_FILE || path.join(CONFIG_DIR, 'alerts.env');
const HERMES_SUBS = path.join(os.homedir(), '.hermes/webhook_subscriptions.json');
const HERMES_ENV = path.join(os.homedir(), '.hermes/.env');

interface WebhookConfig {
  url: string;
  headerName: string;
  secret: string;
  healthUrl: string;
  kind: 'custom' | 'hermes';
}

function readWebhookConfig(): WebhookConfig | null {
  const fileEnv = readEnvFile(ALERTS_ENV);
  const customUrl = (process.env.ALERT_WEBHOOK_URL || fileEnv.ALERT_WEBHOOK_URL || '').trim();
  if (customUrl) {
    const headerName = (process.env.ALERT_WEBHOOK_HEADER || fileEnv.ALERT_WEBHOOK_HEADER || 'X-Webhook-Token').trim();
    const secret = (process.env.ALERT_WEBHOOK_SECRET || fileEnv.ALERT_WEBHOOK_SECRET || '').trim();
    let healthUrl = (process.env.ALERT_WEBHOOK_HEALTH_URL || fileEnv.ALERT_WEBHOOK_HEALTH_URL || '').trim();
    if (!healthUrl) {
      try {
        const u = new URL(customUrl);
        healthUrl = `${u.origin}/health`;
      } catch {
        healthUrl = '';
      }
    }
    return { url: customUrl, headerName, secret, healthUrl, kind: 'custom' };
  }

  // Optional fallback: local Hermes Gateway webhook if installed
  try {
    if (!fs.existsSync(HERMES_SUBS)) return null;
    const data = JSON.parse(fs.readFileSync(HERMES_SUBS, 'utf-8')) as Record<string, any>;
    const secret = data?.['beszel-alert']?.secret || '';
    if (!secret) return null;
    const url = process.env.HERMES_WEBHOOK_URL || 'http://127.0.0.1:8644/webhooks/beszel-alert';
    return {
      url,
      headerName: 'X-Gitlab-Token',
      secret,
      healthUrl: 'http://127.0.0.1:8644/health',
      kind: 'hermes',
    };
  } catch {
    return null;
  }
}

function readTelegramCreds(): { token: string; chatId: string } | null {
  // 1. Standalone alerts.env or process.env (works on any Mac without Hermes)
  const fileEnv = readEnvFile(ALERTS_ENV);
  const token = (process.env.TELEGRAM_BOT_TOKEN || fileEnv.TELEGRAM_BOT_TOKEN || '').trim();
  const chatId = (
    process.env.TELEGRAM_CHAT_ID ||
    fileEnv.TELEGRAM_CHAT_ID ||
    fileEnv.TELEGRAM_HOME_CHANNEL ||
    ''
  ).trim();
  if (token && chatId) {
    return { token, chatId };
  }

  // 2. Fallback to ~/.hermes/.env if present
  const hermesEnv = readEnvFile(HERMES_ENV);
  if (hermesEnv.TELEGRAM_BOT_TOKEN && (hermesEnv.TELEGRAM_HOME_CHANNEL || hermesEnv.TELEGRAM_CHAT_ID)) {
    return {
      token: hermesEnv.TELEGRAM_BOT_TOKEN,
      chatId: hermesEnv.TELEGRAM_HOME_CHANNEL || hermesEnv.TELEGRAM_CHAT_ID,
    };
  }
  return null;
}

export async function sendViaWebhook(title: string, message: string): Promise<{ ok: boolean; kind?: 'custom' | 'hermes' }> {
  const cfg = readWebhookConfig();
  if (!cfg) return { ok: false };
  try {
    const headers: Record<string, string> = { 'Content-Type': 'application/json' };
    if (cfg.secret) headers[cfg.headerName] = cfg.secret;
    const res = await fetch(cfg.url, {
      method: 'POST',
      headers,
      body: JSON.stringify({ title, message }),
      signal: AbortSignal.timeout(5000),
    });
    return { ok: res.ok, kind: cfg.kind };
  } catch {
    return { ok: false, kind: cfg.kind };
  }
}

export async function sendViaTelegramDirect(hostId: string, title: string, message: string): Promise<boolean> {
  const creds = readTelegramCreds();
  if (!creds) return false;
  try {
    const text = `【${hostId} 监控】${title}\n${message}`;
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
  const webhookCfg = readWebhookConfig();

  if (!opts.forceDirect && webhookCfg) {
    const wh = await sendViaWebhook(opts.title, opts.message);
    if (wh.ok) {
      delivered = true;
      channel = wh.kind === 'hermes' ? 'hermes_webhook' : 'custom_webhook';
    } else {
      delivered = await sendViaTelegramDirect(
        opts.hostId,
        opts.title,
        `${opts.message}\n(Webhook 通道暂不可用，已自动降级直发)`,
      );
      channel = 'telegram_direct_fallback';
    }
  } else {
    delivered = await sendViaTelegramDirect(opts.hostId, opts.title, opts.message);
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
  const webhookCfg = readWebhookConfig();
  let webhookHealthy = false;
  if (webhookCfg?.healthUrl) {
    try {
      const res = await fetch(webhookCfg.healthUrl, { signal: AbortSignal.timeout(2000) });
      webhookHealthy = res.ok;
    } catch {
      webhookHealthy = false;
    }
  } else if (webhookCfg) {
    webhookHealthy = true;
  }
  const tg = readTelegramCreds();
  return {
    hermes: {
      configured: Boolean(webhookCfg),
      healthy: Boolean(webhookCfg && webhookHealthy),
      endpoint: webhookCfg?.url || '未配置（可在 ~/.config/macmini-monitor/alerts.env 选配）',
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

async function fetchRecentErrorSnippet(logService: string): Promise<string> {
  if (!logService || logService === 'all') return '';
  try {
    let res = await Promise.race([
      queryLogs({ service: logService, level: 'error', since: '5m', limit: 4 }),
      new Promise<{ entries: any[] }>((resolve) => setTimeout(() => resolve({ entries: [] }), 2000)),
    ]);
    if (!res.entries.length) {
      res = await Promise.race([
        queryLogs({ service: logService, since: '5m', limit: 3 }),
        new Promise<{ entries: any[] }>((resolve) => setTimeout(() => resolve({ entries: [] }), 1500)),
      ]);
    }
    if (!res.entries.length) return '';
    const lines = res.entries.slice(0, 4).map((e) => {
      const t = String(e.ts || '').slice(11, 19);
      const lvl = String(e.level || 'info').toUpperCase();
      const msg = String(e.msg || '').replace(/\s+/g, ' ').slice(0, 140);
      return `[${t} ${lvl}] ${msg}`;
    });
    return `\n最近日志 (${logService})：\n${lines.join('\n')}`;
  } catch {
    return '';
  }
}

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
      const logSnippet = await fetchRecentErrorSnippet(s.logService);
      await dispatchNotification({
        hostId: s.host,
        ruleId: rule.id,
        target: s.name,
        severity: s.status === 'down' ? 'alert' : 'warn',
        title: `${s.status === 'down' ? '服务异常' : '服务降级'}：${s.name}`,
        message: `主机：${s.host}\n服务：${s.name}${s.badge ? ` (${s.badge})` : ''}\n状态：${s.summary}\n明细：${detail}${logSnippet}`,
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

const nodeOfflineSince = new Map<string, number>();
const nodeOfflineAlerting = new Set<string>();

export async function evaluateNodeOfflineAlerts(opts: {
  nodeName: string;
  online: boolean;
  lastSeenAt: number;
}) {
  const rules = getAlertRules();
  const rule = rules.find((r) => r.id === 'node_offline');
  if (!rule || !rule.enabled) return;

  const key = opts.nodeName;
  if (opts.online) {
    nodeOfflineSince.delete(key);
    if (nodeOfflineAlerting.has(key)) {
      nodeOfflineAlerting.delete(key);
      await dispatchNotification({
        hostId: opts.nodeName,
        ruleId: rule.id,
        target: opts.nodeName,
        severity: 'resolved',
        title: `节点已恢复上线：${opts.nodeName}`,
        message: `子 Mac 节点 ${opts.nodeName} 已重新连接并恢复心跳上报。`,
      });
    }
    return;
  }

  const now = Date.now();
  const started = nodeOfflineSince.get(key) ?? (opts.lastSeenAt || now);
  if (!nodeOfflineSince.has(key)) nodeOfflineSince.set(key, started);
  const holdMs = Math.max(1, rule.duration_mins || 2) * 60_000;
  if (now - started >= holdMs && !nodeOfflineAlerting.has(key)) {
    nodeOfflineAlerting.add(key);
    const offlineMins = Math.max(1, Math.round((now - started) / 60_000));
    await dispatchNotification({
      hostId: opts.nodeName,
      ruleId: rule.id,
      target: opts.nodeName,
      severity: 'alert',
      title: `子节点离线：${opts.nodeName}`,
      message: `子 Mac 节点 ${opts.nodeName} 已连续 ${offlineMins} 分钟未向 Hub 上报心跳，请检查电源、网络或 local.monitor.node 服务状态。`,
    });
  }
}
