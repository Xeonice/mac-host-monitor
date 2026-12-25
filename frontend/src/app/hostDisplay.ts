import type { HostSummary, OverviewPayload } from '../shared/types';

export function pickSelectedHost(hosts: HostSummary[], currentHost: string): string {
  if (currentHost && hosts.some((h) => h.name === currentHost)) return currentHost;
  const preferred = hosts.find((h) => h.isLocal) || hosts[0];
  return preferred ? preferred.name : currentHost;
}

export function resolveHostItems(hosts: HostSummary[], overview: OverviewPayload | null): HostSummary[] {
  if (hosts.length) return hosts;
  return [
    {
      id: 'local',
      name: overview?.host.name || 'local-host',
      host: '127.0.0.1',
      port: '45876',
      status: 'up',
      isLocal: true,
      info: {},
    },
  ];
}

export function getHostSubLabel(
  h: HostSummary,
  overview: OverviewPayload | null,
  offlineBadge: string,
  options?: { includeOsVersion?: boolean },
): string {
  const includeOs = Boolean(options?.includeOsVersion);
  if (h.isLocal) {
    const base = `${h.chip || overview?.host.meta.chip || 'macOS'} · ${h.memoryGb || overview?.memory.totalGb || '—'} GB`;
    return includeOs ? `${base} · ${h.osVersion || overview?.host.meta.osVersion || ''}` : base;
  }
  if (h.source === 'paired') {
    const osPart = includeOs && h.osVersion ? ` · ${h.osVersion}` : '';
    const offlinePart = h.status === 'up' ? '' : ` · ${offlineBadge}`;
    return `${h.chip || 'Mac'} · ${h.memoryGb ? `${h.memoryGb} GB` : 'macOS'}${osPart}${offlinePart}`;
  }
  return `${h.host}:${h.port}`;
}

export function getHostCpuValue(
  h: HostSummary,
  overview: OverviewPayload | null,
  isSelectedForOverview: boolean,
): number | null {
  if (isSelectedForOverview && overview) {
    return Math.round(overview.cpu.pct);
  }
  if (h.status === 'up' && typeof h.cpuPct === 'number') {
    return Math.round(h.cpuPct);
  }
  return null;
}

export function getEndpointHost(overview: OverviewPayload | null): string {
  if (window.location.hostname === '127.0.0.1' || window.location.hostname === 'localhost') {
    return overview?.host.meta.tailscaleIp || window.location.hostname;
  }
  return window.location.hostname;
}
