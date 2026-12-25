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

export interface VectorSinkSyncError {
  file: string;
  error: string;
}

export interface RotateNodeTokenResponse {
  nodeId: string;
  nodeName: string;
  rotated: boolean;
  pushedLive: boolean;
  vectorErrors?: VectorSinkSyncError[];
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

export type ServiceConfigIssueCode =
  | 'read_failed'
  | 'parse_failed'
  | 'invalid_service'
  | 'duplicate_id';

export interface ServiceConfigIssue {
  host: string;
  file: string;
  code: ServiceConfigIssueCode;
  serviceId: string | null;
  detail: string;
  usingLastGood: boolean;
}

export interface ServicesResponse {
  checkedAt: number;
  range: TimeRange;
  intervalSeconds: number | null;
  configIssues: ServiceConfigIssue[];
  services: ServiceStatus[];
}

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
  uptime24h: number | null;
  range?: TimeRange;
  uptimePct?: number | null;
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
  cpu: number | null;
  mem: number | null;
  memPressure?: number | null;
  gpu: number | null;
  temp: number | null;
  cpuTemp?: number | null;
  gpuTemp?: number | null;
  sysPower?: number | null;
  diskMb: number | null;
  diskReadMb?: number | null;
  diskWriteMb?: number | null;
  netInMb: number | null;
  netOutMb: number | null;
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
    uptimeSec: number | null;
  };
  cpu: {
    pct: number | null;
    breakdown: { user: number; system: number; idle: number } | null;
    loadAvg: [number, number, number] | null;
    pFreqMhz: number | null;
    sFreqMhz: number | null;
    powerW: number | null;
    activeRatioPct: number | null;
    cores: Array<{ label: string; pct: number; tier: 'P' | 'S' }>;
  };
  memory: {
    totalGb: number | null;
    usedGb: number | null;
    pct: number | null;
    pressurePct: number | null;
    pressureLevel: number | null;
    swapTotalGb: number | null;
    swapUsedGb: number | null;
    powerW: number | null;
    breakdown: { appGb: number; wiredGb: number; compressedGb: number; cachedGb: number; freeGb: number } | null;
  };
  gpu: {
    name: string;
    pct: number | null;
    freqMhz: number | null;
    memUsedGb: number | null;
    memAllocGb: number | null;
    powerW: number | null;
  };
  power: {
    sysW: number | null;
    chipW: number | null;
    dcInW: number | null;
    cpuW: number | null;
    gpuW: number | null;
    aneW: number | null;
    ramDcsW: number | null;
  };
  thermal: {
    cpuAvg: number | null;
    gpuAvg: number | null;
    maxTemp: number | null;
    fanRpm: number | null;
    fanMaxRpm: number | null;
    sensors: Array<{ name: string; rawName: string; temp: number }>;
  };
  disk: {
    totalGb: number | null;
    usedGb: number | null;
    pct: number | null;
    readMb: number | null;
    writeMb: number | null;
    totalReadTb?: number;
    totalWriteTb?: number;
  };
  network: {
    inMb: number | null;
    outMb: number | null;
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
  cpu: number | null;
  memory: number | null;
  net: number | null;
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
