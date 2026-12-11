import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

export const CONFIG_DIR =
  process.env.MONITOR_CONFIG_DIR || path.join(os.homedir(), '.config/macmini-monitor');

export const SERVICES_D_DIR = path.join(CONFIG_DIR, 'services.d');

export const VECTOR_D_DIR = path.join(CONFIG_DIR, 'vector.d');

export const DATA_DIR =
  process.env.MONITOR_DATA_DIR || path.join(os.homedir(), '.local/share/macmini-monitor');

export function detectDockerSocket(): string | null {
  const fromEnv = (process.env.DOCKER_HOST || '').replace(/^unix:\/\//, '');
  const candidates = [
    fromEnv,
    path.join(os.homedir(), '.colima/default/docker.sock'),
    path.join(os.homedir(), '.orbstack/run/docker.sock'),
    path.join(os.homedir(), '.docker/run/docker.sock'),
    '/var/run/docker.sock',
  ].filter(Boolean);
  for (const p of candidates) {
    try {
      if (fs.existsSync(p)) return p;
    } catch {
      // keep searching
    }
  }
  return null;
}

export function readEnvFile(filePath: string): Record<string, string> {
  const out: Record<string, string> = {};
  if (!fs.existsSync(filePath)) return out;
  try {
    const raw = fs.readFileSync(filePath, 'utf-8');
    for (const line of raw.split('\n')) {
      const t = line.trim();
      if (!t || t.startsWith('#') || !t.includes('=')) continue;
      const idx = t.indexOf('=');
      const k = t.slice(0, idx).trim();
      let v = t.slice(idx + 1).trim();
      if ((v.startsWith('"') && v.endsWith('"')) || (v.startsWith("'") && v.endsWith("'"))) {
        v = v.slice(1, -1);
      }
      out[k] = v;
    }
  } catch {
    // ignore unreadable file
  }
  return out;
}

export function getMonitorEnv(): Record<string, string> {
  return readEnvFile(path.join(CONFIG_DIR, 'monitor.env'));
}

export const NODE_ENV_FILE = process.env.MONITOR_NODE_ENV_FILE || path.join(CONFIG_DIR, 'node.env');

export interface NodeRoleConfig {
  hubUrl: string;
  nodeId: string;
  nodeName: string;
  nodeToken: string;
  cfClientId?: string;
  cfClientSecret?: string;
}

export function loadNodeConfig(): NodeRoleConfig | null {
  const env = readEnvFile(NODE_ENV_FILE);
  const hubUrl = (process.env.MONITOR_HUB_URL || env.MONITOR_HUB_URL || '').trim().replace(/\/+$/, '');
  const nodeToken = (process.env.MONITOR_NODE_TOKEN || env.MONITOR_NODE_TOKEN || '').trim();
  const nodeId = (process.env.MONITOR_NODE_ID || env.MONITOR_NODE_ID || '').trim();
  const nodeName = (process.env.MONITOR_NODE_NAME || env.MONITOR_NODE_NAME || '').trim();
  if (!hubUrl || !nodeToken || !nodeId) return null;
  return {
    hubUrl,
    nodeId,
    nodeName: nodeName || getDefaultHostname(),
    nodeToken,
    cfClientId: (process.env.MONITOR_CF_CLIENT_ID || env.MONITOR_CF_CLIENT_ID || '').trim() || undefined,
    cfClientSecret: (process.env.MONITOR_CF_CLIENT_SECRET || env.MONITOR_CF_CLIENT_SECRET || '').trim() || undefined,
  };
}

export function isNodeMode(): boolean {
  return Boolean(loadNodeConfig());
}

export function getDefaultHostname(): string {
  const envName = (process.env.LOCAL_HOST_NAME || getMonitorEnv().LOCAL_HOST_NAME || '').trim();
  if (envName) return envName;
  const raw = os.hostname().trim();
  const shortName = raw.split('.')[0]?.trim() || raw.replace(/\.local$/i, '').trim();
  return shortName || 'local-mac';
}

export function findExecutable(candidates: string[]): string | null {
  for (const p of candidates) {
    if (!p) continue;
    try {
      fs.accessSync(p, fs.constants.X_OK);
      return p;
    } catch {
      // keep trying
    }
  }
  return null;
}

export function expandHome(p?: string): string {
  if (!p) return '';
  if (p === '~') return os.homedir();
  if (p.startsWith('~/')) return path.join(os.homedir(), p.slice(2));
  return p.replace(/\$\{HOME\}/g, os.homedir());
}

export function getDefaultSearchPath(): string {
  return [
    '/opt/homebrew/bin',
    '/usr/local/bin',
    '/usr/bin',
    '/bin',
    '/usr/sbin',
    '/sbin',
    process.env.PATH || '',
  ]
    .filter(Boolean)
    .join(':');
}
