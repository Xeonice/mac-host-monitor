import type {
  AlertsPayload,
  ContainerRow,
  HostProcessRow,
  HostSummary,
  LogEntry,
  LogServiceStat,
  OverviewPayload,
  ServiceStatus,
} from './types';

async function getJson<T>(url: string): Promise<T> {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return res.json() as Promise<T>;
}

export const api = {
  getHosts: () => getJson<{ hosts: HostSummary[] }>('/api/hosts'),
  getOverview: (host: string, range: string) =>
    getJson<OverviewPayload>(`/api/overview?host=${encodeURIComponent(host)}&range=${encodeURIComponent(range)}`),
  getServices: (host?: string) =>
    getJson<{ checkedAt: number; services: ServiceStatus[] }>(
      host ? `/api/services?host=${encodeURIComponent(host)}` : '/api/services',
    ),
  refreshServices: async () => {
    const res = await fetch('/api/services/refresh', { method: 'POST' });
    return res.json() as Promise<{ checkedAt: number; services: ServiceStatus[] }>;
  },
  getContainers: (host: string) =>
    getJson<{ host: string; containers: ContainerRow[]; processes: HostProcessRow[] }>(
      `/api/containers?host=${encodeURIComponent(host)}`,
    ),
  getLogServices: (since = '24h') =>
    getJson<{ services: LogServiceStat[] }>(`/api/logs/services?since=${encodeURIComponent(since)}`),
  queryLogs: (params: { service?: string; level?: string; q?: string; since?: string; limit?: number }) => {
    const qs = new URLSearchParams();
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
};
