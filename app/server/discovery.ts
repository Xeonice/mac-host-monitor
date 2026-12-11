import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { DATA_DIR, SERVICES_D_DIR, detectDockerSocket } from './env.js';
import { getLocalHostName } from './beszel.js';
import { localCollector } from './macmon.js';
import {
  loadServicesConfig,
  probeScheduler,
  unixSocketGetJson,
  type ServiceDef,
} from './probes.js';

const execFileAsync = promisify(execFile);

export interface DiscoveredCandidate {
  key: string;
  kind: 'port' | 'container' | 'launchagent';
  title: string;
  subtitle: string;
  alreadyMonitored: boolean;
  draft: ServiceDef;
}

const IGNORED_PORTS = new Set([8090, 8095, 9428, 45876, 5000, 7000]);
const IGNORED_PROCS = /^(ControlCe|rapportd|AirPlayXP|sharingd|identitys|mDNSRespo|remoted|loginwind|WindowSer|launchd)/i;

const WELL_KNOWN_PORTS: Record<
  number,
  { name: string; kind: 'http' | 'tcp'; path?: string }
> = {
  1234: { name: 'LM Studio', kind: 'http', path: '/v1/models' },
  3000: { name: 'Web / Grafana', kind: 'http', path: '/' },
  3306: { name: 'MySQL', kind: 'tcp' },
  5432: { name: 'PostgreSQL', kind: 'tcp' },
  6379: { name: 'Redis', kind: 'tcp' },
  8080: { name: 'HTTP Service :8080', kind: 'http', path: '/' },
  8088: { name: 'API Gateway :8088', kind: 'http', path: '/v1/models' },
  9090: { name: 'Prometheus', kind: 'http', path: '/-/healthy' },
  11434: { name: 'Ollama', kind: 'http', path: '/api/tags' },
  27017: { name: 'MongoDB', kind: 'tcp' },
};

function safeId(raw: string): string {
  return (
    raw
      .toLowerCase()
      .replace(/[^a-z0-9-_]+/g, '-')
      .replace(/^-+|-+$/g, '')
      .slice(0, 42) || 'service'
  );
}

export async function discoverLocalServices(): Promise<{
  scannedAt: number;
  candidates: DiscoveredCandidate[];
}> {
  const existingDefs = probeScheduler.definitions.length
    ? probeScheduler.definitions
    : loadServicesConfig().services;
  const existingBlob = JSON.stringify(existingDefs).toLowerCase();

  const [portItems, containerItems, agentItems] = await Promise.all([
    discoverListeningPorts(existingBlob),
    discoverDockerContainers(existingBlob),
    discoverLaunchAgents(existingBlob),
  ]);

  return {
    scannedAt: Date.now(),
    candidates: [...portItems, ...containerItems, ...agentItems],
  };
}

async function discoverListeningPorts(existingBlob: string): Promise<DiscoveredCandidate[]> {
  try {
    const { stdout } = await execFileAsync('lsof', ['-nP', '-iTCP', '-sTCP:LISTEN'], {
      timeout: 4000,
    });
    const byPort = new Map<number, { proc: string; pid: string; addr: string }>();
    for (const line of stdout.split('\n').slice(1)) {
      const cols = line.trim().split(/\s+/);
      if (cols.length < 9) continue;
      const proc = cols[0].replace(/\\x([0-9a-fA-F]{2})/g, (_, hex) => String.fromCharCode(parseInt(hex, 16)));
      const pid = cols[1];
      const nameCol = cols[8]; // e.g. 127.0.0.1:8088 or *:3000
      const m = nameCol.match(/^(.*):(\d+)$/);
      if (!m) continue;
      const addr = m[1];
      const port = Number(m[2]);
      if (!port || port > 49000 || IGNORED_PORTS.has(port) || IGNORED_PROCS.test(proc)) continue;
      if (!byPort.has(port)) {
        byPort.set(port, { proc, pid, addr });
      }
    }

    const out: DiscoveredCandidate[] = [];
    for (const [port, info] of Array.from(byPort.entries()).sort((a, b) => a[0] - b[0])) {
      const known = WELL_KNOWN_PORTS[port];
      const title = known ? `${known.name} (:${port})` : `${info.proc} (:${port})`;
      const alreadyMonitored =
        existingBlob.includes(`:${port}`) || existingBlob.includes(`"port":${port}`) || existingBlob.includes(`"local_port":${port}`);
      const check =
        known?.kind === 'http'
          ? {
              type: 'http' as const,
              url: `http://127.0.0.1:${port}${known.path || '/'}`,
              label: `HTTP :${port}`,
              severity: 'critical' as const,
            }
          : {
              type: 'tcp' as const,
              host: '127.0.0.1',
              port,
              label: `TCP :${port}`,
              severity: 'critical' as const,
            };

      out.push({
        key: `port-${port}`,
        kind: 'port',
        title,
        subtitle: `进程 ${info.proc} (PID ${info.pid}) · 监听 ${info.addr}:${port}`,
        alreadyMonitored,
        draft: {
          id: safeId(`${info.proc}-${port}`),
          host: 'local',
          group: 'host',
          name: known ? known.name : `${info.proc} :${port}`,
          type: 'composite',
          checks: [check],
          log_service: 'all',
        },
      });
    }
    return out;
  } catch {
    return [];
  }
}

async function discoverDockerContainers(existingBlob: string): Promise<DiscoveredCandidate[]> {
  const sock = detectDockerSocket();
  if (!sock) return [];
  const list = await unixSocketGetJson<any[]>(sock, '/containers/json', 3000);
  if (!Array.isArray(list)) return [];

  const seen = new Set<string>();
  const out: DiscoveredCandidate[] = [];
  for (const c of list) {
    const rawName = String(c.Names?.[0] || '').replace(/^\//, '');
    if (!rawName || rawName.startsWith('k8s_POD_')) continue;
    const labels = (c.Labels && typeof c.Labels === 'object' ? c.Labels : {}) as Record<string, string>;
    const k8sNs = labels['io.kubernetes.pod.namespace'];
    const k8sPod = labels['io.kubernetes.pod.name'];
    const k8sCtr = labels['io.kubernetes.container.name'];

    if (k8sNs && k8sPod && k8sCtr) {
      const prefix = k8sPod.replace(/-[a-z0-9]{5,10}(-[a-z0-9]{5})?$/, '') || k8sPod;
      const dedupKey = `k8s:${k8sNs}:${prefix}`;
      if (seen.has(dedupKey)) continue;
      seen.add(dedupKey);
      const alreadyMonitored = existingBlob.includes(prefix.toLowerCase());
      out.push({
        key: dedupKey,
        kind: 'container',
        title: `${prefix} (${k8sNs})`,
        subtitle: `K8s Pod · 容器 ${k8sCtr} · ${String(c.Status || 'Running')}`,
        alreadyMonitored,
        draft: {
          id: safeId(`k8s-${k8sNs}-${prefix}`),
          host: 'local',
          group: 'k8s',
          name: prefix,
          type: 'composite',
          checks: [
            {
              type: 'k8s_pod',
              namespace: k8sNs,
              prefix,
              label: `${prefix} Pod`,
              severity: 'critical',
            },
          ],
          log_service: `${k8sNs}/${k8sCtr}`,
        },
      });
    } else {
      const dedupKey = `docker:${rawName}`;
      if (seen.has(dedupKey)) continue;
      seen.add(dedupKey);
      const alreadyMonitored = existingBlob.includes(rawName.toLowerCase());
      out.push({
        key: dedupKey,
        kind: 'container',
        title: rawName,
        subtitle: `Docker 容器 · ${String(c.Image || '').slice(0, 48)} · ${String(c.Status || '')}`,
        alreadyMonitored,
        draft: {
          id: safeId(`docker-${rawName}`),
          host: 'local',
          group: 'k8s',
          name: rawName,
          type: 'composite',
          checks: [
            {
              type: 'docker',
              container: rawName,
              label: rawName,
              severity: 'critical',
            },
          ],
          log_service: rawName,
        },
      });
    }
  }
  return out;
}

async function discoverLaunchAgents(existingBlob: string): Promise<DiscoveredCandidate[]> {
  const dir = path.join(os.homedir(), 'Library/LaunchAgents');
  if (!fs.existsSync(dir)) return [];

  const pidMap = new Map<string, string>();
  try {
    const { stdout } = await execFileAsync('launchctl', ['list'], { timeout: 3000 });
    for (const line of stdout.split('\n').slice(1)) {
      const parts = line.trim().split(/\s+/);
      if (parts.length >= 3) pidMap.set(parts[2], parts[0]);
    }
  } catch {
    // ignore
  }

  const out: DiscoveredCandidate[] = [];
  for (const file of fs.readdirSync(dir).sort()) {
    if (!file.endsWith('.plist')) continue;
    const label = file.replace(/\.plist$/, '');
    if (label.startsWith('local.monitor.') || label.startsWith('com.apple.')) continue;
    const pid = pidMap.get(label);
    const shortName = label.split('.').slice(-2).join('.');
    const alreadyMonitored =
      existingBlob.includes(label.toLowerCase()) || existingBlob.includes(shortName.toLowerCase());
    out.push({
      key: `launchd-${label}`,
      kind: 'launchagent',
      title: label,
      subtitle: pid && pid !== '-' ? `LaunchAgent · 运行中 (PID ${pid})` : 'LaunchAgent · 已安装（当前未常驻）',
      alreadyMonitored,
      draft: {
        id: safeId(shortName),
        host: 'local',
        group: 'host',
        name: shortName,
        type: 'composite',
        checks: [
          {
            type: 'launchd',
            launchd_label: label,
            label: shortName,
            severity: 'critical',
          },
        ],
        log_service: 'all',
      },
    });
  }
  return out;
}

export async function getNodeOnboardingInfo() {
  const pubFile = path.join(DATA_DIR, 'beszel/id_ed25519.pub');
  const privFile = path.join(DATA_DIR, 'beszel/id_ed25519');
  let beszelPublicKey = '';
  try {
    if (fs.existsSync(pubFile)) {
      beszelPublicKey = fs.readFileSync(pubFile, 'utf-8').trim();
    } else if (fs.existsSync(privFile)) {
      const { stdout } = await execFileAsync('ssh-keygen', ['-y', '-f', privFile], { timeout: 3000 });
      beszelPublicKey = stdout.trim();
    }
  } catch {
    beszelPublicKey = '';
  }

  const meta = localCollector.meta;
  const hubIp = meta.tailscaleIp || meta.lanIp || '<HUB_IP>';
  const nodeGatewayPort = Number(process.env.NODE_GATEWAY_PORT || 8096);
  const recommendedGatewayUrl = `http://${hubIp === '<HUB_IP>' ? '127.0.0.1' : hubIp}:${nodeGatewayPort}`;

  return {
    localHostName: getLocalHostName(),
    hubIp,
    tailscaleIp: meta.tailscaleIp || '',
    lanIp: meta.lanIp || '',
    nodeGatewayPort,
    recommendedGatewayUrl,
    pairingEndpoint: '/api/nodes/pair',
    beszelOptional: true,
    beszelPublicKey,
    beszelAgentPort: 45876,
    victorialogsEndpoint: `http://${hubIp}:9428/insert/jsonline?_stream_fields=host,source_type,service&_msg_field=message&_time_field=timestamp`,
    servicesDDir: SERVICES_D_DIR,
    hostLogDirConvention: '~/logs/<service-name>/*.log',
  };
}
