import os from 'node:os';
import { getLocalHostName } from './beszel.js';
import { getDefaultHostname } from './env.js';

const VL_BASE = process.env.VICTORIALOGS_URL || 'http://127.0.0.1:9428';

export interface LogEntry {
  ts: string;
  level: string;
  service: string;
  source_type: string;
  host: string;
  msg: string;
  raw?: Record<string, any>;
}

function escapeVal(v: string): string {
  return v.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
}

function getLocalHostIdentity(): { canonical: string; aliases: string[] } {
  const canonical = getLocalHostName().trim() || getDefaultHostname();
  const osRaw = os.hostname().trim();
  const osShort = osRaw.split('.')[0]?.trim() || osRaw.replace(/\.local$/i, '').trim();
  const candidates = [canonical, getDefaultHostname(), osRaw, osShort].filter(Boolean);
  const seen = new Set<string>();
  const aliases: string[] = [];
  for (const name of candidates) {
    const key = name.toLowerCase();
    if (!seen.has(key)) {
      seen.add(key);
      aliases.push(name);
    }
  }
  return { canonical, aliases };
}

function isLocalHostAlias(host: string, identity = getLocalHostIdentity()): boolean {
  const target = host.trim().toLowerCase();
  if (!target) return false;
  return identity.aliases.some((alias) => alias.toLowerCase() === target);
}

export function normalizeLogHost(rawHost: string): string {
  const trimmed = String(rawHost || '').trim();
  if (!trimmed) return '';
  const identity = getLocalHostIdentity();
  return isLocalHostAlias(trimmed, identity) ? identity.canonical : trimmed;
}

export function buildHostFilterExpr(host?: string): string | null {
  const trimmed = String(host || '').trim();
  if (!trimmed || trimmed === 'all') return null;
  const identity = getLocalHostIdentity();
  if (isLocalHostAlias(trimmed, identity)) {
    const quoted = identity.aliases.map((a) => `"${escapeVal(a)}"`);
    return quoted.length > 1 ? `host:in(${quoted.join(', ')})` : `host:=${quoted[0]}`;
  }
  return `host:="${escapeVal(trimmed)}"`;
}

export function buildLogsQL(params: {
  service?: string;
  level?: string;
  sourceType?: string;
  host?: string;
  q?: string;
  since?: string;
  limit?: number;
}): string {
  const parts: string[] = [];
  const since = params.since && /^\d+[mhd]$/.test(params.since) ? params.since : '1h';
  parts.push(`_time:${since}`);

  const hostExpr = buildHostFilterExpr(params.host);
  if (hostExpr) {
    parts.push(hostExpr);
  }
  if (params.sourceType && params.sourceType !== 'all') {
    parts.push(`source_type:="${escapeVal(params.sourceType)}"`);
  }
  if (params.service && params.service !== 'all') {
    parts.push(`service:="${escapeVal(params.service)}"`);
  }
  if (params.level && params.level !== 'all') {
    if (params.level === 'error') {
      parts.push('level:in(error, fatal, crit, critical)');
    } else if (params.level === 'warn') {
      parts.push('level:in(warn, warning)');
    } else {
      parts.push(`level:="${escapeVal(params.level)}"`);
    }
  }
  if (params.q && params.q.trim()) {
    const q = params.q.trim();
    // If user writes raw LogsQL operators, pass through; otherwise phrase search
    if (/[:|()=]/.test(q)) {
      parts.push(q);
    } else {
      parts.push(`"${escapeVal(q)}"`);
    }
  }
  const limit = Math.min(Math.max(Number(params.limit || 120), 1), 500);
  return `${parts.join(' ')} | sort by (_time) desc | limit ${limit}`;
}

export function normalizeLevel(raw: unknown): string {
  const s = String(raw || 'info').trim().toLowerCase();
  if (/^level\(-\d+\)$/.test(s) || s === 'trace' || s === 'dpanic') return 'debug';
  if (s === 'warning') return 'warn';
  if (s === 'critical' || s === 'crit') return 'fatal';
  return s || 'info';
}

export async function queryLogs(params: {
  service?: string;
  level?: string;
  sourceType?: string;
  host?: string;
  q?: string;
  since?: string;
  limit?: number;
}): Promise<{ query: string; entries: LogEntry[] }> {
  const query = buildLogsQL(params);
  const url = `${VL_BASE}/select/logsql/query?query=${encodeURIComponent(query)}`;
  const res = await fetch(url, { signal: AbortSignal.timeout(8000) });
  if (!res.ok) {
    const text = await res.text().catch(() => '');
    throw new Error(`VictoriaLogs ${res.status}: ${text.slice(0, 200)}`);
  }
  const body = await res.text();
  const entries: LogEntry[] = [];
  for (const line of body.split('\n')) {
    const t = line.trim();
    if (!t) continue;
    try {
      const obj = JSON.parse(t) as Record<string, any>;
      entries.push({
        ts: String(obj._time || ''),
        level: normalizeLevel(obj.level),
        service: String(obj.service || 'unknown'),
        source_type: String(obj.source_type || 'host'),
        host: normalizeLogHost(String(obj.host || '')),
        msg: String(obj._msg || ''),
      });
    } catch {
      // ignore malformed line
    }
  }
  return { query, entries };
}

export async function listLogServices(
  since = '24h',
  host?: string,
): Promise<Array<{ service: string; source_type: string; count: number }>> {
  const safeSince = /^\d+[mhd]$/.test(since) ? since : '24h';
  const hostExpr = buildHostFilterExpr(host);
  const prefix = hostExpr ? `_time:${safeSince} ${hostExpr}` : `_time:${safeSince}`;
  const q = `${prefix} | stats by (source_type, service) count() logs | sort by (logs) desc`;
  const url = `${VL_BASE}/select/logsql/query?query=${encodeURIComponent(q)}`;
  const res = await fetch(url, { signal: AbortSignal.timeout(5000) });
  if (!res.ok) return [];
  const text = await res.text();
  const out: Array<{ service: string; source_type: string; count: number }> = [];
  for (const line of text.split('\n')) {
    const t = line.trim();
    if (!t) continue;
    try {
      const obj = JSON.parse(t) as any;
      if (!obj.service) continue;
      out.push({
        service: String(obj.service),
        source_type: String(obj.source_type || 'host'),
        count: Number(obj.logs || 0),
      });
    } catch {
      // ignore
    }
  }
  return out;
}

export async function listLogHosts(
  since = '24h',
  knownHosts?: string[],
): Promise<Array<{ host: string; count: number }>> {
  const safeSince = /^\d+[mhd]$/.test(since) ? since : '24h';
  const q = `_time:${safeSince} | stats by (host) count() logs | sort by (logs) desc`;
  const url = `${VL_BASE}/select/logsql/query?query=${encodeURIComponent(q)}`;
  const identity = getLocalHostIdentity();
  const counts = new Map<string, number>();

  const mergeKnownHosts = () => {
    for (const raw of knownHosts || []) {
      const norm = normalizeLogHost(raw);
      if (norm && !counts.has(norm)) {
        counts.set(norm, 0);
      }
    }
    return Array.from(counts.entries())
      .map(([host, count]) => ({ host, count }))
      .sort((a, b) => {
        if (b.count !== a.count) return b.count - a.count;
        if (a.host === identity.canonical && b.host !== identity.canonical) return -1;
        if (b.host === identity.canonical && a.host !== identity.canonical) return 1;
        return a.host.localeCompare(b.host);
      });
  };

  try {
    const res = await fetch(url, { signal: AbortSignal.timeout(5000) });
    if (!res.ok) return mergeKnownHosts();
    const text = await res.text();
    for (const line of text.split('\n')) {
      const t = line.trim();
      if (!t) continue;
      try {
        const obj = JSON.parse(t) as any;
        const rawHost = String(obj.host || '').trim();
        if (!rawHost) continue;
        const canonicalHost = isLocalHostAlias(rawHost, identity) ? identity.canonical : rawHost;
        counts.set(canonicalHost, (counts.get(canonicalHost) || 0) + Number(obj.logs || 0));
      } catch {
        // ignore
      }
    }
    return mergeKnownHosts();
  } catch {
    return mergeKnownHosts();
  }
}

export function getVictoriaLogsTailUrl(params: {
  host?: string;
  service?: string;
  level?: string;
  q?: string;
}): string {
  const parts: string[] = [];
  const hostExpr = buildHostFilterExpr(params.host);
  if (hostExpr) {
    parts.push(hostExpr);
  }
  if (params.service && params.service !== 'all') {
    parts.push(`service:="${escapeVal(params.service)}"`);
  }
  if (params.level && params.level !== 'all') {
    if (params.level === 'error') parts.push('level:in(error, fatal)');
    else parts.push(`level:="${escapeVal(params.level)}"`);
  }
  if (params.q && params.q.trim()) {
    const q = params.q.trim();
    parts.push(/[:|()=]/.test(q) ? q : `"${escapeVal(q)}"`);
  }
  const expr = parts.length ? parts.join(' ') : '*';
  return `${VL_BASE}/select/logsql/tail?query=${encodeURIComponent(expr)}`;
}
