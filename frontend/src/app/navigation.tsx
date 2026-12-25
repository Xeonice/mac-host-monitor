import type React from 'react';
import type { AppMessages } from '../shared/i18n';
import { countServiceStatuses } from '../shared/lib/services';
import type { ServiceStatus } from '../shared/types';
import {
  AlertsIcon,
  ContainersIcon,
  LogsIcon,
  PerfIcon,
  ServicesIcon,
  type IconProps,
} from '../shared/ui/icons';

export type TabKey = 'perf' | 'services' | 'containers' | 'logs' | 'alerts';

export interface NavItemDef {
  key: TabKey;
  getLabel: (t: AppMessages) => string;
  getShortLabel: (t: AppMessages) => string;
  icon: React.ComponentType<IconProps>;
  hasServiceBadge?: boolean;
  resetsLogService?: boolean;
}

export const NAV_ITEMS: readonly NavItemDef[] = [
  {
    key: 'perf',
    getLabel: (t) => t.sidebar.perf,
    getShortLabel: (t) => t.sidebar.perfShort,
    icon: PerfIcon,
  },
  {
    key: 'services',
    getLabel: (t) => t.sidebar.services,
    getShortLabel: (t) => t.sidebar.servicesShort,
    icon: ServicesIcon,
    hasServiceBadge: true,
  },
  {
    key: 'containers',
    getLabel: (t) => t.sidebar.containers,
    getShortLabel: (t) => t.sidebar.containersShort,
    icon: ContainersIcon,
  },
  {
    key: 'logs',
    getLabel: (t) => t.sidebar.logs,
    getShortLabel: (t) => t.sidebar.logsShort,
    icon: LogsIcon,
    resetsLogService: true,
  },
  {
    key: 'alerts',
    getLabel: (t) => t.sidebar.alerts,
    getShortLabel: (t) => t.sidebar.alertsShort,
    icon: AlertsIcon,
  },
];

export function isTabKey(value: string | null): value is TabKey {
  return NAV_ITEMS.some((item) => item.key === value);
}

export function shouldResetLogService(key: TabKey): boolean {
  return Boolean(NAV_ITEMS.find((item) => item.key === key)?.resetsLogService);
}

export interface ServiceBadgeState {
  total: number;
  up: number;
  warn: number;
  down: number;
  badgeCls: '' | 'warn' | 'down' | 'off';
}

export function getServiceBadge(services: ServiceStatus[], hostOffline = false): ServiceBadgeState {
  const { total, up, warn, down } = countServiceStatuses(services);
  const badgeCls = hostOffline ? 'off' : down ? 'down' : warn ? 'warn' : '';
  return { total, up, warn, down, badgeCls };
}
