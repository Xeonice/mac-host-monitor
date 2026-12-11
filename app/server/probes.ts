import { execFile } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import yaml from 'js-yaml';
import { db, recordServiceCheckHourly } from './db.js';
import { evaluateServiceAlerts } from './alerts.js';
import { getLocalHostName } from './beszel.js';
import {
  CONFIG_DIR,
  SERVICES_D_DIR,
  detectDockerSocket,
  expandHome,
  findExecutable,
  getDefaultSearchPath,
  isNodeMode,
  loadNodeConfig,
  readEnvFile,
} from './env.js';

const execFileAsync = promisify(execFile);

export interface ProbeLayer {
  text: string;
  state: 'ok' | 'warn' | 'down';
}

export interface JsonAssertion {
  path: string;
  equals?: any;
  exists?: boolean;
  not_empty?: boolean;
}

export interface AtomicCheckDef {
  type: 'http' | 'tcp' | 'unix_socket' | 'process' | 'launchd' | 'docker' | 'k8s_pod';
  label?: string;
  severity?: 'critical' | 'warn';
  url?: string;
  method?: string;
  expect_status?: number;
  timeout_ms?: number;
  assert_json?: JsonAssertion[];
  host?: string;
  port?: number;
  path?: string;
  http_path?: string;
  match?: string;
  exact?: boolean;
  launchd_label?: string;
  container?: string;
  socket?: string;
  namespace?: string;
  prefix?: string;
}

export interface ServiceDef {
  id: string;
  badge?: string;
  host?: string;
  group?: 'host' | 'k8s' | 'monitor';
  name: string;
  type?: string;
  checks?: AtomicCheckDef[];
  log_service?: string;
  force_direct_telegram?: boolean;
  _source?: 'config' | 'dropin' | 'discovered';
  _sourceFile?: string;
  [key: string]: any;
}

export type ServiceRange = '1h' | '24h' | '7d' | '30d';

export interface ServiceBucketIncident {
  ts: number;
  status: 'warn' | 'down';
  summary: string;
  failedLayers: string[];
}

export interface ServiceBucket {
  startTs: number;
  endTs: number;
  status: 'up' | 'warn' | 'down' | 'empty';
  total: number;
  upCount: number;
  warnCount: number;
  downCount: number;
  uptimePct: number | null;
  avgLatencyMs: number;
  maxLatencyMs: number;
  incident?: ServiceBucketIncident;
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
  source: 'config' | 'dropin' | 'discovered';
  editable: boolean;
  checkedAt: number;
  uptime24h: number;
  range?: ServiceRange;
  uptimePct?: number;
  strip: Array<'up' | 'warn' | 'down' | 'empty'>;
  buckets?: ServiceBucket[];
}

interface ServicesConfig {
  interval_seconds?: number;
  failure_threshold?: number;
  services: ServiceDef[];
}

interface K8sPodSummary {
  namespace: string;
  name: string;
  phase: string;
  ready: boolean;
  restarts: number;
  waitingReason?: string;
  labels: Record<string, string>;
  annotations: Record<string, string>;
}

export interface DockerContainerSummary {
  id: string;
  name: string;
  image: string;
  state: string;
  status: string;
  labels: Record<string, string>;
}

interface SharedBatchContext {
  k8sReady: boolean;
  k8sNodeCount: number;
  pods: K8sPodSummary[];
  dockerContainers: DockerContainerSummary[];
  dockerSocket: string | null;
  tsBackendState: string;
  tsOnline: boolean;
  tsIp: string;
  tsServeCount: number;
  launchctlLoaded: Map<string, string>; // label -> pid or '-'
}

const CONFIG_CANDIDATES = [
  process.env.SERVICES_CONFIG || '',
  path.join(CONFIG_DIR, 'services.yaml'),
  path.resolve(process.cwd(), '../config/services.yaml'),
  path.resolve(process.cwd(), 'config/services.yaml'),
].filter(Boolean);

function sanitizeId(raw: string): string {
  return raw
    .toLowerCase()
    .replace(/[^a-z0-9-_]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 48) || `svc-${Date.now()}`;
}

export function loadServicesConfig(): ServicesConfig {
  let interval_seconds = 30;
  let failure_threshold = 2;
  const byId = new Map<string, ServiceDef>();

  // 1. Base services.yaml
  for (const p of CONFIG_CANDIDATES) {
    if (fs.existsSync(p)) {
      try {
        const parsed = yaml.load(fs.readFileSync(p, 'utf-8')) as ServicesConfig | null;
        if (parsed) {
          if (parsed.interval_seconds) interval_seconds = parsed.interval_seconds;
          if (parsed.failure_threshold) failure_threshold = parsed.failure_threshold;
          if (Array.isArray(parsed.services)) {
            for (const s of parsed.services) {
              if (!s?.id || !s?.name) continue;
              byId.set(s.id, { ...s, _source: 'config', _sourceFile: p });
            }
          }
        }
      } catch {
        // ignore invalid yaml
      }
      break;
    }
  }

  // 2. Drop-in ~/.config/macmini-monitor/services.d/*.yaml (allows per-app declarations & UI-managed services)
  if (fs.existsSync(SERVICES_D_DIR)) {
    try {
      const files = fs
        .readdirSync(SERVICES_D_DIR)
        .filter((f) => /\.ya?ml$/i.test(f) && !f.startsWith('.'))
        .sort();
      for (const file of files) {
        const full = path.join(SERVICES_D_DIR, file);
        try {
          const parsed = yaml.load(fs.readFileSync(full, 'utf-8')) as any;
          if (!parsed || typeof parsed !== 'object') continue;
          const items: ServiceDef[] = Array.isArray(parsed.services)
            ? parsed.services
            : Array.isArray(parsed)
              ? parsed
              : parsed.id && parsed.name
                ? [parsed]
                : [];
          for (const s of items) {
            if (!s?.id || !s?.name) continue;
            byId.set(s.id, { ...s, _source: 'dropin', _sourceFile: full });
          }
        } catch {
          // skip malformed drop-in
        }
      }
    } catch {
      // ignore unreadable dir
    }
  }

  return {
    interval_seconds,
    failure_threshold,
    services: Array.from(byId.values()),
  };
}

export function saveDropinService(input: Partial<ServiceDef>): ServiceDef {
  const name = String(input.name || '').trim();
  if (!name) throw new Error('服务名称不能为空');
  const id = sanitizeId(String(input.id || name));
  const checks = Array.isArray(input.checks) ? input.checks.filter((c) => c && c.type) : [];
  if (!checks.length && !input.type) {
    throw new Error('请至少配置一项探测检查（HTTP / TCP / 进程 / 容器等）');
  }

  fs.mkdirSync(SERVICES_D_DIR, { recursive: true });
  const clean: ServiceDef = {
    id,
    badge: input.badge ? String(input.badge).trim() : undefined,
    host: (input.host || 'local').trim(),
    group: (['host', 'k8s', 'monitor'].includes(String(input.group)) ? input.group : 'host') as
      | 'host'
      | 'k8s'
      | 'monitor',
    name,
    type: checks.length ? 'composite' : input.type,
    checks: checks.length ? checks : undefined,
    log_service: (input.log_service || 'all').trim(),
    force_direct_telegram: Boolean(input.force_direct_telegram),
  };
  // Strip undefined properties before dumping clean YAML
  for (const k of Object.keys(clean)) {
    if (clean[k] === undefined) delete clean[k];
  }

  const filePath = path.join(SERVICES_D_DIR, `ui-${id}.yaml`);
  const content = `# Managed by Mac Host Monitor UI (${new Date().toISOString()})\n${yaml.dump(clean, {
    noRefs: true,
    lineWidth: 120,
  })}`;
  fs.writeFileSync(filePath, content, 'utf-8');
  return { ...clean, _source: 'dropin', _sourceFile: filePath };
}

export function deleteDropinService(id: string): { deleted: boolean; file?: string } {
  if (!fs.existsSync(SERVICES_D_DIR)) return { deleted: false };
  const safe = sanitizeId(id);
  const direct = path.join(SERVICES_D_DIR, `ui-${safe}.yaml`);
  if (fs.existsSync(direct)) {
    fs.unlinkSync(direct);
    return { deleted: true, file: direct };
  }
  // Scan drop-in files for single-service file with matching id
  for (const file of fs.readdirSync(SERVICES_D_DIR)) {
    if (!/\.ya?ml$/i.test(file)) continue;
    const full = path.join(SERVICES_D_DIR, file);
    try {
      const parsed = yaml.load(fs.readFileSync(full, 'utf-8')) as any;
      if (parsed && !Array.isArray(parsed) && !Array.isArray(parsed.services) && parsed.id === id) {
        fs.unlinkSync(full);
        return { deleted: true, file: full };
      }
    } catch {
      // ignore
    }
  }
  return { deleted: false };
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

async function checkHttp(
  url: string,
  timeoutMs = 3500,
  method = 'GET',
  headers?: Record<string, string>,
): Promise<{ ok: boolean; status: number; ms: number; text: string }> {
  const t0 = Date.now();
  try {
    const res = await fetch(url, {
      method,
      headers,
      signal: AbortSignal.timeout(timeoutMs),
    });
    const text = await res.text().catch(() => '');
    return { ok: res.ok, status: res.status, ms: Date.now() - t0, text };
  } catch {
    return { ok: false, status: 0, ms: Date.now() - t0, text: '' };
  }
}

function checkUnixSocketHttp(socketPath: string, reqPath: string, timeoutMs = 3000): Promise<{ ok: boolean; ms: number }> {
  return new Promise((resolve) => {
    const t0 = Date.now();
    if (!socketPath || !fs.existsSync(socketPath)) {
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

export function unixSocketGetJson<T = any>(socketPath: string, reqPath: string, timeoutMs = 3500): Promise<T | null> {
  return new Promise((resolve) => {
    if (!socketPath || !fs.existsSync(socketPath)) {
      resolve(null);
      return;
    }
    let body = '';
    const req = http.request({ socketPath, path: reqPath, method: 'GET', timeout: timeoutMs }, (res) => {
      res.setEncoding('utf-8');
      res.on('data', (chunk) => {
        body += chunk;
      });
      res.on('end', () => {
        if ((res.statusCode || 500) >= 400) {
          resolve(null);
          return;
        }
        try {
          resolve(JSON.parse(body) as T);
        } catch {
          resolve(null);
        }
      });
    });
    req.on('timeout', () => {
      req.destroy();
      resolve(null);
    });
    req.on('error', () => resolve(null));
    req.end();
  });
}

function resolveJsonPath(obj: any, dotPath: string): any {
  const segs = dotPath.split('.').filter(Boolean);
  let cur = obj;
  for (const s of segs) {
    if (cur === null || cur === undefined) return undefined;
    if (s === 'length' && (Array.isArray(cur) || typeof cur === 'string')) {
      cur = cur.length;
    } else if (typeof cur === 'object') {
      cur = cur[s];
    } else {
      return undefined;
    }
  }
  return cur;
}

function evaluateJsonAssertion(obj: any, a: JsonAssertion): { ok: boolean; desc: string } {
  const val = resolveJsonPath(obj, a.path);
  const shortPath = a.path.split('.').slice(-2).join('.');
  if (a.equals !== undefined) {
    const ok = String(val) === String(a.equals);
    return { ok, desc: ok ? `${shortPath}=${val}` : `${shortPath}≠${a.equals}` };
  }
  if (a.not_empty) {
    const ok =
      val !== undefined &&
      val !== null &&
      (Array.isArray(val)
        ? val.length > 0
        : typeof val === 'string'
          ? val.trim().length > 0
          : typeof val === 'object'
            ? Object.keys(val).length > 0
            : Boolean(val));
    return { ok, desc: ok ? `${shortPath} OK` : `${shortPath} 为空` };
  }
  const ok = val !== undefined && val !== null;
  return { ok, desc: ok ? `${shortPath} 存在` : `缺少 ${shortPath}` };
}

function discoverLabelServices(ctx: SharedBatchContext, existingIds: Set<string>): ServiceDef[] {
  const discovered: ServiceDef[] = [];
  const seenIds = new Set<string>(existingIds);

  // 1. Docker containers with label monitor.enable=true
  for (const ctr of ctx.dockerContainers) {
    if (String(ctr.labels['monitor.enable'] || '').toLowerCase() !== 'true') continue;
    if (ctr.name.startsWith('k8s_POD_')) continue;
    const k8sNs = ctr.labels['io.kubernetes.pod.namespace'];
    const k8sCtr = ctr.labels['io.kubernetes.container.name'];
    const cleanName = k8sNs && k8sCtr ? `${k8sNs}/${k8sCtr}` : ctr.name.replace(/^\//, '');
    const id = sanitizeId(ctr.labels['monitor.id'] || `auto-${cleanName}`);
    if (seenIds.has(id)) continue;
    seenIds.add(id);

    const checks: AtomicCheckDef[] = [
      { type: 'docker', container: ctr.name, label: '容器运行中', severity: 'critical' },
    ];
    if (ctr.labels['monitor.http']) {
      checks.push({
        type: 'http',
        url: ctr.labels['monitor.http'],
        label: ctr.labels['monitor.http_label'] || 'HTTP 健康',
        severity: 'critical',
      });
    }
    if (ctr.labels['monitor.tcp']) {
      const rawTcp = ctr.labels['monitor.tcp'];
      const [h, p] = rawTcp.includes(':') ? rawTcp.split(':') : ['127.0.0.1', rawTcp];
      const port = Number(p);
      if (port > 0) {
        checks.push({ type: 'tcp', host: h || '127.0.0.1', port, label: `:${port}`, severity: 'warn' });
      }
    }

    discovered.push({
      id,
      badge: 'AUTO',
      host: 'local',
      group: (['host', 'k8s', 'monitor'].includes(ctr.labels['monitor.group'] || '')
        ? ctr.labels['monitor.group']
        : k8sNs
          ? 'k8s'
          : 'host') as 'host' | 'k8s' | 'monitor',
      name: ctr.labels['monitor.name'] || cleanName,
      type: 'composite',
      checks,
      log_service: ctr.labels['monitor.log_service'] || cleanName,
      _source: 'discovered',
    });
  }

  // 2. K8s Pods with annotation/label monitor.enable=true
  for (const pod of ctx.pods) {
    const meta = { ...pod.labels, ...pod.annotations };
    if (String(meta['monitor.enable'] || '').toLowerCase() !== 'true') continue;
    const basePrefix = pod.name.replace(/-[a-z0-9]{5,10}(-[a-z0-9]{5})?$/, '') || pod.name;
    const id = sanitizeId(meta['monitor.id'] || `auto-k8s-${pod.namespace}-${basePrefix}`);
    if (seenIds.has(id)) continue;
    seenIds.add(id);

    const checks: AtomicCheckDef[] = [
      { type: 'k8s_pod', namespace: pod.namespace, prefix: basePrefix, label: `${basePrefix} Pod`, severity: 'critical' },
    ];
    if (meta['monitor.http']) {
      checks.push({ type: 'http', url: meta['monitor.http'], label: 'HTTP 健康', severity: 'critical' });
    }
    if (meta['monitor.tcp']) {
      const rawTcp = meta['monitor.tcp'];
      const [h, p] = rawTcp.includes(':') ? rawTcp.split(':') : ['127.0.0.1', rawTcp];
      const port = Number(p);
      if (port > 0) {
        checks.push({ type: 'tcp', host: h || '127.0.0.1', port, label: `:${port}`, severity: 'warn' });
      }
    }

    discovered.push({
      id,
      badge: 'AUTO',
      host: 'local',
      group: 'k8s',
      name: meta['monitor.name'] || `${pod.namespace}/${basePrefix}`,
      type: 'composite',
      checks,
      log_service: meta['monitor.log_service'] || `${pod.namespace}/${basePrefix}`,
      _source: 'discovered',
    });
  }

  return discovered;
}

async function collectSharedBatch(services: ServiceDef[]): Promise<SharedBatchContext> {
  const dockerSocket = detectDockerSocket();
  const ctx: SharedBatchContext = {
    k8sReady: false,
    k8sNodeCount: 0,
    pods: [],
    dockerContainers: [],
    dockerSocket,
    tsBackendState: 'Unknown',
    tsOnline: false,
    tsIp: '',
    tsServeCount: 0,
    launchctlLoaded: new Map(),
  };

  const env = { ...process.env, PATH: getDefaultSearchPath() };
  const needsK8s =
    services.some(
      (s) =>
        ['colima', 'k8s_dual', 'k8s_pods', 'k8s_multi_port'].includes(String(s.type || '')) ||
        (Array.isArray(s.checks) && s.checks.some((c) => c.type === 'k8s_pod')),
    ) || Boolean(dockerSocket);
  const needsTailscale = services.some((s) => s.type === 'tailscale');
  const needsLaunchd = services.some(
    (s) => Boolean(s.launchd_label) || (Array.isArray(s.checks) && s.checks.some((c) => c.type === 'launchd')),
  );

  await Promise.all([
    // Docker containers (fast unix socket query — powers docker checks + label auto-discovery)
    (async () => {
      if (!dockerSocket) return;
      const list = await unixSocketGetJson<any[]>(dockerSocket, '/containers/json', 3000);
      if (!Array.isArray(list)) return;
      ctx.dockerContainers = list.map((c) => ({
        id: String(c.Id || '').slice(0, 12),
        name: String(c.Names?.[0] || '').replace(/^\//, ''),
        image: String(c.Image || ''),
        state: String(c.State || ''),
        status: String(c.Status || ''),
        labels: (c.Labels && typeof c.Labels === 'object' ? c.Labels : {}) as Record<string, string>,
      }));
    })(),

    // Single batch kubectl get pods + nodes (only when kubectl exists and needed)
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
            labels: (p.metadata?.labels || {}) as Record<string, string>,
            annotations: (p.metadata?.annotations || {}) as Record<string, string>,
          };
        });
      } catch {
        ctx.k8sReady = false;
      }
    })(),

    // Tailscale status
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

    // macOS launchctl list (only when launchd checks are configured)
    (async () => {
      if (!needsLaunchd) return;
      try {
        const { stdout } = await execFileAsync('launchctl', ['list'], { timeout: 3000 });
        for (const line of stdout.split('\n').slice(1)) {
          const parts = line.trim().split(/\s+/);
          if (parts.length >= 3) {
            ctx.launchctlLoaded.set(parts[2], parts[0]);
          }
        }
      } catch {
        // ignore
      }
    })(),
  ]);

  return ctx;
}

function matchPods(pods: K8sPodSummary[], ns: string, prefix: string): K8sPodSummary[] {
  return pods.filter((p) => p.namespace === ns && p.name.startsWith(prefix));
}

async function runAtomicCheck(
  chk: AtomicCheckDef,
  ctx: SharedBatchContext,
): Promise<{ ok: boolean; ms: number; layer: ProbeLayer }> {
  const failState: 'warn' | 'down' = chk.severity === 'warn' ? 'warn' : 'down';

  if (chk.type === 'http') {
    const url = chk.url || '';
    const r = await checkHttp(url, chk.timeout_ms || 3500, chk.method || 'GET');
    const statusOk = chk.expect_status ? r.status === chk.expect_status : r.ok;
    if (!statusOk) {
      return {
        ok: false,
        ms: r.ms,
        layer: { text: `${chk.label || 'HTTP'} ${r.status || 'ERR'}`, state: failState },
      };
    }

    if (Array.isArray(chk.assert_json) && chk.assert_json.length > 0) {
      let parsed: any = null;
      try {
        parsed = JSON.parse(r.text);
      } catch {
        return {
          ok: false,
          ms: r.ms,
          layer: { text: `${chk.label || 'HTTP'} 非 JSON`, state: failState },
        };
      }
      for (const a of chk.assert_json) {
        const res = evaluateJsonAssertion(parsed, a);
        if (!res.ok) {
          return {
            ok: false,
            ms: r.ms,
            layer: { text: `${chk.label ? `${chk.label}: ` : ''}${res.desc}`, state: failState },
          };
        }
      }
      return {
        ok: true,
        ms: r.ms,
        layer: { text: `${chk.label || `HTTP ${r.status}`} OK`, state: 'ok' },
      };
    }

    return {
      ok: true,
      ms: r.ms,
      layer: { text: chk.label ? `${chk.label} ${r.status}` : `HTTP ${r.status}`, state: 'ok' },
    };
  }

  if (chk.type === 'tcp') {
    const host = chk.host || '127.0.0.1';
    const port = Number(chk.port || 0);
    const t = await checkTcp(host, port, chk.timeout_ms || 2500);
    const lbl = chk.label || (host === '127.0.0.1' ? `:${port}` : `${host}:${port}`);
    return {
      ok: t.ok,
      ms: t.ms,
      layer: { text: t.ok ? `${lbl} OK` : `${lbl} 断开`, state: t.ok ? 'ok' : failState },
    };
  }

  if (chk.type === 'unix_socket') {
    const sockPath = expandHome(chk.path);
    const r = chk.http_path
      ? await checkUnixSocketHttp(sockPath, chk.http_path, chk.timeout_ms || 2500)
      : { ok: Boolean(sockPath && fs.existsSync(sockPath)), ms: 1 };
    const lbl = chk.label || path.basename(sockPath || 'socket');
    return {
      ok: r.ok,
      ms: r.ms,
      layer: { text: r.ok ? `${lbl} OK` : `${lbl} 不可达`, state: r.ok ? 'ok' : failState },
    };
  }

  if (chk.type === 'process') {
    const pattern = String(chk.match || '').trim();
    let ok = false;
    if (pattern) {
      try {
        const args = chk.exact ? ['-x', pattern] : ['-f', pattern];
        const { stdout } = await execFileAsync('pgrep', args, { timeout: 2500 });
        ok = Boolean(stdout.trim());
      } catch {
        ok = false;
      }
    }
    const lbl = chk.label || pattern || '进程';
    return {
      ok,
      ms: 2,
      layer: { text: ok ? `${lbl} 运行中` : `${lbl} 未运行`, state: ok ? 'ok' : failState },
    };
  }

  if (chk.type === 'launchd') {
    const label = String(chk.launchd_label || chk.match || '').trim();
    const pid = ctx.launchctlLoaded.get(label);
    const ok = Boolean(pid && pid !== '-');
    const lbl = chk.label || label;
    return {
      ok,
      ms: 1,
      layer: { text: ok ? `${lbl} PID ${pid}` : `${lbl} 未运行`, state: ok ? 'ok' : failState },
    };
  }

  if (chk.type === 'docker') {
    const target = String(chk.container || '').trim();
    const matched = ctx.dockerContainers.find(
      (c) => c.name === target || c.name.includes(target) || c.id === target,
    );
    const ok = Boolean(matched && matched.state === 'running');
    const unhealthy = Boolean(matched && /\(unhealthy\)/i.test(matched.status));
    const finalOk = ok && !unhealthy;
    const lbl = chk.label || target || '容器';
    return {
      ok: finalOk,
      ms: 2,
      layer: {
        text: finalOk ? `${lbl} Running` : unhealthy ? `${lbl} Unhealthy` : `${lbl} 未运行`,
        state: finalOk ? 'ok' : failState,
      },
    };
  }

  if (chk.type === 'k8s_pod') {
    const ns = chk.namespace || 'default';
    const prefix = String(chk.prefix || '').trim();
    const m = matchPods(ctx.pods, ns, prefix);
    const rdy = m.filter((p) => p.ready).length;
    const ok = m.length > 0 && rdy === m.length;
    const crash = m.find((p) => p.waitingReason);
    const lbl = chk.label || prefix || 'Pod';
    return {
      ok,
      ms: 1,
      layer: {
        text: crash ? `${lbl}: ${crash.waitingReason}` : m.length ? `${lbl} ${rdy}/${m.length}` : `${lbl} 未找到`,
        state: ok ? 'ok' : failState,
      },
    };
  }

  return { ok: false, ms: 0, layer: { text: `未知检查: ${(chk as any).type}`, state: 'warn' } };
}

async function runSingleProbe(
  def: ServiceDef,
  ctx: SharedBatchContext,
): Promise<{ status: 'up' | 'warn' | 'down'; latencyMs: number; summary: string; layers: ProbeLayer[] }> {
  // 1. Universal composable checks (Stage 1 architecture — preferred for all new & UI-created services)
  if (Array.isArray(def.checks) && def.checks.length > 0 && (!def.type || def.type === 'composite')) {
    const outcomes = await Promise.all(def.checks.map((chk) => runAtomicCheck(chk, ctx)));
    const layers = outcomes.map((o) => o.layer);
    const maxMs = outcomes.reduce((m, o) => Math.max(m, o.ms), 0);
    const hasDown = layers.some((l) => l.state === 'down');
    const hasWarn = layers.some((l) => l.state === 'warn');
    const status: 'up' | 'warn' | 'down' = hasDown ? 'down' : hasWarn ? 'warn' : 'up';
    const firstBad = layers.find((l) => l.state !== 'ok');
    const summary =
      status === 'up'
        ? maxMs > 0
          ? `正常 (${maxMs} ms)`
          : '全部检查正常'
        : firstBad?.text || (status === 'down' ? '探测异常' : '部分检查降级');
    return { status, latencyMs: maxMs, summary, layers };
  }

  // 2. Legacy specialized probe types (kept for 100% backwards compatibility with existing services.yaml)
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

    // 1. Optional LaunchAgent supervision check (Hermes v1.0+ uses ai.hermes.gateway)
    let launchdOk = true;
    if (def.launchd_label) {
      const pid = ctx.launchctlLoaded.get(def.launchd_label);
      if (pid && pid !== '-') {
        layers.push({ text: `Launchd PID ${pid}`, state: 'ok' });
      } else if (pid === '-') {
        launchdOk = false;
        layers.push({ text: `Launchd 未运行`, state: 'down' });
      } else {
        launchdOk = false;
        layers.push({ text: `Launchd 未加载`, state: 'down' });
      }
    }

    // 2. Load Bearer key from env file (never logged or persisted in config) for Hermes v1.0.2+ /health/detailed
    let apiKey = (process.env.HERMES_API_SERVER_KEY || '').trim();
    if (!apiKey) {
      const envPath = expandHome(def.api_key_env_file || '~/.hermes/.env');
      if (envPath && fs.existsSync(envPath)) {
        const envMap = readEnvFile(envPath);
        apiKey = (envMap.API_SERVER_KEY || '').trim();
      }
    }
    const authHeaders = apiKey ? { Authorization: `Bearer ${apiKey}` } : undefined;
    const detailed = await checkHttp(def.url, 3000, 'GET', authHeaders);

    let runtime: any = null;
    let version = '';
    let endpointOk = false;
    let latencyMs = detailed.ms;

    if (detailed.ok) {
      endpointOk = true;
      try {
        runtime = JSON.parse(detailed.text);
        version = String(runtime?.version || runtime?.code_version || '').trim();
        layers.push({
          text: version ? `API /health/detailed v${version}` : `/health/detailed 200`,
          state: 'ok',
        });
      } catch {
        layers.push({ text: `/health/detailed 解析失败`, state: 'warn' });
      }
    } else {
      // Fallback: check public /health on same origin (if /health/detailed returned 401) + webhook :8644 + state_file
      let baseHealthUrl = '';
      try {
        const u = new URL(def.url);
        baseHealthUrl = `${u.origin}/health`;
      } catch {
        baseHealthUrl = '';
      }
      const [pubHealth, wh] = await Promise.all([
        baseHealthUrl && detailed.status === 401 ? checkHttp(baseHealthUrl, 2500) : Promise.resolve({ ok: false, status: 0, ms: 0, text: '' }),
        def.fallback_webhook_url ? checkHttp(def.fallback_webhook_url, 2500) : Promise.resolve({ ok: false, status: 0, ms: 0, text: '' }),
      ]);

      if (pubHealth.ok) {
        endpointOk = true;
        latencyMs = pubHealth.ms;
        try {
          const pubJson = JSON.parse(pubHealth.text);
          version = String(pubJson?.version || '').trim();
        } catch {
          // ignore
        }
        layers.push({
          text: version ? `API /health v${version} (detailed 401)` : `API /health 200 (detailed 401)`,
          state: 'warn',
        });
      }
      if (wh.ok) {
        endpointOk = true;
        if (!pubHealth.ok) latencyMs = wh.ms;
        layers.push({ text: `Webhook :8644 OK`, state: 'ok' });
      } else if (!pubHealth.ok) {
        layers.push({
          text: detailed.status === 401 ? `/health/detailed 401` : `Hermes 端口无响应`,
          state: 'down',
        });
      }

      const stateFile = expandHome(def.state_file);
      if (stateFile && fs.existsSync(stateFile)) {
        try {
          runtime = JSON.parse(fs.readFileSync(stateFile, 'utf-8'));
          if (!version) version = String(runtime?.code_version || '').trim();
        } catch {
          runtime = null;
        }
      }
    }

    let status: 'up' | 'warn' | 'down' = endpointOk && launchdOk ? 'up' : 'down';
    let summary = '正常';
    if (!launchdOk) summary = 'LaunchAgent 未运行';
    else if (!endpointOk) summary = 'Hermes 端口无响应';

    // 3. Gateway runtime state
    if (runtime?.gateway_state && runtime.gateway_state !== 'running') {
      status = runtime.gateway_state === 'starting' ? 'warn' : 'down';
      summary = `gateway_state: ${runtime.gateway_state}`;
      layers.push({ text: `Gateway: ${runtime.gateway_state}`, state: status === 'warn' ? 'warn' : 'down' });
    }

    // 4. Hermes v1.0.2 readiness.checks (state_db, session_store, config, model, disk, gateway, background_queues)
    const readinessChecks = runtime?.readiness?.checks;
    if (readinessChecks && typeof readinessChecks === 'object') {
      const entries = Object.entries(readinessChecks) as Array<[string, any]>;
      const bad = entries.filter(([, v]) => String(v?.status || 'ok').toLowerCase() !== 'ok');
      if (bad.length === 0 && entries.length > 0) {
        layers.push({ text: `Readiness ${entries.length}/${entries.length}`, state: 'ok' });
      } else {
        const softKeys = new Set(['disk', 'background_queues']);
        for (const [k, v] of bad) {
          const stVal = String(v?.status || 'error');
          const isWarnOnly = softKeys.has(k) || stVal === 'warn' || stVal === 'degraded';
          layers.push({ text: `${k}: ${stVal}`, state: isWarnOnly ? 'warn' : 'down' });
          if (isWarnOnly) {
            if (status === 'up') {
              status = 'warn';
              summary = `自检降级: ${k} (${stVal})`;
            }
          } else {
            status = 'down';
            summary = `自检异常: ${k} (${stVal})`;
          }
        }
      }
    }

    // 5. Required platform channels + needs_attention / retrying_since
    const reqPlatforms: string[] = def.require_platforms || ['telegram', 'webhook', 'api_server'];
    const plats = runtime?.platforms || {};
    for (const p of reqPlatforms) {
      const pObj = plats[p] || {};
      const st = pObj.state || 'unknown';
      const needsAttn = Boolean(pObj.needs_attention);
      const retrying = Boolean(pObj.retrying_since);
      const errMsg = pObj.error_message ? String(pObj.error_message).slice(0, 60) : '';

      if (st === 'connected' && !needsAttn && !retrying) {
        layers.push({ text: `${p}: connected`, state: 'ok' });
      } else if (st === 'connected' && (needsAttn || retrying)) {
        if (status === 'up') {
          status = 'warn';
          summary = errMsg ? `${p}: ${errMsg}` : `${p} 需要关注`;
        }
        layers.push({ text: `${p}: attention`, state: 'warn' });
      } else if (st === 'connecting' || retrying) {
        if (status === 'up') {
          status = 'warn';
          summary = `${p} 连接中`;
        }
        layers.push({ text: `${p}: connecting`, state: 'warn' });
      } else {
        status = 'down';
        summary = errMsg ? `${p}: ${st} (${errMsg})` : `${p}: ${st}`;
        layers.push({ text: `${p}: ${st}`, state: 'down' });
      }
    }

    // 6. Heartbeat / state staleness detection (guards against wedged event loop or stale state file)
    const staleSec = Number(def.heartbeat_stale_sec || 180);
    const hbRaw = runtime?.last_heartbeat || runtime?.updated_at;
    if (hbRaw) {
      const hbMs = Date.parse(String(hbRaw));
      if (Number.isFinite(hbMs)) {
        const ageSec = Math.round((Date.now() - hbMs) / 1000);
        if (ageSec > staleSec) {
          if (status === 'up') {
            status = 'warn';
            summary = `心跳超时 (${ageSec}s)`;
          }
          layers.push({ text: `心跳停滞 ${ageSec}s`, state: 'warn' });
        }
      }
    }

    return {
      status,
      latencyMs,
      summary:
        status === 'up'
          ? `${version ? `v${version} · ` : ''}全部通道已连接 (${latencyMs} ms)`
          : summary,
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

    if (Array.isArray(def.checks)) {
      for (const c of def.checks as any[]) {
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
      status: allOk ? 'up' : 'down',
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

    for (const c of (def.checks || []) as any[]) {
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
    let vectorOk = false;
    try {
      const { stdout } = await execFileAsync('pgrep', ['-x', 'vector']);
      vectorOk = Boolean(stdout.trim());
    } catch {
      vectorOk = false;
    }

    if (isNodeMode()) {
      const nodeCfg = loadNodeConfig();
      const cfHeaders: Record<string, string> = {};
      if (nodeCfg?.cfClientId && nodeCfg?.cfClientSecret) {
        cfHeaders['CF-Access-Client-Id'] = nodeCfg.cfClientId;
        cfHeaders['CF-Access-Client-Secret'] = nodeCfg.cfClientSecret;
      }
      const vectorInstalled = Boolean(findExecutable(['/opt/homebrew/bin/vector', '/usr/local/bin/vector']));
      const hubPing = nodeCfg
        ? await checkHttp(
            `${nodeCfg.hubUrl}/api/node/ping`,
            3500,
            'GET',
            Object.keys(cfHeaders).length ? cfHeaders : undefined,
          )
        : { ok: false, status: 0, ms: 0, text: '' };

      let agentOk = process.argv.includes('node-agent');
      if (!agentOk) {
        try {
          const { stdout } = await execFileAsync('pgrep', ['-f', 'mhm\\.mjs node-agent']);
          agentOk = Boolean(stdout.trim());
        } catch {
          agentOk = false;
        }
      }

      const layers: ProbeLayer[] = [
        { text: agentOk ? 'Node Agent 运行中' : 'Node Agent 离线', state: agentOk ? 'ok' : 'down' },
        { text: hubPing.ok ? 'Hub 网关在线' : 'Hub 网关不可达', state: hubPing.ok ? 'ok' : 'down' },
        {
          text: vectorOk ? 'Vector 转发中' : vectorInstalled ? 'Vector 停止' : 'Vector 未安装',
          state: vectorOk ? 'ok' : vectorInstalled ? 'down' : 'warn',
        },
      ];
      const criticalDown = !agentOk || !hubPing.ok || (vectorInstalled && !vectorOk);
      const hasWarn = !vectorInstalled && !vectorOk;
      const status = criticalDown ? 'down' : hasWarn ? 'warn' : 'up';
      return {
        status,
        latencyMs: hubPing.ms,
        summary:
          status === 'up'
            ? '子节点采集与转发正常'
            : status === 'warn'
              ? '子节点运行中（未启用日志转发）'
              : '子节点底座组件异常',
        layers,
      };
    }

    const gwEnabled = (process.env.NODE_GATEWAY_ENABLED || 'true').trim().toLowerCase() !== 'false';
    const gwPort = Number(process.env.NODE_GATEWAY_PORT || 8096);
    const beszelEnabled =
      Boolean(findExecutable(['/opt/homebrew/bin/beszel', '/usr/local/bin/beszel'])) ||
      fs.existsSync(path.join(os.homedir(), 'Library/LaunchAgents/local.monitor.beszel-hub.plist'));

    const targetVlUrl = process.env.VICTORIALOGS_URL
      ? `${process.env.VICTORIALOGS_URL.replace(/\/+$/, '')}/health`
      : def.victorialogs_url || 'http://127.0.0.1:9428/health';

    const [vl, gwPing, bz, ag] = await Promise.all([
      checkHttp(targetVlUrl),
      gwEnabled
        ? checkHttp(`http://127.0.0.1:${gwPort}/api/node/ping`)
        : Promise.resolve({ ok: true, status: 200, ms: 0, text: '' }),
      beszelEnabled ? checkHttp(def.beszel_url) : Promise.resolve({ ok: true, status: 200, ms: 0, text: '' }),
      beszelEnabled
        ? checkTcp('127.0.0.1', Number(def.beszel_agent_port || 45876))
        : Promise.resolve({ ok: true, ms: 0 }),
    ]);

    const layers: ProbeLayer[] = [];
    if (beszelEnabled) {
      layers.push(
        { text: bz.ok ? 'Beszel :8090' : 'Beszel 离线', state: bz.ok ? 'ok' : 'down' },
        { text: ag.ok ? 'Agent :45876' : 'Agent 离线', state: ag.ok ? 'ok' : 'down' },
      );
    }
    layers.push(
      { text: vl.ok ? 'VictoriaLogs :9428' : 'VictoriaLogs 离线', state: vl.ok ? 'ok' : 'down' },
      { text: vectorOk ? 'Vector 采集中' : 'Vector 停止', state: vectorOk ? 'ok' : 'down' },
    );
    if (gwEnabled) {
      layers.push({ text: gwPing.ok ? `节点网关 :${gwPort}` : '节点网关离线', state: gwPing.ok ? 'ok' : 'down' });
    }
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
    const allOk = vl.ok && vectorOk && (!gwEnabled || gwPing.ok) && (!beszelEnabled || (bz.ok && ag.ok)) && cfOk;
    return {
      status: allOk ? 'up' : 'down',
      latencyMs: Math.max(vl.ms, gwPing.ms, bz.ms),
      summary: allOk ? '采集与日志底座正常' : '监控底座组件异常',
      layers,
    };
  }

  if (type === 'tcp') {
    const tcp = await checkTcp(def.tcp_host || '127.0.0.1', Number(def.tcp_port));
    return {
      status: tcp.ok ? 'up' : 'down',
      latencyMs: tcp.ms,
      summary: tcp.ok ? `TCP 连通 (${tcp.ms} ms)` : 'TCP 不可达',
      layers: [{ text: `${def.tcp_host || '127.0.0.1'}:${def.tcp_port}`, state: tcp.ok ? 'ok' : 'down' }],
    };
  }

  return { status: 'warn', latencyMs: 0, summary: `未知探针类型: ${type}`, layers: [] };
}

export function normalizeServiceRange(raw?: string | null): ServiceRange {
  if (raw === '1h' || raw === '24h' || raw === '7d' || raw === '30d') return raw;
  return '24h';
}

const SERVICE_RANGE_SPEC: Record<ServiceRange, { bucketCount: number; bucketMs: number }> = {
  '1h': { bucketCount: 30, bucketMs: 2 * 60_000 },
  '24h': { bucketCount: 48, bucketMs: 30 * 60_000 },
  '7d': { bucketCount: 42, bucketMs: 4 * 3600_000 },
  '30d': { bucketCount: 30, bucketMs: 24 * 3600_000 },
};

function extractFailedLayers(layersJson: string | null | undefined): string[] {
  if (!layersJson) return [];
  try {
    const arr = JSON.parse(layersJson) as ProbeLayer[];
    if (!Array.isArray(arr)) return [];
    return arr.filter((l) => l && l.state !== 'ok' && l.text).map((l) => l.text);
  } catch {
    return [];
  }
}

function getAlignedWindow(now: number, range: ServiceRange): { windowStart: number; windowEnd: number; bucketCount: number; bucketMs: number } {
  const { bucketCount, bucketMs } = SERVICE_RANGE_SPEC[range];
  if (range === '30d') {
    const endDay = new Date(now);
    endDay.setHours(24, 0, 0, 0);
    const windowEnd = endDay.getTime();
    return { windowStart: windowEnd - bucketCount * bucketMs, windowEnd, bucketCount, bucketMs };
  }
  const tzOffsetMs = new Date(now).getTimezoneOffset() * 60_000;
  const localNow = now - tzOffsetMs;
  const localEnd = (Math.floor(localNow / bucketMs) + 1) * bucketMs;
  const windowEnd = localEnd + tzOffsetMs;
  return { windowStart: windowEnd - bucketCount * bucketMs, windowEnd, bucketCount, bucketMs };
}

function shouldReplaceIncident(
  cur: ServiceBucketIncident | undefined,
  candStatus: 'warn' | 'down',
  candTs: number,
): boolean {
  if (!cur) return true;
  if (cur.status !== 'down' && candStatus === 'down') return true;
  if (cur.status === 'down' && candStatus !== 'down') return false;
  return candTs >= cur.ts;
}

export function computeServiceHistory(
  hostId: string,
  serviceId: string,
  range: ServiceRange = '24h',
): {
  uptimePct: number;
  strip: Array<'up' | 'warn' | 'down' | 'empty'>;
  buckets: ServiceBucket[];
} {
  const now = Date.now();
  const { windowStart, windowEnd, bucketCount, bucketMs } = getAlignedWindow(now, range);

  interface Acc {
    startTs: number;
    endTs: number;
    total: number;
    upCount: number;
    warnCount: number;
    downCount: number;
    latSum: number;
    latCnt: number;
    latMax: number;
    incident?: ServiceBucketIncident;
  }

  const accs: Acc[] = Array.from({ length: bucketCount }, (_, i) => ({
    startTs: windowStart + i * bucketMs,
    endTs: windowStart + (i + 1) * bucketMs,
    total: 0,
    upCount: 0,
    warnCount: 0,
    downCount: 0,
    latSum: 0,
    latCnt: 0,
    latMax: 0,
  }));

  if (range === '30d') {
    const rows = db
      .prepare(
        `SELECT hour_ts, total_count, up_count, warn_count, down_count,
                latency_sum, latency_count, latency_max,
                last_incident_ts, last_incident_status, last_incident_summary, last_incident_layers_json
         FROM service_checks_hourly
         WHERE host_id = ? AND service_id = ? AND hour_ts >= ? AND hour_ts < ?
         ORDER BY hour_ts ASC`,
      )
      .all(hostId, serviceId, windowStart - 3600_000, windowEnd) as Array<{
        hour_ts: number;
        total_count: number;
        up_count: number;
        warn_count: number;
        down_count: number;
        latency_sum: number;
        latency_count: number;
        latency_max: number;
        last_incident_ts: number | null;
        last_incident_status: string | null;
        last_incident_summary: string | null;
        last_incident_layers_json: string | null;
      }>;

    for (const r of rows) {
      if (r.hour_ts + 3600_000 <= windowStart || r.hour_ts >= windowEnd) continue;
      const idx = Math.min(bucketCount - 1, Math.max(0, Math.floor((r.hour_ts - windowStart) / bucketMs)));
      const a = accs[idx];
      a.total += r.total_count;
      a.upCount += r.up_count;
      a.warnCount += r.warn_count;
      a.downCount += r.down_count;
      a.latSum += r.latency_sum;
      a.latCnt += r.latency_count;
      if (r.latency_max > a.latMax) a.latMax = r.latency_max;
      if (r.last_incident_ts && (r.last_incident_status === 'warn' || r.last_incident_status === 'down')) {
        if (shouldReplaceIncident(a.incident, r.last_incident_status, r.last_incident_ts)) {
          a.incident = {
            ts: r.last_incident_ts,
            status: r.last_incident_status,
            summary: r.last_incident_summary || '',
            failedLayers: extractFailedLayers(r.last_incident_layers_json),
          };
        }
      }
    }
  } else {
    const rows = db
      .prepare(
        `SELECT ts, status, latency_ms, summary, layers_json
         FROM service_checks
         WHERE host_id = ? AND service_id = ? AND ts >= ? AND ts < ?
         ORDER BY ts ASC`,
      )
      .all(hostId, serviceId, windowStart, windowEnd) as Array<{
        ts: number;
        status: string;
        latency_ms: number;
        summary: string;
        layers_json: string;
      }>;

    for (const r of rows) {
      const idx = Math.min(bucketCount - 1, Math.max(0, Math.floor((r.ts - windowStart) / bucketMs)));
      const a = accs[idx];
      a.total += 1;
      if (r.status === 'down') a.downCount += 1;
      else if (r.status === 'warn') a.warnCount += 1;
      else a.upCount += 1;
      if (r.latency_ms > 0) {
        a.latSum += r.latency_ms;
        a.latCnt += 1;
        if (r.latency_ms > a.latMax) a.latMax = r.latency_ms;
      }
      if (r.status === 'warn' || r.status === 'down') {
        if (shouldReplaceIncident(a.incident, r.status, r.ts)) {
          a.incident = {
            ts: r.ts,
            status: r.status,
            summary: r.summary || '',
            failedLayers: extractFailedLayers(r.layers_json),
          };
        }
      }
    }
  }

  let grandTotal = 0;
  let grandUp = 0;
  const buckets: ServiceBucket[] = accs.map((a) => {
    grandTotal += a.total;
    grandUp += a.upCount;
    const status: ServiceBucket['status'] =
      a.total === 0 ? 'empty' : a.downCount > 0 ? 'down' : a.warnCount > 0 ? 'warn' : 'up';
    return {
      startTs: a.startTs,
      endTs: a.endTs,
      status,
      total: a.total,
      upCount: a.upCount,
      warnCount: a.warnCount,
      downCount: a.downCount,
      uptimePct: a.total === 0 ? null : Number(((a.upCount / a.total) * 100).toFixed(2)),
      avgLatencyMs: a.latCnt > 0 ? Math.round(a.latSum / a.latCnt) : 0,
      maxLatencyMs: a.latMax,
      ...(a.incident ? { incident: a.incident } : {}),
    };
  });

  const uptimePct = grandTotal > 0 ? Number(((grandUp / grandTotal) * 100).toFixed(2)) : 100;
  const strip = buckets.map((b) => b.status);
  return { uptimePct, strip, buckets };
}

function computeUptimeAndStrip(hostId: string, serviceId: string): {
  uptime24h: number;
  strip: Array<'up' | 'warn' | 'down' | 'empty'>;
} {
  const { uptimePct, strip } = computeServiceHistory(hostId, serviceId, '24h');
  return { uptime24h: uptimePct, strip };
}

export async function testServiceDefinition(def: ServiceDef) {
  const ctx = await collectSharedBatch([def]);
  return runSingleProbe(def, ctx);
}

/** Read-only live probe pass for CLI/MCP (does not write SQLite or trigger alerts). */
function resolveServiceLogName(def: ServiceDef): string {
  const configured = (def.log_service || 'all').trim() || 'all';
  if (
    def.type === 'monitor_stack' &&
    configured === 'beszel-agent' &&
    (isNodeMode() || !findExecutable(['/opt/homebrew/bin/beszel', '/usr/local/bin/beszel']))
  ) {
    return 'all';
  }
  return configured;
}

export async function probeAllReadOnly(): Promise<ServiceStatusSnapshot[]> {
  const cfg = loadServicesConfig();
  const ctx = await collectSharedBatch(cfg.services);
  const existingIds = new Set(cfg.services.map((s) => s.id));
  const autoDiscovered = discoverLabelServices(ctx, existingIds);
  const allDefs = [...cfg.services, ...autoDiscovered];
  const localHost = getLocalHostName();
  const now = Date.now();

  return Promise.all(
    allDefs.map(async (def) => {
      const res = await runSingleProbe(def, ctx);
      const hostId = !def.host || def.host === 'local' ? localHost : def.host;
      const { uptime24h, strip } = computeUptimeAndStrip(hostId, def.id);
      const source = def._source || 'config';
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
        logService: resolveServiceLogName(def),
        forceDirectTelegram: Boolean(def.force_direct_telegram),
        source,
        editable: source === 'dropin',
        checkedAt: now,
        uptime24h,
        strip,
      } satisfies ServiceStatusSnapshot;
    }),
  );
}

class ProbeScheduler {
  private timer: NodeJS.Timeout | null = null;
  private running = false;
  public snapshots: ServiceStatusSnapshot[] = [];
  public definitions: ServiceDef[] = [];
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

  getSnapshotsForRange(range: ServiceRange, host?: string): ServiceStatusSnapshot[] {
    const base = host ? this.snapshots.filter((s) => s.host === host) : this.snapshots;
    return base.map((s) => {
      const { uptimePct, strip, buckets } = computeServiceHistory(s.host, s.id, range);
      return {
        ...s,
        range,
        uptimePct,
        strip,
        buckets,
      };
    });
  }

  async runCycle(): Promise<ServiceStatusSnapshot[]> {
    if (this.running) return this.snapshots;
    this.running = true;
    try {
      const cfg = loadServicesConfig();
      const ctx = await collectSharedBatch(cfg.services);
      const existingIds = new Set(cfg.services.map((s) => s.id));
      const autoDiscovered = discoverLabelServices(ctx, existingIds);
      const allDefs = [...cfg.services, ...autoDiscovered];
      this.definitions = allDefs;

      const localHost = getLocalHostName();
      const now = Date.now();

      const results = await Promise.all(
        allDefs.map(async (def) => {
          const res = await runSingleProbe(def, ctx);
          const hostId = !def.host || def.host === 'local' ? localHost : def.host;
          const layersJson = JSON.stringify(res.layers);
          db.prepare(`
            INSERT INTO service_checks (ts, host_id, service_id, status, latency_ms, summary, layers_json)
            VALUES (?, ?, ?, ?, ?, ?, ?)
          `).run(now, hostId, def.id, res.status, res.latencyMs, res.summary, layersJson);
          recordServiceCheckHourly({
            ts: now,
            hostId,
            serviceId: def.id,
            status: res.status,
            latencyMs: res.latencyMs,
            summary: res.summary,
            layersJson,
          });

          const { uptime24h, strip } = computeUptimeAndStrip(hostId, def.id);
          const source = def._source || 'config';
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
            logService: resolveServiceLogName(def),
            forceDirectTelegram: Boolean(def.force_direct_telegram),
            source,
            editable: source === 'dropin',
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
