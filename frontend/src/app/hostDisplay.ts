import { formatMetric } from '../shared/lib/format';
import { isHostOnline } from '../shared/lib/host';
import type { HostSummary, OverviewPayload } from '../shared/types';

export function pickSelectedHost(hosts: HostSummary[], currentHost: string): string {
  if (hosts.length === 0) return '';
  if (currentHost && hosts.some((h) => h.name === currentHost)) return currentHost;
  const preferred = hosts.find((h) => h.isLocal) || hosts[0];
  return preferred ? preferred.name : '';
}

export function getHostSubLabel(
  h: HostSummary,
  overview: OverviewPayload | null,
  offlineBadge: string,
  options?: { includeOsVersion?: boolean },
): string {
  const includeOs = Boolean(options?.includeOsVersion);
  if (h.isLocal) {
    const memGb = h.memoryGb ?? overview?.memory.totalGb ?? null;
    const chip = h.chip || overview?.host.meta.chip || 'macOS';
    const base = `${chip} · ${formatMetric(memGb, 0, ' GB')}`;
    const os = h.osVersion || overview?.host.meta.osVersion || '';
    return includeOs && os ? `${base} · ${os}` : base;
  }
  if (h.source === 'paired') {
    const osPart = includeOs && h.osVersion ? ` · ${h.osVersion}` : '';
    const offlinePart = isHostOnline(h) ? '' : ` · ${offlineBadge}`;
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
    return overview.cpu.pct != null ? Math.round(overview.cpu.pct) : null;
  }
  if (isHostOnline(h) && typeof h.cpuPct === 'number') {
    return Math.round(h.cpuPct);
  }
  return null;
}

export function getEndpointHost(hosts: readonly HostSummary[]): string {
  if (window.location.hostname === '127.0.0.1' || window.location.hostname === 'localhost') {
    return hosts.find((h) => h.isLocal)?.tailscaleIp || window.location.hostname;
  }
  return window.location.hostname;
}
