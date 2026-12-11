import crypto from 'node:crypto';
import path from 'node:path';
import readline from 'node:readline';
import type { Context } from 'hono';
import { getLocalHostName } from './beszel.js';
import { CONFIG_DIR, readEnvFile } from './env.js';
import { discoverLocalServices, getNodeOnboardingInfo } from './discovery.js';
import { queryLogs } from './logs.js';
import {
  addLogSource,
  callReadonlyNodeRpc,
  getAlertsOverview,
  getHostMetrics,
  getManagedHostsAsync,
  getServicesOverview,
  listLogHosts,
  listLogServices,
  listLogSources,
  listWorkloads,
  normalizeRange,
  removeLogSource,
  resolvePairedNodeAsync,
  runDoctor,
  safeId,
  setAlertRule,
  triageIncident,
  triggerTestAlert,
} from './ops.js';
import {
  deleteDropinService,
  loadServicesConfig,
  saveDropinService,
  testServiceDefinition,
  type ServiceDef,
} from './probes.js';
import { checkForUpdates } from './updater.js';
import { APP_VERSION, getBuildMeta } from './version.js';

export const MCP_SERVER_VERSION = APP_VERSION;
export type McpScope = 'admin' | 'readonly';

interface McpToolAnnotations {
  title: string;
  readOnlyHint: boolean;
  destructiveHint: boolean;
  idempotentHint: boolean;
  openWorldHint: boolean;
}

export interface McpToolDef {
  name: string;
  description: string;
  inputSchema: Record<string, any>;
  annotations: McpToolAnnotations;
}

export const MCP_TOOLS: McpToolDef[] = [
  {
    name: 'list_nodes',
    description:
      'List the central Hub Mac, all paired Mac Sub-Nodes (with hardware chip/RAM, online/offline status, agent version, and reverse-RPC state), and any optional legacy Beszel hosts.',
    inputSchema: { type: 'object', properties: {}, additionalProperties: false },
    annotations: {
      title: 'List Managed Hub & Paired Sub-Nodes',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'get_host_overview',
    description:
      'Get real-time hardware telemetry (CPU, load avg, unified memory & pressure, GPU, system/chip power, thermal sensors & fan, disk, network) and trend summary for a managed host over 1h, 24h, 7d, or 30d.',
    inputSchema: {
      type: 'object',
      properties: {
        host: { type: 'string', description: 'Optional host name or ID (defaults to local Mac).' },
        range: { type: 'string', enum: ['1h', '24h', '7d', '30d'], default: '1h' },
        include_series: { type: 'boolean', default: false, description: 'Include up to 24 downsampled trend points.' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'Get Host Hardware Overview',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'list_workloads',
    description:
      'List running Docker/Kubernetes containers and/or top host processes sorted by CPU or memory usage.',
    inputSchema: {
      type: 'object',
      properties: {
        host: { type: 'string', description: 'Optional host name or ID.' },
        kind: { type: 'string', enum: ['all', 'containers', 'processes'], default: 'all' },
        sort_by: { type: 'string', enum: ['cpu', 'memory'], default: 'cpu' },
        query: { type: 'string', description: 'Filter by name, image, command, or PID.' },
        limit: { type: 'number', default: 15, description: 'Max items per category (1-50).' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'List Containers & Top Processes',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'get_monitor_doctor',
    description:
      'Inspect mac-host-monitor installation health on the Hub (Node Gateway :8096, VictoriaLogs, Vector, paired nodes, optional Beszel) or on a paired Mac sub-node.',
    inputSchema: {
      type: 'object',
      properties: {
        host: { type: 'string', description: 'Optional paired Mac node name/ID (defaults to local Hub).' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'Run Monitor Doctor Self-Check',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'get_services_status',
    description:
      'Inspect live layered health probes plus historical uptime and degraded/down incident windows (with root-cause summaries and failed layers) over 1h, 24h, 7d, or 30d.',
    inputSchema: {
      type: 'object',
      properties: {
        host: {
          type: 'string',
          description: 'Optional host name/ID, or "all" to aggregate local Hub and all paired Mac sub-nodes.',
        },
        range: { type: 'string', enum: ['1h', '24h', '7d', '30d'], default: '24h' },
        incidents_only: {
          type: 'boolean',
          default: false,
          description: 'Return only services currently unhealthy or having warn/down incidents in the selected range.',
        },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'Get Core Services Status & SLA History',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'discover_services',
    description:
      'Scan the local Mac Hub or a paired Mac sub-node for listening TCP ports, running Docker/Kubernetes containers, and user LaunchAgents.',
    inputSchema: {
      type: 'object',
      properties: {
        host: { type: 'string', description: 'Optional paired Mac node name/ID (defaults to local Hub).' },
        kind: { type: 'string', enum: ['port', 'container', 'launchagent'] },
        unmonitored_only: { type: 'boolean', description: 'Return only candidates not yet monitored.' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'Discover Host Services',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'list_services',
    description: 'List all currently configured, drop-in, and auto-discovered service probe definitions for the Hub or a paired node.',
    inputSchema: {
      type: 'object',
      properties: {
        host: { type: 'string', description: 'Optional paired Mac node name/ID (defaults to local Hub).' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'List Service Definitions',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'test_service',
    description: 'Dry-run a composable service probe definition on the local Hub without writing it to disk.',
    inputSchema: {
      type: 'object',
      required: ['name', 'checks'],
      properties: {
        id: { type: 'string' },
        name: { type: 'string' },
        host: { type: 'string', description: 'Local Hub only; remote sub-node tests via MCP are disabled.' },
        group: { type: 'string', enum: ['host', 'k8s', 'monitor'] },
        checks: {
          type: 'array',
          description:
            'Composable atomic checks: http (with optional assert_json), tcp, unix_socket, process, launchd, docker, k8s_pod.',
          items: { type: 'object' },
        },
      },
    },
    annotations: {
      title: 'Test Service Probe (Dry Run)',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: true,
    },
  },
  {
    name: 'upsert_service',
    description:
      'Add or update a drop-in monitored service on the local Hub (~/.config/macmini-monitor/services.d/). Rejects remote paired node hosts (manage sub-nodes in the Hub Web UI or directly on the node).',
    inputSchema: {
      type: 'object',
      required: ['name', 'checks'],
      properties: {
        id: { type: 'string' },
        name: { type: 'string' },
        badge: { type: 'string' },
        group: { type: 'string', enum: ['host', 'k8s', 'monitor'] },
        host: { type: 'string', description: 'Local Hub only; paired sub-node writes are rejected.' },
        log_service: { type: 'string' },
        force_direct_telegram: { type: 'boolean' },
        checks: { type: 'array', items: { type: 'object' } },
        verify_before_save: { type: 'boolean', default: true },
        allow_unhealthy: { type: 'boolean', default: false },
      },
    },
    annotations: {
      title: 'Add or Update Monitored Service',
      readOnlyHint: false,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'remove_service',
    description: 'Remove a local Hub drop-in monitored service by id from ~/.config/macmini-monitor/services.d/. Rejects remote paired node hosts.',
    inputSchema: {
      type: 'object',
      required: ['id'],
      properties: {
        id: { type: 'string' },
        host: { type: 'string', description: 'Local Hub only; paired sub-node writes are rejected.' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'Remove Drop-In Monitored Service',
      readOnlyHint: false,
      destructiveHint: true,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'list_log_services',
    description:
      'List all hosts and service names currently ingested into local VictoriaLogs along with entry counts.',
    inputSchema: {
      type: 'object',
      properties: {
        since: { type: 'string', default: '24h', description: 'Lookback duration such as 1h, 6h, 24h, 7d.' },
        host: {
          type: 'string',
          description: 'Optional host name filter to scope listed services to a single Mac.',
        },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'List Indexed Log Services & Hosts',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'query_logs',
    description: 'Query recent logs from local VictoriaLogs by service, host, level, time window, and keyword/LogsQL.',
    inputSchema: {
      type: 'object',
      properties: {
        service: { type: 'string' },
        host: { type: 'string' },
        level: { type: 'string', enum: ['all', 'error', 'warn', 'info', 'debug'] },
        q: { type: 'string' },
        since: { type: 'string', description: 'Duration such as 15m, 1h, 6h, 24h, 7d' },
        limit: { type: 'number', description: 'Max entries (1-200)' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'Query VictoriaLogs',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'list_log_sources',
    description: 'List custom Vector drop-in log source YAML files under ~/.config/macmini-monitor/vector.d/ on the Hub or a paired node.',
    inputSchema: {
      type: 'object',
      properties: {
        host: { type: 'string', description: 'Optional paired Mac node name/ID (defaults to local Hub).' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'List Custom Vector Log Sources',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'manage_log_source',
    description:
      'Add or remove a custom local Hub log file glob under ~/.config/macmini-monitor/vector.d/. Rejects remote paired node hosts.',
    inputSchema: {
      type: 'object',
      required: ['action', 'service'],
      properties: {
        action: { type: 'string', enum: ['add', 'remove'] },
        host: { type: 'string', description: 'Local Hub only; paired sub-node writes are rejected.' },
        service: { type: 'string', description: 'Logical service name used in VictoriaLogs & alerts.' },
        path: { type: 'string', description: 'Required for action=add. File glob path, e.g. ~/logs/my-api/*.log' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'Add or Remove Vector Log Source',
      readOnlyHint: false,
      destructiveHint: true,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'get_alerts',
    description:
      'Inspect alert notification channels (redacted, no secrets), all alert rules & thresholds, and recent alert/recovery events.',
    inputSchema: {
      type: 'object',
      properties: {
        limit: { type: 'number', default: 20, description: 'Max recent events (1-100).' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'Get Alert Channels, Rules & Events',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'update_alert_rule',
    description: 'Update an alert rule (enable/disable, threshold value, or sustained duration in minutes).',
    inputSchema: {
      type: 'object',
      required: ['id'],
      properties: {
        id: {
          type: 'string',
          description: 'Rule ID (e.g. core_services, hermes_telegram, cpu_high, mem_high, temp_high, disk_high).',
        },
        enabled: { type: 'boolean' },
        threshold: { type: 'number' },
        duration_mins: { type: 'number' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'Update Alert Rule',
      readOnlyHint: false,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'send_test_alert',
    description: 'Send a test notification via primary Webhook (with Telegram fallback) or direct Telegram Bot API.',
    inputSchema: {
      type: 'object',
      properties: {
        mode: { type: 'string', enum: ['webhook', 'direct'], default: 'webhook' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'Send Test Alert Notification',
      readOnlyHint: false,
      destructiveHint: false,
      idempotentHint: false,
      openWorldHint: true,
    },
  },
  {
    name: 'triage_incident',
    description:
      'One-shot root-cause triage bundle: concurrently collects host hardware metrics, top CPU/memory containers & processes, service statuses & incidents, recent ERROR logs, and recent alerts.',
    inputSchema: {
      type: 'object',
      properties: {
        host: { type: 'string' },
        service: { type: 'string', description: 'Optional service id/name to focus probe history and ERROR logs on.' },
        since: { type: 'string', default: '1h', description: 'Lookback window such as 15m, 1h, 6h, 24h, 7d.' },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'One-Shot Incident Triage',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'get_onboarding_info',
    description:
      'Retrieve Hub pairing/gateway metadata (port 8096 URL, pairing API path), optional Beszel compatibility key, and VictoriaLogs push endpoint.',
    inputSchema: { type: 'object', properties: {}, additionalProperties: false },
    annotations: {
      title: 'Get Multi-Node Onboarding Info',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: false,
    },
  },
  {
    name: 'check_for_updates',
    description:
      'Check whether a newer official GitHub Release of Mac Host Monitor is available for the Hub and paired Mac sub-nodes, returning build metadata, latest release tag, release notes, and per-node versions.',
    inputSchema: {
      type: 'object',
      properties: {
        host: {
          type: 'string',
          description: 'Optional paired Mac node name/ID to run a live check on that node.',
        },
        include_nodes: {
          type: 'boolean',
          default: true,
          description: 'Include version comparison for paired sub-nodes against latest Release.',
        },
        force: {
          type: 'boolean',
          default: false,
          description: 'Bypass the 6-hour local cache and query GitHub Releases immediately.',
        },
      },
      additionalProperties: false,
    },
    annotations: {
      title: 'Check for Official Release Updates',
      readOnlyHint: true,
      destructiveHint: false,
      idempotentHint: true,
      openWorldHint: true,
    },
  },
];

const WRITE_TOOLS = new Set([
  'upsert_service',
  'add_service',
  'remove_service',
  'manage_log_source',
  'add_log_source',
  'update_alert_rule',
  'send_test_alert',
]);

// ==================== MCP PROMPTS ====================

const MCP_PROMPTS = [
  {
    name: 'daily-health-report',
    description: 'Generate a concise Mac host & core services health report (CPU, memory, thermals, disk, 24h SLA, recent alerts).',
    arguments: [
      { name: 'host', description: 'Optional host name (defaults to local Mac)', required: false },
      { name: 'range', description: 'Lookback range: 1h, 24h, 7d, or 30d (default 24h)', required: false },
    ],
  },
  {
    name: 'triage-service',
    description: 'Investigate why a service is degraded/down using layered probe history and VictoriaLogs ERROR entries without restarting user processes.',
    arguments: [
      { name: 'service', description: 'Service ID or name to investigate', required: true },
      { name: 'since', description: 'Lookback window (default 1h)', required: false },
    ],
  },
  {
    name: 'onboard-services',
    description: 'Scan the Mac for unmonitored ports, containers, and LaunchAgents, propose a curated checklist, and register user-approved items with live verification.',
    arguments: [
      { name: 'kind', description: 'Optional filter: port, container, or launchagent', required: false },
    ],
  },
];

function buildPromptMessages(name: string, args: Record<string, string> = {}) {
  if (name === 'daily-health-report') {
    const hostNote = args.host ? ` for host "${args.host}"` : '';
    const range = args.range || '24h';
    return {
      description: 'Daily host & service health report workflow',
      messages: [
        {
          role: 'user',
          content: {
            type: 'text',
            text: `Generate a concise health report${hostNote} covering the last ${range}. Call get_host_overview(range="${range}"), get_services_status(range="${range}"), and get_alerts(limit=15). Summarize: (1) CPU/memory pressure/peak temperature/disk capacity, (2) overall service availability & any degraded/down windows with root causes, (3) recent alerts. Flag only actionable anomalies.`,
          },
        },
      ],
    };
  }
  if (name === 'triage-service') {
    const svc = args.service || '';
    const since = args.since || '1h';
    return {
      description: 'Non-destructive service incident triage workflow',
      messages: [
        {
          role: 'user',
          content: {
            type: 'text',
            text: `Investigate service "${svc}" over the last ${since}. Start with triage_incident(service="${svc}", since="${since}"). If needed, refine with query_logs. Explain the failing check layer, exact incident timestamps, correlated ERROR log lines, and suggested remediation. Guardrail: DO NOT restart or kill any user business process without explicit approval.`,
          },
        },
      ],
    };
  }
  if (name === 'onboard-services') {
    const kindClause = args.kind ? ` (kind="${args.kind}")` : '';
    return {
      description: 'Interactive service discovery and onboarding workflow',
      messages: [
        {
          role: 'user',
          content: {
            type: 'text',
            text: `Call discover_services(unmonitored_only=true${kindClause ? `, kind="${args.kind}"` : ''}) and present a concise grouped list of discovered candidates. Ask the user which services are critical and should be monitored. Do NOT call upsert_service until the user confirms; when registering, keep verify_before_save=true.`,
          },
        },
      ],
    };
  }
  throw new Error(`Unknown prompt: ${name}`);
}

// ==================== MCP RESOURCES ====================

const MCP_RESOURCES = [
  {
    uri: 'monitor://nodes/list',
    name: 'Managed Hub & Paired Sub-Nodes',
    description: 'Hub Mac and all paired Mac sub-nodes with chip, memory, status, version, and RPC state.',
    mimeType: 'application/json',
  },
  {
    uri: 'monitor://host/overview',
    name: 'Host Hardware Overview',
    description: 'Current CPU, unified memory, GPU, power, thermals, disk, network, and 1h trend summary.',
    mimeType: 'application/json',
  },
  {
    uri: 'monitor://services/status',
    name: 'Core Services Status & 24h SLA',
    description: 'Live layered probe status and 24h availability/incidents for all monitored services.',
    mimeType: 'application/json',
  },
  {
    uri: 'monitor://alerts/recent',
    name: 'Alert Rules & Recent Events',
    description: 'Redacted alert channels, alert rules, and recent alert/recovery history.',
    mimeType: 'application/json',
  },
];

async function readMcpResource(uri: string, useCachedSnapshots: boolean) {
  let payload: unknown;
  if (uri === 'monitor://nodes/list') {
    const nodes = await getManagedHostsAsync();
    payload = {
      hubName: getLocalHostName(),
      hubVersion: getBuildMeta().tag,
      total: nodes.length,
      online: nodes.filter((n) => n.status === 'up').length,
      nodes,
    };
  } else if (uri === 'monitor://host/overview') {
    payload = await getHostMetrics({ range: '1h' });
  } else if (uri === 'monitor://services/status') {
    payload = await getServicesOverview({ range: '24h', useCachedSnapshots });
  } else if (uri === 'monitor://alerts/recent') {
    payload = await getAlertsOverview(20);
  } else {
    throw new Error(`Unknown resource URI: ${uri}`);
  }
  return {
    contents: [
      {
        uri,
        mimeType: 'application/json',
        text: JSON.stringify(payload, null, 2),
      },
    ],
  };
}

function assertLocalHostMutationOnly(hostArg: unknown, toolName: string): void {
  const h = String(hostArg || '').trim();
  if (!h) return;
  const lower = h.toLowerCase();
  const localLower = getLocalHostName().toLowerCase();
  if (lower === 'local' || lower === 'localhost' || lower === '127.0.0.1' || lower === localLower) {
    return;
  }
  const err = new Error(
    `Forbidden: MCP tool "${toolName}" only allows mutating the local Hub host (received host="${h}"). Manage paired sub-nodes via the Hub Web UI or directly on the node.`,
  );
  (err as any).rpcCode = -32003;
  throw err;
}

function compareSemverTag(cur?: string | null, target?: string | null): boolean {
  const parse = (s?: string | null) => {
    const m = String(s || '').trim().replace(/^v/i, '').match(/^(\d+)\.(\d+)\.(\d+)/);
    return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
  };
  const c = parse(cur);
  const t = parse(target);
  if (!c || !t) return false;
  for (let i = 0; i < 3; i++) {
    if (t[i] > c[i]) return true;
    if (t[i] < c[i]) return false;
  }
  return false;
}

// ==================== TOOL DISPATCH ====================

export async function handleMcpToolCall(
  name: string,
  args: Record<string, any> = {},
  opts: { scope?: McpScope; useCachedSnapshots?: boolean } = {},
) {
  const scope = opts.scope || 'admin';
  const useCachedSnapshots = Boolean(opts.useCachedSnapshots);

  if (scope === 'readonly' && WRITE_TOOLS.has(name)) {
    const err = new Error(`Forbidden: readonly MCP token cannot invoke write tool "${name}".`);
    (err as any).rpcCode = -32003;
    throw err;
  }

  switch (name) {
    case 'list_nodes': {
      const nodes = await getManagedHostsAsync();
      return {
        hubName: getLocalHostName(),
        hubVersion: getBuildMeta().tag,
        total: nodes.length,
        online: nodes.filter((n) => n.status === 'up').length,
        nodes,
      };
    }

    case 'get_host_overview':
      return getHostMetrics({
        host: args.host,
        range: normalizeRange(args.range || '1h'),
        includeSeries: Boolean(args.include_series),
      });

    case 'list_workloads':
      return listWorkloads({
        host: args.host,
        kind: args.kind || 'all',
        sortBy: args.sort_by || 'cpu',
        query: args.query,
        limit: args.limit,
      });

    case 'get_monitor_doctor': {
      const paired = await resolvePairedNodeAsync(args.host);
      if (paired) {
        return callReadonlyNodeRpc(paired.id, paired.name, 'get_doctor', {});
      }
      return runDoctor();
    }

    // Legacy compatibility alias
    case 'get_host_health': {
      const [doctor, services] = await Promise.all([
        runDoctor(),
        getServicesOverview({ host: args.host, range: '24h', useCachedSnapshots }),
      ]);
      return { doctor, services };
    }

    case 'get_services_status':
      return getServicesOverview({
        host: args.host,
        range: normalizeRange(args.range || '24h'),
        incidentsOnly: Boolean(args.incidents_only),
        useCachedSnapshots,
      });

    case 'discover_services': {
      const paired = await resolvePairedNodeAsync(args.host);
      const res = paired
        ? await callReadonlyNodeRpc<{ scannedAt: number; candidates: any[] }>(
            paired.id,
            paired.name,
            'discover_services',
            {},
          )
        : await discoverLocalServices();
      let candidates = Array.isArray(res?.candidates) ? res.candidates : [];
      if (args.kind) candidates = candidates.filter((c: any) => c.kind === args.kind);
      if (args.unmonitored_only) candidates = candidates.filter((c: any) => !c.alreadyMonitored);
      return {
        host: paired ? paired.name : getLocalHostName(),
        scannedAt: res?.scannedAt || Date.now(),
        total: candidates.length,
        candidates,
      };
    }

    case 'list_services': {
      const paired = await resolvePairedNodeAsync(args.host);
      if (paired) {
        const res = await callReadonlyNodeRpc<{ interval_seconds?: number; services?: any[] }>(
          paired.id,
          paired.name,
          'list_services',
          {},
        );
        return {
          host: paired.name,
          interval_seconds: res?.interval_seconds ?? 30,
          services: res?.services || [],
        };
      }
      const cfg = loadServicesConfig();
      return {
        host: getLocalHostName(),
        interval_seconds: cfg.interval_seconds,
        services: cfg.services.map(({ _sourceFile, ...rest }) => rest),
      };
    }

    case 'test_service': {
      assertLocalHostMutationOnly(args.host, name);
      const def: ServiceDef = {
        id: safeId(args.id || args.name || 'test'),
        name: String(args.name || 'Test Service'),
        group: args.group || 'host',
        type: 'composite',
        checks: Array.isArray(args.checks) ? args.checks : [],
      };
      return testServiceDefinition(def);
    }

    case 'upsert_service':
    case 'add_service': {
      assertLocalHostMutationOnly(args.host, name);
      const def: ServiceDef = {
        id: safeId(args.id || args.name),
        name: String(args.name || ''),
        badge: args.badge,
        group: args.group || 'host',
        host: 'local',
        type: 'composite',
        checks: Array.isArray(args.checks) ? args.checks : [],
        log_service: args.log_service || 'all',
        force_direct_telegram: Boolean(args.force_direct_telegram),
      };
      const verify = args.verify_before_save !== false;
      let probeResult: any = null;
      if (verify) {
        probeResult = await testServiceDefinition(def);
        if (probeResult.status === 'down' && !args.allow_unhealthy) {
          return {
            saved: false,
            reason: 'Probe returned down before saving. Pass allow_unhealthy=true to save anyway.',
            probeResult,
          };
        }
      }
      const saved = saveDropinService(def);
      return { saved: true, service: { ...saved, _sourceFile: undefined }, probeResult };
    }

    case 'remove_service':
      assertLocalHostMutationOnly(args.host, name);
      return deleteDropinService(String(args.id || ''));

    case 'list_log_services': {
      const since = String(args.since || '24h');
      const hostFilter = typeof args.host === 'string' && args.host.trim() ? args.host.trim() : undefined;
      const knownHosts = (await getManagedHostsAsync().catch(() => [])).map((h) => h.name);
      const [services, hosts] = await Promise.all([
        listLogServices(since, hostFilter),
        listLogHosts(since, knownHosts),
      ]);
      return { since, host: hostFilter || 'all', hosts, services };
    }

    case 'query_logs':
      return queryLogs({
        service: args.service,
        host: args.host,
        level: args.level,
        q: args.q,
        since: args.since || '1h',
        limit: Math.min(Number(args.limit || 50), 200),
      });

    case 'list_log_sources': {
      const paired = await resolvePairedNodeAsync(args.host);
      if (paired) {
        return callReadonlyNodeRpc(paired.id, paired.name, 'list_log_sources', {});
      }
      return { host: getLocalHostName(), sources: listLogSources() };
    }

    case 'manage_log_source': {
      assertLocalHostMutationOnly(args.host, name);
      const action = String(args.action || '');
      const service = String(args.service || '');
      if (action === 'add') {
        return addLogSource({ service, logPath: String(args.path || '') });
      }
      if (action === 'remove') {
        return removeLogSource(service);
      }
      throw new Error(`Invalid action "${action}": expected "add" or "remove"`);
    }

    // Legacy compatibility alias
    case 'add_log_source':
      assertLocalHostMutationOnly(args.host, name);
      return addLogSource({ service: String(args.service || ''), logPath: String(args.path || '') });

    case 'get_alerts':
      return getAlertsOverview(args.limit ? Number(args.limit) : 20);

    case 'update_alert_rule': {
      const id = String(args.id || '');
      const updated = setAlertRule(id, {
        enabled: typeof args.enabled === 'boolean' ? args.enabled : undefined,
        threshold: typeof args.threshold === 'number' ? args.threshold : undefined,
        duration_mins: typeof args.duration_mins === 'number' ? args.duration_mins : undefined,
      });
      if (!updated) throw new Error(`Alert rule not found: ${id}`);
      return { updated: true, rule: updated };
    }

    case 'send_test_alert': {
      const mode = args.mode === 'direct' ? 'direct' : 'webhook';
      return triggerTestAlert(mode);
    }

    case 'triage_incident':
      return triageIncident({
        host: args.host,
        service: args.service,
        since: args.since || '1h',
        useCachedSnapshots,
      });

    case 'get_onboarding_info':
      return getNodeOnboardingInfo();

    case 'check_for_updates': {
      const paired = await resolvePairedNodeAsync(args.host);
      if (paired) {
        return callReadonlyNodeRpc(paired.id, paired.name, 'check_updates', { force: Boolean(args.force) });
      }
      const hubCheck = await checkForUpdates({ force: Boolean(args.force) });
      if (args.include_nodes === false) {
        return hubCheck;
      }
      const hosts = await getManagedHostsAsync();
      const targetTag = hubCheck.latest?.tag || hubCheck.current.tag || getBuildMeta().tag;
      const nodes = hosts
        .filter((h) => h.source === 'paired')
        .map((n) => ({
          id: n.id,
          name: n.name,
          status: n.status,
          agentVersion: n.agentVersion || null,
          latestTag: targetTag,
          updateAvailable: compareSemverTag(n.agentVersion, targetTag),
        }));
      return { ...hubCheck, nodes };
    }

    default: {
      const err = new Error(`Unknown MCP tool: ${name}`);
      (err as any).rpcCode = -32601;
      throw err;
    }
  }
}

// ==================== SHARED JSON-RPC 2.0 HANDLER ====================

export async function processJsonRpcMessage(
  req: any,
  opts: { scope: McpScope; useCachedSnapshots?: boolean },
): Promise<Record<string, any> | null> {
  if (!req || typeof req !== 'object') {
    return { jsonrpc: '2.0', id: null, error: { code: -32600, message: 'Invalid Request' } };
  }
  const id = req.id;
  const method = req.method;

  // JSON-RPC notifications have no id and expect no response
  if (id === undefined || id === null) return null;

  try {
    if (method === 'initialize') {
      return {
        jsonrpc: '2.0',
        id,
        result: {
          protocolVersion: req.params?.protocolVersion || '2025-03-26',
          capabilities: { tools: {}, prompts: {}, resources: {} },
          serverInfo: { name: 'mac-host-monitor', version: MCP_SERVER_VERSION },
        },
      };
    }
    if (method === 'ping') {
      return { jsonrpc: '2.0', id, result: {} };
    }
    if (method === 'tools/list') {
      const tools =
        opts.scope === 'readonly'
          ? MCP_TOOLS.filter((t) => t.annotations.readOnlyHint)
          : MCP_TOOLS;
      return { jsonrpc: '2.0', id, result: { tools } };
    }
    if (method === 'tools/call') {
      const toolName = String(req.params?.name || '');
      const toolArgs = (req.params?.arguments && typeof req.params.arguments === 'object')
        ? req.params.arguments
        : {};
      const data = await handleMcpToolCall(toolName, toolArgs, opts);
      return {
        jsonrpc: '2.0',
        id,
        result: {
          content: [{ type: 'text', text: JSON.stringify(data, null, 2) }],
          isError: false,
        },
      };
    }
    if (method === 'prompts/list') {
      return { jsonrpc: '2.0', id, result: { prompts: MCP_PROMPTS } };
    }
    if (method === 'prompts/get') {
      const pName = String(req.params?.name || '');
      const pArgs = (req.params?.arguments && typeof req.params.arguments === 'object')
        ? req.params.arguments
        : {};
      return { jsonrpc: '2.0', id, result: buildPromptMessages(pName, pArgs) };
    }
    if (method === 'resources/list') {
      return { jsonrpc: '2.0', id, result: { resources: MCP_RESOURCES } };
    }
    if (method === 'resources/read') {
      const uri = String(req.params?.uri || '');
      const res = await readMcpResource(uri, Boolean(opts.useCachedSnapshots));
      return { jsonrpc: '2.0', id, result: res };
    }
    return {
      jsonrpc: '2.0',
      id,
      error: { code: -32601, message: `Method not found: ${method}` },
    };
  } catch (err: any) {
    const rpcCode = typeof err?.rpcCode === 'number' ? err.rpcCode : -32603;
    if (method === 'tools/call' && rpcCode === -32603) {
      return {
        jsonrpc: '2.0',
        id,
        result: {
          content: [{ type: 'text', text: JSON.stringify({ error: err?.message || String(err) }) }],
          isError: true,
        },
      };
    }
    return {
      jsonrpc: '2.0',
      id,
      error: { code: rpcCode, message: err?.message || String(err) },
    };
  }
}

// ==================== STDIO TRANSPORT (`mhm mcp`) ====================

export async function runMcpStdioServer() {
  const send = (msg: Record<string, any>) => {
    process.stdout.write(`${JSON.stringify(msg)}\n`);
  };

  const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
  for await (const line of rl) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    let req: any;
    try {
      req = JSON.parse(trimmed);
    } catch {
      continue;
    }
    const resp = await processJsonRpcMessage(req, { scope: 'admin', useCachedSnapshots: false });
    if (resp) send(resp);
  }
}

// ==================== OPTIONAL STREAMABLE HTTP TRANSPORT (`/mcp`) ====================

export interface McpHttpConfig {
  enabled: boolean;
  adminToken: string;
  readonlyToken: string;
  requireCfAccess: boolean;
}

const MCP_ENV_FILE = process.env.MCP_ENV_FILE || path.join(CONFIG_DIR, 'mcp.env');

export function loadMcpHttpConfig(): McpHttpConfig {
  const fileEnv = readEnvFile(MCP_ENV_FILE);
  const enabledRaw = (process.env.MCP_HTTP_ENABLED || fileEnv.MCP_HTTP_ENABLED || 'false').trim().toLowerCase();
  const adminToken = (process.env.MCP_API_TOKEN || fileEnv.MCP_API_TOKEN || '').trim();
  const readonlyToken = (process.env.MCP_READONLY_TOKEN || fileEnv.MCP_READONLY_TOKEN || '').trim();
  const requireCfAccess =
    (process.env.MCP_REQUIRE_CF_ACCESS || fileEnv.MCP_REQUIRE_CF_ACCESS || 'false').trim().toLowerCase() === 'true';

  return {
    enabled: enabledRaw === 'true' && Boolean(adminToken || readonlyToken),
    adminToken,
    readonlyToken,
    requireCfAccess,
  };
}

function safeTokenEqual(a: string, b: string): boolean {
  if (!a || !b) return false;
  const ba = Buffer.from(a, 'utf-8');
  const bb = Buffer.from(b, 'utf-8');
  if (ba.length !== bb.length) return false;
  return crypto.timingSafeEqual(ba, bb);
}

function authenticateMcpBearer(c: Context, cfg: McpHttpConfig): McpScope | null {
  const auth = (c.req.header('authorization') || '').trim();
  const m = auth.match(/^Bearer\s+(.+)$/i);
  if (!m) return null;
  const supplied = m[1].trim();
  if (cfg.adminToken && safeTokenEqual(supplied, cfg.adminToken)) return 'admin';
  if (cfg.readonlyToken && safeTokenEqual(supplied, cfg.readonlyToken)) return 'readonly';
  return null;
}

export async function handleHttpMcpPost(c: Context) {
  const cfg = loadMcpHttpConfig();
  if (!cfg.enabled) {
    return c.json(
      { error: 'Remote Streamable HTTP MCP is disabled. Enable it in ~/.config/macmini-monitor/mcp.env.' },
      404,
    );
  }

  const scope = authenticateMcpBearer(c, cfg);
  if (!scope) {
    c.header('WWW-Authenticate', 'Bearer realm="mac-host-monitor-mcp"');
    return c.json({ error: 'Unauthorized: valid Bearer token required for /mcp' }, 401);
  }

  let body: any;
  try {
    body = await c.req.json();
  } catch {
    return c.json(
      { jsonrpc: '2.0', id: null, error: { code: -32700, message: 'Parse error: invalid JSON' } },
      400,
    );
  }

  if (Array.isArray(body)) {
    const responses = (
      await Promise.all(body.map((item) => processJsonRpcMessage(item, { scope, useCachedSnapshots: true })))
    ).filter((r): r is Record<string, any> => r !== null);
    if (responses.length === 0) return c.body(null, 202);
    return c.json(responses, 200);
  }

  const resp = await processJsonRpcMessage(body, { scope, useCachedSnapshots: true });
  if (!resp) return c.body(null, 202);
  return c.json(resp, 200);
}
