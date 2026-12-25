import type { HostSummary } from '../types';

export function isHostOnline(host: Pick<HostSummary, 'status'> | null | undefined): boolean {
  return host?.status === 'up';
}

export function isMacHost(host: Pick<HostSummary, 'source'> | null | undefined): boolean {
  return host?.source !== 'beszel';
}
