import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  db,
  getMacmonHourlyHistory,
  recordMacmonSample,
  recordServiceCheckHourly,
} from './db.js';
import { evaluateNodeOfflineAlerts, evaluateServiceAlerts } from './alerts.js';
import { getLocalHostName, listBeszelHosts } from './beszel.js';
import { DATA_DIR, isNodeMode } from './env.js';
import {
  localCollector,
  type HostProcess,
  type LocalMachineMeta,
  type MemoryBreakdown,
  type NativeContainerRow,
  type NativeDiskStats,
  type NativeNetInterface,
  type MacmonSample,
} from './macmon.js';
import {
  computeServiceHistory,
  normalizeServiceRange,
  type ServiceRange,
  type ServiceStatusSnapshot,
} from './probes.js';
import { APP_VERSION, getBuildMeta, type BuildMeta } from './version.js';

export type NodeRpcMethod =
  | 'discover_services'
  | 'list_services'
  | 'test_service'
  | 'upsert_service'
  | 'remove_service'
  | 'refresh_services'
  | 'list_workloads'
  | 'get_doctor'
  | 'list_log_sources'
  | 'manage_log_source'
  | 'check_updates'
  | 'trigger_update'
  | 'rotate_token'
  | 'unpair';

export interface RpcRequest {
  id: string;
  method: NodeRpcMethod;
  params?: Record<string, any>;
}

export interface RpcResponse {
  id: string;
  ok: boolean;
  result?: any;
  error?: string;
}

export interface PairedNodeRow {
  id: string;
  name: string;
  token_hash: string;
  chip: string;
  os_version: string;
  arch: string;
  core_count: number;
  memory_gb: number;
  lan_ip: string;
  tailscale_ip: string;
  agent_version: string;
  agent_commit: string;
  agent_built_at: string;
  status: string;
  last_seen_at: number;
  created_at: number;
  meta_json: string;
}

export interface ManagedHostEntry {
  id: string;
  name: string;
  host: string;
  port: string;
  status: string;
  isLocal: boolean;
  role: 'hub' | 'node' | 'beszel';
  source: 'local' | 'paired' | 'beszel';
  chip?: string;
  memoryGb?: number;
  osVersion?: string;
  arch?: string;
  coreCount?: number;
  lanIp?: string;
  tailscaleIp?: string;
  agentVersion?: string;
  agentCommit?: string;
  agentBuiltAt?: string;
  lastSeenAt?: number;
  rpcConnected?: boolean;
  cpuPct?: number;
  info: Record<string, any>;
}

export interface NodeTelemetryPayload {
  meta?: Partial<LocalMachineMeta>;
  buildMeta?: Partial<BuildMeta>;
  uptimeSec?: number;
  loadAvg?: number[];
  cpuBreakdownFallback?: { pct: number; user: number; system: number; idle: number } | null;
  macmon?: MacmonSample | null;
  memBreakdown?: MemoryBreakdown | null;
  diskStats?: NativeDiskStats | null;
  netInterfaces?: NativeNetInterface[];
  topProcesses?: HostProcess[];
  containers?: NativeContainerRow[];
  services?: ServiceStatusSnapshot[];
  servicesCheckedAt?: number;
}

interface LiveNodeState {
  telemetry?: NodeTelemetryPayload;
  telemetryAt: number;
  lastPersistTs: number;
  lastServicePersistTs: number;
  services: ServiceStatusSnapshot[];
}

interface PendingRpc {
  nodeId: string;
  resolve: (val: any) => void;
  reject: (err: Error) => void;
  timer: NodeJS.Timeout;
}

interface RpcStreamEntry {
  streamId: string;
  send: (req: RpcRequest) => Promise<void>;
  close: () => void;
}

export function sha256Hex(raw: string): string {
  return crypto.createHash('sha256').update(raw, 'utf-8').digest('hex');
}

export function timingSafeHexEqual(aHex: string, bHex: string): boolean {
  if (!aHex || !bHex || aHex.length !== bHex.length) return false;
  try {
    return crypto.timingSafeEqual(Buffer.from(aHex, 'hex'), Buffer.from(bHex, 'hex'));
  } catch {
    return false;
  }
}

const PAIRING_ALPHABET = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789';

export function generatePairingCode(): string {
  const seg = (len: number) => {
    const bytes = crypto.randomBytes(len);
    let out = '';
    for (let i = 0; i < len; i++) {
      out += PAIRING_ALPHABET[bytes[i] % PAIRING_ALPHABET.length];
    }
    return out;
  };
  return `MHM-${seg(4)}-${seg(4)}`;
}

export function generateNodeToken(): string {
  return `mhm_node_${crypto.randomBytes(32).toString('hex')}`;
}

export function normalizePairingCode(raw: string): string {
  return String(raw || '').trim().toUpperCase();
}

// ==================== INTERNAL HUB IPC TOKEN (FOR STDIO MCP & CLI) ====================

export function getHubLocalTokenPath(): string {
  return path.join(DATA_DIR, '.hub-local-token');
}

export function ensureHubLocalToken(): string {
  const p = getHubLocalTokenPath();
  try {
    if (fs.existsSync(p)) {
      const existing = fs.readFileSync(p, 'utf-8').trim();
      if (existing.length >= 32) return existing;
    }
  } catch {
    // recreate
  }
  const token = crypto.randomBytes(32).toString('hex');
  fs.mkdirSync(DATA_DIR, { recursive: true });
  fs.writeFileSync(p, `${token}\n`, { mode: 0o600, encoding: 'utf-8' });
  try {
    fs.chmodSync(p, 0o600);
  } catch {
    // ignore
  }
  return token;
}

export function verifyHubLocalToken(supplied: string | undefined | null): boolean {
  const clean = String(supplied || '').trim();
  if (!clean) return false;
  const p = getHubLocalTokenPath();
  if (!fs.existsSync(p)) return false;
  try {
    const expected = fs.readFileSync(p, 'utf-8').trim();
    if (!expected || expected.length !== clean.length) return false;
    return crypto.timingSafeEqual(Buffer.from(expected, 'utf-8'), Buffer.from(clean, 'utf-8'));
  } catch {
    return false;
  }
}

export async function queryHubInternal<T = any>(
  apiPath: string,
  opts: { method?: 'GET' | 'POST'; body?: unknown; timeoutMs?: number } = {},
): Promise<T | null> {
  if (isNodeMode()) return null;
  const tokenPath = getHubLocalTokenPath();
  if (!fs.existsSync(tokenPath)) return null;
  let token = '';
  try {
    token = fs.readFileSync(tokenPath, 'utf-8').trim();
  } catch {
    return null;
  }
  if (!token) return null;

  const port = Number(process.env.PORT || 8095);
  try {
    const res = await fetch(`http://127.0.0.1:${port}${apiPath}`, {
      method: opts.method || 'GET',
      headers: {
        'X-Hub-Local-Token': token,
        ...(opts.body !== undefined ? { 'Content-Type': 'application/json' } : {}),
      },
      body: opts.body !== undefined ? JSON.stringify(opts.body) : undefined,
      signal: AbortSignal.timeout(opts.timeoutMs ?? 8000),
    });
    if (!res.ok) {
      const errBody = (await res.json().catch(() => null)) as any;
      if (errBody?.error) {
        throw new Error(errBody.error);
      }
      return null;
    }
    return (await res.json()) as T;
  } catch (err) {
    if (err instanceof Error && !/ECONNREFUSED|fetch failed|TimeoutError|abort/i.test(err.message)) {
      throw err;
    }
    return null;
  }
}

// ==================== PAIRING TOKENS & HANDSHAKE ====================

const failedPairTimestamps: number[] = [];

export function createPairingToken(opts: { hubUrl?: string; ttlMinutes?: number } = {}) {
  const now = Date.now();
  const ttlMs = Math.max(1, Math.min(60, opts.ttlMinutes ?? 15)) * 60_000;
  const code = generatePairingCode();
  const id = `pair-${crypto.randomBytes(6).toString('hex')}`;
  const hint = `${code.slice(0, 8)}****`;
  const hubUrl = String(opts.hubUrl || '').trim();
  const expiresAt = now + ttlMs;

  db.prepare(`
    INSERT INTO pairing_tokens (id, token_hash, code_hint, hub_url, created_at, expires_at)
    VALUES (?, ?, ?, ?, ?, ?)
  `).run(id, sha256Hex(code), hint, hubUrl, now, expiresAt);

  return {
    id,
    code,
    codeHint: hint,
    hubUrl,
    createdAt: now,
    expiresAt,
  };
}

export function listActivePairingTokens() {
  const now = Date.now();
  return db
    .prepare(
      `SELECT id, code_hint, hub_url, created_at, expires_at
       FROM pairing_tokens
       WHERE used_at IS NULL AND revoked_at IS NULL AND expires_at > ?
       ORDER BY created_at DESC`,
    )
    .all(now) as Array<{
      id: string;
      code_hint: string;
      hub_url: string;
      created_at: number;
      expires_at: number;
    }>;
}

export function revokePairingToken(id: string): boolean {
  const res = db
    .prepare('UPDATE pairing_tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL')
    .run(Date.now(), id);
  return Number(res.changes || 0) > 0;
}

function sanitizeNodeName(raw: string): string {
  const cleaned = String(raw || '')
    .trim()
    .replace(/\.local$/i, '')
    .replace(/[^A-Za-z0-9._-]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 64);
  return cleaned || `mac-node-${crypto.randomBytes(3).toString('hex')}`;
}

export function completePairing(input: {
  token: string;
  name?: string;
  chip?: string;
  osVersion?: string;
  arch?: string;
  coreCount?: number;
  memoryGb?: number;
  lanIp?: string;
  tailscaleIp?: string;
  agentVersion?: string;
  agentCommit?: string;
  agentBuiltAt?: string;
}): { nodeId: string; nodeName: string; nodeToken: string; hubName: string } {
  const now = Date.now();
  while (failedPairTimestamps.length && now - failedPairTimestamps[0] > 60_000) {
    failedPairTimestamps.shift();
  }
  if (failedPairTimestamps.length >= 15) {
    const err = new Error('Too many failed pairing attempts; try again in 1 minute');
    (err as any).statusCode = 429;
    throw err;
  }

  const normalizedCode = normalizePairingCode(input.token);
  if (!normalizedCode) {
    failedPairTimestamps.push(now);
    const err = new Error('Pairing token is required');
    (err as any).statusCode = 400;
    throw err;
  }

  const suppliedHash = sha256Hex(normalizedCode);
  const candidates = db
    .prepare(
      `SELECT id, token_hash, expires_at, used_at, revoked_at
       FROM pairing_tokens
       WHERE used_at IS NULL AND revoked_at IS NULL AND expires_at > ?`,
    )
    .all(now) as Array<{
      id: string;
      token_hash: string;
      expires_at: number;
      used_at: number | null;
      revoked_at: number | null;
    }>;

  const matched = candidates.find((row) => timingSafeHexEqual(row.token_hash, suppliedHash));
  if (!matched) {
    failedPairTimestamps.push(now);
    const err = new Error('Invalid, expired, or already used pairing token');
    (err as any).statusCode = 401;
    throw err;
  }

  let nodeName = sanitizeNodeName(input.name || '');
  const hubLocalName = getLocalHostName();
  if (nodeName.toLowerCase() === hubLocalName.toLowerCase()) {
    nodeName = `${nodeName}-node`;
  }

  const existing = db
    .prepare('SELECT id FROM paired_nodes WHERE lower(name) = lower(?)')
    .get(nodeName) as { id: string } | undefined;

  const nodeId = existing?.id || `node-${crypto.randomBytes(6).toString('hex')}`;
  const nodeToken = generateNodeToken();
  const nodeTokenHash = sha256Hex(nodeToken);

  db.exec('BEGIN');
  try {
    // Re-check single-use atomically
    const consume = db
      .prepare('UPDATE pairing_tokens SET used_at = ?, used_by_node_id = ? WHERE id = ? AND used_at IS NULL AND revoked_at IS NULL')
      .run(now, nodeId, matched.id);
    if (Number(consume.changes || 0) === 0) {
      throw new Error('Pairing token has already been used');
    }

    if (existing) {
      db.prepare(
        `UPDATE paired_nodes SET
           name = ?, token_hash = ?, chip = ?, os_version = ?, arch = ?,
           core_count = ?, memory_gb = ?, lan_ip = ?, tailscale_ip = ?,
           agent_version = ?, agent_commit = ?, agent_built_at = ?,
           status = 'online', last_seen_at = ?
         WHERE id = ?`,
      ).run(
        nodeName,
        nodeTokenHash,
        String(input.chip || ''),
        String(input.osVersion || ''),
        String(input.arch || ''),
        Number(input.coreCount || 0),
        Number(input.memoryGb || 0),
        String(input.lanIp || ''),
        String(input.tailscaleIp || ''),
        String(input.agentVersion || ''),
        String(input.agentCommit || ''),
        String(input.agentBuiltAt || ''),
        now,
        nodeId,
      );
    } else {
      db.prepare(
        `INSERT INTO paired_nodes (
           id, name, token_hash, chip, os_version, arch, core_count, memory_gb,
           lan_ip, tailscale_ip, agent_version, agent_commit, agent_built_at,
           status, last_seen_at, created_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'online', ?, ?)`,
      ).run(
        nodeId,
        nodeName,
        nodeTokenHash,
        String(input.chip || ''),
        String(input.osVersion || ''),
        String(input.arch || ''),
        Number(input.coreCount || 0),
        Number(input.memoryGb || 0),
        String(input.lanIp || ''),
        String(input.tailscaleIp || ''),
        String(input.agentVersion || ''),
        String(input.agentCommit || ''),
        String(input.agentBuiltAt || ''),
        now,
        now,
      );
    }
    db.exec('COMMIT');
  } catch (err) {
    db.exec('ROLLBACK');
    throw err;
  }

  nodeRegistry.notifyChange({ event: 'paired', nodeId, nodeName });
  return {
    nodeId,
    nodeName,
    nodeToken,
    hubName: hubLocalName,
  };
}

export function authenticateNodeBearer(authHeader: string | undefined): PairedNodeRow | null {
  const raw = String(authHeader || '').trim();
  const m = raw.match(/^Bearer\s+(.+)$/i);
  if (!m) return null;
  const supplied = m[1].trim();
  if (!supplied) return null;
  const suppliedHash = sha256Hex(supplied);

  const rows = db.prepare('SELECT * FROM paired_nodes').all() as unknown as PairedNodeRow[];
  for (const row of rows) {
    if (timingSafeHexEqual(row.token_hash, suppliedHash)) {
      return row;
    }
  }
  return null;
}

// ==================== HUB NODE REGISTRY & REVERSE-RPC ====================

const NODE_OFFLINE_THRESHOLD_MS = 45_000;

class NodeRegistry {
  private liveMap = new Map<string, LiveNodeState>();
  private rpcStreams = new Map<string, RpcStreamEntry>();
  private pendingRpc = new Map<string, PendingRpc>();
  private listeners = new Set<(meta?: Record<string, any>) => void>();
  private watchdogTimer: NodeJS.Timeout | null = null;
  private serverActive = false;

  setServerActive(v: boolean) {
    this.serverActive = v;
  }

  isServerActive(): boolean {
    return this.serverActive;
  }

  startWatchdog() {
    this.stopWatchdog();
    this.watchdogTimer = setInterval(() => {
      void this.checkOfflineNodes();
    }, 15_000);
  }

  stopWatchdog() {
    if (this.watchdogTimer) {
      clearInterval(this.watchdogTimer);
      this.watchdogTimer = null;
    }
  }

  subscribe(fn: (meta?: Record<string, any>) => void): () => void {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  }

  notifyChange(meta?: Record<string, any>) {
    for (const fn of Array.from(this.listeners)) {
      try {
        fn(meta);
      } catch {
        // ignore listener failure
      }
    }
  }

  listPairedNodeRows(): PairedNodeRow[] {
    try {
      return db
        .prepare('SELECT * FROM paired_nodes ORDER BY created_at ASC')
        .all() as unknown as PairedNodeRow[];
    } catch {
      return [];
    }
  }

  resolvePairedNode(hostQuery?: string): PairedNodeRow | null {
    const q = String(hostQuery || '').trim();
    if (!q || q === 'local' || q === 'all') return null;
    const rows = this.listPairedNodeRows();
    return (
      rows.find((r) => r.id === q || r.name === q) ||
      rows.find((r) => r.name.toLowerCase() === q.toLowerCase()) ||
      null
    );
  }

  isNodeOnline(row: PairedNodeRow): boolean {
    const hasStream = this.rpcStreams.has(row.id);
    if (hasStream) return true;
    return row.status === 'online' && Date.now() - row.last_seen_at < NODE_OFFLINE_THRESHOLD_MS;
  }

  ingestTelemetry(node: PairedNodeRow, payload: NodeTelemetryPayload) {
    const now = Date.now();
    const prevOnline = this.isNodeOnline(node);
    const meta = payload.meta || {};
    const bMeta = payload.buildMeta || {};

    const nextChip = String(meta.chip || node.chip || '');
    const nextOs = String(meta.osVersion || node.os_version || '');
    const nextArch = String(meta.arch || node.arch || '');
    const nextCores = Number(meta.coreCount || node.core_count || 0);
    const nextMemGb = Number(
      meta.memoryGb ??
        (payload.macmon?.memory?.ram_total
          ? Number((payload.macmon.memory.ram_total / 1024 ** 3).toFixed(1))
          : node.memory_gb || 0),
    );
    const nextLanIp = String(meta.lanIp || node.lan_ip || '');
    const nextTsIp = String(meta.tailscaleIp ?? node.tailscale_ip ?? '');
    const nextAgentVer = String(bMeta.tag || (bMeta.version ? `v${bMeta.version}` : '') || node.agent_version || '');
    const nextCommit = String(bMeta.commit || node.agent_commit || '');
    const nextBuiltAt = String(bMeta.builtAt || node.agent_built_at || '');

    const versionChanged = nextAgentVer !== node.agent_version;

    db.prepare(
      `UPDATE paired_nodes SET
         chip = ?, os_version = ?, arch = ?, core_count = ?, memory_gb = ?,
         lan_ip = ?, tailscale_ip = ?, agent_version = ?, agent_commit = ?, agent_built_at = ?,
         status = 'online', last_seen_at = ?
       WHERE id = ?`,
    ).run(
      nextChip,
      nextOs,
      nextArch,
      nextCores,
      nextMemGb,
      nextLanIp,
      nextTsIp,
      nextAgentVer,
      nextCommit,
      nextBuiltAt,
      now,
      node.id,
    );

    const curLive: LiveNodeState = this.liveMap.get(node.id) || {
      telemetryAt: 0,
      lastPersistTs: 0,
      lastServicePersistTs: 0,
      services: [],
    };
    curLive.telemetry = payload;
    curLive.telemetryAt = now;

    // Persist hardware sample every >= 10s into Hub SQLite (`macmon_samples` + `macmon_samples_hourly`)
    if (now - curLive.lastPersistTs >= 10_000) {
      curLive.lastPersistTs = now;
      const mac = payload.macmon;
      const cpuPct = mac
        ? (mac.cpu_active_ratio ?? mac.cpu_usage_pct ?? 0) * 100
        : payload.cpuBreakdownFallback?.pct ?? 0;
      const ramTotal = mac?.memory?.ram_total ? mac.memory.ram_total / 1024 ** 3 : nextMemGb;
      const ramUsed = mac?.memory?.ram_usage
        ? mac.memory.ram_usage / 1024 ** 3
        : payload.memBreakdown
          ? payload.memBreakdown.appGb + payload.memBreakdown.wiredGb + payload.memBreakdown.compressedGb
          : 0;
      const memPct = ramTotal > 0 ? Math.min(100, (ramUsed / ramTotal) * 100) : 0;
      const netIn = mac
        ? (mac.net_in ?? 0) / (1024 * 1024)
        : (payload.netInterfaces || []).reduce((s, i) => s + (i.rxRateMb || 0), 0);
      const netOut = mac
        ? (mac.net_out ?? 0) / (1024 * 1024)
        : (payload.netInterfaces || []).reduce((s, i) => s + (i.txRateMb || 0), 0);
      recordMacmonSample({
        ts: now,
        hostId: node.name,
        cpuPct,
        memPct,
        memPressure: mac?.memory?.pressure_percent ?? Math.round(memPct * 0.55),
        gpuPct: mac ? (mac.gpu_scaled_ratio ?? 0) * 100 : 0,
        cpuTemp: mac?.temp?.cpu_temp_avg ?? 0,
        gpuTemp: mac?.temp?.gpu_temp_avg ?? 0,
        fanRpm: mac?.fans?.[0]?.rpm ?? 0,
        sysPower: mac?.sys_power ?? 0,
        chipPower: mac?.chip_power ?? 0,
        diskReadMb: mac ? (mac.disk_read ?? 0) / (1024 * 1024) : 0,
        diskWriteMb: mac ? (mac.disk_write ?? 0) / (1024 * 1024) : 0,
        netInMb: netIn,
        netOutMb: netOut,
      });
    }

    // Persist node service probes when new probe cycle arrives
    if (Array.isArray(payload.services) && payload.services.length > 0) {
      const normalized = payload.services.map((s) => ({ ...s, host: node.name }));
      curLive.services = normalized;
      const checkedTs = Number(payload.servicesCheckedAt || normalized[0]?.checkedAt || now);
      if (checkedTs > curLive.lastServicePersistTs) {
        curLive.lastServicePersistTs = checkedTs;
        for (const s of normalized) {
          const layersJson = JSON.stringify(s.layers || []);
          db.prepare(
            `INSERT INTO service_checks (ts, host_id, service_id, status, latency_ms, summary, layers_json)
             VALUES (?, ?, ?, ?, ?, ?, ?)`,
          ).run(checkedTs, node.name, s.id, s.status, Number(s.latencyMs || 0), s.summary || '', layersJson);
          recordServiceCheckHourly({
            ts: checkedTs,
            hostId: node.name,
            serviceId: s.id,
            status: s.status,
            latencyMs: Number(s.latencyMs || 0),
            summary: s.summary || '',
            layersJson,
          });
        }
        void evaluateServiceAlerts(normalized);
      }
    } else if (Array.isArray(payload.services)) {
      curLive.services = [];
    }

    this.liveMap.set(node.id, curLive);

    void evaluateNodeOfflineAlerts({ nodeName: node.name, online: true, lastSeenAt: now });

    if (!prevOnline || versionChanged || node.status !== 'online') {
      this.notifyChange({ event: 'node_update', nodeId: node.id, nodeName: node.name });
    }
  }

  registerRpcStream(nodeId: string, entry: RpcStreamEntry): () => void {
    const prev = this.rpcStreams.get(nodeId);
    this.rpcStreams.set(nodeId, entry);
    if (prev && prev.streamId !== entry.streamId) {
      try {
        prev.close();
      } catch {
        // ignore old stream cleanup error
      }
    }
    this.notifyChange({ event: 'rpc_connected', nodeId });
    return () => {
      const cur = this.rpcStreams.get(nodeId);
      if (cur && cur.streamId === entry.streamId) {
        this.rpcStreams.delete(nodeId);
        this.notifyChange({ event: 'rpc_disconnected', nodeId });
      }
    };
  }

  resolveRpcResult(nodeId: string, res: RpcResponse): boolean {
    const pending = this.pendingRpc.get(res.id);
    if (!pending || pending.nodeId !== nodeId) return false;
    clearTimeout(pending.timer);
    this.pendingRpc.delete(res.id);
    if (res.ok) {
      pending.resolve(res.result);
    } else {
      pending.reject(new Error(res.error || 'Remote RPC error'));
    }
    return true;
  }

  async callNodeRpc<T = any>(
    nodeIdOrName: string,
    method: NodeRpcMethod,
    params: Record<string, any> = {},
    timeoutMs = 15_000,
  ): Promise<T> {
    const node = this.resolvePairedNode(nodeIdOrName);
    if (!node) {
      throw new Error(`Paired node "${nodeIdOrName}" not found`);
    }
    const stream = this.rpcStreams.get(node.id);
    if (!stream) {
      throw new Error(`Node "${node.name}" is currently offline (no active reverse-RPC stream)`);
    }

    const reqId = `rpc-${Date.now()}-${crypto.randomBytes(4).toString('hex')}`;
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingRpc.delete(reqId);
        reject(new Error(`RPC "${method}" to node "${node.name}" timed out after ${timeoutMs}ms`));
      }, timeoutMs);
      this.pendingRpc.set(reqId, { nodeId: node.id, resolve, reject, timer });
      stream.send({ id: reqId, method, params }).catch((err) => {
        clearTimeout(timer);
        this.pendingRpc.delete(reqId);
        reject(err instanceof Error ? err : new Error(String(err)));
      });
    });
  }

  private async checkOfflineNodes() {
    const now = Date.now();
    const rows = this.listPairedNodeRows();
    let changed = false;
    for (const row of rows) {
      const hasRpc = this.rpcStreams.has(row.id);
      const alive = hasRpc || now - row.last_seen_at <= NODE_OFFLINE_THRESHOLD_MS;
      if (!alive && row.status === 'online') {
        db.prepare("UPDATE paired_nodes SET status = 'offline' WHERE id = ?").run(row.id);
        changed = true;
      }
      if (!alive && row.last_seen_at > 0) {
        await evaluateNodeOfflineAlerts({
          nodeName: row.name,
          online: false,
          lastSeenAt: row.last_seen_at,
        });
      }
    }
    if (changed) {
      this.notifyChange({ event: 'watchdog' });
    }
  }

  async rotateNodeToken(nodeId: string): Promise<{ nodeId: string; nodeName: string; rotated: boolean; pushedLive: boolean }> {
    const node = this.resolvePairedNode(nodeId);
    if (!node) throw new Error(`Paired node "${nodeId}" not found`);
    const nextToken = generateNodeToken();
    const nextHash = sha256Hex(nextToken);
    let pushedLive = false;
    if (this.rpcStreams.has(node.id)) {
      try {
        await this.callNodeRpc(node.id, 'rotate_token', { newToken: nextToken }, 8_000);
        pushedLive = true;
      } catch {
        // node unreachable mid-call; caller still sees pushedLive=false or can re-pair
        throw new Error(`Failed to deliver new credential to online node "${node.name}"`);
      }
    }
    db.prepare('UPDATE paired_nodes SET token_hash = ? WHERE id = ?').run(nextHash, node.id);
    this.notifyChange({ event: 'token_rotated', nodeId: node.id });
    return { nodeId: node.id, nodeName: node.name, rotated: true, pushedLive };
  }

  async unpairNode(nodeId: string): Promise<{ deleted: boolean; nodeName?: string }> {
    const node = this.resolvePairedNode(nodeId);
    if (!node) return { deleted: false };
    if (this.rpcStreams.has(node.id)) {
      try {
        await this.callNodeRpc(node.id, 'unpair', {}, 3_000);
      } catch {
        // best-effort notify before revoking
      }
    }
    const stream = this.rpcStreams.get(node.id);
    if (stream) {
      try {
        stream.close();
      } catch {
        // ignore
      }
      this.rpcStreams.delete(node.id);
    }
    this.liveMap.delete(node.id);
    db.prepare('DELETE FROM paired_nodes WHERE id = ?').run(node.id);
    void evaluateNodeOfflineAlerts({ nodeName: node.name, online: true, lastSeenAt: Date.now() });
    this.notifyChange({ event: 'unpaired', nodeId: node.id, nodeName: node.name });
    return { deleted: true, nodeName: node.name };
  }

  getNodeLiveState(nodeId: string): LiveNodeState | undefined {
    return this.liveMap.get(nodeId);
  }

  getNodeProcesses(nodeId: string): HostProcess[] {
    return this.liveMap.get(nodeId)?.telemetry?.topProcesses || [];
  }

  getNodeContainers(nodeId: string): NativeContainerRow[] {
    return this.liveMap.get(nodeId)?.telemetry?.containers || [];
  }

  getNodeServicesRaw(node: PairedNodeRow): ServiceStatusSnapshot[] {
    const live = this.liveMap.get(node.id);
    if (live?.services?.length) return live.services;
    // Fallback to most recent recorded snapshots per service_id for offline/rebooted node
    try {
      const rows = db
        .prepare(
          `SELECT sc.*
           FROM service_checks sc
           INNER JOIN (
             SELECT service_id, MAX(ts) AS max_ts
             FROM service_checks
             WHERE host_id = ?
             GROUP BY service_id
           ) latest ON sc.service_id = latest.service_id AND sc.ts = latest.max_ts
           WHERE sc.host_id = ?
           ORDER BY sc.service_id ASC`,
        )
        .all(node.name, node.name) as Array<any>;
      return rows.map((r) => {
        let layers = [];
        try {
          layers = JSON.parse(r.layers_json || '[]');
        } catch {
          layers = [];
        }
        return {
          id: String(r.service_id),
          badge: '',
          host: node.name,
          group: 'host',
          name: String(r.service_id),
          status: (r.status === 'down' || r.status === 'warn' ? r.status : 'up') as 'up' | 'warn' | 'down',
          latencyMs: Number(r.latency_ms || 0),
          summary: String(r.summary || ''),
          layers,
          logService: String(r.service_id),
          forceDirectTelegram: false,
          source: 'dropin',
          editable: true,
          checkedAt: Number(r.ts || Date.now()),
          uptime24h: 100,
          strip: [],
        } satisfies ServiceStatusSnapshot;
      });
    } catch {
      return [];
    }
  }

  getNodeServicesForRange(node: PairedNodeRow, range: ServiceRange): ServiceStatusSnapshot[] {
    const raw = this.getNodeServicesRaw(node);
    return raw.map((s) => {
      const { uptimePct, strip, buckets } = computeServiceHistory(node.name, s.id, range);
      return {
        ...s,
        host: node.name,
        range,
        uptimePct,
        strip,
        buckets,
      };
    });
  }

  listManagedHosts(): ManagedHostEntry[] {
    const localName = getLocalHostName();
    const beszelHosts = listBeszelHosts();
    const beszelLocal = beszelHosts.find((h) => h.isLocal);
    const localMeta = localCollector.meta;
    const localBuild = getBuildMeta();
    const mac = localCollector.latest;
    const beszelLocalLatest = beszelLocal ? undefined : undefined;
    const localCpuPct = Number(
      (mac ? (mac.cpu_active_ratio ?? mac.cpu_usage_pct) * 100 : localCollector.cpuBreakdownFallback?.pct ?? 0).toFixed(1),
    );

    const result: ManagedHostEntry[] = [
      {
        id: beszelLocal?.id || 'local',
        name: localName,
        host: localMeta.tailscaleIp || localMeta.lanIp || '127.0.0.1',
        port: String(process.env.PORT || 8095),
        status: 'up',
        isLocal: true,
        role: 'hub',
        source: 'local',
        chip: localMeta.chip || beszelLocal?.info?.m || 'macOS',
        memoryGb: localMeta.memoryGb || Number((os.totalmem() / 1024 ** 3).toFixed(1)),
        osVersion: localMeta.osVersion || beszelLocal?.info?.k || '',
        arch: localMeta.arch,
        coreCount: localMeta.coreCount || beszelLocal?.info?.c || os.cpus().length,
        lanIp: localMeta.lanIp,
        tailscaleIp: localMeta.tailscaleIp,
        agentVersion: localBuild.tag || `v${APP_VERSION}`,
        agentCommit: localBuild.commit,
        agentBuiltAt: localBuild.builtAt,
        lastSeenAt: Date.now(),
        rpcConnected: true,
        cpuPct: localCpuPct,
        info: beszelLocal?.info || {
          m: localMeta.chip,
          c: localMeta.coreCount,
          k: localMeta.osVersion,
          u: mac?.uptime ?? os.uptime(),
        },
      },
    ];

    const seenNames = new Set<string>([localName.toLowerCase()]);

    for (const row of this.listPairedNodeRows()) {
      seenNames.add(row.name.toLowerCase());
      const online = this.isNodeOnline(row);
      const live = this.liveMap.get(row.id);
      const nMac = live?.telemetry?.macmon;
      const cpuPct = online
        ? Number(
            (nMac
              ? (nMac.cpu_active_ratio ?? nMac.cpu_usage_pct) * 100
              : live?.telemetry?.cpuBreakdownFallback?.pct ?? 0
            ).toFixed(1),
          )
        : undefined;

      result.push({
        id: row.id,
        name: row.name,
        host: row.tailscale_ip || row.lan_ip || 'outbound',
        port: 'node',
        status: online ? 'up' : 'down',
        isLocal: false,
        role: 'node',
        source: 'paired',
        chip: row.chip || 'Mac Node',
        memoryGb: row.memory_gb || 0,
        osVersion: row.os_version || 'macOS',
        arch: row.arch || '',
        coreCount: row.core_count || 0,
        lanIp: row.lan_ip || '',
        tailscaleIp: row.tailscale_ip || '',
        agentVersion: row.agent_version || '',
        agentCommit: row.agent_commit || '',
        agentBuiltAt: row.agent_built_at || '',
        lastSeenAt: row.last_seen_at,
        rpcConnected: this.rpcStreams.has(row.id),
        cpuPct,
        info: {
          m: row.chip || 'Mac Node',
          k: row.os_version || 'macOS',
          c: row.core_count || 0,
          u: live?.telemetry?.uptimeSec ?? nMac?.uptime ?? 0,
        },
      });
    }

    // Optional Beszel compatibility layer (for future Linux / NAS or legacy Beszel agents)
    for (const bh of beszelHosts) {
      if (bh.isLocal || seenNames.has(bh.name.toLowerCase())) continue;
      seenNames.add(bh.name.toLowerCase());
      result.push({
        id: bh.id,
        name: bh.name,
        host: bh.host,
        port: bh.port,
        status: bh.status,
        isLocal: false,
        role: 'beszel',
        source: 'beszel',
        chip: bh.info?.m || 'Remote Node',
        osVersion: bh.info?.k || '',
        coreCount: bh.info?.c || 0,
        agentVersion: bh.info?.v ? `v${String(bh.info.v).replace(/^v/i, '')}` : '',
        info: bh.info,
      });
    }

    return result;
  }

  buildPairedNodeOverview(node: PairedNodeRow, rangeParam?: string) {
    const range = (['1h', '24h', '7d', '30d'].includes(rangeParam || '') ? rangeParam : '1h') as
      | '1h'
      | '24h'
      | '7d'
      | '30d';
    const live = this.liveMap.get(node.id);
    const tel = live?.telemetry;
    const mac = tel?.macmon || null;
    const online = this.isNodeOnline(node);
    const msMap = {
      '1h': 3600 * 1000,
      '24h': 24 * 3600 * 1000,
      '7d': 7 * 24 * 3600 * 1000,
      '30d': 30 * 24 * 3600 * 1000,
    };
    const since = Date.now() - msMap[range];

    let histRows: Array<any> = [];
    if (range !== '1h') {
      histRows = getMacmonHourlyHistory(node.name, since);
    }
    if (histRows.length < 4) {
      histRows = db
        .prepare('SELECT * FROM macmon_samples WHERE host_id = ? AND ts >= ? ORDER BY ts ASC')
        .all(node.name, since) as Array<any>;
    }
    if (histRows.length > 72) {
      const step = Math.ceil(histRows.length / 72);
      const downsampled: any[] = [];
      for (let i = 0; i < histRows.length; i += step) downsampled.push(histRows[i]);
      if (downsampled[downsampled.length - 1] !== histRows[histRows.length - 1]) {
        downsampled.push(histRows[histRows.length - 1]);
      }
      histRows = downsampled;
    }

    const history = histRows.map((r) => ({
      ts: r.ts,
      cpu: r.cpu_pct,
      mem: r.mem_pct,
      memPressure: r.mem_pressure,
      gpu: r.gpu_pct,
      temp: Math.max(r.cpu_temp, r.gpu_temp),
      cpuTemp: r.cpu_temp,
      gpuTemp: r.gpu_temp,
      sysPower: r.sys_power,
      diskMb: Number((r.disk_read_mb + r.disk_write_mb).toFixed(2)),
      diskReadMb: Number(r.disk_read_mb.toFixed(2)),
      diskWriteMb: Number(r.disk_write_mb.toFixed(2)),
      netInMb: r.net_in_mb,
      netOutMb: r.net_out_mb,
    }));

    const latestHist = histRows.length ? histRows[histRows.length - 1] : null;
    const cpuPct = Number(
      (mac
        ? (mac.cpu_active_ratio ?? mac.cpu_usage_pct) * 100
        : tel?.cpuBreakdownFallback?.pct ?? latestHist?.cpu_pct ?? 0
      ).toFixed(1),
    );
    const cpuBreakdown = tel?.cpuBreakdownFallback
      ? {
          user: tel.cpuBreakdownFallback.user,
          system: tel.cpuBreakdownFallback.system,
          idle: tel.cpuBreakdownFallback.idle,
        }
      : {
          user: Number((cpuPct * 0.72).toFixed(1)),
          system: Number((cpuPct * 0.28).toFixed(1)),
          idle: Number(Math.max(0, 100 - cpuPct).toFixed(1)),
        };

    const cores: Array<{ label: string; pct: number; tier: 'P' | 'S' }> = [];
    if (mac?.cpu_tiers?.length) {
      for (const tier of mac.cpu_tiers) {
        const t = tier.label === 'S' ? 'S' : 'P';
        tier.cores.forEach((c, idx) => {
          cores.push({ label: `${t}${idx + 1}`, pct: Math.round((c.active_ratio || 0) * 100), tier: t });
        });
      }
    }

    const ramTotalGb = Number(
      (mac?.memory?.ram_total ? mac.memory.ram_total / 1024 ** 3 : node.memory_gb || 0).toFixed(1),
    );
    const mbd = tel?.memBreakdown || null;
    const ramUsedGb = Number(
      (mac?.memory?.ram_usage
        ? mac.memory.ram_usage / 1024 ** 3
        : mbd
          ? mbd.appGb + mbd.wiredGb + mbd.compressedGb
          : ramTotalGb && latestHist?.mem_pct
            ? (ramTotalGb * latestHist.mem_pct) / 100
            : 0
      ).toFixed(1),
    );
    const ramPct = Number((ramTotalGb ? Math.min(100, (ramUsedGb / ramTotalGb) * 100) : latestHist?.mem_pct ?? 0).toFixed(1));
    const swapTotalGb = Number((mac?.memory?.swap_total ? mac.memory.swap_total / 1024 ** 3 : 0).toFixed(2));
    const swapUsedGb = Number((mac?.memory?.swap_usage ? mac.memory.swap_usage / 1024 ** 3 : 0).toFixed(2));

    const gpuPct = Number((mac ? (mac.gpu_scaled_ratio ?? 0) * 100 : latestHist?.gpu_pct ?? 0).toFixed(1));
    const cpuTemp = Number((mac?.temp?.cpu_temp_avg ?? latestHist?.cpu_temp ?? 0).toFixed(1));
    const gpuTemp = Number((mac?.temp?.gpu_temp_avg ?? latestHist?.gpu_temp ?? 0).toFixed(1));
    const maxTemp = Number(Math.max(cpuTemp, gpuTemp).toFixed(1));

    const sensors =
      cpuTemp > 0 || gpuTemp > 0
        ? [
            ...(cpuTemp > 0 ? [{ name: 'CPU', rawName: 'CPU Avg', temp: cpuTemp }] : []),
            ...(gpuTemp > 0 ? [{ name: 'GPU', rawName: 'GPU Avg', temp: gpuTemp }] : []),
          ]
        : [];

    const diskStats = tel?.diskStats || { totalGb: 0, usedGb: 0, pct: 0 };
    const netIfaces = tel?.netInterfaces || [];
    const netInMb = Number(
      (mac ? mac.net_in / (1024 * 1024) : netIfaces.reduce((s, i) => s + i.rxRateMb, 0)).toFixed(2),
    );
    const netOutMb = Number(
      (mac ? mac.net_out / (1024 * 1024) : netIfaces.reduce((s, i) => s + i.txRateMb, 0)).toFixed(2),
    );

    const services = this.getNodeServicesForRange(node, normalizeServiceRange(range));

    return {
      ts: live?.telemetryAt || node.last_seen_at || Date.now(),
      range,
      host: {
        id: node.id,
        name: node.name,
        status: online ? 'up' : 'down',
        isLocal: false,
        meta: {
          hostname: node.name,
          chip: node.chip || 'Mac Node',
          osVersion: node.os_version || 'macOS',
          arch: node.arch || '',
          coreCount: node.core_count || 0,
          lanIp: node.lan_ip || '',
          tailscaleIp: node.tailscale_ip || '',
        },
        uptimeSec: tel?.uptimeSec ?? mac?.uptime ?? 0,
      },
      cpu: {
        pct: cpuPct,
        breakdown: cpuBreakdown,
        loadAvg: tel?.loadAvg || [0, 0, 0],
        pFreqMhz: Math.round(mac?.ecpu_freq_mhz ?? 0),
        sFreqMhz: Math.round(mac?.pcpu_freq_mhz ?? 0),
        powerW: Number((mac?.cpu_power ?? 0).toFixed(2)),
        activeRatioPct: Number(((mac?.cpu_active_ratio ?? 0) * 100).toFixed(1)),
        cores,
      },
      memory: {
        totalGb: ramTotalGb,
        usedGb: ramUsedGb,
        pct: ramPct,
        pressurePct: mac?.memory?.pressure_percent ?? Math.round(ramPct * 0.55),
        pressureLevel: mac?.memory?.pressure_level ?? 0,
        swapTotalGb,
        swapUsedGb,
        powerW: Number((mac?.ram_power ?? 0).toFixed(2)),
        breakdown: mbd,
      },
      gpu: {
        name: 'Apple GPU',
        pct: gpuPct,
        freqMhz: Math.round(mac?.gpu_freq_mhz ?? 0),
        memUsedGb: Number(((mac?.gpu_mem_in_use ?? 0) / 1024 ** 3).toFixed(2)),
        memAllocGb: Number(((mac?.gpu_mem_alloc ?? 0) / 1024 ** 3).toFixed(2)),
        powerW: Number((mac?.gpu_power ?? 0).toFixed(2)),
      },
      power: {
        sysW: Number((mac?.sys_power ?? 0).toFixed(2)),
        chipW: Number((mac?.chip_power ?? 0).toFixed(2)),
        dcInW: Number((mac?.dc_in_power ?? 0).toFixed(2)),
        cpuW: Number((mac?.cpu_power ?? 0).toFixed(2)),
        gpuW: Number((mac?.gpu_power ?? 0).toFixed(2)),
        aneW: Number((mac?.ane_power ?? 0).toFixed(2)),
        ramDcsW: Number(((mac?.ram_power ?? 0) + (mac?.dcs_power ?? 0)).toFixed(2)),
      },
      thermal: {
        cpuAvg: cpuTemp,
        gpuAvg: gpuTemp,
        maxTemp,
        fanRpm: mac?.fans?.[0]?.rpm ?? 0,
        fanMaxRpm: mac?.fans?.[0]?.max_rpm ?? 4900,
        sensors,
      },
      disk: {
        totalGb: diskStats.totalGb,
        usedGb: diskStats.usedGb,
        pct: diskStats.pct,
        readMb: Number((mac ? mac.disk_read / (1024 * 1024) : 0).toFixed(2)),
        writeMb: Number((mac ? mac.disk_write / (1024 * 1024) : 0).toFixed(2)),
        totalReadTb: 0,
        totalWriteTb: 0,
        nandTemp: 0,
      },
      network: {
        inMb: netInMb,
        outMb: netOutMb,
        interfaces: netIfaces,
      },
      history,
      services,
    };
  }
}

export const nodeRegistry = new NodeRegistry();
