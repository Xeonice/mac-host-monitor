import type {
  AlertsPayload,
  ContainerRow,
  DiscoveredCandidate,
  HostProcessRow,
  HostSummary,
  LogEntry,
  LogHostStat,
  LogServiceStat,
  NodeOnboardingInfo,
  NodesOverviewPayload,
  NodeUpdateStatusPayload,
  OverviewPayload,
  PairingTokenPayload,
  ProbeLayer,
  ServiceDef,
  ServiceStatus,
  TimeRange,
  UpdateJobStatePayload,
  VersionPayload,
} from './types';

export const API_BASE = (import.meta.env.VITE_API_BASE || '').replace(/\/+$/, '');

type QueryParams = Record<string, string | number | undefined>;

export function apiUrl(path: string, query?: QueryParams): string {
  if (!query) return `${API_BASE}${path}`;
  const qs = new URLSearchParams();
  for (const [k, v] of Object.entries(query)) {
    if (v === undefined || v === '') continue;
    qs.set(k, String(v));
  }
  const q = qs.toString();
  return q ? `${API_BASE}${path}?${q}` : `${API_BASE}${path}`;
}

export function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

interface RequestOptions {
  query?: QueryParams;
  method?: string;
  body?: unknown;
}

async function request<T>(path: string, options?: RequestOptions): Promise<T> {
  const init: RequestInit = {};
  if (options?.method) init.method = options.method;
  if (options?.body !== undefined) {
    init.headers = { 'Content-Type': 'application/json' };
    init.body = JSON.stringify(options.body);
  }
  const res = await fetch(apiUrl(path, options?.query), init);
  if (!res.ok) {
    const data = (await res.json().catch(() => null)) as { error?: unknown } | null;
    const msg = typeof data?.error === 'string' && data.error.trim() ? data.error : `HTTP ${res.status}`;
    throw new Error(msg);
  }
  return res.json() as Promise<T>;
}

export const api = {
  getHosts: () => request<{ hosts: HostSummary[] }>('/api/hosts'),
  getOverview: (host: string, range: TimeRange) =>
    request<OverviewPayload>('/api/overview', { query: { host, range } }),
  getServices: (host?: string, range: TimeRange = '24h') =>
    request<{ checkedAt: number; range: TimeRange; services: ServiceStatus[] }>('/api/services', {
      query: { host, range },
    }),
  refreshServices: (host?: string, range: TimeRange = '24h') =>
    request<{ checkedAt: number; range: TimeRange; services: ServiceStatus[] }>(
      '/api/services/refresh',
      { query: { host, range }, method: 'POST' },
    ),
  getServiceDefinitions: (host?: string) =>
    request<{ definitions: ServiceDef[] }>('/api/services/definitions', { query: { host } }),
  discoverServices: (host?: string) =>
    request<{ scannedAt: number; candidates: DiscoveredCandidate[] }>('/api/services/discover', {
      query: { host },
    }),
  testService: (def: ServiceDef, host?: string) =>
    request<{ status: 'up' | 'warn' | 'down'; latencyMs: number; summary: string; layers: ProbeLayer[] }>(
      '/api/services/test',
      { query: { host }, method: 'POST', body: def },
    ),
  saveService: (def: Partial<ServiceDef>, host?: string, range: TimeRange = '24h') =>
    request<{ saved: ServiceDef; range: TimeRange; services: ServiceStatus[] }>('/api/services', {
      query: { host, range },
      method: 'POST',
      body: def,
    }),
  deleteService: (id: string, host?: string, range: TimeRange = '24h') =>
    request<{ deleted: boolean; range: TimeRange; services: ServiceStatus[] }>(
      `/api/services/${encodeURIComponent(id)}`,
      { query: { host, range }, method: 'DELETE' },
    ),
  getNodeOnboarding: () => request<NodeOnboardingInfo>('/api/nodes/onboarding'),
  getNodes: () => request<NodesOverviewPayload>('/api/nodes'),
  createPairingToken: (hubUrl?: string) =>
    request<PairingTokenPayload>('/api/nodes/pair', {
      method: 'POST',
      body: hubUrl ? { hubUrl } : {},
    }),
  revokePairingToken: (id: string) =>
    request<{ revoked: boolean }>(`/api/nodes/pair/${encodeURIComponent(id)}`, {
      method: 'DELETE',
    }),
  rotateNodeToken: (id: string) =>
    request<{ nodeId: string; nodeName: string; rotated: boolean; pushedLive: boolean }>(
      `/api/nodes/${encodeURIComponent(id)}/rotate-token`,
      { method: 'POST', body: {} },
    ),
  triggerNodeUpdate: (id: string, version?: string) =>
    request<{ accepted?: boolean; message?: string; status?: string }>(
      `/api/nodes/${encodeURIComponent(id)}/update`,
      { method: 'POST', body: version ? { version } : {} },
    ),
  getNodeUpdateStatus: (id: string) =>
    request<NodeUpdateStatusPayload>(`/api/nodes/${encodeURIComponent(id)}/update-status`),
  unpairNode: (id: string) =>
    request<{ deleted: boolean; nodeName?: string }>(
      `/api/nodes/${encodeURIComponent(id)}`,
      { method: 'DELETE' },
    ),
  getContainers: (host: string) =>
    request<{ host: string; containers: ContainerRow[]; processes: HostProcessRow[] }>(
      '/api/containers',
      { query: { host } },
    ),
  getLogServices: (since = '24h', host = 'all') =>
    request<{ services: LogServiceStat[] }>('/api/logs/services', {
      query: { since, host: host && host !== 'all' ? host : undefined },
    }),
  getLogHosts: (since = '24h') =>
    request<{ hosts: LogHostStat[] }>('/api/logs/hosts', { query: { since } }),
  queryLogs: (params: {
    host?: string;
    service?: string;
    level?: string;
    q?: string;
    since?: string;
    limit?: number;
  }) =>
    request<{ query: string; entries: LogEntry[] }>('/api/logs/query', {
      query: {
        host: params.host,
        service: params.service,
        level: params.level,
        q: params.q,
        since: params.since,
        limit: params.limit || undefined,
      },
    }),
  getAlerts: () => request<AlertsPayload>('/api/alerts'),
  updateRule: (id: string, patch: { enabled?: boolean; threshold?: number; duration_mins?: number }) =>
    request<unknown>(`/api/alerts/rules/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      body: patch,
    }),
  sendTestAlert: (mode: 'hermes' | 'direct') =>
    request<{ delivered: boolean; channel: string }>('/api/alerts/test', {
      method: 'POST',
      body: { mode },
    }),
  getVersion: (refresh = false) =>
    request<VersionPayload>('/api/version', { query: { refresh: refresh ? 1 : undefined } }),
  getUpdateStatus: () =>
    request<{ boot: VersionPayload['current']; job: UpdateJobStatePayload | null }>(
      '/api/update/status',
    ),
  startUpdate: (version?: string) =>
    request<{ started: boolean; alreadyRunning?: boolean; state: UpdateJobStatePayload }>(
      '/api/update/start',
      { method: 'POST', body: version ? { version } : {} },
    ),
  getHealth: () =>
    request<{ status: string; version?: string; tag?: string; builtAt?: string }>('/api/health'),
};
