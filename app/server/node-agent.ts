import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import {
  CONFIG_DIR,
  DATA_DIR,
  NODE_ENV_FILE,
  detectDockerSocket,
  findExecutable,
  getDefaultHostname,
  getDefaultSearchPath,
  loadNodeConfig,
  type NodeRoleConfig,
} from './env.js';
import { discoverLocalServices } from './discovery.js';
import { localCollector } from './macmon.js';
import type { NodeTelemetryPayload, RpcRequest, RpcResponse } from './nodes.js';
import {
  addLogSource,
  listLogSources,
  listWorkloads,
  removeLogSource,
  runDoctor,
} from './ops.js';
import {
  deleteDropinService,
  loadServicesConfig,
  probeAllReadOnly,
  saveDropinService,
  testServiceDefinition,
  type ServiceDef,
  type ServiceStatusSnapshot,
} from './probes.js';
import { checkForUpdates, startBackgroundWebUpdate } from './updater.js';
import { getBuildMeta } from './version.js';

const execFileAsync = promisify(execFile);
export const NODE_AGENT_LABEL = 'local.monitor.node';

function shouldSkipLaunchd(explicitSkip?: boolean): boolean {
  if (explicitSkip) return true;
  if (process.env.MHM_SKIP_LAUNCHD === '1' || process.env.MHM_SKIP_LAUNCHD === 'true') {
    return true;
  }
  const defaultCfgDir = path.resolve(path.join(os.homedir(), '.config/macmini-monitor'));
  return path.resolve(CONFIG_DIR) !== defaultCfgDir;
}

function xmlEscape(raw: string): string {
  return raw
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&apos;');
}

export function saveNodeConfig(cfg: NodeRoleConfig): void {
  fs.mkdirSync(path.dirname(NODE_ENV_FILE), { recursive: true });
  const lines = [
    '# Managed by Mac Host Monitor Node Agent',
    `MONITOR_HUB_URL=${cfg.hubUrl}`,
    `MONITOR_NODE_ID=${cfg.nodeId}`,
    `MONITOR_NODE_NAME=${cfg.nodeName}`,
    `MONITOR_NODE_TOKEN=${cfg.nodeToken}`,
  ];
  if (cfg.cfClientId) lines.push(`MONITOR_CF_CLIENT_ID=${cfg.cfClientId}`);
  if (cfg.cfClientSecret) lines.push(`MONITOR_CF_CLIENT_SECRET=${cfg.cfClientSecret}`);
  fs.writeFileSync(NODE_ENV_FILE, `${lines.join('\n')}\n`, { mode: 0o600, encoding: 'utf-8' });
  try {
    fs.chmodSync(NODE_ENV_FILE, 0o600);
  } catch {
    // ignore
  }
}

function buildHubHeaders(cfg: NodeRoleConfig, extra: Record<string, string> = {}): Record<string, string> {
  const headers: Record<string, string> = {
    Authorization: `Bearer ${cfg.nodeToken}`,
    ...extra,
  };
  if (cfg.cfClientId && cfg.cfClientSecret) {
    headers['CF-Access-Client-Id'] = cfg.cfClientId;
    headers['CF-Access-Client-Secret'] = cfg.cfClientSecret;
  }
  return headers;
}

function resolveRuntimeDir(): string {
  const runtimeApp = path.join(DATA_DIR, 'app');
  if (fs.existsSync(path.join(runtimeApp, 'mhm.mjs'))) return runtimeApp;
  return path.resolve(path.dirname(new URL(import.meta.url).pathname), '../dist');
}

function resolveStableNodeBin(): string {
  for (const p of ['/opt/homebrew/bin/node', '/usr/local/bin/node']) {
    try {
      fs.accessSync(p, fs.constants.X_OK);
      if (fs.realpathSync(p) === fs.realpathSync(process.execPath)) return p;
    } catch {
      // keep checking
    }
  }
  return process.execPath;
}

function renderNodeVectorYaml(cfg: NodeRoleConfig): string {
  const home = os.homedir();
  const sock = detectDockerSocket();
  const ingestUri = `${cfg.hubUrl}/api/node/logs/ingest`;
  const dockerBlock = sock
    ? `  docker_logs:
    type: docker_logs
    docker_host: "unix://${sock}"
    auto_partial_merge: true
    exclude_containers:
      - "k8s_POD_"
`
    : '';
  const dockerTransform = sock
    ? `  filter_docker:
    type: filter
    inputs:
      - docker_logs
    condition:
      type: vrl
      source: |
        name = string(.container_name) ?? ""
        !starts_with(name, "k8s_POD_")

  normalize_docker:
    type: remap
    inputs:
      - filter_docker
    source: |
      .source_type = "docker"
      .host = ${JSON.stringify(cfg.nodeName)}
      cname = string(.container_name) ?? "unknown"
      labels = object(.label) ?? {}
      k8s_ns = string(labels."io.kubernetes.pod.namespace") ?? ""
      k8s_pod = string(labels."io.kubernetes.pod.name") ?? ""
      k8s_ctr = string(labels."io.kubernetes.container.name") ?? ""
      if k8s_ns != "" && k8s_ctr != "" {
        .source_type = "k8s"
        .k8s_namespace = k8s_ns
        .k8s_pod = k8s_pod
        .k8s_container = k8s_ctr
        .service = k8s_ns + "/" + k8s_ctr
      } else {
        .service = replace(cname, r'^/', "")
      }
      msg = string(.message) ?? ""
      if match(msg, r'(?i)\\b(fatal|panic|crit|critical)\\b') {
        .level = "fatal"
      } else if match(msg, r'(?i)\\b(error|err|exception|traceback)\\b') {
        .level = "error"
      } else if match(msg, r'(?i)\\b(warn|warning)\\b') {
        .level = "warn"
      } else if match(msg, r'(?i)\\b(debug|trace)\\b') {
        .level = "debug"
      } else {
        .level = "info"
      }
      del(.label)
`
    : '';
  const sinkInputs = sock ? '      - normalize_docker\n      - normalize_host' : '      - normalize_host';
  const authHeaders =
    cfg.cfClientId && cfg.cfClientSecret
      ? `    headers:
      CF-Access-Client-Id: ${JSON.stringify(cfg.cfClientId)}
      CF-Access-Client-Secret: ${JSON.stringify(cfg.cfClientSecret)}
`
      : '';

  return `# Managed by Mac Host Monitor Node Agent
data_dir: "${DATA_DIR}/vector"

sources:
${dockerBlock}  host_logs:
    type: file
    read_from: end
    include:
      - "${home}/Library/Logs/macmini-monitor/*.log"
      - "${home}/logs/**/*.log"
    exclude:
      - "${home}/Library/Logs/macmini-monitor/vector*.log"

transforms:
${dockerTransform}  normalize_host:
    type: remap
    inputs:
      - host_logs
    source: |
      .source_type = "host"
      .host = ${JSON.stringify(cfg.nodeName)}
      filepath = string(.file) ?? "unknown"
      fname = replace(filepath, r'^.*/', "")
      parsed_dir, dir_err = parse_regex(filepath, r'/logs/(?P<svc>[^/]+)/[^/]+\\.log$')
      if dir_err == null && exists(parsed_dir.svc) && string!(parsed_dir.svc) != "" {
        .service = string!(parsed_dir.svc)
      } else {
        .service = replace(fname, r'\\.log$', "")
      }
      msg = string(.message) ?? ""
      if match(msg, r'(?i)\\b(fatal|panic|crit|critical)\\b') {
        .level = "fatal"
      } else if match(msg, r'(?i)\\b(error|err|exception|traceback)\\b') {
        .level = "error"
      } else if match(msg, r'(?i)\\b(warn|warning)\\b') {
        .level = "warn"
      } else if match(msg, r'(?i)\\b(debug|trace)\\b') {
        .level = "debug"
      } else {
        .level = "info"
      }

sinks:
  hub_logs:
    type: http
    inputs:
${sinkInputs}
    uri: "${ingestUri}"
    auth:
      strategy: bearer
      token: "${cfg.nodeToken}"
${authHeaders}    compression: gzip
    encoding:
      codec: json
    framing:
      method: newline_delimited
    batch:
      max_events: 500
      timeout_secs: 2
    healthcheck:
      enabled: false
`;
}

export async function renderNodeVectorConfig(cfg: NodeRoleConfig, reload = true): Promise<boolean> {
  const vectorBin = findExecutable(['/opt/homebrew/bin/vector', '/usr/local/bin/vector']);
  if (!vectorBin) return false;

  fs.mkdirSync(CONFIG_DIR, { recursive: true });
  fs.mkdirSync(path.join(CONFIG_DIR, 'vector.d'), { recursive: true });
  fs.mkdirSync(path.join(DATA_DIR, 'vector'), { recursive: true });
  const mainYaml = path.join(CONFIG_DIR, 'vector.yaml');
  const backupYaml = path.join(CONFIG_DIR, 'vector.hub.yaml');
  if (fs.existsSync(mainYaml) && !fs.existsSync(backupYaml)) {
    const existing = fs.readFileSync(mainYaml, 'utf-8');
    if (!existing.includes('/api/node/logs/ingest')) {
      fs.writeFileSync(backupYaml, existing, 'utf-8');
    }
  }
  fs.writeFileSync(mainYaml, renderNodeVectorYaml(cfg), { mode: 0o600, encoding: 'utf-8' });

  if (!reload || shouldSkipLaunchd()) return true;

  const logDir = path.join(os.homedir(), 'Library/Logs/macmini-monitor');
  const laDir = path.join(os.homedir(), 'Library/LaunchAgents');
  fs.mkdirSync(logDir, { recursive: true });
  fs.mkdirSync(laDir, { recursive: true });

  const plistPath = path.join(laDir, 'local.monitor.vector.plist');
  const plist = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.vector</string>
  <key>ProgramArguments</key>
  <array>
    <string>${xmlEscape(vectorBin)}</string>
    <string>--config-yaml</string>
    <string>${xmlEscape(mainYaml)}</string>
    <string>--config-dir</string>
    <string>${xmlEscape(path.join(CONFIG_DIR, 'vector.d'))}</string>
    <string>--watch-config</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>${xmlEscape(path.join(logDir, 'vector.log'))}</string>
  <key>StandardErrorPath</key>
  <string>${xmlEscape(path.join(logDir, 'vector.err.log'))}</string>
</dict>
</plist>
`;
  fs.writeFileSync(plistPath, plist, 'utf-8');
  await kickstartPlist('local.monitor.vector', plistPath);
  return true;
}

async function bootoutLabel(label: string): Promise<void> {
  const uid = typeof process.getuid === 'function' ? process.getuid() : 501;
  try {
    await execFileAsync('launchctl', ['bootout', `gui/${uid}/${label}`], { timeout: 5000 });
  } catch {
    // ignore if not loaded
  }
  for (let i = 0; i < 20; i++) {
    try {
      await execFileAsync('launchctl', ['print', `gui/${uid}/${label}`], { timeout: 2000 });
      await new Promise((r) => setTimeout(r, 150));
    } catch {
      break;
    }
  }
}

async function kickstartPlist(label: string, plistPath: string): Promise<void> {
  const uid = typeof process.getuid === 'function' ? process.getuid() : 501;
  await bootoutLabel(label);
  await execFileAsync('launchctl', ['bootstrap', `gui/${uid}`, plistPath], { timeout: 10_000 });
  try {
    await execFileAsync('launchctl', ['kickstart', '-k', `gui/${uid}/${label}`], { timeout: 10_000 });
  } catch {
    // ignore
  }
}

async function installNodeLaunchAgent(): Promise<string> {
  const laDir = path.join(os.homedir(), 'Library/LaunchAgents');
  const logDir = path.join(os.homedir(), 'Library/Logs/macmini-monitor');
  fs.mkdirSync(laDir, { recursive: true });
  fs.mkdirSync(logDir, { recursive: true });

  const runtimeDir = resolveRuntimeDir();
  const mhmScript = fs.existsSync(path.join(runtimeDir, 'mhm.mjs'))
    ? path.join(runtimeDir, 'mhm.mjs')
    : path.resolve(runtimeDir, '../dist/mhm.mjs');
  const nodeBin = resolveStableNodeBin();
  const plistPath = path.join(laDir, `${NODE_AGENT_LABEL}.plist`);

  const plist = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${NODE_AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>${xmlEscape(nodeBin)}</string>
    <string>--no-warnings=ExperimentalWarning</string>
    <string>${xmlEscape(mhmScript)}</string>
    <string>node-agent</string>
  </array>
  <key>WorkingDirectory</key>
  <string>${xmlEscape(runtimeDir)}</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>MONITOR_CONFIG_DIR</key>
    <string>${xmlEscape(CONFIG_DIR)}</string>
    <key>MONITOR_DATA_DIR</key>
    <string>${xmlEscape(DATA_DIR)}</string>
    <key>SERVICES_CONFIG</key>
    <string>${xmlEscape(path.join(CONFIG_DIR, 'services.yaml'))}</string>
    <key>PATH</key>
    <string>${xmlEscape(getDefaultSearchPath())}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>${xmlEscape(path.join(logDir, 'node-agent.log'))}</string>
  <key>StandardErrorPath</key>
  <string>${xmlEscape(path.join(logDir, 'node-agent.log'))}</string>
</dict>
</plist>
`;
  fs.writeFileSync(plistPath, plist, 'utf-8');
  await kickstartPlist(NODE_AGENT_LABEL, plistPath);
  return plistPath;
}

async function detectHardwareForJoin() {
  const [chip, osVersion, lanIp, tsIp] = await Promise.all([
    execFileAsync('sysctl', ['-n', 'machdep.cpu.brand_string']).then((r) => r.stdout.trim()).catch(() => 'Mac'),
    execFileAsync('sw_vers', ['-productVersion']).then((r) => `macOS ${r.stdout.trim()}`).catch(() => 'macOS'),
    execFileAsync('route', ['-n', 'get', 'default'])
      .then(async (r) => {
        const iface = r.stdout.match(/interface:\s+(\S+)/)?.[1];
        if (!iface) return '';
        return (await execFileAsync('ipconfig', ['getifaddr', iface])).stdout.trim();
      })
      .catch(() => ''),
    (() => {
      const ts = findExecutable([
        '/opt/homebrew/bin/tailscale',
        '/usr/local/bin/tailscale',
        '/Applications/Tailscale.app/Contents/MacOS/Tailscale',
      ]);
      if (!ts) return Promise.resolve('');
      return execFileAsync(ts, ['ip', '-4'], {
        env: { ...process.env, TAILSCALE_BE_CLI: '1', TERM: 'xterm-256color' },
        timeout: 4000,
      })
        .then((r) => r.stdout.trim())
        .catch(() => '');
    })(),
  ]);
  return {
    chip,
    osVersion,
    arch: os.arch(),
    coreCount: os.cpus().length,
    memoryGb: Number((os.totalmem() / 1024 ** 3).toFixed(1)),
    lanIp: lanIp || '127.0.0.1',
    tailscaleIp: tsIp,
  };
}

export async function joinHub(opts: {
  hubUrl: string;
  token: string;
  name?: string;
  cfClientId?: string;
  cfClientSecret?: string;
  keepLocalWeb?: boolean;
  skipLaunchd?: boolean;
}) {
  const hubUrl = String(opts.hubUrl || '').trim().replace(/\/+$/, '');
  const token = String(opts.token || '').trim();
  if (!hubUrl) throw new Error('--hub <url> 不能为空');
  if (!token) throw new Error('--token <code > 不能为空');

  const hw = await detectHardwareForJoin();
  const build = getBuildMeta();
  const desiredName = (opts.name || getDefaultHostname()).trim();

  const headers: Record<string, string> = { 'Content-Type': 'application/json' };
  if (opts.cfClientId && opts.cfClientSecret) {
    headers['CF-Access-Client-Id'] = opts.cfClientId;
    headers['CF-Access-Client-Secret'] = opts.cfClientSecret;
  }

  const res = await fetch(`${hubUrl}/api/nodes/pair/complete`, {
    method: 'POST',
    headers,
    body: JSON.stringify({
      token,
      name: desiredName,
      chip: hw.chip,
      osVersion: hw.osVersion,
      arch: hw.arch,
      coreCount: hw.coreCount,
      memoryGb: hw.memoryGb,
      lanIp: hw.lanIp,
      tailscaleIp: hw.tailscaleIp,
      agentVersion: build.tag,
      agentCommit: build.commit,
      agentBuiltAt: build.builtAt,
    }),
    signal: AbortSignal.timeout(12_000),
  });
  const data = (await res.json().catch(() => ({}))) as any;
  if (!res.ok) {
    throw new Error(data?.error || `Hub pairing failed (HTTP ${res.status})`);
  }

  const cfg: NodeRoleConfig = {
    hubUrl,
    nodeId: String(data.nodeId),
    nodeName: String(data.nodeName || desiredName),
    nodeToken: String(data.nodeToken),
    ...(opts.cfClientId && opts.cfClientSecret
      ? { cfClientId: opts.cfClientId, cfClientSecret: opts.cfClientSecret }
      : {}),
  };
  saveNodeConfig(cfg);

  let nodePlist = '';
  let vectorConfigured = false;
  if (!shouldSkipLaunchd(opts.skipLaunchd)) {
    if (!opts.keepLocalWeb) {
      for (const lbl of [
        'local.monitor.web',
        'local.monitor.victorialogs',
        'local.monitor.beszel-hub',
        'local.monitor.beszel-agent',
        'local.monitor.watchdog',
      ]) {
        await bootoutLabel(lbl);
      }
    }
    nodePlist = await installNodeLaunchAgent();
    vectorConfigured = await renderNodeVectorConfig(cfg, true).catch(() => false);
  }

  return {
    joined: true,
    hubUrl: cfg.hubUrl,
    hubName: String(data.hubName || ''),
    nodeId: cfg.nodeId,
    nodeName: cfg.nodeName,
    nodeEnvFile: NODE_ENV_FILE,
    nodePlist,
    vectorConfigured,
  };
}

export async function leaveHub(opts: { skipLaunchd?: boolean } = {}) {
  const prev = loadNodeConfig();
  if (!shouldSkipLaunchd(opts.skipLaunchd)) {
    await bootoutLabel(NODE_AGENT_LABEL);
    const plistPath = path.join(os.homedir(), 'Library/LaunchAgents', `${NODE_AGENT_LABEL}.plist`);
    try {
      if (fs.existsSync(plistPath)) fs.unlinkSync(plistPath);
    } catch {
      // ignore
    }
    const mainYaml = path.join(CONFIG_DIR, 'vector.yaml');
    const backupYaml = path.join(CONFIG_DIR, 'vector.hub.yaml');
    if (fs.existsSync(backupYaml)) {
      fs.copyFileSync(backupYaml, mainYaml);
      fs.unlinkSync(backupYaml);
      await execFileAsync('launchctl', ['kickstart', '-k', `gui/${process.getuid?.() ?? 501}/local.monitor.vector`], {
        timeout: 5000,
      }).catch(() => {});
    }
  }
  try {
    if (fs.existsSync(NODE_ENV_FILE)) fs.unlinkSync(NODE_ENV_FILE);
  } catch {
    // ignore
  }
  return { left: true, previousNode: prev?.nodeName || null };
}

// ==================== OUTBOUND SUB-NODE AGENT DAEMON ====================

export async function runNodeAgent(): Promise<void> {
  let cfg = loadNodeConfig();
  if (!cfg) {
    throw new Error(`Node mode is not configured (${NODE_ENV_FILE} missing). Run \`mhm join --hub <URL> --token <TOKEN>\` first.`);
  }

  let stopped = false;
  let lastServices: ServiceStatusSnapshot[] = [];
  let lastServicesCheckedAt = 0;
  let rpcAbort: AbortController | null = null;

  localCollector.start();

  const refreshLocalServices = async () => {
    try {
      const snaps = await probeAllReadOnly();
      lastServicesCheckedAt = Date.now();
      lastServices = snaps.map((s) => ({ ...s, host: cfg!.nodeName }));
      return lastServices;
    } catch {
      return lastServices;
    }
  };

  void refreshLocalServices();
  const svcTimer = setInterval(() => {
    void refreshLocalServices();
  }, 30_000);

  const buildPayload = (): NodeTelemetryPayload => ({
    meta: { ...localCollector.meta, hostname: cfg!.nodeName },
    buildMeta: getBuildMeta(),
    uptimeSec: localCollector.latest?.uptime ?? Math.round(os.uptime()),
    loadAvg: os.loadavg().map((n) => Number(n.toFixed(2))),
    cpuBreakdownFallback: localCollector.cpuBreakdownFallback,
    macmon: localCollector.latest,
    memBreakdown: localCollector.memBreakdown,
    diskStats: localCollector.diskStats,
    netInterfaces: localCollector.netInterfaces,
    topProcesses: localCollector.topProcesses,
    containers: localCollector.containers,
    services: lastServices,
    servicesCheckedAt: lastServicesCheckedAt,
  });

  const pushTelemetry = async () => {
    if (stopped || !cfg) return;
    try {
      const res = await fetch(`${cfg.hubUrl}/api/node/telemetry`, {
        method: 'POST',
        headers: buildHubHeaders(cfg, { 'Content-Type': 'application/json' }),
        body: JSON.stringify(buildPayload()),
        signal: AbortSignal.timeout(8_000),
      });
      if (res.status === 401) {
        console.warn('[node-agent] Hub rejected node credential (401); check if node was unpaired.');
      }
    } catch {
      // retry on next interval
    }
  };

  await pushTelemetry();
  const telTimer = setInterval(() => {
    void pushTelemetry();
  }, 3_000);

  const postRpcResult = async (resPayload: RpcResponse) => {
    if (!cfg) return;
    try {
      await fetch(`${cfg.hubUrl}/api/node/rpc/result`, {
        method: 'POST',
        headers: buildHubHeaders(cfg, { 'Content-Type': 'application/json' }),
        body: JSON.stringify(resPayload),
        signal: AbortSignal.timeout(10_000),
      });
    } catch {
      // ignore transient network error
    }
  };

  const dispatchRpc = async (req: RpcRequest) => {
    let result: any;
    let error: string | undefined;
    let afterAck: (() => void) | null = null;
    try {
      const p = req.params || {};
      switch (req.method) {
        case 'discover_services':
          result = await discoverLocalServices();
          break;
        case 'list_services': {
          const loaded = loadServicesConfig();
          result = {
            interval_seconds: loaded.interval_seconds,
            services: loaded.services.map(({ _sourceFile, ...rest }) => rest),
          };
          break;
        }
        case 'test_service':
          result = await testServiceDefinition(p as ServiceDef);
          break;
        case 'upsert_service': {
          const saved = saveDropinService(p as Partial<ServiceDef>);
          await refreshLocalServices();
          void pushTelemetry();
          result = { saved: { ...saved, _sourceFile: undefined }, services: lastServices };
          break;
        }
        case 'remove_service': {
          const del = deleteDropinService(String(p.id || ''));
          await refreshLocalServices();
          void pushTelemetry();
          result = { ...del, services: lastServices };
          break;
        }
        case 'refresh_services': {
          const refreshed = await refreshLocalServices();
          void pushTelemetry();
          result = { checkedAt: lastServicesCheckedAt, services: refreshed };
          break;
        }
        case 'list_workloads':
          result = await listWorkloads({
            kind: p.kind || 'all',
            sortBy: p.sortBy || 'cpu',
            query: p.query,
            limit: p.limit,
          });
          break;
        case 'get_doctor':
          result = await runDoctor();
          break;
        case 'list_log_sources':
          result = { sources: listLogSources() };
          break;
        case 'manage_log_source':
          result =
            p.action === 'remove'
              ? await removeLogSource(String(p.service || ''))
              : await addLogSource({ service: String(p.service || ''), logPath: String(p.path || '') });
          break;
        case 'check_updates':
          result = await checkForUpdates({ force: Boolean(p.force) });
          break;
        case 'trigger_update':
          result = await startBackgroundWebUpdate({
            version: typeof p.version === 'string' && p.version.trim() ? p.version.trim() : undefined,
          });
          break;
        case 'rotate_token': {
          const newToken = String(p.newToken || '').trim();
          if (!newToken) throw new Error('newToken required');
          const nextCfg = { ...cfg!, nodeToken: newToken };
          const reloadVector = !shouldSkipLaunchd();
          result = { rotated: true };
          afterAck = () => {
            // Delay briefly after RPC ACK so Hub commits nextHash in SQLite before we switch tokens.
            setTimeout(() => {
              cfg = nextCfg;
              saveNodeConfig(cfg);
              void renderNodeVectorConfig(cfg, reloadVector).catch(() => false);
              rpcAbort?.abort();
            }, 120);
          };
          break;
        }
        case 'unpair': {
          result = { unpaired: true };
          stopped = true;
          const skipLaunchd = shouldSkipLaunchd();
          setTimeout(() => {
            void leaveHub({ skipLaunchd }).finally(() => process.exit(0));
          }, 400);
          break;
        }
        default:
          throw new Error(`Unsupported RPC method: ${String(req.method)}`);
      }
    } catch (err: any) {
      error = err?.message || String(err);
    }

    await postRpcResult({
      id: req.id,
      ok: error === undefined,
      ...(error !== undefined ? { error } : { result }),
    });
    if (error === undefined && afterAck) {
      afterAck();
    }
  };

  console.log(`[mac-host-monitor][node-agent] started (node=${cfg.nodeName}, hub=${cfg.hubUrl}, listeningPorts=none)`);

  const shutdown = () => {
    if (stopped) return;
    stopped = true;
    clearInterval(svcTimer);
    clearInterval(telTimer);
    rpcAbort?.abort();
    localCollector.stop();
    process.exit(0);
  };
  process.on('SIGTERM', shutdown);
  process.on('SIGINT', shutdown);

  // Resilient outbound SSE RPC channel
  let backoffMs = 1500;
  while (!stopped && cfg) {
    rpcAbort = new AbortController();
    try {
      const res = await fetch(`${cfg.hubUrl}/api/node/rpc/stream`, {
        headers: buildHubHeaders(cfg, { Accept: 'text/event-stream' }),
        signal: rpcAbort.signal,
      });
      if (!res.ok || !res.body) {
        throw new Error(`RPC stream HTTP ${res.status}`);
      }
      backoffMs = 1500;
      const reader = res.body.getReader();
      const dec = new TextDecoder();
      let buf = '';
      while (!stopped) {
        const { done, value } = await reader.read();
        if (done) break;
        buf += dec.decode(value, { stream: true });
        const frames = buf.split('\n\n');
        buf = frames.pop() ?? '';
        for (const frame of frames) {
          if (frame.startsWith(':') || !frame.includes('event: rpc')) continue;
          const dataLine = frame.split('\n').find((l) => l.startsWith('data:'));
          if (!dataLine) continue;
          try {
            const rpcReq = JSON.parse(dataLine.slice(5).trim()) as RpcRequest;
            if (rpcReq?.id && rpcReq?.method) {
              void dispatchRpc(rpcReq);
            }
          } catch {
            // ignore malformed frame
          }
        }
      }
    } catch {
      // reconnect with bounded backoff
    }
    if (!stopped) {
      await new Promise((r) => setTimeout(r, backoffMs));
      backoffMs = Math.min(15_000, Math.round(backoffMs * 1.5));
    }
  }
}
