export interface HostSummary {
  id: string;
  name: string;
  host: string;
  port: string;
  status: string;
  isLocal: boolean;
  info: Record<string, any>;
  role?: 'hub' | 'node' | 'beszel' | string;
  source?: 'local' | 'paired' | 'beszel' | string;
  chip?: string | null;
  memoryGb?: number | null;
  osVersion?: string | null;
  arch?: string | null;
  coreCount?: number | null;
  lanIp?: string | null;
  tailscaleIp?: string | null;
  agentVersion?: string | null;
  lastSeenAt?: number | null;
  rpcConnected?: boolean;
  cpuPct?: number | null;
}

export interface PairingTokenPayload {
  id: string;
  code: string;
  codeHint: string;
  hubUrl: string;
  createdAt: number;
  expiresAt: number;
}

export interface ActivePairingTokenSummary {
  id: string;
  codeHint: string;
  hubUrl: string;
  createdAt: number;
  expiresAt: number;
}

export interface NodesGatewayInfo {
  enabled: boolean;
  port: number;
  tailscaleIp: string | null;
  lanIp: string | null;
  recommendedUrl: string;
  publicUrl?: string | null;
  cfAccessEnabled?: boolean;
}

export interface NodesOverviewPayload {
  hubName: string;
  hubVersion: string;
  hosts: HostSummary[];
  gateway: NodesGatewayInfo;
  activeTokens: ActivePairingTokenSummary[];
}

export interface ProbeLayer {
  text: string;
  state: 'ok' | 'warn' | 'down';
}

export type TimeRange = '1h' | '24h' | '7d' | '30d';

export const TIME_RANGES: readonly TimeRange[] = ['1h', '24h', '7d', '30d'];

export interface ServiceBucketIncident {
  ts: number;
  status: 'warn' | 'down';
  summary: string;
  failedLayers: string[];
}

export interface ServiceBucket {
  startTs: number;
  endTs: number;
  status: 'up' | 'warn' | 'down' | 'empty';
  total: number;
  upCount: number;
  warnCount: number;
  downCount: number;
  uptimePct: number | null;
  avgLatencyMs: number;
  maxLatencyMs: number;
  incident?: ServiceBucketIncident;
}

export type ServiceGroup = 'host' | 'k8s' | 'monitor';

export interface ServiceStatus {
  id: string;
  badge: string;
  host: string;
  group: ServiceGroup;
  name: string;
  status: 'up' | 'warn' | 'down';
  latencyMs: number;
  summary: string;
  layers: ProbeLayer[];
  logService: string;
  source?: 'config' | 'dropin' | 'discovered';
  editable?: boolean;
  checkedAt: number;
  uptime24h: number;
  range?: TimeRange;
  uptimePct?: number;
  strip: Array<'up' | 'warn' | 'down' | 'empty'>;
  buckets?: ServiceBucket[];
}

export interface JsonAssertion {
  path: string;
  equals?: string;
  exists?: boolean;
  not_empty?: boolean;
}

export interface AtomicCheckDef {
  type: 'http' | 'tcp' | 'unix_socket' | 'process' | 'launchd' | 'docker' | 'k8s_pod';
  label?: string;
  severity?: 'critical' | 'warn';
  url?: string;
  expect_status?: number;
  assert_json?: JsonAssertion[];
  host?: string;
  port?: number;
  path?: string;
  http_path?: string;
  match?: string;
  exact?: boolean;
  launchd_label?: string;
  container?: string;
  namespace?: string;
  prefix?: string;
}

export interface ServiceDef {
  id: string;
  badge?: string;
  host?: string;
  group?: ServiceGroup;
  name: string;
  type?: string;
  checks?: AtomicCheckDef[];
  log_service?: string;
  force_direct_telegram?: boolean;
  _source?: 'config' | 'dropin' | 'discovered';
}

export interface DiscoveredCandidate {
  key: string;
  kind: 'port' | 'container' | 'launchagent';
  title: string;
  subtitle: string;
  alreadyMonitored: boolean;
  draft: ServiceDef;
}

export interface NodeOnboardingInfo {
  localHostName: string;
  hubIp: string;
  tailscaleIp: string;
  lanIp: string;
  beszelPublicKey: string;
  beszelAgentPort: number;
  victorialogsEndpoint: string;
  servicesDDir: string;
  hostLogDirConvention: string;
}

export interface LogHostStat {
  host: string;
  count: number;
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
  range: TimeRange;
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
    pressurePct: number | null;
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
    fanRpm: number | null;
    fanMaxRpm: number | null;
    sensors: Array<{ name: string; rawName: string; temp: number }>;
  };
  disk: {
    totalGb: number;
    usedGb: number;
    pct: number;
    readMb: number;
    writeMb: number;
    totalReadTb?: number;
    totalWriteTb?: number;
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

export interface BuildMetaInfo {
  version: string;
  tag: string;
  commit: string;
  builtAt: string;
  source: 'release-dist' | 'release-source' | 'local-build' | 'unknown';
}

export interface ReleaseInfoPayload {
  tag: string;
  version: string;
  name: string;
  publishedAt: string;
  htmlUrl: string;
  body: string;
  notes: string[];
  distAssetUrl: string | null;
  distAssetName: string | null;
  checksumAssetUrl: string | null;
  sourceTarballUrl: string;
}

export type UpdatePhase =
  | 'idle'
  | 'queued'
  | 'downloading'
  | 'preparing'
  | 'staging'
  | 'restarting'
  | 'completed'
  | 'rolled_back'
  | 'failed';

export interface UpdateJobStatePayload {
  jobId: string;
  phase: UpdatePhase;
  progress: number;
  fromVersion: string;
  targetVersion: string;
  targetTag: string;
  releaseUrl: string;
  method: 'release-dist' | 'release-source' | '';
  startedAt: string;
  updatedAt: string;
  completedAt?: string;
  newBuiltAt?: string;
  message: string;
  error?: string;
  logs: string[];
}

export interface NodeUpdateStatusPayload {
  nodeId: string;
  nodeName: string;
  status: string;
  agentVersion: string;
  rpcConnected: boolean;
  legacyNode?: boolean;
  job: UpdateJobStatePayload | null;
}

export interface VersionPayload {
  ok: boolean;
  checkedAt: string;
  cached: boolean;
  repo: string;
  releasesUrl: string;
  current: BuildMetaInfo;
  latest: ReleaseInfoPayload | null;
  updateAvailable: boolean;
  error?: string;
  job: UpdateJobStatePayload | null;
}

export interface VersionStreamPayload {
  boot: BuildMetaInfo;
  version: Omit<VersionPayload, 'job'> | null;
  job: UpdateJobStatePayload | null;
}

export interface NodesStreamPayload {
  hosts?: HostSummary[];
  event?: string;
  nodeId?: string;
  nodeName?: string;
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
