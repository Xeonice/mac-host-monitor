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

  if (params.host && params.host !== 'all') {
    parts.push(`host:="${escapeVal(params.host)}"`);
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
        host: String(obj.host || ''),
        msg: String(obj._msg || ''),
      });
    } catch {
      // ignore malformed line
    }
  }
  return { query, entries };
}

export async function listLogServices(since = '24h'): Promise<Array<{ service: string; source_type: string; count: number }>> {
  const safeSince = /^\d+[mhd]$/.test(since) ? since : '24h';
  const q = `_time:${safeSince} | stats by (source_type, service) count() logs | sort by (logs) desc`;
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

export async function listLogHosts(since = '24h'): Promise<Array<{ host: string; count: number }>> {
  const safeSince = /^\d+[mhd]$/.test(since) ? since : '24h';
  const q = `_time:${safeSince} | stats by (host) count() logs | sort by (logs) desc`;
  const url = `${VL_BASE}/select/logsql/query?query=${encodeURIComponent(q)}`;
  try {
    const res = await fetch(url, { signal: AbortSignal.timeout(5000) });
    if (!res.ok) return [];
    const text = await res.text();
    const out: Array<{ host: string; count: number }> = [];
    for (const line of text.split('\n')) {
      const t = line.trim();
      if (!t) continue;
      try {
        const obj = JSON.parse(t) as any;
        if (!obj.host) continue;
        out.push({ host: String(obj.host), count: Number(obj.logs || 0) });
      } catch {
        // ignore
      }
    }
    return out;
  } catch {
    return [];
  }
}

export function getVictoriaLogsTailUrl(params: {
  host?: string;
  service?: string;
  level?: string;
  q?: string;
}): string {
  const parts: string[] = [];
  if (params.host && params.host !== 'all') {
    parts.push(`host:="${escapeVal(params.host)}"`);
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
