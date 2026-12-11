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
  OverviewPayload,
  ProbeLayer,
  ServiceDef,
  ServiceRange,
  ServiceStatus,
  UpdateJobStatePayload,
  VersionPayload,
} from './types';

async function getJson<T>(url: string): Promise<T> {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return res.json() as Promise<T>;
}

async function postJson<T>(url: string, body: unknown): Promise<T> {
  const res = await fetch(url, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  const data = (await res.json().catch(() => ({}))) as any;
  if (!res.ok) throw new Error(data?.error || `HTTP ${res.status}`);
  return data as T;
}

export const api = {
  getHosts: () => getJson<{ hosts: HostSummary[] }>('/api/hosts'),
  getOverview: (host: string, range: string) =>
    getJson<OverviewPayload>(`/api/overview?host=${encodeURIComponent(host)}&range=${encodeURIComponent(range)}`),
  getServices: (host?: string, range: ServiceRange = '24h') => {
    const qs = new URLSearchParams();
    if (host) qs.set('host', host);
    qs.set('range', range);
    return getJson<{ checkedAt: number; range: ServiceRange; services: ServiceStatus[] }>(
      `/api/services?${qs.toString()}`,
    );
  },
  refreshServices: async (host?: string, range: ServiceRange = '24h') => {
    const qs = new URLSearchParams();
    if (host) qs.set('host', host);
    qs.set('range', range);
    const res = await fetch(`/api/services/refresh?${qs.toString()}`, { method: 'POST' });
    return res.json() as Promise<{ checkedAt: number; range: ServiceRange; services: ServiceStatus[] }>;
  },
  getServiceDefinitions: () => getJson<{ definitions: ServiceDef[] }>('/api/services/definitions'),
  discoverServices: () => getJson<{ scannedAt: number; candidates: DiscoveredCandidate[] }>('/api/services/discover'),
  testService: (def: ServiceDef) =>
    postJson<{ status: 'up' | 'warn' | 'down'; latencyMs: number; summary: string; layers: ProbeLayer[] }>(
      '/api/services/test',
      def,
    ),
  saveService: (def: Partial<ServiceDef>, host?: string, range: ServiceRange = '24h') => {
    const qs = new URLSearchParams();
    if (host) qs.set('host', host);
    qs.set('range', range);
    return postJson<{ saved: ServiceDef; range: ServiceRange; services: ServiceStatus[] }>(
      `/api/services?${qs.toString()}`,
      def,
    );
  },
  deleteService: async (id: string, host?: string, range: ServiceRange = '24h') => {
    const qs = new URLSearchParams();
    if (host) qs.set('host', host);
    qs.set('range', range);
    const res = await fetch(`/api/services/${encodeURIComponent(id)}?${qs.toString()}`, { method: 'DELETE' });
    const data = (await res.json().catch(() => ({}))) as any;
    if (!res.ok) throw new Error(data?.error || `HTTP ${res.status}`);
    return data as { deleted: boolean; range: ServiceRange; services: ServiceStatus[] };
  },
  getNodeOnboarding: () => getJson<NodeOnboardingInfo>('/api/nodes/onboarding'),
  getContainers: (host: string) =>
    getJson<{ host: string; containers: ContainerRow[]; processes: HostProcessRow[] }>(
      `/api/containers?host=${encodeURIComponent(host)}`,
    ),
  getLogServices: (since = '24h') =>
    getJson<{ services: LogServiceStat[] }>(`/api/logs/services?since=${encodeURIComponent(since)}`),
  getLogHosts: (since = '24h') =>
    getJson<{ hosts: LogHostStat[] }>(`/api/logs/hosts?since=${encodeURIComponent(since)}`),
  queryLogs: (params: {
    host?: string;
    service?: string;
    level?: string;
    q?: string;
    since?: string;
    limit?: number;
  }) => {
    const qs = new URLSearchParams();
    if (params.host) qs.set('host', params.host);
    if (params.service) qs.set('service', params.service);
    if (params.level) qs.set('level', params.level);
    if (params.q) qs.set('q', params.q);
    if (params.since) qs.set('since', params.since);
    if (params.limit) qs.set('limit', String(params.limit));
    return getJson<{ query: string; entries: LogEntry[] }>(`/api/logs/query?${qs.toString()}`);
  },
  getAlerts: () => getJson<AlertsPayload>('/api/alerts'),
  updateRule: async (id: string, patch: { enabled?: boolean; threshold?: number; duration_mins?: number }) => {
    const res = await fetch(`/api/alerts/rules/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(patch),
    });
    return res.json();
  },
  sendTestAlert: async (mode: 'hermes' | 'direct') => {
    const res = await fetch('/api/alerts/test', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ mode }),
    });
    return res.json() as Promise<{ delivered: boolean; channel: string }>;
  },
  getVersion: (refresh = false) =>
    getJson<VersionPayload>(`/api/version${refresh ? '?refresh=1' : ''}`),
  getUpdateStatus: () =>
    getJson<{ boot: VersionPayload['current']; job: UpdateJobStatePayload | null }>('/api/update/status'),
  startUpdate: (version?: string) =>
    postJson<{ started: boolean; alreadyRunning?: boolean; state: UpdateJobStatePayload }>(
      '/api/update/start',
      version ? { version } : {},
    ),
  getHealth: () =>
    getJson<{ status: string; version?: string; tag?: string; builtAt?: string }>('/api/health'),
};
