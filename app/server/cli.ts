import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { promisify } from 'node:util';
import yaml from 'js-yaml';
import {
  CONFIG_DIR,
  DATA_DIR,
  SERVICES_D_DIR,
  VECTOR_D_DIR,
  detectDockerSocket,
  expandHome,
  findExecutable,
  getDefaultHostname,
  getDefaultSearchPath,
} from './env.js';
import { discoverLocalServices, getNodeOnboardingInfo } from './discovery.js';
import { listBeszelHosts } from './beszel.js';
import { listLogHosts, listLogServices, queryLogs } from './logs.js';
import {
  deleteDropinService,
  loadServicesConfig,
  probeAllReadOnly,
  saveDropinService,
  testServiceDefinition,
  type AtomicCheckDef,
  type JsonAssertion,
  type ServiceDef,
} from './probes.js';

const execFileAsync = promisify(execFile);
const CLI_VERSION = '1.0.0';

function safeSlug(raw: string): string {
  return (
    raw
      .toLowerCase()
      .replace(/[^a-z0-9_]+/g, '_')
      .replace(/^_+|_+$/g, '')
      .slice(0, 40) || 'svc'
  );
}

function safeId(raw: string): string {
  return (
    raw
      .toLowerCase()
      .replace(/[^a-z0-9-_]+/g, '-')
      .replace(/^-+|-+$/g, '')
      .slice(0, 48) || `svc-${Date.now()}`
  );
}

interface ParsedArgs {
  positionals: string[];
  flags: Record<string, string[]>;
  booleans: Set<string>;
}

function parseArgv(argv: string[]): ParsedArgs {
  const positionals: string[] = [];
  const flags: Record<string, string[]> = {};
  const booleans = new Set<string>();
  const booleanKeys = new Set([
    'json',
    'help',
    'h',
    'version',
    'v',
    'test',
    'allow-unhealthy',
    'unmonitored-only',
    'force-direct-telegram',
    'exact',
    'no-reload',
  ]);

  for (let i = 0; i < argv.length; i++) {
    const tok = argv[i];
    if (tok === '--') {
      positionals.push(...argv.slice(i + 1));
      break;
    }
    if (tok.startsWith('--')) {
      const eq = tok.indexOf('=');
      if (eq !== -1) {
        const k = tok.slice(2, eq);
        const v = tok.slice(eq + 1);
        (flags[k] ||= []).push(v);
      } else {
        const k = tok.slice(2);
        if (booleanKeys.has(k) || i + 1 >= argv.length || argv[i + 1].startsWith('--')) {
          booleans.add(k);
        } else {
          (flags[k] ||= []).push(argv[++i]);
        }
      }
    } else if (tok === '-h') {
      booleans.add('help');
    } else if (tok === '-v') {
      booleans.add('version');
    } else {
      positionals.push(tok);
    }
  }
  return { positionals, flags, booleans };
}

function getFlag(parsed: ParsedArgs, key: string): string | undefined {
  const list = parsed.flags[key];
  return list && list.length ? list[list.length - 1] : undefined;
}

function getFlags(parsed: ParsedArgs, key: string): string[] {
  return parsed.flags[key] || [];
}

function parseAssertion(raw: string): JsonAssertion {
  const eq = raw.indexOf('=');
  if (eq === -1) {
    return { path: raw.trim(), not_empty: true };
  }
  const p = raw.slice(0, eq).trim();
  const valRaw = raw.slice(eq + 1).trim();
  let val: any = valRaw;
  if (valRaw === 'true') val = true;
  else if (valRaw === 'false') val = false;
  else if (/^-?\d+(\.\d+)?$/.test(valRaw)) val = Number(valRaw);
  return { path: p, equals: val };
}

function buildServiceFromFlags(parsed: ParsedArgs): ServiceDef {
  const fileFlag = getFlag(parsed, 'file');
  if (fileFlag) {
    const raw = fs.readFileSync(expandHome(fileFlag), 'utf-8');
    const obj = yaml.load(raw) as ServiceDef;
    if (!obj || typeof obj !== 'object') {
      throw new Error(`Invalid YAML definition in ${fileFlag}`);
    }
    return obj;
  }

  const severity = (getFlag(parsed, 'severity') === 'warn' ? 'warn' : 'critical') as 'critical' | 'warn';
  const assertions = getFlags(parsed, 'assert').map(parseAssertion);
  const checks: AtomicCheckDef[] = [];

  for (const url of getFlags(parsed, 'http')) {
    const check: AtomicCheckDef = {
      type: 'http',
      url,
      label: getFlag(parsed, 'label') || `HTTP ${url.replace(/^https?:\/\//, '').slice(0, 28)}`,
      severity,
    };
    const status = getFlag(parsed, 'expect-status');
    if (status && /^\d+$/.test(status)) check.expect_status = Number(status);
    if (assertions.length) check.assert_json = assertions;
    checks.push(check);
  }

  for (const tcpSpec of getFlags(parsed, 'tcp')) {
    let host = '127.0.0.1';
    let port = 0;
    if (tcpSpec.includes(':')) {
      const idx = tcpSpec.lastIndexOf(':');
      host = tcpSpec.slice(0, idx) || '127.0.0.1';
      port = Number(tcpSpec.slice(idx + 1));
    } else {
      port = Number(tcpSpec);
    }
    if (!port || Number.isNaN(port)) throw new Error(`Invalid --tcp target: ${tcpSpec}`);
    checks.push({
      type: 'tcp',
      host,
      port,
      label: `TCP :${port}`,
      severity,
    });
  }

  for (const sock of getFlags(parsed, 'unix-socket')) {
    checks.push({
      type: 'unix_socket',
      path: expandHome(sock),
      http_path: getFlag(parsed, 'socket-http-path') || undefined,
      label: `Socket ${path.basename(sock)}`,
      severity,
    });
  }

  for (const match of getFlags(parsed, 'process')) {
    checks.push({
      type: 'process',
      match,
      exact: parsed.booleans.has('exact'),
      label: `进程 ${match}`,
      severity,
    });
  }

  for (const label of getFlags(parsed, 'launchd')) {
    checks.push({
      type: 'launchd',
      launchd_label: label,
      label: `Launchd ${label.split('.').pop() || label}`,
      severity,
    });
  }

  for (const container of getFlags(parsed, 'docker')) {
    checks.push({
      type: 'docker',
      container,
      label: `Docker ${container}`,
      severity,
    });
  }

  for (const podSpec of getFlags(parsed, 'k8s-pod')) {
    const slash = podSpec.indexOf('/');
    const namespace = slash === -1 ? 'default' : podSpec.slice(0, slash);
    const prefix = slash === -1 ? podSpec : podSpec.slice(slash + 1);
    checks.push({
      type: 'k8s_pod',
      namespace,
      prefix,
      label: `Pod ${namespace}/${prefix}`,
      severity,
    });
  }

  const name = getFlag(parsed, 'name') || getFlag(parsed, 'id') || 'Custom Service';
  const id = safeId(getFlag(parsed, 'id') || name);
  const groupRaw = getFlag(parsed, 'group') || 'host';
  const group = (['host', 'k8s', 'monitor'].includes(groupRaw) ? groupRaw : 'host') as 'host' | 'k8s' | 'monitor';

  if (!checks.length) {
    throw new Error(
      '至少需要提供一个检查参数：--http <url> | --tcp <host:port> | --unix-socket <path> | --process <match> | --launchd <label> | --docker <name> | --k8s-pod <ns/prefix> 或 --file <yaml>',
    );
  }

  return {
    id,
    name,
    badge: getFlag(parsed, 'badge') || undefined,
    host: getFlag(parsed, 'host') || 'local',
    group,
    type: 'composite',
    checks,
    log_service: getFlag(parsed, 'log-service') || 'all',
    force_direct_telegram: parsed.booleans.has('force-direct-telegram'),
  };
}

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

  const labels = [
    'local.monitor.beszel-hub',
    'local.monitor.victorialogs',
    'local.monitor.beszel-agent',
    'local.monitor.vector',
    'local.monitor.web',
    'local.monitor.watchdog',
    'local.monitor.cloudflared',
  ];

  const [agents, webHealth, beszelHealth, vlHealth] = await Promise.all([
    Promise.all(labels.map(checkLaunchAgent)),
    checkHttpOk('http://127.0.0.1:8095/api/health'),
    checkHttpOk('http://127.0.0.1:8090/api/health'),
    checkHttpOk('http://127.0.0.1:9428/health'),
  ]);

  const dockerSocket = detectDockerSocket();
  const beszelHosts = listBeszelHosts();
  const coreHealthy = webHealth.ok && beszelHealth.ok && vlHealth.ok;
  const issues: string[] = [];
  if (!bins.beszel) issues.push('Missing beszel (brew install beszel)');
  if (!bins.beszelAgent) issues.push('Missing beszel-agent (brew install beszel-agent)');
  if (!bins.victoriaLogs) issues.push('Missing victoria-logs (brew install victorialogs)');
  if (!bins.vector) issues.push('Missing vector (brew install vectordotdev/brew/vector)');
  if (os.arch() === 'arm64' && !bins.macmon) issues.push('Recommended: brew install macmon for Apple Silicon GPU/power/fan telemetry');
  if (!webHealth.ok) issues.push('Web UI (127.0.0.1:8095) is not reachable');
  if (!beszelHealth.ok) issues.push('Beszel Hub (127.0.0.1:8090) is not reachable');
  if (beszelHealth.ok && beszelHosts.length === 0) {
    issues.push('Beszel has 0 registered systems — run ~/mac-host-monitor/scripts/manage.sh bootstrap-beszel');
  }
  if (!vlHealth.ok) issues.push('VictoriaLogs (127.0.0.1:9428) is not reachable');

  return {
    ok: coreHealthy && issues.filter((x) => !x.startsWith('Recommended')).length === 0,
    host: getDefaultHostname(),
    platform: `${os.platform()}/${os.arch()}`,
    configDir: CONFIG_DIR,
    servicesDDir: SERVICES_D_DIR,
    vectorDDir: VECTOR_D_DIR,
    dataDir: DATA_DIR,
    dockerSocket,
    beszelSystems: beszelHosts.length,
    binaries: bins,
    launchAgents: agents,
    endpoints: {
      web: webHealth,
      beszel: { ok: beszelHealth.ok, status: beszelHealth.status },
      victorialogs: { ok: vlHealth.ok, status: vlHealth.status },
    },
    issues,
  };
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
      [`cli_vl_${slug}`]: {
        type: 'http',
        inputs: [`cli_norm_${slug}`],
        uri: 'http://127.0.0.1:9428/insert/jsonline?_stream_fields=source_type,service&_msg_field=message&_time_field=timestamp',
        compression: 'gzip',
        encoding: { codec: 'json' },
        framing: { method: 'newline_delimited' },
        batch: { max_events: 500, timeout_secs: 2 },
        healthcheck: { enabled: false },
      },
    },
  };

  fs.writeFileSync(
    targetFile,
    `# Managed by mhm CLI (${new Date().toISOString()})\n${yaml.dump(doc, { noRefs: true, lineWidth: 140 })}`,
    'utf-8',
  );

  // Validate with vector before reloading; rollback on error
  const vectorBin = findExecutable(['/opt/homebrew/bin/vector', '/usr/local/bin/vector']);
  const mainVectorYaml = path.join(CONFIG_DIR, 'vector.yaml');
  if (vectorBin && fs.existsSync(mainVectorYaml)) {
    try {
      await execFileAsync(
        vectorBin,
        ['validate', '--no-environment', '--config-yaml', mainVectorYaml, '--config-dir', VECTOR_D_DIR],
        { timeout: 8000, env: { ...process.env, PATH: getDefaultSearchPath() } },
      );
    } catch (err: any) {
      if (prevContent !== null) fs.writeFileSync(targetFile, prevContent, 'utf-8');
      else fs.rmSync(targetFile, { force: true });
      throw new Error(`Vector 配置校验失败（已自动回滚）：${err?.stderr || err?.message}`);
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

  return { ok: true, service: svc, path: expanded, file: targetFile, reloaded };
}

export async function removeLogSource(service: string, reload = true) {
  const slug = safeSlug(service);
  const targetFile = path.join(VECTOR_D_DIR, `cli-${slug}.yaml`);
  if (!fs.existsSync(targetFile)) {
    return { deleted: false, file: targetFile };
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

function listLogSources() {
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

// ==================== OPTIONAL STDIO MCP SERVER (`mhm mcp`) ====================

const MCP_TOOLS = [
  {
    name: 'get_host_health',
    description:
      'Inspect mac-host-monitor installation health (binaries, LaunchAgents, endpoints) and live status of all monitored services.',
    inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  },
  {
    name: 'discover_services',
    description:
      'Scan this Mac for listening TCP ports, running Docker/Kubernetes containers, and user LaunchAgents so the user can choose which services to monitor.',
    inputSchema: {
      type: 'object',
      properties: {
        kind: { type: 'string', enum: ['port', 'container', 'launchagent'] },
        unmonitored_only: { type: 'boolean', description: 'Return only candidates not yet monitored.' },
      },
      additionalProperties: false,
    },
  },
  {
    name: 'list_services',
    description: 'List all currently configured, drop-in, and auto-discovered service probe definitions.',
    inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  },
  {
    name: 'test_service',
    description: 'Dry-run a composable service probe definition without saving it.',
    inputSchema: {
      type: 'object',
      required: ['name', 'checks'],
      properties: {
        id: { type: 'string' },
        name: { type: 'string' },
        group: { type: 'string', enum: ['host', 'k8s', 'monitor'] },
        checks: {
          type: 'array',
          description:
            'Composable atomic checks: http (with optional assert_json), tcp, unix_socket, process, launchd, docker, k8s_pod.',
          items: { type: 'object' },
        },
      },
    },
  },
  {
    name: 'add_service',
    description:
      'Add or update a drop-in monitored service in ~/.config/macmini-monitor/services.d/. Tests the probe first by default and rejects if unhealthy unless allow_unhealthy is true.',
    inputSchema: {
      type: 'object',
      required: ['name', 'checks'],
      properties: {
        id: { type: 'string' },
        name: { type: 'string' },
        badge: { type: 'string' },
        group: { type: 'string', enum: ['host', 'k8s', 'monitor'] },
        host: { type: 'string' },
        log_service: { type: 'string' },
        force_direct_telegram: { type: 'boolean' },
        checks: { type: 'array', items: { type: 'object' } },
        verify_before_save: { type: 'boolean', default: true },
        allow_unhealthy: { type: 'boolean', default: false },
      },
    },
  },
  {
    name: 'remove_service',
    description: 'Remove a drop-in monitored service by its id (does not edit base services.yaml).',
    inputSchema: {
      type: 'object',
      required: ['id'],
      properties: { id: { type: 'string' } },
      additionalProperties: false,
    },
  },
  {
    name: 'add_log_source',
    description:
      'Register a local log file glob into ~/.config/macmini-monitor/vector.d/, run vector validate, and reload Vector.',
    inputSchema: {
      type: 'object',
      required: ['service', 'path'],
      properties: {
        service: { type: 'string', description: 'Logical service name used in VictoriaLogs & alerts.' },
        path: { type: 'string', description: 'File glob path, e.g. ~/logs/my-api/*.log' },
      },
      additionalProperties: false,
    },
  },
  {
    name: 'query_logs',
    description: 'Query recent logs from local VictoriaLogs by service, host, level, time window, and keyword/LogsQL.',
    inputSchema: {
      type: 'object',
      properties: {
        service: { type: 'string' },
        host: { type: 'string' },
        level: { type: 'string', enum: ['all', 'error', 'warn', 'info', 'debug'] },
        q: { type: 'string' },
        since: { type: 'string', description: 'Duration such as 15m, 1h, 24h, 7d' },
        limit: { type: 'number', description: 'Max entries (1-200)' },
      },
      additionalProperties: false,
    },
  },
];

async function handleMcpToolCall(name: string, args: Record<string, any> = {}) {
  switch (name) {
    case 'get_host_health': {
      const [doctor, services] = await Promise.all([runDoctor(), probeAllReadOnly()]);
      return { doctor, services };
    }
    case 'discover_services': {
      const res = await discoverLocalServices();
      let candidates = res.candidates;
      if (args.kind) candidates = candidates.filter((c) => c.kind === args.kind);
      if (args.unmonitored_only) candidates = candidates.filter((c) => !c.alreadyMonitored);
      return { scannedAt: res.scannedAt, total: candidates.length, candidates };
    }
    case 'list_services': {
      const cfg = loadServicesConfig();
      return {
        interval_seconds: cfg.interval_seconds,
        services: cfg.services.map(({ _sourceFile, ...rest }) => rest),
      };
    }
    case 'test_service': {
      const def: ServiceDef = {
        id: safeId(args.id || args.name || 'test'),
        name: String(args.name || 'Test Service'),
        group: args.group || 'host',
        type: 'composite',
        checks: Array.isArray(args.checks) ? args.checks : [],
      };
      return testServiceDefinition(def);
    }
    case 'add_service': {
      const def: ServiceDef = {
        id: safeId(args.id || args.name),
        name: String(args.name || ''),
        badge: args.badge,
        group: args.group || 'host',
        host: args.host || 'local',
        type: 'composite',
        checks: Array.isArray(args.checks) ? args.checks : [],
        log_service: args.log_service || 'all',
        force_direct_telegram: Boolean(args.force_direct_telegram),
      };
      const verify = args.verify_before_save !== false;
      let probeResult: any = null;
      if (verify) {
        probeResult = await testServiceDefinition(def);
        if (probeResult.status === 'down' && !args.allow_unhealthy) {
          return {
            saved: false,
            reason: 'Probe returned down before saving. Pass allow_unhealthy=true to save anyway.',
            probeResult,
          };
        }
      }
      const saved = saveDropinService(def);
      return { saved: true, service: { ...saved, _sourceFile: undefined }, probeResult };
    }
    case 'remove_service': {
      return deleteDropinService(String(args.id || ''));
    }
    case 'add_log_source': {
      return addLogSource({ service: String(args.service || ''), logPath: String(args.path || '') });
    }
    case 'query_logs': {
      return queryLogs({
        service: args.service,
        host: args.host,
        level: args.level,
        q: args.q,
        since: args.since || '1h',
        limit: Math.min(Number(args.limit || 50), 200),
      });
    }
    default:
      throw new Error(`Unknown MCP tool: ${name}`);
  }
}

async function runMcpStdioServer() {
  const send = (msg: Record<string, any>) => {
    process.stdout.write(`${JSON.stringify(msg)}\n`);
  };

  const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
  for await (const line of rl) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    let req: any;
    try {
      req = JSON.parse(trimmed);
    } catch {
      continue;
    }

    const id = req.id;
    const method = req.method;

    // Notifications (no id) require no response
    if (id === undefined || id === null) continue;

    try {
      if (method === 'initialize') {
        send({
          jsonrpc: '2.0',
          id,
          result: {
            protocolVersion: req.params?.protocolVersion || '2024-11-05',
            capabilities: { tools: {} },
            serverInfo: { name: 'mac-host-monitor', version: CLI_VERSION },
          },
        });
      } else if (method === 'ping') {
        send({ jsonrpc: '2.0', id, result: {} });
      } else if (method === 'tools/list') {
        send({ jsonrpc: '2.0', id, result: { tools: MCP_TOOLS } });
      } else if (method === 'tools/call') {
        const toolName = req.params?.name;
        const toolArgs = req.params?.arguments || {};
        const data = await handleMcpToolCall(toolName, toolArgs);
        send({
          jsonrpc: '2.0',
          id,
          result: {
            content: [{ type: 'text', text: JSON.stringify(data, null, 2) }],
            isError: false,
          },
        });
      } else {
        send({
          jsonrpc: '2.0',
          id,
          error: { code: -32601, message: `Method not found: ${method}` },
        });
      }
    } catch (err: any) {
      if (method === 'tools/call') {
        send({
          jsonrpc: '2.0',
          id,
          result: {
            content: [{ type: 'text', text: JSON.stringify({ error: err?.message || String(err) }) }],
            isError: true,
          },
        });
      } else {
        send({
          jsonrpc: '2.0',
          id,
          error: { code: -32603, message: err?.message || String(err) },
        });
      }
    }
  }
}

// ==================== CLI ENTRYPOINT ====================

function printHelp() {
  console.log(`Mac Host Monitor CLI (mhm v${CLI_VERSION})

Usage:
  mhm doctor [--json]                         检查依赖、LaunchAgents 与本地健康状态
  mhm status [--json]                         实时探测所有已纳管服务并汇总状态
  mhm discover [--kind port|container|launchagent] [--unmonitored-only] [--json]
                                              扫描本机端口、Docker/K8s 容器与 LaunchAgents
  mhm service list [--json]                   查看所有服务探测定义（config / dropin）
  mhm service test <flags | --file yaml> [--json]
                                              试跑组合探针（不写入磁盘）
  mhm service add --name <名称> [探针参数] [--test] [--json]
                                              新增/更新 services.d/ 监控项（推荐带 --test）
  mhm service remove <id> [--json]            删除 drop-in 监控项
  mhm log-source list [--json]                查看 vector.d/ 自定义日志源
  mhm log-source add --service <名> --path <glob> [--json]
                                              新增日志采集源并自动校验重载 Vector
  mhm log-source remove <service> [--json]    移除自定义日志采集源
  mhm logs [--service <名>] [--host <主机>] [--level error|warn|info] [--since 1h] [--q <词>] [--limit 50] [--json]
                                              查询本机 VictoriaLogs 日志
  mhm onboarding [--json]                     输出 Beszel SSH 公钥与多节点回连信息
  mhm mcp                                     以 stdio 模式运行本地 MCP Server

Probe Flags (可重复组合):
  --http <url>               HTTP/HTTPS 健康检查
  --assert <path=val|path>   JSON 路径断言（配合 --http 使用，可多次传入）
  --expect-status <code>     期望 HTTP 状态码（默认 2xx/3xx）
  --tcp <host:port|port>     TCP 端口连通性检查
  --unix-socket <path>       Unix Socket 检查
  --process <pattern>        宿主机进程匹配（可加 --exact）
  --launchd <label>          macOS LaunchAgent 状态检查
  --docker <container>       Docker 容器运行检查
  --k8s-pod <ns/prefix>      Kubernetes Pod Ready 检查
  --severity <critical|warn> 失败级别（默认 critical）
  --log-service <name>       关联日志服务名（查日志与故障附带报错）
  --group <host|k8s|monitor> 卡片分组（默认 host）
  --force-direct-telegram    强制 Telegram 直发告警
`);
}

function out(data: any, asJson: boolean, humanFormatter?: () => void) {
  if (asJson) {
    console.log(JSON.stringify(data, null, 2));
  } else if (humanFormatter) {
    humanFormatter();
  } else {
    console.log(JSON.stringify(data, null, 2));
  }
}

async function main() {
  const parsed = parseArgv(process.argv.slice(2));
  const asJson = parsed.booleans.has('json');
  const [cmd, sub, ...rest] = parsed.positionals;

  if (parsed.booleans.has('version') && !cmd) {
    console.log(CLI_VERSION);
    return;
  }
  if (!cmd || cmd === 'help' || parsed.booleans.has('help')) {
    printHelp();
    return;
  }

  if (cmd === 'mcp') {
    await runMcpStdioServer();
    return;
  }

  if (cmd === 'doctor') {
    const report = await runDoctor();
    out(report, asJson, () => {
      console.log(`Host: ${report.host} (${report.platform})  Status: ${report.ok ? 'OK' : 'ISSUES FOUND'}`);
      console.log(`Endpoints: web=${report.endpoints.web.ok ? 'UP' : 'DOWN'}  beszel=${report.endpoints.beszel.ok ? 'UP' : 'DOWN'}  victorialogs=${report.endpoints.victorialogs.ok ? 'UP' : 'DOWN'}`);
      console.log(`Beszel Systems: ${report.beszelSystems}  Docker Socket: ${report.dockerSocket || 'none'}`);
      for (const a of report.launchAgents) {
        console.log(`  [${a.loaded ? 'LOADED' : 'OFF   '}] ${a.label}${a.pid ? ` (PID ${a.pid})` : ''}`);
      }
      if (report.issues.length) {
        console.log('Issues:');
        for (const i of report.issues) console.log(`  - ${i}`);
      }
    });
    if (!report.ok) process.exitCode = 1;
    return;
  }

  if (cmd === 'status') {
    const snapshots = await probeAllReadOnly();
    const summary = {
      total: snapshots.length,
      up: snapshots.filter((s) => s.status === 'up').length,
      warn: snapshots.filter((s) => s.status === 'warn').length,
      down: snapshots.filter((s) => s.status === 'down').length,
      services: snapshots,
    };
    out(summary, asJson, () => {
      console.log(`Services: ${summary.up}/${summary.total} UP (warn=${summary.warn}, down=${summary.down})`);
      for (const s of snapshots) {
        const icon = s.status === 'up' ? 'OK  ' : s.status === 'warn' ? 'WARN' : 'DOWN';
        console.log(`  [${icon}] ${s.name} (${s.id}, ${s.source}) — ${s.summary} · 24h ${s.uptime24h}%`);
      }
    });
    if (summary.down > 0) process.exitCode = 1;
    return;
  }

  if (cmd === 'discover') {
    const res = await discoverLocalServices();
    const kind = getFlag(parsed, 'kind');
    let items = res.candidates;
    if (kind) items = items.filter((c) => c.kind === kind);
    if (parsed.booleans.has('unmonitored-only')) items = items.filter((c) => !c.alreadyMonitored);
    out({ scannedAt: res.scannedAt, total: items.length, candidates: items }, asJson, () => {
      console.log(`Discovered ${items.length} candidates:`);
      for (const c of items) {
        const tag = c.alreadyMonitored ? '[monitored]' : '[new]      ';
        console.log(`  ${tag} (${c.kind.padEnd(11)}) ${c.title} — ${c.subtitle}`);
      }
    });
    return;
  }

  if (cmd === 'service') {
    if (sub === 'list' || !sub) {
      const cfg = loadServicesConfig();
      const list = cfg.services.map(({ _sourceFile, ...rest }) => rest);
      out({ total: list.length, services: list }, asJson, () => {
        for (const s of list) {
          console.log(`  ${s.id.padEnd(26)} [${(s._source || 'config').padEnd(6)}] ${s.name} (${s.group || 'host'})`);
        }
      });
      return;
    }

    if (sub === 'test') {
      const def = buildServiceFromFlags(parsed);
      const result = await testServiceDefinition(def);
      out({ definition: def, result }, asJson, () => {
        console.log(`[${result.status.toUpperCase()}] ${def.name} — ${result.summary} (${result.latencyMs} ms)`);
        for (const l of result.layers) console.log(`  - (${l.state}) ${l.text}`);
      });
      if (result.status === 'down') process.exitCode = 2;
      return;
    }

    if (sub === 'add') {
      const def = buildServiceFromFlags(parsed);
      let probeResult: any = null;
      if (parsed.booleans.has('test')) {
        probeResult = await testServiceDefinition(def);
        if (probeResult.status === 'down' && !parsed.booleans.has('allow-unhealthy')) {
          out(
            {
              saved: false,
              error: 'Probe failed before saving (use --allow-unhealthy to persist anyway)',
              definition: def,
              probeResult,
            },
            asJson,
            () => {
              console.error(`[FAIL] 探测未通过，未写入配置：${probeResult.summary}`);
              for (const l of probeResult.layers) console.error(`  - (${l.state}) ${l.text}`);
            },
          );
          process.exitCode = 2;
          return;
        }
      }
      const saved = saveDropinService(def);
      out({ saved: true, service: { ...saved, _sourceFile: undefined }, file: saved._sourceFile, probeResult }, asJson, () => {
        console.log(`[OK] 已写入 ${saved._sourceFile}（30 秒内热生效）`);
        if (probeResult) console.log(`     探测结果：${probeResult.status.toUpperCase()} · ${probeResult.summary}`);
      });
      return;
    }

    if (sub === 'remove' || sub === 'rm' || sub === 'delete') {
      const targetId = rest[0] || getFlag(parsed, 'id');
      if (!targetId) throw new Error('请指定要删除的服务 id：mhm service remove <id>');
      const res = deleteDropinService(targetId);
      out(res, asJson, () => {
        if (res.deleted) console.log(`[OK] 已移除 ${res.file}`);
        else console.error(`未找到可删除的 drop-in 服务：${targetId}`);
      });
      if (!res.deleted) process.exitCode = 1;
      return;
    }

    throw new Error(`未知 service 子命令：${sub}`);
  }

  if (cmd === 'log-source') {
    if (sub === 'list' || !sub) {
      const [dropins, activeServices, hosts] = await Promise.all([
        Promise.resolve(listLogSources()),
        listLogServices('24h'),
        listLogHosts('24h'),
      ]);
      out({ dropins, activeServices, hosts }, asJson, () => {
        console.log(`Vector drop-ins (${dropins.length}):`);
        for (const d of dropins) console.log(`  - ${d.file}: ${d.paths.join(', ')}`);
        console.log(`Active log services (24h): ${activeServices.length}`);
      });
      return;
    }

    if (sub === 'add') {
      const service = getFlag(parsed, 'service');
      const logPath = getFlag(parsed, 'path');
      if (!service || !logPath) {
        throw new Error('用法：mhm log-source add --service <服务名> --path "<日志路径或glob>"');
      }
      const res = await addLogSource({
        service,
        logPath,
        reload: !parsed.booleans.has('no-reload'),
      });
      out(res, asJson, () => {
        console.log(`[OK] 已添加日志源 ${res.service} -> ${res.path} (${res.file}, vector reloaded=${res.reloaded})`);
      });
      return;
    }

    if (sub === 'remove' || sub === 'rm') {
      const service = rest[0] || getFlag(parsed, 'service');
      if (!service) throw new Error('用法：mhm log-source remove <服务名>');
      const res = await removeLogSource(service, !parsed.booleans.has('no-reload'));
      out(res, asJson, () => {
        if (res.deleted) console.log(`[OK] 已移除日志源 ${res.file} (vector reloaded=${res.reloaded})`);
        else console.error(`未找到日志源：${service}`);
      });
      if (!res.deleted) process.exitCode = 1;
      return;
    }

    throw new Error(`未知 log-source 子命令：${sub}`);
  }

  if (cmd === 'logs') {
    const res = await queryLogs({
      service: getFlag(parsed, 'service'),
      host: getFlag(parsed, 'host'),
      level: getFlag(parsed, 'level'),
      q: getFlag(parsed, 'q'),
      since: getFlag(parsed, 'since') || '1h',
      limit: Number(getFlag(parsed, 'limit') || 50),
    });
    out(res, asJson, () => {
      console.log(`Query: ${res.query} (${res.entries.length} entries)`);
      for (const e of res.entries) {
        console.log(`${e.ts.slice(11, 19)} [${e.level.toUpperCase().padEnd(5)}] ${e.service}: ${e.msg.slice(0, 200)}`);
      }
    });
    return;
  }

  if (cmd === 'onboarding') {
    const info = await getNodeOnboardingInfo();
    out({ ...info, vectorDDir: VECTOR_D_DIR }, asJson, () => {
      console.log(`Hub Host: ${info.localHostName}  Recommended IP: ${info.hubIp}`);
      console.log(`Beszel Port: ${info.beszelAgentPort}  VictoriaLogs: ${info.victorialogsEndpoint}`);
      console.log(`Beszel Public Key: ${info.beszelPublicKey || '(not initialized yet)'}`);
      console.log(`services.d: ${info.servicesDDir}`);
      console.log(`vector.d:   ${VECTOR_D_DIR}`);
    });
    return;
  }

  throw new Error(`未知命令：${cmd}（运行 mhm --help 查看用法）`);
}

main().catch((err) => {
  const wantsJson = process.argv.includes('--json');
  if (wantsJson) {
    console.log(JSON.stringify({ ok: false, error: err?.message || String(err) }));
  } else {
    console.error(`Error: ${err?.message || String(err)}`);
  }
  process.exit(1);
});
