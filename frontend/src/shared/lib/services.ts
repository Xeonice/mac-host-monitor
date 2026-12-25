import type { AppMessages } from '../i18n';
import type { LogServiceStat, ServiceStatus } from '../types';
import type { MacSelectOption } from '../ui/MacSelect';

export interface ServiceStatusCounts {
  total: number;
  up: number;
  warn: number;
  down: number;
}

export function countServiceStatuses(services: readonly Pick<ServiceStatus, 'status'>[]): ServiceStatusCounts {
  return {
    total: services.length,
    up: services.filter((s) => s.status === 'up').length,
    warn: services.filter((s) => s.status === 'warn').length,
    down: services.filter((s) => s.status === 'down').length,
  };
}

export function getServiceStatusLabel(
  status: 'up' | 'warn' | 'down' | 'empty',
  sv: Pick<AppMessages['services'], 'statusUp' | 'statusWarn' | 'statusDown' | 'statusEmpty'>,
): string {
  if (status === 'up') return sv.statusUp;
  if (status === 'warn') return sv.statusWarn;
  if (status === 'down') return sv.statusDown;
  return sv.statusEmpty;
}

export function formatServiceSummary(
  services: readonly Pick<ServiceStatus, 'status'>[],
  sv: Pick<AppMessages['services'], 'allHealthy' | 'mixedSummary' | 'offlineSummary' | 'emptyServices'>,
  hostOffline = false,
): string {
  const { total, up, warn, down } = countServiceStatuses(services);
  if (total === 0) return sv.emptyServices;
  if (hostOffline) return sv.offlineSummary(up, warn, down);
  if (down || warn) return sv.mixedSummary(up, warn, down);
  return sv.allHealthy(total);
}

export function buildLogServiceOptions(params: {
  services: readonly LogServiceStat[];
  selected: string;
  allOption: MacSelectOption;
  groupHost: string;
  groupK8s: string;
}): MacSelectOption[] {
  const { services, selected, allOption, groupHost, groupK8s } = params;
  const opts: MacSelectOption[] = [allOption];
  const hostSvcs = services.filter((s) => s.source_type !== 'k8s');
  const k8sSvcs = services.filter((s) => s.source_type === 'k8s');
  for (const s of hostSvcs) {
    opts.push({
      value: s.service,
      label: s.service,
      meta: s.count.toLocaleString(),
      group: groupHost,
    });
  }
  for (const s of k8sSvcs) {
    opts.push({
      value: s.service,
      label: s.service,
      meta: s.count.toLocaleString(),
      group: groupK8s,
    });
  }
  if (selected !== 'all' && !opts.some((o) => o.value === selected)) {
    opts.splice(1, 0, { value: selected, label: selected });
  }
  return opts;
}
