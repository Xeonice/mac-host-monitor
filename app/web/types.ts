export interface HostSummary {
  id: string;
  name: string;
  host: string;
  port: string;
  status: string;
  isLocal: boolean;
  info: Record<string, any>;
}

export interface ProbeLayer {
  text: string;
  state: 'ok' | 'warn' | 'down';
}

export interface ServiceStatus {
  id: string;
  badge: string;
  host: string;
  group: 'host' | 'k8s' | 'monitor';
  name: string;
  status: 'up' | 'warn' | 'down';
  latencyMs: number;
  summary: string;
  layers: ProbeLayer[];
  logService: string;
  checkedAt: number;
  uptime24h: number;
  strip: Array<'up' | 'warn' | 'down' | 'empty'>;
}

export interface HistoryPoint {
  ts: number;
  cpu: number;
  mem: number;
  memPressure?: number;
  gpu: number;
  temp: number;
  cpuTemp?: number;
  gpuTemp?: number;
  sysPower?: number;
  diskMb: number;
  diskReadMb?: number;
  diskWriteMb?: number;
  netInMb: number;
  netOutMb: number;
}

export interface OverviewPayload {
  ts: number;
  range: '1h' | '24h' | '7d' | '30d';
  host: {
    id: string;
    name: string;
    status: string;
    isLocal: boolean;
    meta: {
      hostname: string;
      chip: string;
      osVersion: string;
      arch: string;
      coreCount: number;
      lanIp: string;
      tailscaleIp: string;
    };
    uptimeSec: number;
  };
  cpu: {
    pct: number;
    breakdown: { user: number; system: number; idle: number };
    loadAvg: number[];
    pFreqMhz: number;
    sFreqMhz: number;
    powerW: number;
    activeRatioPct: number;
    cores: Array<{ label: string; pct: number; tier: 'P' | 'S' }>;
  };
  memory: {
    totalGb: number;
    usedGb: number;
    pct: number;
    pressurePct: number;
    pressureLevel: number;
    swapTotalGb: number;
    swapUsedGb: number;
    powerW: number;
    breakdown: { appGb: number; wiredGb: number; compressedGb: number; cachedGb: number; freeGb: number } | null;
  };
  gpu: {
    name: string;
    pct: number;
    freqMhz: number;
    memUsedGb: number;
    memAllocGb: number;
    powerW: number;
  };
  power: {
    sysW: number;
    chipW: number;
    dcInW: number;
    cpuW: number;
    gpuW: number;
    aneW: number;
    ramDcsW: number;
  };
  thermal: {
    cpuAvg: number;
    gpuAvg: number;
    maxTemp: number;
    fanRpm: number;
    fanMaxRpm: number;
    sensors: Array<{ name: string; rawName: string; temp: number }>;
  };
  disk: {
    totalGb: number;
    usedGb: number;
    pct: number;
    readMb: number;
    writeMb: number;
    totalReadTb: number;
    totalWriteTb: number;
    nandTemp: number;
  };
  network: {
    inMb: number;
    outMb: number;
    interfaces: Array<{
      name: string;
      txRateMb: number;
      rxRateMb: number;
      txTotalGb: number;
      rxTotalGb: number;
    }>;
  };
  history: HistoryPoint[];
  services: ServiceStatus[];
}

export interface ContainerRow {
  id: string;
  name: string;
  image: string;
  status: string;
  health: number;
  cpu: number;
  memory: number;
  net: number;
  updated: string;
}

export interface HostProcessRow {
  pid: number;
  cpu: number;
  memPct: number;
  rssMb: number;
  name: string;
  args: string;
}

export interface LogEntry {
  ts: string;
  level: string;
  service: string;
  source_type: string;
  host: string;
  msg: string;
}

export interface LogServiceStat {
  service: string;
  source_type: string;
  count: number;
}

export interface AlertRule {
  id: string;
  name: string;
  kind: string;
  threshold: number;
  duration_mins: number;
  channel: string;
  enabled: number;
  description: string;
}

export interface AlertEvent {
  id: number;
  ts: number;
  host_id: string;
  rule_id: string;
  target: string;
  severity: string;
  title: string;
  message: string;
  channel_used: string;
  delivered: number;
}

export interface AlertsPayload {
  channels: {
    hermes: { configured: boolean; healthy: boolean; endpoint: string };
    telegramDirect: { configured: boolean; chatId: string | null };
  };
  rules: AlertRule[];
  events: AlertEvent[];
}
