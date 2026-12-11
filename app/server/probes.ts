import { execFile } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';
import { promisify } from 'node:util';
import yaml from 'js-yaml';
import { db } from './db.js';
import { evaluateServiceAlerts } from './alerts.js';
import { getLocalHostName } from './beszel.js';
import { CONFIG_DIR, expandHome, findExecutable, getDefaultSearchPath } from './env.js';

const execFileAsync = promisify(execFile);

export interface ProbeLayer {
  text: string;
  state: 'ok' | 'warn' | 'down';
}

export interface ServiceStatusSnapshot {
  id: string;
  badge: string;
  host: string;
  group: 'host' | 'k8s' | 'monitor';
  name: string;
  status: 'up' | 'warn' | 'down';
  latencyMs: number;
  summary: string;
  layers: ProbeLayer[];
  logService: string;
  forceDirectTelegram: boolean;
  checkedAt: number;
  uptime24h: number;
  strip: Array<'up' | 'warn' | 'down' | 'empty'>;
}

interface ServicesConfig {
  interval_seconds?: number;
  failure_threshold?: number;
  services: Array<Record<string, any>>;
}

interface K8sPodSummary {
  namespace: string;
  name: string;
  phase: string;
  ready: boolean;
  restarts: number;
  waitingReason?: string;
}

interface SharedBatchContext {
  k8sReady: boolean;
  k8sNodeCount: number;
  pods: K8sPodSummary[];
  tsBackendState: string;
  tsOnline: boolean;
  tsIp: string;
  tsServeCount: number;
}

const CONFIG_CANDIDATES = [
  process.env.SERVICES_CONFIG || '',
  path.join(CONFIG_DIR, 'services.yaml'),
  path.resolve(process.cwd(), '../config/services.yaml'),
  path.resolve(process.cwd(), 'config/services.yaml'),
].filter(Boolean);

function loadServicesConfig(): ServicesConfig {
  for (const p of CONFIG_CANDIDATES) {
    if (fs.existsSync(p)) {
      const parsed = yaml.load(fs.readFileSync(p, 'utf-8')) as ServicesConfig;
      if (parsed && Array.isArray(parsed.services)) return parsed;
    }
  }
  return { interval_seconds: 30, failure_threshold: 2, services: [] };
}

function checkTcp(host: string, port: number, timeoutMs = 2500): Promise<{ ok: boolean; ms: number }> {
  return new Promise((resolve) => {
    const t0 = Date.now();
    const socket = net.createConnection({ host, port });
    let done = false;
    const finish = (ok: boolean) => {
      if (done) return;
      done = true;
      socket.destroy();
      resolve({ ok, ms: Date.now() - t0 });
    };
    socket.setTimeout(timeoutMs);
    socket.on('connect', () => finish(true));
    socket.on('timeout', () => finish(false));
    socket.on('error', () => finish(false));
  });
}

async function checkHttp(url: string, timeoutMs = 3500): Promise<{ ok: boolean; status: number; ms: number; text: string }> {
  const t0 = Date.now();
  try {
    const res = await fetch(url, { signal: AbortSignal.timeout(timeoutMs) });
    const text = await res.text().catch(() => '');
    return { ok: res.ok, status: res.status, ms: Date.now() - t0, text };
  } catch {
    return { ok: false, status: 0, ms: Date.now() - t0, text: '' };
  }
}

function checkUnixSocketHttp(socketPath: string, reqPath: string, timeoutMs = 3000): Promise<{ ok: boolean; ms: number }> {
  return new Promise((resolve) => {
    const t0 = Date.now();
    if (!fs.existsSync(socketPath)) {
      resolve({ ok: false, ms: 0 });
      return;
    }
    const req = http.request({ socketPath, path: reqPath, method: 'GET', timeout: timeoutMs }, (res) => {
      res.resume();
      resolve({ ok: (res.statusCode || 500) < 400, ms: Date.now() - t0 });
    });
    req.on('timeout', () => {
      req.destroy();
      resolve({ ok: false, ms: Date.now() - t0 });
    });
    req.on('error', () => resolve({ ok: false, ms: Date.now() - t0 }));
    req.end();
  });
}

async function collectSharedBatch(services: Array<Record<string, any>>): Promise<SharedBatchContext> {
  const ctx: SharedBatchContext = {
    k8sReady: false,
    k8sNodeCount: 0,
    pods: [],
    tsBackendState: 'Unknown',
    tsOnline: false,
    tsIp: '',
    tsServeCount: 0,
  };

  const env = { ...process.env, PATH: getDefaultSearchPath() };
  const needsK8s = services.some((s) =>
    ['colima', 'k8s_dual', 'k8s_pods', 'k8s_multi_port'].includes(String(s.type || '')),
  );
  const needsTailscale = services.some((s) => s.type === 'tailscale');

  await Promise.all([
    // Single batch kubectl get pods + nodes (only when k8s probes are configured)
    (async () => {
      if (!needsK8s) return;
      const kubectlBin = findExecutable([
        '/opt/homebrew/bin/kubectl',
        '/usr/local/bin/kubectl',
        '/usr/bin/kubectl',
      ]);
      if (!kubectlBin) return;
      try {
        const [nodesRes, podsRes] = await Promise.all([
          execFileAsync(kubectlBin, ['get', 'nodes', '-o', 'json'], { env, timeout: 6000 }),
          execFileAsync(kubectlBin, ['get', 'pods', '-A', '-o', 'json'], { env, timeout: 6000 }),
        ]);
        const nodesJson = JSON.parse(nodesRes.stdout) as { items?: any[] };
        const nodes = nodesJson.items || [];
        ctx.k8sNodeCount = nodes.length;
        ctx.k8sReady =
          nodes.length > 0 &&
          nodes.every((n) => (n.status?.conditions || []).some((c: any) => c.type === 'Ready' && c.status === 'True'));

        const podsJson = JSON.parse(podsRes.stdout) as { items?: any[] };
        ctx.pods = (podsJson.items || []).map((p: any) => {
          const cs = p.status?.containerStatuses || [];
          const ready = cs.length > 0 && cs.every((c: any) => c.ready === true);
          const restarts = cs.reduce((sum: number, c: any) => sum + (c.restartCount || 0), 0);
          const waitingReason = cs.find((c: any) => c.state?.waiting?.reason)?.state?.waiting?.reason;
          return {
            namespace: p.metadata?.namespace || 'default',
            name: p.metadata?.name || '',
            phase: p.status?.phase || 'Unknown',
            ready,
            restarts,
            waitingReason,
          };
        });
      } catch {
        ctx.k8sReady = false;
      }
    })(),

    // Tailscale status (only when tailscale probe is configured)
    (async () => {
      if (!needsTailscale) return;
      const tsBin = findExecutable([
        '/opt/homebrew/bin/tailscale',
        '/usr/local/bin/tailscale',
        '/Applications/Tailscale.app/Contents/MacOS/Tailscale',
      ]);
      if (!tsBin) return;
      const tsEnv = { ...env, TAILSCALE_BE_CLI: '1', TERM: 'xterm-256color' };
      try {
        const [stRes, srvRes] = await Promise.all([
          execFileAsync(tsBin, ['status', '--json'], { env: tsEnv, timeout: 5000 }),
          execFileAsync(tsBin, ['serve', 'status', '--json'], { env: tsEnv, timeout: 5000 }).catch(() => ({ stdout: '{}' })),
        ]);
        const st = JSON.parse(stRes.stdout) as any;
        ctx.tsBackendState = st.BackendState || 'Unknown';
        ctx.tsOnline = Boolean(st.Self?.Online);
        ctx.tsIp = st.Self?.TailscaleIPs?.[0] || '';
        const srv = JSON.parse(srvRes.stdout || '{}') as any;
        ctx.tsServeCount = Object.keys(srv.Web || {}).length;
      } catch {
        ctx.tsBackendState = 'Error';
      }
    })(),
  ]);

  return ctx;
}

function matchPods(pods: K8sPodSummary[], ns: string, prefix: string): K8sPodSummary[] {
  return pods.filter((p) => p.namespace === ns && p.name.startsWith(prefix));
}

async function runSingleProbe(
  def: Record<string, any>,
  ctx: SharedBatchContext,
): Promise<{ status: 'up' | 'warn' | 'down'; latencyMs: number; summary: string; layers: ProbeLayer[] }> {
  const type = def.type;

  if (type === 'http_json' || type === 'http') {
    const r = await checkHttp(def.url);
    const layers: ProbeLayer[] = [{ text: `HTTP ${r.status || 'ERR'}`, state: r.ok ? 'ok' : 'down' }];
    if (def.extra_url && r.ok) {
      const ex = await checkHttp(def.extra_url);
      if (ex.ok) {
        try {
          const j = JSON.parse(ex.text) as any;
          const cnt = Array.isArray(j.data) ? j.data.length : undefined;
          layers.push({ text: cnt !== undefined ? `${cnt} 模型就绪` : 'API 正常', state: 'ok' });
        } catch {
          layers.push({ text: 'API 正常', state: 'ok' });
        }
      } else {
        layers.push({ text: '模型接口异常', state: 'warn' });
      }
    }
    return {
      status: r.ok ? 'up' : 'down',
      latencyMs: r.ms,
      summary: r.ok ? `正常 (${r.ms} ms)` : `HTTP 探测失败`,
      layers,
    };
  }

  if (type === 'hermes_health') {
    const layers: ProbeLayer[] = [];
    const detailed = await checkHttp(def.url, 3000);
    let runtime: any = null;
    if (detailed.ok) {
      try {
        runtime = JSON.parse(detailed.text);
        layers.push({ text: `/health/detailed 200`, state: 'ok' });
      } catch {
        layers.push({ text: `/health/detailed 解析失败`, state: 'warn' });
      }
    } else {
      // Fallback to webhook health + gateway_state.json while api_server boots
      const wh = def.fallback_webhook_url ? await checkHttp(def.fallback_webhook_url, 2500) : { ok: false, ms: 0 };
      if (wh.ok) {
        layers.push({ text: `Webhook :8644 OK`, state: 'ok' });
      } else {
        layers.push({ text: `Hermes 端口无响应`, state: 'down' });
      }
      const stateFile = expandHome(def.state_file);
      if (stateFile && fs.existsSync(stateFile)) {
        try {
          runtime = JSON.parse(fs.readFileSync(stateFile, 'utf-8'));
        } catch {
          runtime = null;
        }
      }
    }

    let status: 'up' | 'warn' | 'down' = detailed.ok || layers.some((l) => l.state === 'ok') ? 'up' : 'down';
    let summary = '正常';

    if (runtime?.gateway_state && runtime.gateway_state !== 'running') {
      status = runtime.gateway_state === 'starting' ? 'warn' : 'down';
      summary = `gateway_state: ${runtime.gateway_state}`;
      layers.push({ text: `Gateway: ${runtime.gateway_state}`, state: status === 'warn' ? 'warn' : 'down' });
    }

    const reqPlatforms: string[] = def.require_platforms || ['telegram', 'webhook'];
    const plats = runtime?.platforms || {};
    for (const p of reqPlatforms) {
      const st = plats[p]?.state || 'unknown';
      if (st === 'connected') {
        layers.push({ text: `${p}: connected`, state: 'ok' });
      } else if (st === 'connecting') {
        if (status === 'up') status = 'warn';
        summary = `${p} 连接中`;
        layers.push({ text: `${p}: connecting`, state: 'warn' });
      } else {
        status = 'down';
        summary = `${p}: ${st}`;
        layers.push({ text: `${p}: ${st}`, state: 'down' });
      }
    }

    return {
      status,
      latencyMs: detailed.ms,
      summary: status === 'up' ? `全部通道已连接 (${detailed.ms} ms)` : summary,
      layers,
    };
  }

  if (type === 'http_plus_tcp') {
    const [h, t] = await Promise.all([
      checkHttp(def.url),
      checkTcp(def.tcp_host || '127.0.0.1', Number(def.tcp_port)),
    ]);
    const layers: ProbeLayer[] = [
      { text: h.ok ? 'API :1234 OK' : 'API :1234 异常', state: h.ok ? 'ok' : 'down' },
      { text: t.ok ? `${def.tcp_label || 'TCP'} OK` : `${def.tcp_label || 'TCP'} 断开`, state: t.ok ? 'ok' : 'warn' },
    ];
    const status = h.ok && t.ok ? 'up' : h.ok || t.ok ? 'warn' : 'down';
    return {
      status,
      latencyMs: h.ms,
      summary: status === 'up' ? `正常 (${h.ms} ms)` : h.ok ? 'lmlink 端口异常' : 'LM Studio API 不可达',
      layers,
    };
  }

  if (type === 'colima') {
    const sock = await checkUnixSocketHttp(expandHome(def.docker_socket), '/_ping');
    const layers: ProbeLayer[] = [
      { text: sock.ok ? 'docker.sock OK' : 'docker.sock 不可达', state: sock.ok ? 'ok' : 'down' },
      { text: ctx.k8sReady ? `K8s Node Ready (${ctx.k8sNodeCount})` : 'K8s Node 未就绪', state: ctx.k8sReady ? 'ok' : 'down' },
    ];
    const status = sock.ok && ctx.k8sReady ? 'up' : sock.ok || ctx.k8sReady ? 'warn' : 'down';
    return {
      status,
      latencyMs: sock.ms,
      summary: status === 'up' ? `Docker 与 k3s 均正常` : 'Colima/k3s 异常',
      layers,
    };
  }

  if (type === 'tailscale') {
    const ok = ctx.tsBackendState === 'Running' && ctx.tsOnline;
    const layers: ProbeLayer[] = [
      { text: `${ctx.tsBackendState}${ctx.tsOnline ? ' · Online' : ''}`, state: ok ? 'ok' : 'down' },
      { text: ctx.tsServeCount > 0 ? `Serve 规则 ${ctx.tsServeCount} 条` : 'Tailnet 组网模式', state: 'ok' },
    ];
    return {
      status: ok ? 'up' : 'down',
      latencyMs: 2,
      summary: ok ? `${ctx.tsIp} 在线` : `Tailscale ${ctx.tsBackendState}`,
      layers,
    };
  }

  if (type === 'k8s_dual') {
    const ns = def.namespace || 'default';
    const prefixes: string[] = def.pod_prefixes || [];
    const matched = prefixes.flatMap((pf) => matchPods(ctx.pods, ns, pf));
    const readyCount = matched.filter((p) => p.ready).length;
    const podOk = matched.length > 0 && readyCount === matched.length;
    const tcp = await checkTcp('127.0.0.1', Number(def.local_port));

    const layers: ProbeLayer[] = [
      {
        text: matched.length ? `Pod ${readyCount}/${matched.length} Ready` : 'Pod 未找到',
        state: podOk ? 'ok' : 'down',
      },
      {
        text: tcp.ok ? `${def.local_label || `:${def.local_port}`} OK` : `仅 ${def.local_label || `:${def.local_port}`} 断开`,
        state: tcp.ok ? 'ok' : podOk ? 'warn' : 'down',
      },
    ];

    let status: 'up' | 'warn' | 'down' = 'up';
    let summary = `正常 (${tcp.ms} ms)`;
    if (!podOk) {
      status = 'down';
      const bad = matched.find((p) => !p.ready);
      summary = bad?.waitingReason ? `Pod ${bad.waitingReason}` : 'Pod 未就绪';
    } else if (!tcp.ok) {
      status = 'warn';
      summary = `Pod 正常，仅 port-forward :${def.local_port} 断开`;
    }
    return { status, latencyMs: tcp.ms, summary, layers };
  }

  if (type === 'k8s_pods') {
    const layers: ProbeLayer[] = [];
    let allOk = true;
    let anyWarn = false;

    if (Array.isArray(def.checks)) {
      for (const c of def.checks) {
        const m = matchPods(ctx.pods, c.namespace || 'default', c.prefix);
        const rdy = m.filter((p) => p.ready).length;
        const ok = m.length > 0 && rdy === m.length;
        if (!ok) allOk = false;
        const crash = m.find((p) => p.waitingReason);
        layers.push({
          text: crash ? `${c.label}: ${crash.waitingReason}` : `${c.label} ${rdy}/${m.length}`,
          state: ok ? 'ok' : 'down',
        });
      }
    } else {
      const ns = def.namespace || 'default';
      for (const pf of def.pod_prefixes || []) {
        const m = matchPods(ctx.pods, ns, pf);
        const rdy = m.filter((p) => p.ready).length;
        const ok = m.length > 0 && rdy === m.length;
        if (!ok) allOk = false;
        const shortName = pf.replace(/^agent-platform-/, '');
        layers.push({ text: `${shortName} ${rdy}/${m.length}`, state: ok ? 'ok' : 'down' });
      }
    }

    return {
      status: allOk ? 'up' : anyWarn ? 'warn' : 'down',
      latencyMs: 0,
      summary: allOk ? '全部 Pod Ready' : '存在未就绪 Pod',
      layers,
    };
  }

  if (type === 'k8s_multi_port') {
    const layers: ProbeLayer[] = [];
    let anyDown = false;
    let anyWarn = false;
    let maxMs = 0;

    for (const c of def.checks || []) {
      const m = matchPods(ctx.pods, c.namespace || 'default', c.prefix);
      const rdy = m.filter((p) => p.ready).length;
      const podOk = m.length > 0 && rdy === m.length;
      if (c.port) {
        const tcp = await checkTcp('127.0.0.1', Number(c.port));
        maxMs = Math.max(maxMs, tcp.ms);
        if (!podOk) {
          anyDown = true;
          layers.push({ text: `${c.label} Pod 异常`, state: 'down' });
        } else if (!tcp.ok) {
          anyWarn = true;
          layers.push({ text: `${c.label} :${c.port} 转发断`, state: 'warn' });
        } else {
          layers.push({ text: `${c.label} :${c.port}`, state: 'ok' });
        }
      } else {
        if (!podOk) anyDown = true;
        layers.push({ text: `${c.label} ${rdy}/${m.length}`, state: podOk ? 'ok' : 'down' });
      }
    }

    const status = anyDown ? 'down' : anyWarn ? 'warn' : 'up';
    return {
      status,
      latencyMs: maxMs,
      summary: status === 'up' ? '面板与 CoreDNS 均正常' : anyDown ? '存在 Pod 异常' : '部分端口转发断开',
      layers,
    };
  }

  if (type === 'monitor_stack') {
    const [bz, vl, ag] = await Promise.all([
      checkHttp(def.beszel_url),
      checkHttp(def.victorialogs_url),
      checkTcp('127.0.0.1', Number(def.beszel_agent_port || 45876)),
    ]);
    let vectorOk = false;
    try {
      const { stdout } = await execFileAsync('pgrep', ['-x', 'vector']);
      vectorOk = Boolean(stdout.trim());
    } catch {
      vectorOk = false;
    }
    const layers: ProbeLayer[] = [
      { text: bz.ok ? 'Beszel :8090' : 'Beszel 离线', state: bz.ok ? 'ok' : 'down' },
      { text: ag.ok ? 'Agent :45876' : 'Agent 离线', state: ag.ok ? 'ok' : 'down' },
      { text: vl.ok ? 'VictoriaLogs :9428' : 'VictoriaLogs 离线', state: vl.ok ? 'ok' : 'down' },
      { text: vectorOk ? 'Vector 采集中' : 'Vector 停止', state: vectorOk ? 'ok' : 'down' },
    ];
    const hasCfTunnel = fs.existsSync(path.join(CONFIG_DIR, 'cloudflared.env'));
    let cfOk = true;
    if (hasCfTunnel) {
      try {
        const { stdout } = await execFileAsync('pgrep', ['-f', 'cloudflared.*--token']);
        cfOk = Boolean(stdout.trim());
      } catch {
        cfOk = false;
      }
      layers.push({ text: cfOk ? 'CF Tunnel 在线' : 'CF Tunnel 离线', state: cfOk ? 'ok' : 'down' });
    }
    const allOk = bz.ok && vl.ok && ag.ok && vectorOk && cfOk;
    return {
      status: allOk ? 'up' : 'down',
      latencyMs: Math.max(bz.ms, vl.ms),
      summary: allOk ? '采集与日志底座正常' : '监控底座组件异常',
      layers,
    };
  }

  // Generic TCP fallback for future remote Tailscale nodes
  if (type === 'tcp') {
    const tcp = await checkTcp(def.tcp_host, Number(def.tcp_port));
    return {
      status: tcp.ok ? 'up' : 'down',
      latencyMs: tcp.ms,
      summary: tcp.ok ? `TCP 连通 (${tcp.ms} ms)` : 'TCP 不可达',
      layers: [{ text: `${def.tcp_host}:${def.tcp_port}`, state: tcp.ok ? 'ok' : 'down' }],
    };
  }

  return { status: 'warn', latencyMs: 0, summary: `未知探针类型: ${type}`, layers: [] };
}

function computeUptimeAndStrip(hostId: string, serviceId: string): {
  uptime24h: number;
  strip: Array<'up' | 'warn' | 'down' | 'empty'>;
} {
  const now = Date.now();
  const windowMs = 24 * 3600 * 1000;
  const since = now - windowMs;
  const rows = db
    .prepare('SELECT ts, status FROM service_checks WHERE host_id = ? AND service_id = ? AND ts >= ? ORDER BY ts ASC')
    .all(hostId, serviceId, since) as Array<{ ts: number; status: string }>;

  if (!rows.length) {
    return { uptime24h: 100, strip: Array(36).fill('empty') };
  }

  const okCount = rows.filter((r) => r.status === 'up').length;
  const uptime24h = Number(((okCount / rows.length) * 100).toFixed(2));

  // If history spans < 36 buckets, map recent samples right-aligned so the strip looks crisp immediately
  const strip: Array<'up' | 'warn' | 'down' | 'empty'> = Array(36).fill('empty');
  const span = rows[rows.length - 1].ts - rows[0].ts;
  if (span < 36 * 60_000) {
    const tail = rows.slice(-36);
    const offset = 36 - tail.length;
    tail.forEach((r, idx) => {
      strip[offset + idx] = (r.status as any) || 'up';
    });
  } else {
    const bucketMs = windowMs / 36;
    for (const r of rows) {
      const idx = Math.min(35, Math.max(0, Math.floor((r.ts - since) / bucketMs)));
      const cur = strip[idx];
      if (r.status === 'down') strip[idx] = 'down';
      else if (r.status === 'warn' && cur !== 'down') strip[idx] = 'warn';
      else if (cur === 'empty') strip[idx] = 'up';
    }
  }
  return { uptime24h, strip };
}

class ProbeScheduler {
  private timer: NodeJS.Timeout | null = null;
  private running = false;
  public snapshots: ServiceStatusSnapshot[] = [];
  public lastCycleAt = 0;

  start() {
    void this.runCycle();
    const cfg = loadServicesConfig();
    const ms = Math.max(15, Number(cfg.interval_seconds || 30)) * 1000;
    this.timer = setInterval(() => {
      void this.runCycle();
    }, ms);
  }

  stop() {
    if (this.timer) clearInterval(this.timer);
  }

  async runCycle(): Promise<ServiceStatusSnapshot[]> {
    if (this.running) return this.snapshots;
    this.running = true;
    try {
      const cfg = loadServicesConfig();
      const ctx = await collectSharedBatch(cfg.services);
      const localHost = getLocalHostName();
      const now = Date.now();

      const results = await Promise.all(
        cfg.services.map(async (def) => {
          const res = await runSingleProbe(def, ctx);
          const hostId = !def.host || def.host === 'local' ? localHost : def.host;
          db.prepare(`
            INSERT INTO service_checks (ts, host_id, service_id, status, latency_ms, summary, layers_json)
            VALUES (?, ?, ?, ?, ?, ?, ?)
          `).run(now, hostId, def.id, res.status, res.latencyMs, res.summary, JSON.stringify(res.layers));

          const { uptime24h, strip } = computeUptimeAndStrip(hostId, def.id);
          return {
            id: def.id,
            badge: def.badge || '',
            host: hostId,
            group: def.group || 'host',
            name: def.name,
            status: res.status,
            latencyMs: res.latencyMs,
            summary: res.summary,
            layers: res.layers,
            logService: def.log_service || 'all',
            forceDirectTelegram: Boolean(def.force_direct_telegram),
            checkedAt: now,
            uptime24h,
            strip,
          } satisfies ServiceStatusSnapshot;
        }),
      );

      this.snapshots = results;
      this.lastCycleAt = now;
      await evaluateServiceAlerts(results);
      return results;
    } finally {
      this.running = false;
    }
  }
}

export const probeScheduler = new ProbeScheduler();
