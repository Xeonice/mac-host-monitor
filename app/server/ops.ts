import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import yaml from 'js-yaml';
import {
  db,
  getAlertRules,
  getRecentAlertEvents,
  updateAlertRule,
} from './db.js';
import {
  dispatchNotification,
  getAlertChannelsStatus,
} from './alerts.js';
import {
  getBeszelContainers,
  getBeszelHistory,
  getBeszelLatestStats,
  getLocalHostName,
  listBeszelHosts,
} from './beszel.js';
import {
  CONFIG_DIR,
  DATA_DIR,
  SERVICES_D_DIR,
  VECTOR_D_DIR,
  detectDockerSocket,
  expandHome,
  findExecutable,
  getDefaultHostname,
  isNodeMode,
  loadNodeConfig,
  readEnvFile,
} from './env.js';
import { listLogHosts, listLogServices, queryLogs } from './logs.js';
import { localCollector } from './macmon.js';
import { nodeRegistry, queryHubInternal, type ManagedHostEntry } from './nodes.js';
import { getBuildMeta } from './version.js';
import {
  computeServiceHistory,
  normalizeServiceRange,
  probeAllReadOnly,
  probeScheduler,
  type ServiceRange,
  type ServiceStatusSnapshot,
} from './probes.js';

const execFileAsync = promisify(execFile);

export function safeSlug(raw: string): string {
  return (
    raw
      .toLowerCase()
      .replace(/[^a-z0-9_]+/g, '_')
      .replace(/^_+|_+$/g, '')
      .slice(0, 40) || 'svc'
  );
}

export function safeId(raw: string): string {
  return (
    raw
      .toLowerCase()
      .replace(/[^a-z0-9-_]+/g, '-')
      .replace(/^-+|-+$/g, '')
      .slice(0, 48) || `svc-${Date.now()}`
  );
}

export function normalizeRange(raw?: string | null): ServiceRange {
  return normalizeServiceRange(raw);
}

function maskTail(val: string | null | undefined): string | null {
  if (!val) return null;
  const s = String(val).trim();
  if (s.startsWith('*')) return s;
  if (s.length <= 4) return '****';
  return `***${s.slice(-4)}`;
}

// ==================== FLEET IPC HELPERS ====================

export async function getManagedHostsAsync(): Promise<ManagedHostEntry[]> {
  if (nodeRegistry.isServerActive()) {
    return nodeRegistry.listManagedHosts();
  }
  const ipc = await queryHubInternal<{ hosts: ManagedHostEntry[] }>('/api/internal/nodes');
  if (ipc && Array.isArray(ipc.hosts)) {
    return ipc.hosts;
  }
  return nodeRegistry.listManagedHosts();
}

export async function resolvePairedNodeAsync(host?: string): Promise<ManagedHostEntry | null> {
  const q = String(host || '').trim().toLowerCase();
  if (!q || q === 'local' || q === 'all') return null;
  const hosts = await getManagedHostsAsync();
  return (
    hosts.find(
      (h) => h.source === 'paired' && (h.id.toLowerCase() === q || h.name.toLowerCase() === q),
    ) || null
  );
}

export type ReadonlyNodeRpcMethod =
  | 'discover_services'
  | 'list_services'
  | 'get_doctor'
  | 'list_log_sources'
  | 'check_updates'
  | 'list_workloads';

export async function callReadonlyNodeRpc<T = any>(
  nodeId: string,
  _nodeName: string,
  method: ReadonlyNodeRpcMethod,
  params: Record<string, any> = {},
): Promise<T> {
  if (nodeRegistry.isServerActive()) {
    return nodeRegistry.callNodeRpc<T>(nodeId, method, params, 15_000);
  }
  const ipc = await queryHubInternal<{ ok: boolean; result: T; error?: string }>(
    `/api/internal/nodes/${encodeURIComponent(nodeId)}/rpc`,
    { method: 'POST', body: { method, params }, timeoutMs: 18_000 },
  );
  if (!ipc) {
    throw new Error('Hub internal IPC unavailable (ensure local.monitor.web is running on Hub)');
  }
  if (!ipc.ok) {
    throw new Error(ipc.error || 'Remote RPC failed');
  }
  return ipc.result;
}

// ==================== HOST METRICS & TRENDS ====================

interface MacmonRow {
  ts: number;
  host_id: string;
  cpu_pct: number;
  mem_pct: number;
  mem_pressure: number;
  gpu_pct: number;
  cpu_temp: number;
  gpu_temp: number;
  fan_rpm: number;
  sys_power: number;
  chip_power: number;
  disk_read_mb: number;
  disk_write_mb: number;
  net_in_mb: number;
  net_out_mb: number;
}

function getLatestMacmonRow(hostId: string): MacmonRow | null {
  try {
    const row = db
      .prepare('SELECT * FROM macmon_samples WHERE host_id = ? ORDER BY ts DESC LIMIT 1')
      .get(hostId) as MacmonRow | undefined;
    if (row) return row;
    const anyRow = db
      .prepare('SELECT * FROM macmon_samples ORDER BY ts DESC LIMIT 1')
      .get() as MacmonRow | undefined;
    return anyRow || null;
  } catch {
    return null;
  }
}

function getMacmonRangeRows(hostId: string, range: ServiceRange): MacmonRow[] {
  const msMap: Record<ServiceRange, number> = {
    '1h': 3600_000,
    '24h': 24 * 3600_000,
    '7d': 7 * 24 * 3600_000,
    '30d': 30 * 24 * 3600_000,
  };
  const since = Date.now() - msMap[range];
  try {
    return db
      .prepare('SELECT * FROM macmon_samples WHERE host_id = ? AND ts >= ? ORDER BY ts ASC')
      .all(hostId, since) as unknown as MacmonRow[];
  } catch {
    return [];
  }
}

function round1(v: number): number {
  return Number((Number.isFinite(v) ? v : 0).toFixed(1));
}

function round2(v: number): number {
  return Number((Number.isFinite(v) ? v : 0).toFixed(2));
}

function formatPairedOverviewAsHostMetrics(
  ov: any,
  allHosts: ManagedHostEntry[],
  range: ServiceRange,
  includeSeries?: boolean,
) {
  const chart: Array<any> = Array.isArray(ov.chartSeries) ? ov.chartSeries : [];
  const avg = (arr: number[]) => (arr.length ? arr.reduce((a, b) => a + b, 0) / arr.length : 0);
  const max = (arr: number[]) => (arr.length ? Math.max(...arr) : 0);
  const cpus = chart.map((p) => Number(p.cpu || 0));
  const mems = chart.map((p) => Number(p.mem || 0));
  const gpus = chart.map((p) => Number(p.gpu || 0));
  const temps = chart.map((p) => Number(p.temp || 0)).filter((t) => t > 0);
  const powers = chart.map((p) => Number(p.sysPower || 0)).filter((w) => w > 0);

  const trend: Record<string, any> = {
    range,
    samples: chart.length,
    avgCpuPct: round1(avg(cpus)),
    peakCpuPct: round1(max(cpus)),
    avgMemPct: round1(avg(mems)),
    peakMemPct: round1(max(mems)),
    avgGpuPct: round1(avg(gpus)),
    peakTempC: round1(max(temps)),
  };
  if (powers.length) {
    trend.avgSysPowerW = round1(avg(powers));
    trend.peakSysPowerW = round1(max(powers));
  }
  if (includeSeries && chart.length) {
    const step = Math.max(1, Math.ceil(chart.length / 24));
    trend.series = chart
      .filter((_, i) => i % step === 0 || i === chart.length - 1)
      .map((p) => ({
        ts: new Date(p.ts).toISOString(),
        cpu: round1(Number(p.cpu || 0)),
        mem: round1(Number(p.mem || 0)),
        gpu: round1(Number(p.gpu || 0)),
        temp: round1(Number(p.temp || 0)),
      }));
  }

  return {
    ts: ov.ts || Date.now(),
    availableHosts: allHosts.map((h) => ({
      name: h.name,
      status: h.status,
      isLocal: h.isLocal,
      role: h.role,
      source: h.source,
      host: h.host,
    })),
    host: {
      id: ov.host?.id || '',
      name: ov.host?.name || '',
      status: ov.host?.status || 'down',
      isLocal: false,
      cores: ov.host?.meta?.coreCount || 0,
      uptimeSec: Math.round(ov.host?.uptimeSec || 0),
    },
    current: {
      cpuPct: round1(ov.cpu?.pct ?? 0),
      loadAvg: (ov.cpu?.loadAvg || [0, 0, 0]).map(round2),
      memory: {
        usedGb: round1(ov.memory?.usedGb ?? 0),
        totalGb: round1(ov.memory?.totalGb ?? 0),
        usedPct: round1(ov.memory?.pct ?? 0),
        pressurePct: ov.memory?.pressurePct ?? null,
        swapUsedGb: round2(ov.memory?.swapUsedGb ?? 0),
        swapTotalGb: round2(ov.memory?.swapTotalGb ?? 0),
      },
      gpu: {
        pct: round1(ov.gpu?.pct ?? 0),
        powerW: round2(ov.gpu?.powerW ?? 0),
      },
      power:
        ov.power && (ov.power.sysW || ov.power.chipW)
          ? { sysW: round2(ov.power.sysW || 0), chipW: round2(ov.power.chipW || 0) }
          : null,
      thermal: {
        cpuTempC: ov.thermal?.cpuAvg ? round1(ov.thermal.cpuAvg) : null,
        gpuTempC: ov.thermal?.gpuAvg ? round1(ov.thermal.gpuAvg) : null,
        maxTempC: round1(ov.thermal?.maxTemp ?? 0),
        fanRpm: ov.thermal?.fanRpm ?? null,
        hottestSensors: (ov.thermal?.sensors || []).slice(0, 5),
      },
      disk: {
        usedGb: round1(ov.disk?.usedGb ?? 0),
        totalGb: round1(ov.disk?.totalGb ?? 0),
        usedPct: round1(ov.disk?.pct ?? 0),
        readMBs: round2(ov.disk?.readMb ?? 0),
        writeMBs: round2(ov.disk?.writeMb ?? 0),
      },
      network: {
        inMBs: round2(ov.network?.inMb ?? 0),
        outMBs: round2(ov.network?.outMb ?? 0),
      },
      sampleAgeSec: ov.ts ? Math.max(0, Math.round((Date.now() - ov.ts) / 1000)) : null,
    },
    trend,
  };
}

export async function getHostMetrics(opts: {
  host?: string;
  range?: ServiceRange;
  includeSeries?: boolean;
} = {}) {
  const range = normalizeRange(opts.range || '1h');
  const allHosts = await getManagedHostsAsync();
  const paired = await resolvePairedNodeAsync(opts.host);
  if (paired) {
    let ov: any = null;
    if (nodeRegistry.isServerActive()) {
      const row = nodeRegistry.resolvePairedNode(paired.id);
      if (row) ov = nodeRegistry.buildPairedNodeOverview(row, range);
    } else {
      ov = await queryHubInternal(
        `/api/internal/nodes/overview?host=${encodeURIComponent(paired.name)}&range=${encodeURIComponent(range)}`,
      );
      if (!ov) {
        const row = nodeRegistry.resolvePairedNode(paired.id);
        if (row) ov = nodeRegistry.buildPairedNodeOverview(row, range);
      }
    }
    if (ov) {
      return formatPairedOverviewAsHostMetrics(ov, allHosts, range, opts.includeSeries);
    }
  }

  const hosts = listBeszelHosts();
  const fallbackLocalName = getLocalHostName();
  const selected =
    hosts.find((h) => h.name === opts.host || h.id === opts.host) ||
    hosts.find((h) => h.isLocal) ||
    hosts[0] || {
      id: 'local',
      name: fallbackLocalName,
      host: '127.0.0.1',
      port: '45876',
      status: 'up',
      isLocal: true,
      info: {},
    };

  const beszelLatest = selected.id !== 'local' ? getBeszelLatestStats(selected.id) : null;
  const beszelHistory = selected.id !== 'local' ? getBeszelHistory(selected.id, range) : [];
  const macmonLatest = selected.isLocal ? getLatestMacmonRow(selected.name) : null;
  const macmonRows = selected.isLocal ? localCollector.getMacmonHistory(range, selected.name) : [];

  const liveMac = selected.isLocal ? localCollector.latest : null;
  const cpuFallback = selected.isLocal ? localCollector.cpuBreakdownFallback : null;
  const cpuPct = round1(
    (liveMac ? (liveMac.cpu_active_ratio ?? liveMac.cpu_usage_pct) * 100 : undefined) ??
      cpuFallback?.pct ??
      macmonLatest?.cpu_pct ??
      beszelLatest?.cpu ??
      0,
  );
  const ramTotalGb = round1(beszelLatest?.m ?? localCollector.meta.memoryGb ?? os.totalmem() / 1024 ** 3);
  const memBd = selected.isLocal ? localCollector.memBreakdown : null;
  const ramUsedGb = round1(
    beszelLatest?.mu ??
      (liveMac?.memory?.ram_usage
        ? liveMac.memory.ram_usage / 1024 ** 3
        : memBd
          ? memBd.appGb + memBd.wiredGb + memBd.compressedGb
          : macmonLatest
            ? (ramTotalGb * macmonLatest.mem_pct) / 100
            : 0),
  );
  const ramPct = round1(beszelLatest?.mp ?? macmonLatest?.mem_pct ?? (ramTotalGb ? (ramUsedGb / ramTotalGb) * 100 : 0));
  const gpuBeszel = beszelLatest?.g ? Object.values(beszelLatest.g)[0] : undefined;
  const gpuPct = round1(macmonLatest?.gpu_pct ?? gpuBeszel?.u ?? 0);

  const sensorEntries = beszelLatest?.t
    ? Object.entries(beszelLatest.t)
        .map(([name, temp]) => ({ name, temp: round1(temp) }))
        .sort((a, b) => b.temp - a.temp)
    : [];
  const maxTempC = round1(
    Math.max(
      0,
      macmonLatest?.cpu_temp ?? 0,
      macmonLatest?.gpu_temp ?? 0,
      ...sensorEntries.map((s) => s.temp),
    ),
  );

  // Build trend summary from highest-resolution source for requested range (native macmon rollups prioritized over Beszel)
  const seriesSource: Array<{ ts: number; cpu: number; mem: number; gpu: number; temp: number; power?: number }> =
    selected.isLocal && macmonRows.length >= 2
      ? macmonRows.map((r) => ({
          ts: Number(r.ts),
          cpu: Number(r.cpu_pct || 0),
          mem: Number(r.mem_pct || 0),
          gpu: Number(r.gpu_pct || 0),
          temp: Math.max(Number(r.cpu_temp || 0), Number(r.gpu_temp || 0)),
          power: Number(r.sys_power || 0),
        }))
      : beszelHistory.map((p) => ({
          ts: p.ts,
          cpu: p.cpu,
          mem: p.mem,
          gpu: p.gpu,
          temp: p.temp,
        }));

  const avg = (arr: number[]) => (arr.length ? arr.reduce((a, b) => a + b, 0) / arr.length : 0);
  const max = (arr: number[]) => (arr.length ? Math.max(...arr) : 0);

  const cpus = seriesSource.map((p) => p.cpu);
  const mems = seriesSource.map((p) => p.mem);
  const gpus = seriesSource.map((p) => p.gpu);
  const temps = seriesSource.map((p) => p.temp).filter((t) => t > 0);
  const powers = seriesSource.map((p) => p.power).filter((w): w is number => typeof w === 'number' && w > 0);

  const trend: Record<string, any> = {
    range,
    samples: seriesSource.length,
    avgCpuPct: round1(avg(cpus)),
    peakCpuPct: round1(max(cpus)),
    avgMemPct: round1(avg(mems)),
    peakMemPct: round1(max(mems)),
    avgGpuPct: round1(avg(gpus)),
    peakTempC: round1(max(temps)),
  };
  if (powers.length) {
    trend.avgSysPowerW = round1(avg(powers));
    trend.peakSysPowerW = round1(max(powers));
  }
  if (opts.includeSeries && seriesSource.length) {
    const step = Math.max(1, Math.ceil(seriesSource.length / 24));
    trend.series = seriesSource
      .filter((_, i) => i % step === 0 || i === seriesSource.length - 1)
      .map((p) => ({
        ts: new Date(p.ts).toISOString(),
        cpu: round1(p.cpu),
        mem: round1(p.mem),
        gpu: round1(p.gpu),
        temp: round1(p.temp),
      }));
  }

  const nativeDisk = selected.isLocal ? localCollector.diskStats : { usedGb: 0, totalGb: 0, pct: 0 };
  const nativeNet = selected.isLocal ? localCollector.netInterfaces : [];
  const fallbackNetIn = nativeNet.reduce((s, i) => s + i.rxRateMb, 0);
  const fallbackNetOut = nativeNet.reduce((s, i) => s + i.txRateMb, 0);

  return {
    ts: Date.now(),
    availableHosts: allHosts.map((h) => ({
      name: h.name,
      status: h.status,
      isLocal: h.isLocal,
      role: h.role,
      source: h.source,
      host: h.host,
    })),
    host: {
      id: selected.id,
      name: selected.name,
      status: selected.status,
      isLocal: selected.isLocal,
      cores: selected.info?.c || (selected.isLocal ? os.cpus().length : 0),
      uptimeSec: Math.round(selected.info?.u || (selected.isLocal ? os.uptime() : 0)),
    },
    current: {
      cpuPct,
      loadAvg: (beszelLatest?.la || (selected.isLocal ? os.loadavg() : [0, 0, 0])).map(round2),
      memory: {
        usedGb: ramUsedGb,
        totalGb: ramTotalGb,
        usedPct: ramPct,
        pressurePct: macmonLatest?.mem_pressure ?? null,
        swapUsedGb: round2(beszelLatest?.su ?? 0),
        swapTotalGb: round2(beszelLatest?.s ?? 0),
      },
      gpu: {
        pct: gpuPct,
        powerW: round2(gpuBeszel?.p ?? 0),
      },
      power: macmonLatest
        ? {
            sysW: round2(macmonLatest.sys_power),
            chipW: round2(macmonLatest.chip_power),
          }
        : null,
      thermal: {
        cpuTempC: macmonLatest ? round1(macmonLatest.cpu_temp) : null,
        gpuTempC: macmonLatest ? round1(macmonLatest.gpu_temp) : null,
        maxTempC,
        fanRpm: macmonLatest?.fan_rpm ?? null,
        hottestSensors: sensorEntries.slice(0, 5),
      },
      disk: {
        usedGb: round1(nativeDisk.totalGb > 0 ? nativeDisk.usedGb : beszelLatest?.du ?? 0),
        totalGb: round1(nativeDisk.totalGb > 0 ? nativeDisk.totalGb : beszelLatest?.d ?? 0),
        usedPct: round1(nativeDisk.totalGb > 0 ? nativeDisk.pct : beszelLatest?.dp ?? 0),
        readMBs: round2(macmonLatest?.disk_read_mb ?? beszelLatest?.dios?.[0] ?? 0),
        writeMBs: round2(macmonLatest?.disk_write_mb ?? beszelLatest?.dios?.[1] ?? 0),
      },
      network: {
        inMBs: round2(macmonLatest?.net_in_mb ?? (fallbackNetIn || beszelLatest?.nr || 0)),
        outMBs: round2(macmonLatest?.net_out_mb ?? (fallbackNetOut || beszelLatest?.ns || 0)),
      },
      sampleAgeSec: macmonLatest ? Math.max(0, Math.round((Date.now() - macmonLatest.ts) / 1000)) : null,
    },
    trend,
  };
}

// ==================== WORKLOADS (CONTAINERS & TOP PROCESSES) ====================

export interface HostProcessInfo {
  pid: number;
  cpu: number;
  memPct: number;
  rssMb: number;
  name: string;
  args: string;
}

function extractProcessName(args: string): string {
  const macOsBin = args.match(/\/Contents\/MacOS\/([^/\n]+?)(?:\s+--|\s+-\S|\s+\/|$)/);
  if (macOsBin?.[1]) {
    return macOsBin[1].trim().slice(0, 64);
  }
  const firstTok = args.split(/\s+/)[0] || args;
  return (firstTok.split('/').pop() || firstTok).replace(/:$/, '').slice(0, 64);
}

export async function sampleTopHostProcesses(): Promise<HostProcessInfo[]> {
  try {
    const { stdout } = await execFileAsync('ps', ['-axo', 'pid=,pcpu=,pmem=,rss=,args='], {
      maxBuffer: 16 * 1024 * 1024,
      timeout: 4000,
    });
    const rows: HostProcessInfo[] = [];
    for (const line of stdout.split('\n')) {
      const t = line.trim();
      if (!t) continue;
      const m = t.match(/^(\d+)\s+([\d.]+)\s+([\d.]+)\s+(\d+)\s+(.*)$/);
      if (!m) continue;
      const pid = Number(m[1]);
      const cpu = Number(m[2]);
      const memPct = Number(m[3]);
      const rssKb = Number(m[4]);
      const args = (m[5] || '').trim();
      if (!args) continue;
      rows.push({
        pid,
        cpu: Number(cpu.toFixed(1)),
        memPct: Number(memPct.toFixed(1)),
        rssMb: Number((rssKb / 1024).toFixed(1)),
        name: extractProcessName(args),
        args: args.slice(0, 180),
      });
    }
    return rows;
  } catch {
    return [];
  }
}

export async function listWorkloads(opts: {
  host?: string;
  kind?: 'all' | 'containers' | 'processes';
  sortBy?: 'cpu' | 'memory';
  query?: string;
  limit?: number;
} = {}) {
  const kind = opts.kind || 'all';
  const sortBy = opts.sortBy || 'cpu';
  const limit = Math.min(Math.max(1, Number(opts.limit || 15)), 50);
  const q = (opts.query || '').trim().toLowerCase();

  const paired = await resolvePairedNodeAsync(opts.host);
  let targetName = '';
  let containers: Array<{ name: string; image: string; status: string; cpu: number; memory: number }> = [];
  let processes: HostProcessInfo[] = [];

  if (paired) {
    targetName = paired.name;
    let rawCtrs: any[] = [];
    let rawProcs: any[] = [];
    if (nodeRegistry.isServerActive()) {
      rawCtrs = nodeRegistry.getNodeContainers(paired.id);
      rawProcs = nodeRegistry.getNodeProcesses(paired.id);
    } else {
      const ipc = await queryHubInternal<{ host: string; containers: any[]; processes: any[] }>(
        `/api/internal/nodes/workloads?host=${encodeURIComponent(paired.name)}`,
      );
      rawCtrs = ipc?.containers || nodeRegistry.getNodeContainers(paired.id);
      rawProcs = ipc?.processes || nodeRegistry.getNodeProcesses(paired.id);
    }
    if (kind === 'all' || kind === 'containers') containers = [...rawCtrs];
    if (kind === 'all' || kind === 'processes') processes = [...rawProcs];
  } else {
    const hosts = listBeszelHosts();
    const target =
      hosts.find((h) => h.name === opts.host || h.id === opts.host) ||
      hosts.find((h) => h.isLocal) ||
      hosts[0];
    targetName = target?.name || getLocalHostName();

    const beszelCtrs = target && (kind === 'all' || kind === 'containers') ? getBeszelContainers(target.id) : [];
    const isLocalTarget = !target || target.isLocal;
    containers =
      kind === 'all' || kind === 'containers'
        ? beszelCtrs.length > 0
          ? beszelCtrs
          : isLocalTarget
            ? [...localCollector.containers]
            : []
        : [];
    if ((kind === 'all' || kind === 'processes') && isLocalTarget) {
      processes = await sampleTopHostProcesses();
    }
  }

  if (q) {
    containers = containers.filter(
      (c) => String(c.name || '').toLowerCase().includes(q) || String(c.image || '').toLowerCase().includes(q),
    );
    processes = processes.filter(
      (p) =>
        String(p.name || '').toLowerCase().includes(q) ||
        String(p.args || '').toLowerCase().includes(q) ||
        String(p.pid) === q,
    );
  }

  containers.sort((a, b) => (sortBy === 'memory' ? (b.memory || 0) - (a.memory || 0) : (b.cpu || 0) - (a.cpu || 0)));
  processes.sort((a, b) =>
    sortBy === 'memory'
      ? (b.rssMb || 0) - (a.rssMb || 0) || (b.cpu || 0) - (a.cpu || 0)
      : (b.cpu || 0) - (a.cpu || 0) || (b.rssMb || 0) - (a.rssMb || 0),
  );

  return {
    host: targetName || getLocalHostName(),
    sortBy,
    ...(kind === 'all' || kind === 'containers'
      ? {
          containersTotal: containers.length,
          containers: containers.slice(0, limit).map((c) => ({
            name: c.name,
            image: c.image,
            status: c.status,
            cpuPct: round2(Number(c.cpu || 0)),
            memoryMb: round1(Number(c.memory || 0)),
          })),
        }
      : {}),
    ...(kind === 'all' || kind === 'processes'
      ? {
          processesTotal: processes.length,
          processes: processes.slice(0, limit),
        }
      : {}),
  };
}

// ==================== SERVICES STATUS + MULTI-RANGE SLA ====================

function formatServiceOverviewItem(s: ServiceStatusSnapshot & { buckets?: any[]; uptimePct?: number }, range: ServiceRange) {
  const hist = computeServiceHistory(s.host, s.id, range);
  const buckets = Array.isArray(s.buckets) && s.buckets.length ? s.buckets : hist.buckets;
  const uptimePct = typeof s.uptimePct === 'number' ? s.uptimePct : hist.uptimePct;
  const totalProbes = buckets.reduce((sum: number, b: any) => sum + Number(b.total || 0), 0);
  const warnProbes = buckets.reduce((sum: number, b: any) => sum + Number(b.warnCount || 0), 0);
  const downProbes = buckets.reduce((sum: number, b: any) => sum + Number(b.downCount || 0), 0);
  const incidentBuckets = buckets
    .filter((b: any) => b.status === 'warn' || b.status === 'down')
    .map((b: any) => ({
      startTs: new Date(b.startTs).toISOString(),
      endTs: new Date(b.endTs).toISOString(),
      status: b.status,
      uptimePct: b.uptimePct,
      probes: { total: b.total, up: b.upCount, warn: b.warnCount, down: b.downCount },
      avgLatencyMs: b.avgLatencyMs,
      maxLatencyMs: b.maxLatencyMs,
      incident: b.incident
        ? {
            ts: new Date(b.incident.ts).toISOString(),
            status: b.incident.status,
            summary: b.incident.summary,
            failedLayers: b.incident.failedLayers,
          }
        : undefined,
    }));

  return {
    id: s.id,
    name: s.name,
    badge: s.badge || undefined,
    host: s.host,
    group: s.group,
    source: s.source,
    status: s.status,
    latencyMs: s.latencyMs,
    summary: s.summary,
    layers: s.layers,
    logService: s.logService,
    range,
    uptimePct,
    probesInRange: { total: totalProbes, warn: warnProbes, down: downProbes },
    incidents: incidentBuckets,
  };
}

async function getPairedNodeServicesList(node: ManagedHostEntry, range: ServiceRange): Promise<ServiceStatusSnapshot[]> {
  if (nodeRegistry.isServerActive()) {
    const row = nodeRegistry.resolvePairedNode(node.id);
    return row ? nodeRegistry.getNodeServicesForRange(row, range) : [];
  }
  const ipc = await queryHubInternal<{ services: ServiceStatusSnapshot[] }>(
    `/api/internal/nodes/services?host=${encodeURIComponent(node.name)}&range=${encodeURIComponent(range)}`,
  );
  if (ipc && Array.isArray(ipc.services)) return ipc.services;
  const row = nodeRegistry.resolvePairedNode(node.id);
  return row ? nodeRegistry.getNodeServicesForRange(row, range) : [];
}

export async function getServicesOverview(opts: {
  host?: string;
  range?: ServiceRange;
  incidentsOnly?: boolean;
  useCachedSnapshots?: boolean;
} = {}) {
  const range = normalizeRange(opts.range || '24h');
  const hostQ = String(opts.host || '').trim();
  const isAllHosts = hostQ.toLowerCase() === 'all';
  const pairedTarget = !isAllHosts && hostQ ? await resolvePairedNodeAsync(hostQ) : null;

  let combined: ServiceStatusSnapshot[] = [];
  if (pairedTarget) {
    combined = await getPairedNodeServicesList(pairedTarget, range);
  } else {
    const localSnaps: ServiceStatusSnapshot[] =
      opts.useCachedSnapshots && probeScheduler.snapshots.length > 0
        ? probeScheduler.snapshots
        : await probeAllReadOnly();
    const localFiltered = hostQ && !isAllHosts ? localSnaps.filter((s) => s.host === hostQ) : localSnaps;
    combined.push(...localFiltered);

    if (isAllHosts) {
      const allHosts = await getManagedHostsAsync();
      const pairedNodes = allHosts.filter((h) => h.source === 'paired');
      const perNode = await Promise.all(pairedNodes.map((n) => getPairedNodeServicesList(n, range)));
      for (const arr of perNode) combined.push(...arr);
    }
  }

  const detailed = combined.map((s) => formatServiceOverviewItem(s as any, range));

  const outServices = opts.incidentsOnly
    ? detailed.filter((s) => s.status !== 'up' || s.incidents.length > 0)
    : detailed;

  return {
    range,
    summary: {
      total: detailed.length,
      up: detailed.filter((s) => s.status === 'up').length,
      warn: detailed.filter((s) => s.status === 'warn').length,
      down: detailed.filter((s) => s.status === 'down').length,
      withIncidentsInRange: detailed.filter((s) => s.incidents.length > 0).length,
    },
    services: outServices,
  };
}

// ==================== LOG SOURCES (VECTOR.D) ====================

export function listLogSources() {
  if (!fs.existsSync(VECTOR_D_DIR)) return [];
  return fs
    .readdirSync(VECTOR_D_DIR)
    .filter((f) => /\.ya?ml$/i.test(f) && !f.startsWith('.'))
    .sort()
    .map((file) => {
      const full = path.join(VECTOR_D_DIR, file);
      let paths: string[] = [];
      try {
        const parsed = yaml.load(fs.readFileSync(full, 'utf-8')) as any;
        const sources = parsed?.sources || {};
        for (const s of Object.values(sources) as any[]) {
          if (Array.isArray(s?.include)) paths.push(...s.include);
        }
      } catch {
        // ignore
      }
      return { file, fullPath: full, paths };
    });
}

export async function addLogSource(params: { service: string; logPath: string; reload?: boolean }) {
  const svc = params.service.trim();
  if (!svc) throw new Error('service 名称不能为空');
  const expanded = expandHome(params.logPath.trim());
  if (!expanded) throw new Error('日志文件路径不能为空');

  const slug = safeSlug(svc);
  fs.mkdirSync(VECTOR_D_DIR, { recursive: true });
  const targetFile = path.join(VECTOR_D_DIR, `cli-${slug}.yaml`);
  const prevContent = fs.existsSync(targetFile) ? fs.readFileSync(targetFile, 'utf-8') : null;

  const nodeMode = isNodeMode();
  const nodeCfg = nodeMode ? loadNodeConfig() : null;
  if (nodeMode && !nodeCfg) {
    throw new Error('Node role active but node.env configuration is missing or incomplete');
  }

  const sinkUri = nodeCfg
    ? `${nodeCfg.hubUrl}/api/node/logs/ingest`
    : 'http://127.0.0.1:9428/insert/jsonline?_stream_fields=service,source_type,host&_msg_field=message&_time_field=timestamp';

  const sinkDef: Record<string, any> = {
    type: 'http',
    inputs: [`cli_norm_${slug}`],
    uri: sinkUri,
    encoding: { codec: 'json' },
    framing: { method: 'newline_delimited' },
    compression: 'gzip',
    batch: { max_bytes: 524288, timeout_secs: 2 },
  };
  if (nodeCfg) {
    sinkDef.auth = { strategy: 'bearer', token: nodeCfg.nodeToken };
    if (nodeCfg.cfClientId && nodeCfg.cfClientSecret) {
      sinkDef.request = {
        headers: {
          'CF-Access-Client-Id': nodeCfg.cfClientId,
          'CF-Access-Client-Secret': nodeCfg.cfClientSecret,
        },
      };
    }
  }

  const doc = {
    sources: {
      [`cli_src_${slug}`]: {
        type: 'file',
        read_from: 'end',
        include: [expanded],
      },
    },
    transforms: {
      [`cli_norm_${slug}`]: {
        type: 'remap',
        inputs: [`cli_src_${slug}`],
        source: [
          '.source_type = "host"',
          `.service = ${JSON.stringify(svc)}`,
          `.host = ${JSON.stringify(nodeCfg?.nodeName || getDefaultHostname())}`,
          'msg = string(.message) ?? ""',
          'if match(msg, r\'(?i)\\b(fatal|panic|crit|critical)\\b\') {',
          '  .level = "fatal"',
          '} else if match(msg, r\'(?i)\\b(error|err|exception|traceback)\\b\') {',
          '  .level = "error"',
          '} else if match(msg, r\'(?i)\\b(warn|warning)\\b\') {',
          '  .level = "warn"',
          '} else if match(msg, r\'(?i)\\b(debug|trace)\\b\') {',
          '  .level = "debug"',
          '} else {',
          '  .level = "info"',
          '}',
        ].join('\n'),
      },
    },
    sinks: {
      [`cli_vl_${slug}`]: sinkDef,
    },
  };

  const rendered = `# Managed by mhm CLI/MCP (${new Date().toISOString()})\n${yaml.dump(doc, {
    noRefs: true,
    lineWidth: 140,
  })}`;
  fs.writeFileSync(targetFile, rendered, { mode: nodeCfg ? 0o600 : 0o644, encoding: 'utf-8' });

  const vectorBin = findExecutable(['/opt/homebrew/bin/vector', '/usr/local/bin/vector']);
  const baseVectorYaml = path.join(CONFIG_DIR, 'vector.yaml');
  let validated = false;
  if (vectorBin && fs.existsSync(baseVectorYaml)) {
    try {
      await execFileAsync(
        vectorBin,
        ['validate', '--no-environment', '--config-yaml', baseVectorYaml, '--config-dir', VECTOR_D_DIR],
        { timeout: 10_000 },
      );
      validated = true;
    } catch (err: any) {
      if (prevContent !== null) fs.writeFileSync(targetFile, prevContent, 'utf-8');
      else fs.unlinkSync(targetFile);
      throw new Error(`vector validate 失败（已自动回滚）：${err?.stderr || err?.stdout || err?.message}`);
    }
  }

  let reloaded = false;
  if (params.reload !== false) {
    const uid = process.getuid ? process.getuid() : 501;
    try {
      await execFileAsync('launchctl', ['kickstart', '-k', `gui/${uid}/local.monitor.vector`], { timeout: 5000 });
      reloaded = true;
    } catch {
      reloaded = false;
    }
  }

  return {
    service: svc,
    path: expanded,
    file: targetFile,
    validated,
    reloaded,
  };
}

export async function removeLogSource(serviceOrSlug: string, reload = true) {
  const slug = safeSlug(serviceOrSlug);
  const targetFile = path.join(VECTOR_D_DIR, `cli-${slug}.yaml`);
  if (!fs.existsSync(targetFile)) {
    return { deleted: false, file: targetFile, reason: '未找到该 CLI/MCP 管理的日志源配置文件' };
  }
  fs.unlinkSync(targetFile);
  let reloaded = false;
  if (reload) {
    const uid = process.getuid ? process.getuid() : 501;
    try {
      await execFileAsync('launchctl', ['kickstart', '-k', `gui/${uid}/local.monitor.vector`], { timeout: 5000 });
      reloaded = true;
    } catch {
      reloaded = false;
    }
  }
  return { deleted: true, file: targetFile, reloaded };
}

// ==================== ALERTS CENTER (REDACTED) ====================

export async function getAlertsOverview(limit = 20) {
  const safeLimit = Math.min(Math.max(1, Number(limit || 20)), 100);
  const [channels, rules, events] = await Promise.all([
    getAlertChannelsStatus(),
    Promise.resolve(getAlertRules()),
    Promise.resolve(getRecentAlertEvents(safeLimit)),
  ]);

  return {
    channels: {
      webhook: channels.hermes,
      telegramDirect: {
        configured: channels.telegramDirect.configured,
        chatIdMasked: maskTail(channels.telegramDirect.chatId),
      },
    },
    rules: rules.map((r) => ({
      id: r.id,
      name: r.name,
      kind: r.kind,
      threshold: r.threshold,
      duration_mins: r.duration_mins,
      channel: r.channel,
      enabled: Boolean(r.enabled),
      description: r.description,
    })),
    events: events.map((e) => ({
      id: e.id,
      ts: new Date(e.ts).toISOString(),
      host: e.host_id,
      ruleId: e.rule_id,
      target: e.target,
      severity: e.severity,
      title: e.title,
      message: e.message,
      channel: e.channel_used,
      delivered: Boolean(e.delivered),
    })),
  };
}

export function setAlertRule(
  id: string,
  patch: { enabled?: boolean; threshold?: number; duration_mins?: number },
) {
  const updated = updateAlertRule(id, patch);
  if (!updated) return null;
  return {
    id: updated.id,
    name: updated.name,
    kind: updated.kind,
    threshold: updated.threshold,
    duration_mins: updated.duration_mins,
    channel: updated.channel,
    enabled: Boolean(updated.enabled),
    description: updated.description,
  };
}

export async function triggerTestAlert(mode: 'webhook' | 'direct' = 'webhook') {
  const forceDirect = mode === 'direct';
  const hostId = getLocalHostName();
  return dispatchNotification({
    hostId,
    ruleId: 'manual_test',
    target: forceDirect ? 'Telegram 直发通道' : 'Webhook 告警通道',
    severity: 'info',
    title: forceDirect ? '测试告警（Telegram 直发）' : 'Test Alert',
    message: forceDirect
      ? `这是一条来自 ${hostId} 主机监控台的 Telegram 直发测试消息（via CLI/MCP）。`
      : `This is a test notification from ${hostId} Host Monitor (via CLI/MCP).`,
    forceDirect,
  });
}

// ==================== DOCTOR DIAGNOSTICS ====================

async function checkHttpOk(url: string, timeoutMs = 2000): Promise<{ ok: boolean; status: number; body?: any }> {
  try {
    const res = await fetch(url, { signal: AbortSignal.timeout(timeoutMs) });
    let body: any;
    try {
      body = await res.json();
    } catch {
      body = undefined;
    }
    return { ok: res.ok, status: res.status, body };
  } catch {
    return { ok: false, status: 0 };
  }
}

async function checkLaunchAgent(label: string): Promise<{ label: string; loaded: boolean; pid: number | null }> {
  const uid = process.getuid ? process.getuid() : 501;
  try {
    const { stdout } = await execFileAsync('launchctl', ['print', `gui/${uid}/${label}`], { timeout: 2500 });
    const pidMatch = stdout.match(/\bpid\s*=\s*(\d+)/);
    return { label, loaded: true, pid: pidMatch ? Number(pidMatch[1]) : null };
  } catch {
    return { label, loaded: false, pid: null };
  }
}

export function isMcpHttpConfigured(): boolean {
  const env = readEnvFile(process.env.MCP_ENV_FILE || path.join(CONFIG_DIR, 'mcp.env'));
  const enabledRaw = (process.env.MCP_HTTP_ENABLED || env.MCP_HTTP_ENABLED || '').trim().toLowerCase();
  const hasToken = Boolean(
    (process.env.MCP_API_TOKEN || env.MCP_API_TOKEN || '').trim() ||
      (process.env.MCP_READONLY_TOKEN || env.MCP_READONLY_TOKEN || '').trim(),
  );
  return enabledRaw === 'true' && hasToken;
}

export async function runDoctor() {
  const searchBins = (name: string) =>
    findExecutable([`/opt/homebrew/bin/${name}`, `/usr/local/bin/${name}`, `/usr/bin/${name}`]);

  const bins = {
    node: process.execPath,
    nodeVersion: process.version,
    beszel: searchBins('beszel'),
    beszelAgent: searchBins('beszel-agent'),
    victoriaLogs: searchBins('victoria-logs'),
    vector: searchBins('vector'),
    macmon: searchBins('macmon'),
    cloudflared: searchBins('cloudflared'),
  };

  const dockerSocket = detectDockerSocket();

  if (isNodeMode()) {
    const nodeCfg = loadNodeConfig();
    const nodeLabels = ['local.monitor.node', 'local.monitor.vector'];
    const [agents, hubPing] = await Promise.all([
      Promise.all(nodeLabels.map(checkLaunchAgent)),
      nodeCfg ? checkHttpOk(`${nodeCfg.hubUrl}/api/node/ping`, 3000) : Promise.resolve({ ok: false, status: 0 }),
    ]);

    const issues: string[] = [];
    if (!nodeCfg) issues.push('Missing or incomplete node.env configuration');
    if (!bins.vector) issues.push('Recommended: brew install vectordotdev/brew/vector for log forwarding');
    if (os.arch() === 'arm64' && !bins.macmon) {
      issues.push('Recommended: brew install macmon for Apple Silicon GPU/power/fan telemetry');
    }
    const nodeAgentState = agents.find((a) => a.label === 'local.monitor.node');
    if (!nodeAgentState?.loaded || !nodeAgentState?.pid) {
      issues.push('Sub-node daemon (local.monitor.node) is not running');
    }
    if (nodeCfg && !hubPing.ok) {
      issues.push(`Hub Node Gateway unreachable (${nodeCfg.hubUrl}/api/node/ping)`);
    }

    return {
      ok: issues.filter((x) => !x.startsWith('Recommended')).length === 0,
      role: 'node',
      version: getBuildMeta(),
      host: nodeCfg?.nodeName || getDefaultHostname(),
      nodeId: nodeCfg?.nodeId || null,
      hubUrl: nodeCfg?.hubUrl || null,
      hubReachable: hubPing.ok,
      platform: `${os.platform()}/${os.arch()}`,
      configDir: CONFIG_DIR,
      servicesDDir: SERVICES_D_DIR,
      vectorDDir: VECTOR_D_DIR,
      dataDir: DATA_DIR,
      dockerSocket,
      binaries: bins,
      launchAgents: agents,
      issues,
    };
  }

  const labels = [
    'local.monitor.victorialogs',
    'local.monitor.vector',
    'local.monitor.web',
    'local.monitor.watchdog',
    'local.monitor.cloudflared',
    ...(bins.beszel ? ['local.monitor.beszel-hub', 'local.monitor.beszel-agent'] : []),
  ];

  const webPort = Number(process.env.PORT || 8095);
  const gwEnabled = (process.env.NODE_GATEWAY_ENABLED || 'true').trim().toLowerCase() !== 'false';
  const gwPort = Number(process.env.NODE_GATEWAY_PORT || 8096);

  const [agents, webHealth, vlHealth, beszelHealth, gwHealth, managedHosts] = await Promise.all([
    Promise.all(labels.map(checkLaunchAgent)),
    checkHttpOk(`http://127.0.0.1:${webPort}/api/health`),
    checkHttpOk('http://127.0.0.1:9428/health'),
    bins.beszel ? checkHttpOk('http://127.0.0.1:8090/api/health') : Promise.resolve({ ok: false, status: 0 }),
    gwEnabled ? checkHttpOk(`http://127.0.0.1:${gwPort}/api/node/ping`) : Promise.resolve({ ok: false, status: 0 }),
    getManagedHostsAsync(),
  ]);

  const beszelHosts = listBeszelHosts();
  const paired = managedHosts.filter((h) => h.source === 'paired');
  const coreHealthy = webHealth.ok && vlHealth.ok;
  const issues: string[] = [];
  if (!bins.victoriaLogs) issues.push('Missing victoria-logs (brew install victorialogs)');
  if (!bins.vector) issues.push('Missing vector (brew install vectordotdev/brew/vector)');
  if (os.arch() === 'arm64' && !bins.macmon) {
    issues.push('Recommended: brew install macmon for Apple Silicon GPU/power/fan telemetry');
  }
  if (!webHealth.ok) issues.push(`Web UI (127.0.0.1:${webPort}) is not reachable`);
  if (!vlHealth.ok) issues.push('VictoriaLogs (127.0.0.1:9428) is not reachable');
  if (gwEnabled && !gwHealth.ok) {
    issues.push(`Hub Node Gateway (127.0.0.1:${gwPort}) is not reachable`);
  }

  return {
    ok: coreHealthy && issues.filter((x) => !x.startsWith('Recommended')).length === 0,
    role: 'hub',
    version: getBuildMeta(),
    host: getDefaultHostname(),
    platform: `${os.platform()}/${os.arch()}`,
    configDir: CONFIG_DIR,
    servicesDDir: SERVICES_D_DIR,
    vectorDDir: VECTOR_D_DIR,
    dataDir: DATA_DIR,
    dockerSocket,
    beszelSystems: beszelHosts.length,
    beszel: {
      optional: true,
      installed: Boolean(bins.beszel),
      agentInstalled: Boolean(bins.beszelAgent),
      running: beszelHealth.ok,
      systems: beszelHosts.length,
    },
    nodeGateway: {
      enabled: gwEnabled,
      port: gwPort,
      ok: gwHealth.ok,
    },
    pairedNodes: {
      total: paired.length,
      online: paired.filter((h) => h.status === 'up').length,
      offline: paired.filter((h) => h.status !== 'up').length,
      nodes: paired.map((h) => ({
        id: h.id,
        name: h.name,
        status: h.status,
        rpcConnected: Boolean(h.rpcConnected),
        version: h.agentVersion || null,
      })),
    },
    mcpHttpEnabled: isMcpHttpConfigured(),
    binaries: bins,
    launchAgents: agents,
    endpoints: {
      web: webHealth,
      nodeGateway: gwHealth,
      beszel: { optional: true, ok: beszelHealth.ok, status: beszelHealth.status },
      victorialogs: { ok: vlHealth.ok, status: vlHealth.status },
    },
    issues,
  };
}

// ==================== ONE-SHOT INCIDENT TRIAGE ====================

export async function triageIncident(opts: {
  host?: string;
  service?: string;
  since?: string;
  useCachedSnapshots?: boolean;
} = {}) {
  const since = opts.since || '1h';
  const range: ServiceRange =
    since === '7d' ? '7d' : since === '24h' ? '24h' : '1h';

  const [metrics, workloads, servicesAll, alerts] = await Promise.all([
    getHostMetrics({ host: opts.host, range }),
    listWorkloads({ host: opts.host, kind: 'all', sortBy: 'cpu', limit: 8 }),
    getServicesOverview({
      host: opts.host,
      range,
      useCachedSnapshots: opts.useCachedSnapshots,
    }),
    getAlertsOverview(10),
  ]);

  const targetServiceQuery = (opts.service || '').trim().toLowerCase();
  const matchedService = targetServiceQuery
    ? servicesAll.services.find(
        (s) =>
          s.id.toLowerCase() === targetServiceQuery ||
          s.name.toLowerCase().includes(targetServiceQuery) ||
          s.logService.toLowerCase() === targetServiceQuery,
      )
    : undefined;

  const logServiceFilter = matchedService?.logService && matchedService.logService !== 'all'
    ? matchedService.logService
    : targetServiceQuery || 'all';

  let errorLogs: { query: string; entries: any[]; error?: string } = { query: '', entries: [] };
  try {
    errorLogs = await queryLogs({
      host: opts.host,
      service: logServiceFilter,
      level: 'error',
      since,
      limit: 25,
    });
  } catch (err: any) {
    errorLogs = { query: '', entries: [], error: err?.message || 'VictoriaLogs unavailable' };
  }

  // Heuristic findings for quick Agent synthesis
  const findings: string[] = [];
  if (metrics.current.cpuPct >= 80) findings.push(`High CPU usage: ${metrics.current.cpuPct}%`);
  if (metrics.current.memory.usedPct >= 85 || (metrics.current.memory.pressurePct ?? 0) >= 75) {
    findings.push(
      `Elevated memory usage: ${metrics.current.memory.usedPct}% (pressure ${metrics.current.memory.pressurePct ?? 'n/a'}%)`,
    );
  }
  if (metrics.current.thermal.maxTempC >= 85) {
    findings.push(`High temperature: ${metrics.current.thermal.maxTempC}°C`);
  }
  if (metrics.current.disk.usedPct >= 85) {
    findings.push(`Disk usage high: ${metrics.current.disk.usedPct}%`);
  }

  const unhealthySvcs = servicesAll.services.filter((s) => s.status !== 'up');
  for (const s of unhealthySvcs) {
    findings.push(`Service ${s.name} is ${s.status.toUpperCase()}: ${s.summary}`);
  }
  const incSvcs = servicesAll.services.filter((s) => s.incidents.length > 0 && s.status === 'up');
  for (const s of incSvcs) {
    findings.push(
      `Service ${s.name} had ${s.incidents.length} degraded/down bucket(s) in ${range} (uptime ${s.uptimePct}%)`,
    );
  }
  if (errorLogs.entries.length > 0) {
    findings.push(`Found ${errorLogs.entries.length} ERROR/FATAL log entries in last ${since} (service=${logServiceFilter})`);
  }
  if (findings.length === 0) {
    findings.push('All hardware metrics, monitored services, and error logs look nominal.');
  }

  return {
    ts: new Date().toISOString(),
    since,
    host: metrics.host.name,
    findings,
    hardware: {
      current: metrics.current,
      trend: metrics.trend,
    },
    topWorkloads: workloads,
    servicesSummary: servicesAll.summary,
    targetService: matchedService || null,
    unhealthyOrIncidentServices: servicesAll.services.filter((s) => s.status !== 'up' || s.incidents.length > 0),
    recentErrorLogs: {
      serviceFilter: logServiceFilter,
      count: errorLogs.entries.length,
      error: errorLogs.error,
      entries: errorLogs.entries,
    },
    recentAlerts: alerts.events,
  };
}

export { listLogHosts, listLogServices };
