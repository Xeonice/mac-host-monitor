import type { HostSummary } from '../types';

export function isHostOnline(host: Pick<HostSummary, 'status'> | null | undefined): boolean {
  return host?.status === 'up';
}

export function isMacHost(host: Pick<HostSummary, 'source'> | null | undefined): boolean {
  return host?.source !== 'beszel';
}

/**
 * Normalize a host's LAN IP. Empty strings and `127.0.0.1` are treated as unknown
 * because older sub-nodes (<= 2.1.0) may still report `127.0.0.1` when started offline.
 */
export function getHostLanIp(lanIp: string | null | undefined): string {
  return !lanIp || lanIp === '127.0.0.1' ? '' : lanIp;
}

/** Prefer Tailscale IP, fall back to a valid LAN IP, or return empty string when unknown. */
export function getHostAddress(
  host: Pick<HostSummary, 'tailscaleIp' | 'lanIp'> | null | undefined,
): string {
  return host?.tailscaleIp || getHostLanIp(host?.lanIp);
}
