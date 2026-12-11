import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import zlib from 'node:zlib';
import { Hono } from 'hono';
import { serve } from '@hono/node-server';
import { serveStatic } from '@hono/node-server/serve-static';
import { streamSSE } from 'hono/streaming';
import {
  getAlertRules,
  getRecentAlertEvents,
  pruneOldData,
  updateAlertRule,
} from './db.js';
import {
  getBeszelContainers,
  getBeszelHistory,
  getBeszelLatestStats,
  getLocalHostName,
  listBeszelHosts,
} from './beszel.js';
import { localCollector } from './macmon.js';
import {
  deleteDropinService,
  loadServicesConfig,
  normalizeServiceRange,
  probeScheduler,
  saveDropinService,
  testServiceDefinition,
  type ServiceDef,
} from './probes.js';
import { discoverLocalServices, getNodeOnboardingInfo } from './discovery.js';
import { getVictoriaLogsTailUrl, listLogHosts, listLogServices, normalizeLevel, normalizeLogHost, queryLogs } from './logs.js';
import {
  dispatchNotification,
  evaluateHardwareAlerts,
  getAlertChannelsStatus,
} from './alerts.js';
import { cfAccessMiddleware, loadAccessConfig } from './cf-access.js';
import { handleHttpMcpPost, loadMcpHttpConfig } from './mcp.js';
import {
  authenticateNodeBearer,
  completePairing,
  createPairingToken,
  ensureHubLocalToken,
  listActivePairingTokens,
  nodeRegistry,
  revokePairingToken,
  verifyHubLocalToken,
  type NodeTelemetryPayload,
  type RpcResponse,
} from './nodes.js';
import {
  checkForUpdates,
  readUpdateJobState,
  releaseWatcher,
  startBackgroundWebUpdate,
  type UpdateJobState,
} from './updater.js';
import { getBuildMeta } from './version.js';

const PORT = Number(process.env.PORT || 8095);
const HOST = process.env.HOST || '127.0.0.1';
const NODE_GATEWAY_ENABLED = (process.env.NODE_GATEWAY_ENABLED || 'true').trim().toLowerCase() !== 'false';
const NODE_GATEWAY_HOST = process.env.NODE_GATEWAY_HOST || '0.0.0.0';
const NODE_GATEWAY_PORT = Number(process.env.NODE_GATEWAY_PORT || 8096);
const VL_BASE = process.env.VICTORIALOGS_URL || 'http://127.0.0.1:9428';
const BESZEL_BASE = process.env.BESZEL_URL || 'http://127.0.0.1:8090';
// Snapshot the running process's build metadata at boot so /api/health only reports the new build after restart
const BOOT_META = getBuildMeta();

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WEB_DIR = fs.existsSync(path.join(__dirname, 'web'))
  ? path.join(__dirname, 'web')
  : path.resolve(__dirname, '../dist/web');

const app = new Hono();

// Defense-in-depth: verify Cloudflare Access JWT whenever ~/.config/macmini-monitor/access.env is configured
app.use('*', cfAccessMiddleware());

// Build merged overview payload for a given host (local Hub, paired Sub-Node, or optional Beszel host)
function buildOverview(hostParam?: string, rangeParam?: string) {
  const pairedNode = nodeRegistry.resolvePairedNode(hostParam);
  if (pairedNode) {
    return nodeRegistry.buildPairedNodeOverview(pairedNode, rangeParam);
  }

  const hosts = listBeszelHosts();
  const range = (['1h', '24h', '7d', '30d'].includes(rangeParam || '') ? rangeParam : '1h') as
    | '1h'
    | '24h'
    | '7d'
    | '30d';

  const fallbackLocalName = getLocalHostName();
  const selected =
    hosts.find((h) => h.name === hostParam || h.id === hostParam) ||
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
  const macmon = selected.isLocal ? localCollector.latest : null;
  const macmonHist = selected.isLocal ? localCollector.getMacmonHistory(range) : [];

  // Native macmon / hourly rollups support 1h/24h/7d/30d without requiring Beszel; fall back to Beszel if empty
  const history =
    selected.isLocal && macmonHist.length >= 4
      ? macmonHist.map((r) => ({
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
        }))
      : beszelHistory.map((p) => ({
          ...p,
          memPressure: macmon?.memory?.pressure_percent ?? Math.round(p.mem * 0.55),
        }));

  // Compute unified metrics
  const cpuFallback = selected.isLocal ? localCollector.cpuBreakdownFallback : null;
  const cpuPct = Number(
    (beszelLatest?.cpu ?? (macmon ? (macmon.cpu_active_ratio ?? macmon.cpu_usage_pct) * 100 : cpuFallback?.pct ?? 0)).toFixed(1),
  );
  const cpuBreakdown = {
    user: Number((beszelLatest?.cpub?.[0] ?? cpuFallback?.user ?? cpuPct * 0.72).toFixed(1)),
    system: Number((beszelLatest?.cpub?.[1] ?? cpuFallback?.system ?? cpuPct * 0.28).toFixed(1)),
    idle: Number((cpuFallback?.idle ?? Math.max(0, 100 - cpuPct)).toFixed(1)),
  };

  // Per-core array: prefer Beszel 18-core list, fallback to macmon tiers
  let cores: Array<{ label: string; pct: number; tier: 'P' | 'S' }> = [];
  if (beszelLatest?.cpus?.length) {
    const arr = beszelLatest.cpus;
    const superStart = arr.length >= 18 ? 12 : Math.floor(arr.length * 0.65);
    cores = arr.map((v, i) => ({
      label: i >= superStart ? `S${i - superStart + 1}` : `P${i + 1}`,
      pct: Math.round(v),
      tier: i >= superStart ? 'S' : 'P',
    }));
  } else if (macmon?.cpu_tiers?.length) {
    for (const tier of macmon.cpu_tiers) {
      const t = tier.label === 'S' ? 'S' : 'P';
      tier.cores.forEach((c, idx) => {
        cores.push({ label: `${t}${idx + 1}`, pct: Math.round((c.active_ratio || 0) * 100), tier: t });
      });
    }
  }

  const ramTotalGb = Number(
    (beszelLatest?.m ?? (macmon?.memory?.ram_total ? macmon.memory.ram_total / 1024 ** 3 : localCollector.meta.memoryGb || os.totalmem() / 1024 ** 3)).toFixed(1),
  );
  const localMemUsedFallback =
    selected.isLocal && !macmon?.memory?.ram_usage
      ? localCollector.memBreakdown.appGb + localCollector.memBreakdown.wiredGb + localCollector.memBreakdown.compressedGb
      : 0;
  const ramUsedGb = Number(
    (beszelLatest?.mu ?? (macmon?.memory?.ram_usage ? macmon.memory.ram_usage / 1024 ** 3 : localMemUsedFallback)).toFixed(1),
  );
  const ramPct = Number((beszelLatest?.mp ?? (ramTotalGb ? (ramUsedGb / ramTotalGb) * 100 : 0)).toFixed(1));
  const swapTotalGb = Number(
    (beszelLatest?.s ?? (macmon?.memory?.swap_total ? macmon.memory.swap_total / 1024 ** 3 : 0)).toFixed(2),
  );
  const swapUsedGb = Number(
    (beszelLatest?.su ?? (macmon?.memory?.swap_usage ? macmon.memory.swap_usage / 1024 ** 3 : 0)).toFixed(2),
  );

  const gpuBeszel = beszelLatest?.g ? Object.values(beszelLatest.g)[0] : undefined;
  const gpuPct = Number(
    (macmon ? (macmon.gpu_scaled_ratio ?? 0) * 100 : gpuBeszel?.u ?? 0).toFixed(1),
  );

  const sensors = beszelLatest?.t
    ? Object.entries(beszelLatest.t)
        .map(([k, v]) => ({
          name: k
            .replace(/^PMU\s+/, '')
            .replace(/^Apple\s+/, '')
            .replace(/^NAND\s+CH\d+\s+temp$/i, 'NAND')
            .replace(/\s+temp$/, ''),
          rawName: k,
          temp: Number(v.toFixed(1)),
        }))
        .sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }))
    : macmon
      ? [
          { name: 'CPU', rawName: 'CPU Avg', temp: Number(macmon.temp.cpu_temp_avg.toFixed(1)) },
          { name: 'GPU', rawName: 'GPU Avg', temp: Number(macmon.temp.gpu_temp_avg.toFixed(1)) },
        ]
      : [];

  const maxSensorTemp = Number(
    Math.max(
      ...(sensors.length ? sensors.map((s) => s.temp) : [0]),
      macmon?.temp?.cpu_temp_avg ?? 0,
      macmon?.temp?.gpu_temp_avg ?? 0,
    ).toFixed(1),
  );

  const beszelInterfaces = beszelLatest?.ni
    ? Object.entries(beszelLatest.ni)
        .map(([name, vals]) => ({
          name,
          txRateMb: Number(((vals[0] || 0) / (1024 * 1024)).toFixed(2)),
          rxRateMb: Number(((vals[1] || 0) / (1024 * 1024)).toFixed(2)),
          txTotalGb: Number(((vals[2] || 0) / 1024 ** 3).toFixed(2)),
          rxTotalGb: Number(((vals[3] || 0) / 1024 ** 3).toFixed(2)),
        }))
        .filter((i) => i.txTotalGb > 0.01 || i.rxTotalGb > 0.01)
        .sort((a, b) => b.txTotalGb + b.rxTotalGb - (a.txTotalGb + a.rxTotalGb))
        .slice(0, 6)
    : [];
  const interfaces =
    selected.isLocal && localCollector.netInterfaces.length > 0
      ? localCollector.netInterfaces
      : beszelInterfaces;

  const nativeDisk = selected.isLocal && localCollector.diskStats.totalGb > 0 ? localCollector.diskStats : null;
  const nativeNetIn = selected.isLocal ? localCollector.netInterfaces.reduce((s, i) => s + i.rxRateMb, 0) : 0;
  const nativeNetOut = selected.isLocal ? localCollector.netInterfaces.reduce((s, i) => s + i.txRateMb, 0) : 0;

  const diskReadMb = Number(
    (macmon ? macmon.disk_read / (1024 * 1024) : beszelLatest?.dios?.[0] ?? 0).toFixed(2),
  );
  const diskWriteMb = Number(
    (macmon ? macmon.disk_write / (1024 * 1024) : beszelLatest?.dios?.[1] ?? 0).toFixed(2),
  );

  const netInMb = Number(
    (macmon ? macmon.net_in / (1024 * 1024) : beszelLatest?.nr ?? nativeNetIn).toFixed(2),
  );
  const netOutMb = Number(
    (macmon ? macmon.net_out / (1024 * 1024) : beszelLatest?.ns ?? nativeNetOut).toFixed(2),
  );

  const services = probeScheduler.snapshots.filter((s) => s.host === selected.name);

  return {
    ts: Date.now(),
    range,
    host: {
      id: selected.id,
      name: selected.name,
      status: selected.status,
      isLocal: selected.isLocal,
      meta: selected.isLocal
        ? localCollector.meta
        : {
            hostname: selected.name,
            chip: selected.info?.m || 'Remote Node',
            osVersion: selected.info?.k || '',
            arch: '',
            coreCount: selected.info?.c || 0,
            lanIp: selected.host,
            tailscaleIp: selected.host,
          },
      uptimeSec: macmon?.uptime ?? selected.info?.u ?? 0,
    },
    cpu: {
      pct: cpuPct,
      breakdown: cpuBreakdown,
      loadAvg: beszelLatest?.la || (selected.isLocal ? os.loadavg().map((n) => Number(n.toFixed(2))) : [0, 0, 0]),
      pFreqMhz: Math.round(macmon?.ecpu_freq_mhz ?? 0),
      sFreqMhz: Math.round(macmon?.pcpu_freq_mhz ?? 0),
      powerW: Number((macmon?.cpu_power ?? 0).toFixed(2)),
      activeRatioPct: Number(((macmon?.cpu_active_ratio ?? 0) * 100).toFixed(1)),
      cores,
    },
    memory: {
      totalGb: ramTotalGb,
      usedGb: ramUsedGb,
      pct: ramPct,
      pressurePct: macmon?.memory?.pressure_percent ?? 0,
      pressureLevel: macmon?.memory?.pressure_level ?? 0,
      swapTotalGb,
      swapUsedGb,
      powerW: Number((macmon?.ram_power ?? 0).toFixed(2)),
      breakdown: selected.isLocal ? localCollector.memBreakdown : null,
    },
    gpu: {
      name: gpuBeszel?.n || 'Apple GPU',
      pct: gpuPct,
      freqMhz: Math.round(macmon?.gpu_freq_mhz ?? 0),
      memUsedGb: Number(((macmon?.gpu_mem_in_use ?? 0) / 1024 ** 3).toFixed(2)),
      memAllocGb: Number(((macmon?.gpu_mem_alloc ?? 0) / 1024 ** 3).toFixed(2)),
      powerW: Number((gpuBeszel?.p ?? macmon?.gpu_power ?? 0).toFixed(2)),
    },
    power: {
      sysW: Number((macmon?.sys_power ?? 0).toFixed(2)),
      chipW: Number((macmon?.chip_power ?? 0).toFixed(2)),
      dcInW: Number((macmon?.dc_in_power ?? 0).toFixed(2)),
      cpuW: Number((macmon?.cpu_power ?? 0).toFixed(2)),
      gpuW: Number((macmon?.gpu_power ?? 0).toFixed(2)),
      aneW: Number((macmon?.ane_power ?? 0).toFixed(2)),
      ramDcsW: Number(((macmon?.ram_power ?? 0) + (macmon?.dcs_power ?? 0)).toFixed(2)),
    },
    thermal: {
      cpuAvg: Number((macmon?.temp?.cpu_temp_avg ?? 0).toFixed(1)),
      gpuAvg: Number((macmon?.temp?.gpu_temp_avg ?? beszelLatest?.t?.['Apple GPU'] ?? 0).toFixed(1)),
      maxTemp: maxSensorTemp,
      fanRpm: macmon?.fans?.[0]?.rpm ?? 0,
      fanMaxRpm: macmon?.fans?.[0]?.max_rpm ?? 4900,
      sensors,
    },
    disk: {
      totalGb: Number((nativeDisk?.totalGb ?? beszelLatest?.d ?? 0).toFixed(1)),
      usedGb: Number((nativeDisk?.usedGb ?? beszelLatest?.du ?? 0).toFixed(1)),
      pct: Number((nativeDisk?.pct ?? beszelLatest?.dp ?? 0).toFixed(1)),
      readMb: diskReadMb,
      writeMb: diskWriteMb,
      totalReadTb: Number(((beszelLatest?.diot?.[0] ?? 0) / 1024 ** 4).toFixed(2)),
      totalWriteTb: Number(((beszelLatest?.diot?.[1] ?? 0) / 1024 ** 4).toFixed(2)),
      nandTemp: Number((beszelLatest?.t?.['NAND CH0 temp'] ?? 0).toFixed(1)),
    },
    network: {
      inMb: netInMb,
      outMb: netOutMb,
      interfaces,
    },
    history,
    services,
  };
}

// ==================== API ROUTES ====================

app.get('/api/health', (c) => {
  const access = loadAccessConfig();
  const mcpHttp = loadMcpHttpConfig();
  return c.json({
    status: 'ok',
    version: BOOT_META.version,
    tag: BOOT_META.tag,
    builtAt: BOOT_META.builtAt,
    uptimeSec: Math.round(process.uptime()),
    macmonLive: Boolean(localCollector.latest),
    servicesMonitored: probeScheduler.snapshots.length,
    lastProbeAt: probeScheduler.lastCycleAt,
    cfAccessEnabled: access.enabled,
    mcpHttpEnabled: mcpHttp.enabled,
  });
});

app.get('/api/version', async (c) => {
  const force = c.req.query('refresh') === '1' || c.req.query('force') === '1';
  const check = await checkForUpdates({ force, currentOverride: BOOT_META });
  releaseWatcher.recordCheck(check);
  const job = readUpdateJobState();
  return c.json({
    ...check,
    current: BOOT_META,
    job,
  });
});

app.get('/api/update/status', (c) => {
  return c.json({
    boot: BOOT_META,
    job: readUpdateJobState(),
  });
});

app.post('/api/update/start', async (c) => {
  const body = (await c.req.json().catch(() => ({}))) as { version?: string };
  try {
    const res = await startBackgroundWebUpdate({
      version: typeof body.version === 'string' && body.version.trim() ? body.version.trim() : undefined,
    });
    releaseWatcher.notify();
    return c.json(res, 202);
  } catch (err: any) {
    return c.json({ error: err?.message || 'Failed to start update' }, 400);
  }
});

// Optional Streamable HTTP MCP endpoint (disabled unless ~/.config/macmini-monitor/mcp.env enables it)
app.post('/mcp', (c) => handleHttpMcpPost(c));
app.get('/mcp', (c) => {
  const mcpHttp = loadMcpHttpConfig();
  if (!mcpHttp.enabled) return c.json({ error: 'Remote Streamable HTTP MCP is disabled.' }, 404);
  c.header('Allow', 'POST, DELETE');
  return c.text('Method Not Allowed: use POST /mcp with JSON-RPC 2.0', 405);
});
app.delete('/mcp', (c) => {
  const mcpHttp = loadMcpHttpConfig();
  if (!mcpHttp.enabled) return c.json({ error: 'Remote Streamable HTTP MCP is disabled.' }, 404);
  return c.body(null, 204);
});

// ==================== SHARED SUB-NODE PROTOCOL ROUTES ====================

function registerNodeProtocolRoutes(router: Hono) {
  router.get('/api/node/ping', (c) => {
    return c.json({ ok: true, role: 'node-gateway', version: BOOT_META.version });
  });

  router.post('/api/nodes/pair/complete', async (c) => {
    const body = (await c.req.json().catch(() => null)) as any;
    if (!body || typeof body !== 'object') {
      return c.json({ error: 'Invalid pairing payload' }, 400);
    }
    try {
      const issued = completePairing({
        token: String(body.token || ''),
        name: typeof body.name === 'string' ? body.name : undefined,
        chip: typeof body.chip === 'string' ? body.chip : undefined,
        osVersion: typeof body.osVersion === 'string' ? body.osVersion : undefined,
        arch: typeof body.arch === 'string' ? body.arch : undefined,
        coreCount: Number(body.coreCount || 0),
        memoryGb: Number(body.memoryGb || 0),
        lanIp: typeof body.lanIp === 'string' ? body.lanIp : undefined,
        tailscaleIp: typeof body.tailscaleIp === 'string' ? body.tailscaleIp : undefined,
        agentVersion: typeof body.agentVersion === 'string' ? body.agentVersion : undefined,
        agentCommit: typeof body.agentCommit === 'string' ? body.agentCommit : undefined,
        agentBuiltAt: typeof body.agentBuiltAt === 'string' ? body.agentBuiltAt : undefined,
      });
      return c.json(issued, 200);
    } catch (err: any) {
      const status = typeof err?.statusCode === 'number' ? err.statusCode : 400;
      return c.json({ error: err?.message || 'Pairing failed' }, status);
    }
  });

  router.post('/api/node/telemetry', async (c) => {
    const node = authenticateNodeBearer(c.req.header('authorization'));
    if (!node) return c.json({ error: 'Unauthorized node token' }, 401);
    const body = (await c.req.json().catch(() => null)) as NodeTelemetryPayload | null;
    if (!body || typeof body !== 'object') {
      return c.json({ error: 'Invalid telemetry payload' }, 400);
    }
    nodeRegistry.ingestTelemetry(node, body);
    return c.json({ ok: true, ts: Date.now() });
  });

  router.post('/api/node/logs/ingest', async (c) => {
    const node = authenticateNodeBearer(c.req.header('authorization'));
    if (!node) return c.json({ error: 'Unauthorized node token' }, 401);

    let rawBuf = Buffer.from(await c.req.arrayBuffer());
    const ce = (c.req.header('content-encoding') || '').toLowerCase();
    if (ce.includes('gzip') || (rawBuf.length >= 2 && rawBuf[0] === 0x1f && rawBuf[1] === 0x8b)) {
      try {
        rawBuf = zlib.gunzipSync(rawBuf);
      } catch {
        return c.json({ error: 'Invalid gzip log payload' }, 400);
      }
    }

    const text = rawBuf.toString('utf-8').trim();
    if (!text) return c.json({ ok: true, ingested: 0 });

    const outLines: string[] = [];
    const pushObj = (obj: any) => {
      if (!obj || typeof obj !== 'object') return;
      outLines.push(
        JSON.stringify({
          ...obj,
          host: node.name, // server-enforced node identity
        }),
      );
    };

    if (text.startsWith('[')) {
      try {
        const arr = JSON.parse(text);
        if (Array.isArray(arr)) {
          for (const item of arr) pushObj(item);
        }
      } catch {
        return c.json({ error: 'Invalid JSON array log payload' }, 400);
      }
    } else {
      for (const line of text.split(/\r?\n/)) {
        const t = line.trim();
        if (!t) continue;
        try {
          pushObj(JSON.parse(t));
        } catch {
          // ignore malformed line
        }
      }
    }

    if (!outLines.length) return c.json({ ok: true, ingested: 0 });

    const targetUrl = `${VL_BASE}/insert/jsonline?_stream_fields=host,source_type,service&_msg_field=message&_time_field=timestamp`;
    try {
      const upstream = await fetch(targetUrl, {
        method: 'POST',
        headers: { 'Content-Type': 'application/x-ndjson' },
        body: `${outLines.join('\n')}\n`,
        signal: AbortSignal.timeout(8_000),
      });
      if (!upstream.ok) {
        const msg = await upstream.text().catch(() => '');
        return c.json({ error: `VictoriaLogs ingest HTTP ${upstream.status}: ${msg.slice(0, 160)}` }, 502);
      }
      return c.json({ ok: true, ingested: outLines.length });
    } catch (err: any) {
      return c.json({ error: `VictoriaLogs unreachable: ${err?.message || 'error'}` }, 502);
    }
  });

  router.get('/api/node/rpc/stream', (c) => {
    const node = authenticateNodeBearer(c.req.header('authorization'));
    if (!node) return c.json({ error: 'Unauthorized node token' }, 401);

    return streamSSE(c, async (stream) => {
      const streamId = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
      const unsub = nodeRegistry.registerRpcStream(node.id, {
        streamId,
        send: async (rpcReq) => {
          if (stream.aborted) throw new Error('RPC stream aborted');
          await stream.writeSSE({
            event: 'rpc',
            data: JSON.stringify(rpcReq),
          });
        },
        close: () => {
          try {
            stream.abort();
          } catch {
            // ignore
          }
        },
      });
      await stream.writeSSE({
        event: 'connected',
        data: JSON.stringify({ nodeId: node.id, nodeName: node.name, ts: Date.now() }),
      });
      const keepalive = setInterval(() => {
        if (!stream.aborted) {
          void stream.writeSSE({ event: 'ping', data: String(Date.now()) });
        }
      }, 20_000);
      const cleanup = () => {
        clearInterval(keepalive);
        unsub();
      };
      stream.onAbort(cleanup);
      while (!stream.aborted) {
        await stream.sleep(15_000);
      }
      cleanup();
    });
  });

  router.post('/api/node/rpc/result', async (c) => {
    const node = authenticateNodeBearer(c.req.header('authorization'));
    if (!node) return c.json({ error: 'Unauthorized node token' }, 401);
    const body = (await c.req.json().catch(() => null)) as RpcResponse | null;
    if (!body || typeof body.id !== 'string') {
      return c.json({ error: 'Invalid RPC result' }, 400);
    }
    const matched = nodeRegistry.resolveRpcResult(node.id, body);
    return c.json({ ok: true, matched });
  });
}

registerNodeProtocolRoutes(app);

// ==================== LOOPBACK INTERNAL IPC (STDIO MCP & CLI READ-ONLY) ====================

const READONLY_RPC_METHODS = new Set([
  'discover_services',
  'list_services',
  'get_doctor',
  'list_log_sources',
  'check_updates',
  'list_workloads',
]);

app.use('/api/internal/*', async (c, next) => {
  const viaCloudflare = Boolean(c.req.header('cf-ray') || c.req.header('cf-connecting-ip'));
  if (viaCloudflare) {
    return c.json({ error: 'Forbidden: internal loopback endpoint' }, 403);
  }
  if (!verifyHubLocalToken(c.req.header('x-hub-local-token'))) {
    return c.json({ error: 'Unauthorized internal IPC call' }, 401);
  }
  return next();
});

app.get('/api/internal/nodes', (c) => {
  return c.json({ hosts: nodeRegistry.listManagedHosts() });
});

app.get('/api/internal/nodes/overview', (c) => {
  const host = c.req.query('host') || '';
  const range = c.req.query('range') || '1h';
  const node = nodeRegistry.resolvePairedNode(host);
  if (!node) return c.json({ error: 'Paired node not found' }, 404);
  return c.json(nodeRegistry.buildPairedNodeOverview(node, range));
});

app.get('/api/internal/nodes/workloads', (c) => {
  const host = c.req.query('host') || '';
  const node = nodeRegistry.resolvePairedNode(host);
  if (!node) return c.json({ error: 'Paired node not found' }, 404);
  return c.json({
    host: node.name,
    containers: nodeRegistry.getNodeContainers(node.id),
    processes: nodeRegistry.getNodeProcesses(node.id),
  });
});

app.get('/api/internal/nodes/services', (c) => {
  const host = c.req.query('host') || '';
  const range = normalizeServiceRange(c.req.query('range'));
  const node = nodeRegistry.resolvePairedNode(host);
  if (!node) return c.json({ error: 'Paired node not found' }, 404);
  return c.json({
    host: node.name,
    range,
    services: nodeRegistry.getNodeServicesForRange(node, range),
  });
});

app.post('/api/internal/nodes/:id/rpc', async (c) => {
  const id = c.req.param('id');
  const body = (await c.req.json().catch(() => null)) as { method?: string; params?: Record<string, any> } | null;
  const method = String(body?.method || '');
  if (!READONLY_RPC_METHODS.has(method)) {
    return c.json({ error: `Forbidden: RPC method "${method}" is not allowed on read-only internal IPC` }, 403);
  }
  try {
    const result = await nodeRegistry.callNodeRpc(id, method as any, body?.params || {}, 15_000);
    return c.json({ ok: true, result });
  } catch (err: any) {
    return c.json({ error: err?.message || 'Remote RPC failed' }, 502);
  }
});

// ==================== ADMIN MULTI-NODE MANAGEMENT (CF ACCESS PROTECTED) ====================

app.get('/api/nodes', (c) => {
  const hosts = nodeRegistry.listManagedHosts();
  const meta = localCollector.meta;
  const preferredHost = meta.tailscaleIp || (meta.lanIp && meta.lanIp !== '127.0.0.1' ? meta.lanIp : '127.0.0.1');
  return c.json({
    hubName: getLocalHostName(),
    hubVersion: BOOT_META.tag,
    hosts,
    gateway: {
      enabled: NODE_GATEWAY_ENABLED,
      port: NODE_GATEWAY_PORT,
      tailscaleIp: meta.tailscaleIp || '',
      lanIp: meta.lanIp || '',
      recommendedUrl: NODE_GATEWAY_ENABLED
        ? `http://${preferredHost}:${NODE_GATEWAY_PORT}`
        : `http://${preferredHost}:${PORT}`,
      cfAccessEnabled: loadAccessConfig().enabled,
    },
    activeTokens: listActivePairingTokens(),
  });
});

app.post('/api/nodes/pair', async (c) => {
  const body = (await c.req.json().catch(() => ({}))) as { hubUrl?: string; ttlMinutes?: number };
  const issued = createPairingToken({
    hubUrl: typeof body.hubUrl === 'string' ? body.hubUrl : undefined,
    ttlMinutes: typeof body.ttlMinutes === 'number' ? body.ttlMinutes : 15,
  });
  return c.json(issued, 201);
});

app.delete('/api/nodes/pair/:id', (c) => {
  const revoked = revokePairingToken(c.req.param('id'));
  return c.json({ revoked });
});

app.post('/api/nodes/:id/rotate-token', async (c) => {
  try {
    const res = await nodeRegistry.rotateNodeToken(c.req.param('id'));
    return c.json(res);
  } catch (err: any) {
    return c.json({ error: err?.message || 'Rotate token failed' }, 400);
  }
});

app.post('/api/nodes/:id/update', async (c) => {
  const body = (await c.req.json().catch(() => ({}))) as { version?: string };
  try {
    const res = await nodeRegistry.callNodeRpc(
      c.req.param('id'),
      'trigger_update',
      body.version ? { version: body.version } : {},
      15_000,
    );
    return c.json(res, 202);
  } catch (err: any) {
    return c.json({ error: err?.message || 'Remote update failed' }, 400);
  }
});

app.delete('/api/nodes/:id', async (c) => {
  const res = await nodeRegistry.unpairNode(c.req.param('id'));
  if (!res.deleted) return c.json({ error: 'Paired node not found' }, 404);
  return c.json(res);
});

app.get('/api/hosts', (c) => {
  return c.json({ hosts: nodeRegistry.listManagedHosts() });
});

app.get('/api/overview', (c) => {
  const host = c.req.query('host');
  const range = c.req.query('range') || '1h';
  return c.json(buildOverview(host, range));
});

function jobSignature(job: UpdateJobState | null): string {
  return job ? `${job.jobId}|${job.phase}|${job.progress}|${job.updatedAt}` : '';
}

app.get('/api/stream', (c) => {
  const host = c.req.query('host');
  const range = c.req.query('range') || '1h';
  return streamSSE(c, async (stream) => {
    let lastJobSig = '';
    const push = async () => {
      await stream.writeSSE({
        event: 'overview',
        data: JSON.stringify(buildOverview(host, range)),
      });
    };
    const pushVersion = async () => {
      if (stream.aborted) return;
      const snap = releaseWatcher.getSnapshot(BOOT_META);
      lastJobSig = jobSignature(snap.job);
      await stream.writeSSE({
        event: 'version',
        data: JSON.stringify(snap),
      });
    };
    const pushNodes = async (meta?: Record<string, any>) => {
      if (stream.aborted) return;
      await stream.writeSSE({
        event: 'nodes',
        data: JSON.stringify({ hosts: nodeRegistry.listManagedHosts(), ...(meta || {}) }),
      });
    };
    await push();
    await pushVersion();
    await pushNodes();
    const unsubVersion = releaseWatcher.subscribe(() => {
      void pushVersion();
    });
    const unsubNodes = nodeRegistry.subscribe((meta) => {
      void pushNodes(meta);
    });
    const timer = setInterval(() => {
      void push();
      const curJobSig = jobSignature(readUpdateJobState());
      if (curJobSig !== lastJobSig) {
        void pushVersion();
      }
    }, 2500);
    const cleanup = () => {
      clearInterval(timer);
      unsubVersion();
      unsubNodes();
    };
    stream.onAbort(cleanup);
    while (!stream.aborted) {
      await stream.sleep(15_000);
    }
    cleanup();
  });
});

app.get('/api/services', (c) => {
  const host = c.req.query('host');
  const range = normalizeServiceRange(c.req.query('range'));
  const paired = nodeRegistry.resolvePairedNode(host);
  if (paired) {
    const live = nodeRegistry.getNodeLiveState(paired.id);
    return c.json({
      checkedAt: live?.lastServicePersistTs || paired.last_seen_at || Date.now(),
      range,
      services: nodeRegistry.getNodeServicesForRange(paired, range),
    });
  }
  const items = probeScheduler.getSnapshotsForRange(range, host);
  return c.json({
    checkedAt: probeScheduler.lastCycleAt,
    range,
    services: items,
  });
});

app.post('/api/services/refresh', async (c) => {
  const host = c.req.query('host');
  const range = normalizeServiceRange(c.req.query('range'));
  const paired = nodeRegistry.resolvePairedNode(host);
  if (paired) {
    try {
      const rpcRes = await nodeRegistry.callNodeRpc<{ checkedAt?: number; services?: any[] }>(
        paired.id,
        'refresh_services',
        {},
        15_000,
      );
      if (Array.isArray(rpcRes?.services)) {
        nodeRegistry.ingestTelemetry(paired, {
          services: rpcRes.services,
          servicesCheckedAt: rpcRes.checkedAt || Date.now(),
        });
      }
      return c.json({
        checkedAt: rpcRes?.checkedAt || Date.now(),
        range,
        services: nodeRegistry.getNodeServicesForRange(paired, range),
      });
    } catch (err: any) {
      return c.json({ error: err?.message || 'Remote service refresh failed' }, 502);
    }
  }
  await probeScheduler.runCycle();
  const items = probeScheduler.getSnapshotsForRange(range, host);
  return c.json({ checkedAt: probeScheduler.lastCycleAt, range, services: items });
});

app.get('/api/services/definitions', async (c) => {
  const host = c.req.query('host');
  const paired = nodeRegistry.resolvePairedNode(host);
  if (paired) {
    try {
      const res = (await nodeRegistry.callNodeRpc(paired.id, 'list_services', {}, 12_000)) as {
        definitions?: any[];
        services?: any[];
        interval_seconds?: number;
      };
      return c.json({
        definitions: res?.definitions || res?.services || [],
        interval_seconds: res?.interval_seconds,
      });
    } catch (err: any) {
      return c.json({ error: err?.message || 'Remote definitions fetch failed', definitions: [], services: [] }, 502);
    }
  }
  const defs = probeScheduler.definitions.length
    ? probeScheduler.definitions
    : loadServicesConfig().services;
  return c.json({
    definitions: defs.map(({ _sourceFile, ...rest }) => rest),
  });
});

app.get('/api/services/discover', async (c) => {
  const host = c.req.query('host');
  const paired = nodeRegistry.resolvePairedNode(host);
  if (paired) {
    try {
      const res = await nodeRegistry.callNodeRpc(paired.id, 'discover_services', {}, 15_000);
      return c.json(res);
    } catch (err: any) {
      return c.json({ error: err?.message || 'Remote service scan failed', scannedAt: Date.now(), candidates: [] }, 502);
    }
  }
  const res = await discoverLocalServices();
  return c.json(res);
});

app.post('/api/services/test', async (c) => {
  const body = (await c.req.json().catch(() => null)) as ServiceDef | null;
  if (!body || (!body.checks?.length && !body.type)) {
    return c.json({ error: '请提供有效的探测配置' }, 400);
  }
  const host = c.req.query('host') || body.host;
  const paired = nodeRegistry.resolvePairedNode(host);
  if (paired) {
    try {
      const result = await nodeRegistry.callNodeRpc(
        paired.id,
        'test_service',
        { ...body, host: 'local' },
        15_000,
      );
      return c.json(result);
    } catch (err: any) {
      return c.json({ error: err?.message || 'Remote probe test failed' }, 502);
    }
  }
  const result = await testServiceDefinition(body);
  return c.json(result);
});

app.post('/api/services', async (c) => {
  const body = (await c.req.json().catch(() => null)) as Partial<ServiceDef> | null;
  if (!body) return c.json({ error: '无效请求体' }, 400);
  const host = c.req.query('host') || body.host;
  const range = normalizeServiceRange(c.req.query('range'));
  const paired = nodeRegistry.resolvePairedNode(host);
  if (paired) {
    try {
      const res = await nodeRegistry.callNodeRpc<{ saved: ServiceDef; services?: any[] }>(
        paired.id,
        'upsert_service',
        { ...body, host: 'local' },
        15_000,
      );
      if (Array.isArray(res?.services)) {
        nodeRegistry.ingestTelemetry(paired, {
          services: res.services,
          servicesCheckedAt: Date.now(),
        });
      }
      return c.json({
        saved: res.saved,
        range,
        services: nodeRegistry.getNodeServicesForRange(paired, range),
      });
    } catch (err: any) {
      return c.json({ error: err?.message || 'Remote save service failed' }, 400);
    }
  }
  try {
    const saved = saveDropinService(body);
    await probeScheduler.runCycle();
    const items = probeScheduler.getSnapshotsForRange(range, host);
    return c.json({ saved: { ...saved, _sourceFile: undefined }, range, services: items });
  } catch (err: any) {
    return c.json({ error: err?.message || '保存服务失败' }, 400);
  }
});

app.delete('/api/services/:id', async (c) => {
  const id = c.req.param('id');
  const host = c.req.query('host');
  const range = normalizeServiceRange(c.req.query('range'));
  const paired = nodeRegistry.resolvePairedNode(host);
  if (paired) {
    try {
      const res = await nodeRegistry.callNodeRpc<{ deleted?: boolean; services?: any[] }>(
        paired.id,
        'remove_service',
        { id },
        15_000,
      );
      if (!res?.deleted) {
        return c.json({ error: '仅支持删除子节点 services.d/ 中添加的服务' }, 404);
      }
      if (Array.isArray(res?.services)) {
        nodeRegistry.ingestTelemetry(paired, {
          services: res.services,
          servicesCheckedAt: Date.now(),
        });
      }
      return c.json({
        deleted: true,
        range,
        services: nodeRegistry.getNodeServicesForRange(paired, range),
      });
    } catch (err: any) {
      return c.json({ error: err?.message || 'Remote remove service failed' }, 400);
    }
  }
  const res = deleteDropinService(id);
  if (!res.deleted) {
    return c.json({ error: '仅支持删除通过页面或 services.d/ 添加的服务（主配置请在 services.yaml 中修改）' }, 404);
  }
  await probeScheduler.runCycle();
  const items = probeScheduler.getSnapshotsForRange(range, host);
  return c.json({ deleted: true, range, services: items });
});

app.get('/api/nodes/onboarding', async (c) => {
  const info = await getNodeOnboardingInfo();
  return c.json(info);
});

app.get('/api/containers', (c) => {
  const hostParam = c.req.query('host');
  const paired = nodeRegistry.resolvePairedNode(hostParam);
  if (paired) {
    return c.json({
      host: paired.name,
      containers: nodeRegistry.getNodeContainers(paired.id),
      processes: nodeRegistry.getNodeProcesses(paired.id),
    });
  }
  const hosts = listBeszelHosts();
  const target =
    hosts.find((h) => h.name === hostParam || h.id === hostParam) ||
    hosts.find((h) => h.isLocal) ||
    hosts[0];
  const beszelCtrs = target ? getBeszelContainers(target.id) : [];
  const isLocalTarget = !target || target.isLocal;
  const containers = isLocalTarget && localCollector.containers.length > 0 ? localCollector.containers : beszelCtrs;
  const processes = isLocalTarget ? localCollector.topProcesses : [];
  return c.json({
    host: target?.name || getLocalHostName(),
    containers,
    processes,
  });
});

app.get('/api/logs/services', async (c) => {
  const since = c.req.query('since') || '24h';
  const host = c.req.query('host') || 'all';
  const services = await listLogServices(since, host);
  return c.json({ services });
});

app.get('/api/logs/hosts', async (c) => {
  const since = c.req.query('since') || '24h';
  const knownHosts = nodeRegistry.listManagedHosts().map((h) => h.name);
  const hosts = await listLogHosts(since, knownHosts);
  return c.json({ hosts });
});

app.get('/api/logs/query', async (c) => {
  try {
    const data = await queryLogs({
      host: c.req.query('host'),
      service: c.req.query('service'),
      level: c.req.query('level'),
      sourceType: c.req.query('sourceType'),
      q: c.req.query('q'),
      since: c.req.query('since') || '1h',
      limit: Number(c.req.query('limit') || 120),
    });
    return c.json(data);
  } catch (err: any) {
    return c.json({ error: err?.message || 'VictoriaLogs query failed', entries: [] }, 502);
  }
});

app.get('/api/logs/tail', (c) => {
  const tailUrl = getVictoriaLogsTailUrl({
    host: c.req.query('host'),
    service: c.req.query('service'),
    level: c.req.query('level'),
    q: c.req.query('q'),
  });
  return streamSSE(c, async (stream) => {
    const ac = new AbortController();
    stream.onAbort(() => ac.abort());
    try {
      const res = await fetch(tailUrl, { signal: ac.signal });
      if (!res.ok || !res.body) {
        await stream.writeSSE({ event: 'error', data: `VictoriaLogs tail failed (${res.status})` });
        return;
      }
      const reader = res.body.getReader();
      const dec = new TextDecoder();
      let buf = '';
      while (!stream.aborted) {
        const { done, value } = await reader.read();
        if (done) break;
        buf += dec.decode(value, { stream: true });
        const lines = buf.split('\n');
        buf = lines.pop() ?? '';
        for (const line of lines) {
          const t = line.trim();
          if (!t) continue;
          try {
            const obj = JSON.parse(t) as any;
            await stream.writeSSE({
              event: 'log',
              data: JSON.stringify({
                ts: String(obj._time || ''),
                level: normalizeLevel(obj.level),
                service: String(obj.service || 'unknown'),
                source_type: String(obj.source_type || 'host'),
                host: normalizeLogHost(String(obj.host || '')),
                msg: String(obj._msg || ''),
              }),
            });
          } catch {
            // skip non-json
          }
        }
      }
    } catch {
      // aborted or upstream closed
    }
  });
});

app.get('/api/alerts', async (c) => {
  const [channels, rules, events] = await Promise.all([
    getAlertChannelsStatus(),
    Promise.resolve(getAlertRules()),
    Promise.resolve(getRecentAlertEvents(40)),
  ]);
  return c.json({ channels, rules, events });
});

app.patch('/api/alerts/rules/:id', async (c) => {
  const id = c.req.param('id');
  const body = (await c.req.json().catch(() => ({}))) as any;
  const updated = updateAlertRule(id, {
    enabled: typeof body.enabled === 'boolean' ? body.enabled : undefined,
    threshold: typeof body.threshold === 'number' ? body.threshold : undefined,
    duration_mins: typeof body.duration_mins === 'number' ? body.duration_mins : undefined,
  });
  if (!updated) return c.json({ error: 'Rule not found' }, 404);
  return c.json({ rule: updated });
});

app.post('/api/alerts/test', async (c) => {
  const body = (await c.req.json().catch(() => ({}))) as { mode?: 'hermes' | 'direct' };
  const forceDirect = body.mode === 'direct';
  const hostId = getLocalHostName();
  const res = await dispatchNotification({
    hostId,
    ruleId: 'manual_test',
    target: forceDirect ? 'Telegram 直发通道' : 'Webhook 告警通道',
    severity: 'info',
    title: forceDirect ? '测试告警（Telegram 直发）' : 'Test Alert',
    message: forceDirect
      ? `这是一条来自 ${hostId} 主机监控台的 Telegram 直发测试消息。`
      : `This is a test notification from ${hostId} Host Monitor.`,
    forceDirect,
  });
  return c.json(res);
});

// ==================== SAME-ORIGIN REVERSE PROXY FOR /select/* (VictoriaLogs vmui) ====================
app.get('/vmui', (c) => c.redirect('/select/vmui/', 302));
app.get('/vmui/', (c) => c.redirect('/select/vmui/', 302));

app.all('/select/*', async (c) => {
  const u = new URL(c.req.url);
  const target = `${VL_BASE}${u.pathname}${u.search}`;
  try {
    const reqHeaders = new Headers(c.req.raw.headers);
    reqHeaders.delete('host');
    reqHeaders.delete('accept-encoding');
    const upstream = await fetch(target, {
      method: c.req.method,
      headers: reqHeaders,
      body: c.req.method === 'GET' || c.req.method === 'HEAD' ? undefined : c.req.raw.body,
      // @ts-expect-error node fetch duplex for streamed bodies
      duplex: 'half',
    });
    const outHeaders = new Headers(upstream.headers);
    outHeaders.delete('content-encoding');
    outHeaders.delete('content-length');
    outHeaders.delete('transfer-encoding');
    return new Response(upstream.body, {
      status: upstream.status,
      headers: outHeaders,
    });
  } catch (err: any) {
    return c.text(`VictoriaLogs upstream error: ${err?.message || 'unreachable'}`, 502);
  }
});

// ==================== STATIC FRONTEND + SPA FALLBACK ====================
app.use('/assets/*', serveStatic({ root: WEB_DIR }));
app.get('*', (c) => {
  const idxPath = path.join(WEB_DIR, 'index.html');
  if (fs.existsSync(idxPath)) {
    c.header('Cache-Control', 'no-cache, no-store, must-revalidate');
    return c.html(fs.readFileSync(idxPath, 'utf-8'));
  }
  return c.text('Frontend not built yet. Run `pnpm build` inside app/.', 503);
});

// ==================== LIFECYCLE ====================
ensureHubLocalToken();
localCollector.start();
probeScheduler.start();
releaseWatcher.start(BOOT_META);
nodeRegistry.setServerActive(true);
nodeRegistry.startWatchdog();

// Hardware alert evaluation every 30s across all connected hosts (Hub + paired online nodes + Beszel)
const hwTimer = setInterval(() => {
  const hosts = nodeRegistry.listManagedHosts();
  const onlineNames = hosts.filter((h) => h.status === 'up').map((h) => h.name);
  const names = onlineNames.length ? onlineNames : [getLocalHostName()];
  for (const name of names) {
    const ov = buildOverview(name, '1h');
    void evaluateHardwareAlerts({
      hostId: ov.host.name,
      cpuPct: ov.cpu.pct,
      memPct: ov.memory.pct,
      maxTemp: ov.thermal.maxTemp,
      diskPct: ov.disk.pct,
    });
  }
}, 30_000);

// Prune SQLite every 6 hours
const pruneTimer = setInterval(() => pruneOldData(), 6 * 3600 * 1000);

const server = serve({ fetch: app.fetch, port: PORT, hostname: HOST }, () => {
  console.log(`[mac-host-monitor] listening on http://${HOST}:${PORT} (host=${getLocalHostName()}, web=${WEB_DIR}, vl=${VL_BASE}, beszel=${BESZEL_BASE})`);
});

let nodeGatewayServer: ReturnType<typeof serve> | null = null;
if (NODE_GATEWAY_ENABLED && NODE_GATEWAY_PORT !== PORT) {
  const nodeGatewayApp = new Hono();
  registerNodeProtocolRoutes(nodeGatewayApp);
  nodeGatewayApp.all('*', (c) =>
    c.json({ error: 'Mac Host Monitor Node Gateway: only /api/nodes/pair/complete and /api/node/* are exposed here' }, 404),
  );
  try {
    nodeGatewayServer = serve(
      { fetch: nodeGatewayApp.fetch, port: NODE_GATEWAY_PORT, hostname: NODE_GATEWAY_HOST },
      () => {
        console.log(`[mac-host-monitor][node-gateway] listening on http://${NODE_GATEWAY_HOST}:${NODE_GATEWAY_PORT} (paired-node protocol only)`);
      },
    );
    nodeGatewayServer.on('error', (err: any) => {
      console.warn(`[mac-host-monitor][node-gateway] warning on ${NODE_GATEWAY_HOST}:${NODE_GATEWAY_PORT}: ${err?.message || err}`);
    });
  } catch (err: any) {
    console.warn(`[mac-host-monitor][node-gateway] failed to bind ${NODE_GATEWAY_HOST}:${NODE_GATEWAY_PORT}: ${err?.message || err}`);
  }
}

function shutdown() {
  clearInterval(hwTimer);
  clearInterval(pruneTimer);
  nodeRegistry.stopWatchdog();
  releaseWatcher.stop();
  localCollector.stop();
  probeScheduler.stop();
  nodeGatewayServer?.close();
  server.close();
  process.exit(0);
}
process.on('SIGTERM', shutdown);
process.on('SIGINT', shutdown);
