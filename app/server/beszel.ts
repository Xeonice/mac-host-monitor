import { DatabaseSync } from 'node:sqlite';
import fs from 'node:fs';
import path from 'node:path';
import { DATA_DIR, getDefaultHostname } from './env.js';

const BESZEL_DB_PATH = process.env.BESZEL_DB_PATH || path.join(DATA_DIR, 'beszel/data.db');

export interface BeszelHost {
  id: string;
  name: string;
  host: string;
  port: string;
  status: string;
  isLocal: boolean;
  info: Record<string, any>;
}

export interface BeszelLatestStats {
  cpu: number;
  cpub?: number[];
  cpus?: number[];
  m: number;
  mu: number;
  mp: number;
  mb?: number;
  s?: number;
  su?: number;
  d: number;
  du: number;
  dp: number;
  dio?: number[];
  dios?: number[];
  diot?: number[];
  la?: number[];
  t?: Record<string, number>;
  g?: Record<string, { n?: string; u?: number; p?: number }>;
  b?: number[];
  ni?: Record<string, number[]>;
  ns?: number;
  nr?: number;
  created?: string;
}

export interface BeszelContainer {
  id: string;
  name: string;
  image: string;
  status: string;
  health: number;
  cpu: number;
  memory: number;
  net: number;
  updated: string;
}

function openReadOnly(): DatabaseSync | null {
  if (!fs.existsSync(BESZEL_DB_PATH)) return null;
  try {
    return new DatabaseSync(BESZEL_DB_PATH, { readOnly: true });
  } catch {
    return null;
  }
}

export function listBeszelHosts(): BeszelHost[] {
  const conn = openReadOnly();
  if (!conn) return [];
  try {
    const rows = conn
      .prepare('SELECT id, name, host, port, status, info FROM systems ORDER BY created ASC')
      .all() as Array<{ id: string; name: string; host: string; port: string; status: string; info: string }>;
    const defaultLocalName = getDefaultHostname();
    return rows.map((r) => {
      let parsed: Record<string, any> = {};
      try {
        parsed = r.info ? JSON.parse(r.info) : {};
      } catch {
        parsed = {};
      }
      const isLocal =
        r.host === '127.0.0.1' ||
        r.host === 'localhost' ||
        r.host === '::1' ||
        r.name === defaultLocalName;
      return {
        id: r.id,
        name: r.name,
        host: r.host,
        port: r.port,
        status: r.status || 'unknown',
        isLocal,
        info: parsed,
      };
    });
  } catch {
    return [];
  } finally {
    conn.close();
  }
}

export function getLocalHostName(): string {
  const hosts = listBeszelHosts();
  const local = hosts.find((h) => h.isLocal);
  return local?.name || getDefaultHostname();
}

export function getBeszelLatestStats(systemId: string): BeszelLatestStats | null {
  const conn = openReadOnly();
  if (!conn) return null;
  try {
    let row = conn
      .prepare("SELECT stats, created FROM system_stats WHERE system = ? AND type = '1m' ORDER BY created DESC LIMIT 1")
      .get(systemId) as { stats: string; created: string } | undefined;
    if (!row?.stats) {
      row = conn
        .prepare('SELECT stats, created FROM system_stats WHERE system = ? ORDER BY created DESC LIMIT 1')
        .get(systemId) as { stats: string; created: string } | undefined;
    }
    if (!row?.stats) return null;
    const parsed = JSON.parse(row.stats) as BeszelLatestStats;
    parsed.created = row.created;
    return parsed;
  } catch {
    return null;
  } finally {
    conn.close();
  }
}

export interface HistoryPoint {
  ts: number;
  cpu: number;
  mem: number;
  gpu: number;
  temp: number;
  diskMb: number;
  diskReadMb: number;
  diskWriteMb: number;
  netInMb: number;
  netOutMb: number;
}

export function getBeszelHistory(systemId: string, range: '1h' | '24h' | '7d' | '30d'): HistoryPoint[] {
  const conn = openReadOnly();
  if (!conn) return [];
  const typeMap: Record<string, { types: string[]; ms: number }> = {
    '1h': { types: ['1m'], ms: 3600 * 1000 },
    '24h': { types: ['10m', '20m', '1m'], ms: 24 * 3600 * 1000 },
    '7d': { types: ['120m', '20m', '10m', '1m'], ms: 7 * 24 * 3600 * 1000 },
    '30d': { types: ['480m', '120m', '20m', '1m'], ms: 30 * 24 * 3600 * 1000 },
  };
  const cfg = typeMap[range] || typeMap['1h'];
  const sinceIso = new Date(Date.now() - cfg.ms).toISOString().replace('T', ' ').replace('Z', 'Z');

  try {
    let rows: Array<{ created: string; stats: string }> = [];
    for (const t of cfg.types) {
      rows = conn
        .prepare(
          'SELECT created, stats FROM system_stats WHERE system = ? AND type = ? AND created >= ? ORDER BY created ASC LIMIT 240',
        )
        .all(systemId, t, sinceIso) as Array<{ created: string; stats: string }>;
      if (rows.length >= 4) break;
    }
    if (!rows.length) {
      rows = conn
        .prepare('SELECT created, stats FROM system_stats WHERE system = ? ORDER BY created DESC LIMIT 60')
        .all(systemId) as Array<{ created: string; stats: string }>;
      rows.reverse();
    }

    return rows
      .map((r) => {
        try {
          const s = JSON.parse(r.stats) as BeszelLatestStats;
          const temps = s.t ? Object.values(s.t).filter((v) => typeof v === 'number' && v > 0) : [];
          const gpuObj = s.g ? Object.values(s.g)[0] : undefined;
          const diskRead = s.dios?.[0] ?? (s.dio?.[0] ? s.dio[0] / (1024 * 1024) : 0);
          const diskWrite = s.dios?.[1] ?? (s.dio?.[1] ? s.dio[1] / (1024 * 1024) : 0);
          const ts = Date.parse(r.created.replace(' ', 'T'));
          return {
            ts: Number.isFinite(ts) ? ts : Date.now(),
            cpu: Number(s.cpu ?? 0),
            mem: Number(s.mp ?? 0),
            gpu: Number(gpuObj?.u ?? 0),
            temp: temps.length ? Math.max(...temps) : 0,
            diskMb: Number((diskRead + diskWrite).toFixed(2)),
            diskReadMb: Number(diskRead.toFixed(2)),
            diskWriteMb: Number(diskWrite.toFixed(2)),
            netInMb: Number((s.nr ?? (s.b?.[1] ? s.b[1] / (1024 * 1024) : 0)).toFixed(2)),
            netOutMb: Number((s.ns ?? (s.b?.[0] ? s.b[0] / (1024 * 1024) : 0)).toFixed(2)),
          };
        } catch {
          return null;
        }
      })
      .filter((x): x is HistoryPoint => x !== null);
  } catch {
    return [];
  } finally {
    conn.close();
  }
}

export function getBeszelContainers(systemId: string): BeszelContainer[] {
  const conn = openReadOnly();
  if (!conn) return [];
  try {
    const rows = conn
      .prepare('SELECT id, name, image, status, health, cpu, memory, net, updated FROM containers WHERE system = ? ORDER BY cpu DESC, memory DESC')
      .all(systemId) as unknown as BeszelContainer[];
    return rows.filter((c) => !c.name.startsWith('k8s_POD_'));
  } catch {
    return [];
  } finally {
    conn.close();
  }
}
