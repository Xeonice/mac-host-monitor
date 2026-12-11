import fs from 'node:fs';
import path from 'node:path';
import yaml from 'js-yaml';
import { VECTOR_D_DIR, expandHome, loadNodeConfig } from './env.js';
import { discoverLocalServices, getNodeOnboardingInfo } from './discovery.js';
import { queryLogs } from './logs.js';
import { MCP_SERVER_VERSION, runMcpStdioServer } from './mcp.js';
import { joinHub, leaveHub, runNodeAgent } from './node-agent.js';
import { nodeRegistry, queryHubInternal } from './nodes.js';
import {
  addLogSource,
  getAlertsOverview,
  getHostMetrics,
  getServicesOverview,
  listLogHosts,
  listLogServices,
  listLogSources,
  listWorkloads,
  normalizeRange,
  removeLogSource,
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
  type AtomicCheckDef,
  type JsonAssertion,
  type ServiceDef,
} from './probes.js';
import { checkForUpdates, runAtomicUpdate } from './updater.js';
import { getBuildMeta } from './version.js';

const CLI_VERSION = MCP_SERVER_VERSION;

interface ParsedArgs {
  positionals: string[];
  flags: Record<string, string[]>;
  booleans: Set<string>;
}

function parseArgv(argv: string[]): ParsedArgs {
  const positionals: string[] = [];
  const flags: Record<string, string[]> = {};
  const booleans = new Set<string>();
  const booleanKeys = new Set([
    'json',
    'help',
    'h',
    'v',
    'test',
    'allow-unhealthy',
    'unmonitored-only',
    'incidents-only',
    'series',
    'direct',
    'force-direct-telegram',
    'exact',
    'no-reload',
    'check',
    'force',
    'run-job',
    'skip-restart',
    'keep-local-web',
    'skip-launchd',
  ]);

  for (let i = 0; i < argv.length; i++) {
    const tok = argv[i];
    if (tok === '--') {
      positionals.push(...argv.slice(i + 1));
      break;
    }
    if (tok.startsWith('--')) {
      const eq = tok.indexOf('=');
      if (eq !== -1) {
        const k = tok.slice(2, eq);
        const v = tok.slice(eq + 1);
        (flags[k] ||= []).push(v);
      } else {
        const k = tok.slice(2);
        if (booleanKeys.has(k) || i + 1 >= argv.length || argv[i + 1].startsWith('--')) {
          booleans.add(k);
        } else {
          (flags[k] ||= []).push(argv[++i]);
        }
      }
    } else if (tok === '-h') {
      booleans.add('help');
    } else if (tok === '-v') {
      booleans.add('version');
    } else {
      positionals.push(tok);
    }
  }
  return { positionals, flags, booleans };
}

function getFlag(parsed: ParsedArgs, key: string): string | undefined {
  const list = parsed.flags[key];
  return list && list.length ? list[list.length - 1] : undefined;
}

function getFlags(parsed: ParsedArgs, key: string): string[] {
  return parsed.flags[key] || [];
}

function parseAssertion(raw: string): JsonAssertion {
  const eq = raw.indexOf('=');
  if (eq === -1) {
    return { path: raw.trim(), not_empty: true };
  }
  const p = raw.slice(0, eq).trim();
  const valRaw = raw.slice(eq + 1).trim();
  let val: any = valRaw;
  if (valRaw === 'true') val = true;
  else if (valRaw === 'false') val = false;
  else if (/^-?\d+(\.\d+)?$/.test(valRaw)) val = Number(valRaw);
  return { path: p, equals: val };
}

function buildServiceFromFlags(parsed: ParsedArgs): ServiceDef {
  const fileFlag = getFlag(parsed, 'file');
  if (fileFlag) {
    const raw = fs.readFileSync(expandHome(fileFlag), 'utf-8');
    const obj = yaml.load(raw) as ServiceDef;
    if (!obj || typeof obj !== 'object') {
      throw new Error(`Invalid YAML definition in ${fileFlag}`);
    }
    return obj;
  }

  const severity = (getFlag(parsed, 'severity') === 'warn' ? 'warn' : 'critical') as 'critical' | 'warn';
  const assertions = getFlags(parsed, 'assert').map(parseAssertion);
  const checks: AtomicCheckDef[] = [];

  for (const url of getFlags(parsed, 'http')) {
    const check: AtomicCheckDef = {
      type: 'http',
      url,
      label: getFlag(parsed, 'label') || `HTTP ${url.replace(/^https?:\/\//, '').slice(0, 28)}`,
      severity,
    };
    const status = getFlag(parsed, 'expect-status');
    if (status && /^\d+$/.test(status)) check.expect_status = Number(status);
    if (assertions.length) check.assert_json = assertions;
    checks.push(check);
  }

  for (const tcpSpec of getFlags(parsed, 'tcp')) {
    let host = '127.0.0.1';
    let port = 0;
    if (tcpSpec.includes(':')) {
      const idx = tcpSpec.lastIndexOf(':');
      host = tcpSpec.slice(0, idx) || '127.0.0.1';
      port = Number(tcpSpec.slice(idx + 1));
    } else {
      port = Number(tcpSpec);
    }
    if (!port || Number.isNaN(port)) throw new Error(`Invalid --tcp target: ${tcpSpec}`);
    checks.push({
      type: 'tcp',
      host,
      port,
      label: `TCP :${port}`,
      severity,
    });
  }

  for (const sock of getFlags(parsed, 'unix-socket')) {
    checks.push({
      type: 'unix_socket',
      path: expandHome(sock),
      http_path: getFlag(parsed, 'socket-http-path') || undefined,
      label: `Socket ${path.basename(sock)}`,
      severity,
    });
  }

  for (const match of getFlags(parsed, 'process')) {
    checks.push({
      type: 'process',
      match,
      exact: parsed.booleans.has('exact'),
      label: `进程 ${match}`,
      severity,
    });
  }

  for (const label of getFlags(parsed, 'launchd')) {
    checks.push({
      type: 'launchd',
      launchd_label: label,
      label: `Launchd ${label.split('.').pop() || label}`,
      severity,
    });
  }

  for (const container of getFlags(parsed, 'docker')) {
    checks.push({
      type: 'docker',
      container,
      label: `Docker ${container}`,
      severity,
    });
  }

  for (const podSpec of getFlags(parsed, 'k8s-pod')) {
    const slash = podSpec.indexOf('/');
    const namespace = slash === -1 ? 'default' : podSpec.slice(0, slash);
    const prefix = slash === -1 ? podSpec : podSpec.slice(slash + 1);
    checks.push({
      type: 'k8s_pod',
      namespace,
      prefix,
      label: `Pod ${namespace}/${prefix}`,
      severity,
    });
  }

  const name = getFlag(parsed, 'name') || getFlag(parsed, 'id') || 'Custom Service';
  const id = safeId(getFlag(parsed, 'id') || name);
  const groupRaw = getFlag(parsed, 'group') || 'host';
  const group = (['host', 'k8s', 'monitor'].includes(groupRaw) ? groupRaw : 'host') as 'host' | 'k8s' | 'monitor';

  if (!checks.length) {
    throw new Error(
      '至少需要提供一个检查参数：--http <url> | --tcp <host:port> | --unix-socket <path> | --process <match> | --launchd <label> | --docker <name> | --k8s-pod <ns/prefix> 或 --file <yaml>',
    );
  }

  return {
    id,
    name,
    badge: getFlag(parsed, 'badge') || undefined,
    host: getFlag(parsed, 'host') || 'local',
    group,
    type: 'composite',
    checks,
    log_service: getFlag(parsed, 'log-service') || 'all',
    force_direct_telegram: parsed.booleans.has('force-direct-telegram'),
  };
}

function printHelp() {
  console.log(`Mac Host Monitor CLI (mhm v${CLI_VERSION})

Usage:
  mhm doctor [--json]                         检查依赖、LaunchAgents、Beszel 节点与本地健康
  mhm metrics [--host <名>] [--range 1h|24h|7d|30d] [--series] [--json]
                                              查看主机硬件实时指标（CPU/内存/GPU/功耗/温度/磁盘）与趋势摘要
  mhm top [--host <名>] [--kind containers|processes|all] [--sort cpu|memory] [--query <词>] [--limit 15] [--json]
                                              查看容器与宿主机高占用进程排行
  mhm status [--host <名>] [--range 1h|24h|7d|30d] [--incidents-only] [--json]
                                              实时探测所有服务并汇总指定时段的可用率与异常根因
  mhm triage [--host <名>] [--service <id>] [--since 1h|6h|24h|7d] [--json]
                                              一键综合排障（硬件 + Top 负载 + 异常服务 + ERROR 日志 + 近期告警）
  mhm discover [--kind port|container|launchagent] [--unmonitored-only] [--json]
                                              扫描本机端口、Docker/K8s 容器与 LaunchAgents
  mhm service list [--json]                   查看所有服务探测定义（config / dropin）
  mhm service test <flags | --file yaml> [--json]
                                              试跑组合探针（不写入磁盘）
  mhm service add --name <名称> [探针参数] [--test] [--json]
                                              新增/更新 services.d/ 监控项（推荐带 --test）
  mhm service remove <id> [--json]            删除 drop-in 监控项
  mhm log-services [--since 24h] [--json]     查看 VictoriaLogs 当前已采集的主机与服务列表
  mhm log-source list [--json]                查看 vector.d/ 自定义日志源
  mhm log-source add --service <名> --path <glob> [--json]
                                              新增日志采集源并自动校验重载 Vector
  mhm log-source remove <service> [--json]    移除自定义日志采集源
  mhm logs [--service <名>] [--host <主机>] [--level error|warn|info] [--since 1h] [--q <词>] [--limit 50] [--json]
                                              查询本机 VictoriaLogs 日志
  mhm alerts list [--limit 20] [--json]       查看告警通道状态（脱敏）、规则列表与近期告警事件
  mhm alerts rule-set <id> [--enabled true|false] [--threshold <数>] [--duration <分>] [--json]
                                              修改告警规则开关、阈值或持续分钟数
  mhm alerts test [--direct] [--json]         发送测试通知（默认主通道 Webhook+兜底，--direct 强制 Telegram 直发）
  mhm version [--json]                        查看当前运行版本、Release 标签与构建时间
  mhm update [--check] [--version <vX.Y.Z>] [--force] [--json]
                                              检查或升级至官方 GitHub Release（原子切换 + 失败自动恢复）
  mhm join --hub <URL> --token <CODE> [--name <名>] [--cf-client-id <id> --cf-client-secret <sec>] [--keep-local-web] [--json]
                                              将本台 Mac 配对并切换为轻量子节点（零监听端口）
  mhm leave [--json]                          解除子节点配对并停止 node-agent
  mhm nodes [--json]                          查看 Hub 与全部已配对子 Mac 节点状态
  mhm node-agent                              在前台运行子节点心跳与反向 RPC 守护进程
  mhm onboarding [--json]                     输出节点配对与可选 Beszel 兼容信息
  mhm mcp                                     以 stdio 模式运行本地 MCP Server（支持全集群只读巡检）

Probe Flags (可重复组合):
  --http <url>               HTTP/HTTPS 健康检查
  --assert <path=val|path>   JSON 路径断言（配合 --http 使用，可多次传入）
  --expect-status <code>     期望 HTTP 状态码（默认 2xx/3xx）
  --tcp <host:port|port>     TCP 端口连通性检查
  --unix-socket <path>       Unix Socket 检查
  --process <pattern>        宿主机进程匹配（可加 --exact）
  --launchd <label>          macOS LaunchAgent 状态检查
  --docker <container>       Docker 容器运行检查
  --k8s-pod <ns/prefix>      Kubernetes Pod Ready 检查
  --severity <critical|warn> 失败级别（默认 critical）
  --log-service <name>       关联日志服务名（查日志与故障附带报错）
  --group <host|k8s|monitor> 卡片分组（默认 host）
  --force-direct-telegram    强制 Telegram 直发告警
`);
}

function out(data: any, asJson: boolean, humanFormatter?: () => void) {
  if (asJson) {
    console.log(JSON.stringify(data, null, 2));
  } else if (humanFormatter) {
    humanFormatter();
  } else {
    console.log(JSON.stringify(data, null, 2));
  }
}

async function main() {
  const parsed = parseArgv(process.argv.slice(2));
  const asJson = parsed.booleans.has('json');
  const [cmd, sub, ...rest] = parsed.positionals;

  if (parsed.booleans.has('version') && !cmd) {
    console.log(CLI_VERSION);
    return;
  }
  if (!cmd || cmd === 'help' || parsed.booleans.has('help')) {
    printHelp();
    return;
  }

  if (cmd === 'mcp') {
    await runMcpStdioServer();
    return;
  }

  if (cmd === 'doctor') {
    const report = await runDoctor();
    out(report, asJson, () => {
      console.log(
        `Host: ${report.host} (${report.platform})  Role: ${report.role || 'hub'}  Version: v${report.version.version}  Status: ${report.ok ? 'OK' : 'ISSUES FOUND'}`,
      );
      if (report.role === 'node') {
        console.log(
          `Hub: ${report.hubUrl || '(unpaired)'}  Reachable: ${report.hubReachable ? 'YES' : 'NO'}  Docker Socket: ${report.dockerSocket || 'none'}`,
        );
      } else {
        const ep = report.endpoints;
        console.log(
          `Endpoints: web=${ep?.web?.ok ? 'UP' : 'DOWN'}  gateway(:${report.nodeGateway?.port ?? 8096})=${ep?.nodeGateway?.ok ? 'UP' : 'DOWN'}  victorialogs=${ep?.victorialogs?.ok ? 'UP' : 'DOWN'}  beszel=${ep?.beszel?.ok ? 'UP' : 'OFF (optional)'}`,
        );
        console.log(
          `Paired Nodes: ${report.pairedNodes?.online ?? 0}/${report.pairedNodes?.total ?? 0} online  Beszel Systems: ${report.beszelSystems ?? 0}  HTTP MCP: ${report.mcpHttpEnabled ? 'ON' : 'OFF'}  Docker Socket: ${report.dockerSocket || 'none'}`,
        );
      }
      for (const a of report.launchAgents) {
        console.log(`  [${a.loaded ? 'LOADED' : 'OFF   '}] ${a.label}${a.pid ? ` (PID ${a.pid})` : ''}`);
      }
      if (report.issues.length) {
        console.log('Issues:');
        for (const i of report.issues) console.log(`  - ${i}`);
      }
    });
    if (!report.ok) process.exitCode = 1;
    return;
  }

  if (cmd === 'metrics') {
    const range = normalizeRange(getFlag(parsed, 'range') || '1h');
    const data = await getHostMetrics({
      host: getFlag(parsed, 'host'),
      range,
      includeSeries: parsed.booleans.has('series'),
    });
    out(data, asJson, () => {
      const c = data.current;
      console.log(`Host: ${data.host.name} (${data.host.cores} cores, status=${data.host.status})`);
      console.log(
        `  CPU:     ${c.cpuPct}%  (Load: ${c.loadAvg.join(' / ')})  [${range} avg=${data.trend.avgCpuPct}% peak=${data.trend.peakCpuPct}%]`,
      );
      console.log(
        `  Memory:  ${c.memory.usedGb}/${c.memory.totalGb} GB (${c.memory.usedPct}%${c.memory.pressurePct !== null ? `, pressure ${c.memory.pressurePct}%` : ''})  Swap: ${c.memory.swapUsedGb}/${c.memory.swapTotalGb} GB`,
      );
      console.log(
        `  GPU/Pwr: GPU ${c.gpu.pct}%${c.power ? ` · Sys ${c.power.sysW} W (Chip ${c.power.chipW} W)` : ''}`,
      );
      console.log(
        `  Thermal: Peak ${c.thermal.maxTempC}°C${c.thermal.cpuTempC !== null ? ` (CPU ${c.thermal.cpuTempC}°C / GPU ${c.thermal.gpuTempC}°C)` : ''}${c.thermal.fanRpm !== null ? ` · Fan ${c.thermal.fanRpm} RPM` : ''}`,
      );
      console.log(
        `  Disk/IO: ${c.disk.usedGb}/${c.disk.totalGb} GB (${c.disk.usedPct}%) · R ${c.disk.readMBs} MB/s / W ${c.disk.writeMBs} MB/s`,
      );
      console.log(`  Network: ↓ ${c.network.inMBs} MB/s · ↑ ${c.network.outMBs} MB/s`);
    });
    return;
  }

  if (cmd === 'top') {
    const kindRaw = getFlag(parsed, 'kind') || 'all';
    const kind = (['all', 'containers', 'processes'].includes(kindRaw) ? kindRaw : 'all') as
      | 'all'
      | 'containers'
      | 'processes';
    const sortRaw = getFlag(parsed, 'sort') || 'cpu';
    const sortBy = (sortRaw === 'memory' || sortRaw === 'mem' ? 'memory' : 'cpu') as 'cpu' | 'memory';
    const data = await listWorkloads({
      host: getFlag(parsed, 'host'),
      kind,
      sortBy,
      query: getFlag(parsed, 'query') || getFlag(parsed, 'q'),
      limit: Number(getFlag(parsed, 'limit') || 15),
    });
    out(data, asJson, () => {
      console.log(`Host: ${data.host} (sorted by ${data.sortBy})`);
      if (data.containers) {
        console.log(`Containers (${data.containers.length}/${data.containersTotal}):`);
        for (const c of data.containers) {
          console.log(`  ${String(c.cpuPct).padStart(6)}% CPU  ${String(c.memoryMb).padStart(7)} MB  ${c.name} (${c.status})`);
        }
      }
      if (data.processes) {
        console.log(`Host Processes (${data.processes.length}/${data.processesTotal}):`);
        for (const p of data.processes) {
          console.log(
            `  PID ${String(p.pid).padStart(6)}  ${String(p.cpu).padStart(5)}% CPU  ${String(p.rssMb).padStart(6)} MB  ${p.name}`,
          );
        }
      }
    });
    return;
  }

  if (cmd === 'status') {
    const range = normalizeRange(getFlag(parsed, 'range') || '24h');
    const data = await getServicesOverview({
      host: getFlag(parsed, 'host'),
      range,
      incidentsOnly: parsed.booleans.has('incidents-only'),
    });
    out(data, asJson, () => {
      const sm = data.summary;
      console.log(
        `Services (${range}): ${sm.up}/${sm.total} UP (warn=${sm.warn}, down=${sm.down}, withIncidents=${sm.withIncidentsInRange})`,
      );
      for (const s of data.services) {
        const icon = s.status === 'up' ? 'OK  ' : s.status === 'warn' ? 'WARN' : 'DOWN';
        console.log(
          `  [${icon}] ${s.name} (${s.id}, ${s.source}) — ${s.summary} · ${range} ${s.uptimePct}%${s.incidents.length ? ` (${s.incidents.length} incident window(s))` : ''}`,
        );
      }
    });
    if (data.summary.down > 0) process.exitCode = 1;
    return;
  }

  if (cmd === 'triage') {
    const data = await triageIncident({
      host: getFlag(parsed, 'host'),
      service: getFlag(parsed, 'service'),
      since: getFlag(parsed, 'since') || '1h',
    });
    out(data, asJson, () => {
      console.log(`Triage Report — ${data.host} (last ${data.since})`);
      console.log('Findings:');
      for (const f of data.findings) console.log(`  - ${f}`);
      console.log(
        `Hardware: CPU ${data.hardware.current.cpuPct}% · Mem ${data.hardware.current.memory.usedPct}% · Peak ${data.hardware.current.thermal.maxTempC}°C · Disk ${data.hardware.current.disk.usedPct}%`,
      );
      console.log(
        `Services: ${data.servicesSummary.up}/${data.servicesSummary.total} UP · Error Logs (${data.recentErrorLogs.serviceFilter}): ${data.recentErrorLogs.count}`,
      );
    });
    return;
  }

  if (cmd === 'discover') {
    const res = await discoverLocalServices();
    const kind = getFlag(parsed, 'kind');
    let items = res.candidates;
    if (kind) items = items.filter((c) => c.kind === kind);
    if (parsed.booleans.has('unmonitored-only')) items = items.filter((c) => !c.alreadyMonitored);
    out({ scannedAt: res.scannedAt, total: items.length, candidates: items }, asJson, () => {
      console.log(`Discovered ${items.length} candidates:`);
      for (const c of items) {
        const tag = c.alreadyMonitored ? '[monitored]' : '[new]      ';
        console.log(`  ${tag} (${c.kind.padEnd(11)}) ${c.title} — ${c.subtitle}`);
      }
    });
    return;
  }

  if (cmd === 'service') {
    if (sub === 'list' || !sub) {
      const cfg = loadServicesConfig();
      const list = cfg.services.map(({ _sourceFile, ...rest }) => rest);
      out({ total: list.length, services: list }, asJson, () => {
        for (const s of list) {
          console.log(`  ${s.id.padEnd(26)} [${(s._source || 'config').padEnd(6)}] ${s.name} (${s.group || 'host'})`);
        }
      });
      return;
    }

    if (sub === 'test') {
      const def = buildServiceFromFlags(parsed);
      const result = await testServiceDefinition(def);
      out({ definition: def, result }, asJson, () => {
        console.log(`[${result.status.toUpperCase()}] ${def.name} — ${result.summary} (${result.latencyMs} ms)`);
        for (const l of result.layers) console.log(`  - (${l.state}) ${l.text}`);
      });
      if (result.status === 'down') process.exitCode = 2;
      return;
    }

    if (sub === 'add') {
      const def = buildServiceFromFlags(parsed);
      let probeResult: any = null;
      if (parsed.booleans.has('test')) {
        probeResult = await testServiceDefinition(def);
        if (probeResult.status === 'down' && !parsed.booleans.has('allow-unhealthy')) {
          out(
            {
              saved: false,
              error: 'Probe failed before saving (use --allow-unhealthy to persist anyway)',
              definition: def,
              probeResult,
            },
            asJson,
            () => {
              console.error(`[FAIL] 探测未通过，未写入配置：${probeResult.summary}`);
              for (const l of probeResult.layers) console.error(`  - (${l.state}) ${l.text}`);
            },
          );
          process.exitCode = 2;
          return;
        }
      }
      const saved = saveDropinService(def);
      out({ saved: true, service: { ...saved, _sourceFile: undefined }, file: saved._sourceFile, probeResult }, asJson, () => {
        console.log(`[OK] 已写入 ${saved._sourceFile}（30 秒内热生效）`);
        if (probeResult) console.log(`     探测结果：${probeResult.status.toUpperCase()} · ${probeResult.summary}`);
      });
      return;
    }

    if (sub === 'remove' || sub === 'rm' || sub === 'delete') {
      const targetId = rest[0] || getFlag(parsed, 'id');
      if (!targetId) throw new Error('请指定要删除的服务 id：mhm service remove <id>');
      const res = deleteDropinService(targetId);
      out(res, asJson, () => {
        if (res.deleted) console.log(`[OK] 已移除 ${res.file}`);
        else console.error(`未找到可删除的 drop-in 服务：${targetId}`);
      });
      if (!res.deleted) process.exitCode = 1;
      return;
    }

    throw new Error(`未知 service 子命令：${sub}`);
  }

  if (cmd === 'log-services') {
    const since = getFlag(parsed, 'since') || '24h';
    const host = getFlag(parsed, 'host');
    const [services, hosts] = await Promise.all([listLogServices(since, host), listLogHosts(since)]);
    out({ since, host: host || 'all', hosts, services }, asJson, () => {
      console.log(`Indexed Log Hosts (${since}): ${hosts.map((h) => `${h.host}(${h.count})`).join(', ') || 'none'}`);
      console.log(`Indexed Log Services (${services.length}):`);
      for (const s of services) {
        console.log(`  [${s.source_type.padEnd(4)}] ${s.service.padEnd(32)} ${s.count}`);
      }
    });
    return;
  }

  if (cmd === 'log-source') {
    if (sub === 'list' || !sub) {
      const [dropins, activeServices, hosts] = await Promise.all([
        Promise.resolve(listLogSources()),
        listLogServices('24h'),
        listLogHosts('24h'),
      ]);
      out({ dropins, activeServices, hosts }, asJson, () => {
        console.log(`Vector drop-ins (${dropins.length}):`);
        for (const d of dropins) console.log(`  - ${d.file}: ${d.paths.join(', ')}`);
        console.log(`Active log services (24h): ${activeServices.length}`);
      });
      return;
    }

    if (sub === 'add') {
      const service = getFlag(parsed, 'service');
      const logPath = getFlag(parsed, 'path');
      if (!service || !logPath) {
        throw new Error('用法：mhm log-source add --service <服务名> --path "<日志路径或glob>"');
      }
      const res = await addLogSource({
        service,
        logPath,
        reload: !parsed.booleans.has('no-reload'),
      });
      out(res, asJson, () => {
        console.log(`[OK] 已添加日志源 ${res.service} -> ${res.path} (${res.file}, vector reloaded=${res.reloaded})`);
      });
      return;
    }

    if (sub === 'remove' || sub === 'rm') {
      const service = rest[0] || getFlag(parsed, 'service');
      if (!service) throw new Error('用法：mhm log-source remove <服务名>');
      const res = await removeLogSource(service, !parsed.booleans.has('no-reload'));
      out(res, asJson, () => {
        if (res.deleted) console.log(`[OK] 已移除日志源 ${res.file} (vector reloaded=${res.reloaded})`);
        else console.error(`未找到日志源：${service}`);
      });
      if (!res.deleted) process.exitCode = 1;
      return;
    }

    throw new Error(`未知 log-source 子命令：${sub}`);
  }

  if (cmd === 'logs') {
    const res = await queryLogs({
      service: getFlag(parsed, 'service'),
      host: getFlag(parsed, 'host'),
      level: getFlag(parsed, 'level'),
      q: getFlag(parsed, 'q'),
      since: getFlag(parsed, 'since') || '1h',
      limit: Number(getFlag(parsed, 'limit') || 50),
    });
    out(res, asJson, () => {
      console.log(`Query: ${res.query} (${res.entries.length} entries)`);
      for (const e of res.entries) {
        console.log(`${e.ts.slice(11, 19)} [${e.level.toUpperCase().padEnd(5)}] ${e.service}: ${e.msg.slice(0, 200)}`);
      }
    });
    return;
  }

  if (cmd === 'alerts') {
    if (!sub || sub === 'list') {
      const limit = Number(getFlag(parsed, 'limit') || 20);
      const data = await getAlertsOverview(limit);
      out(data, asJson, () => {
        console.log(
          `Channels: Webhook=${data.channels.webhook.configured ? (data.channels.webhook.healthy ? 'ONLINE' : 'UNREACHABLE') : 'OFF'}  TelegramDirect=${data.channels.telegramDirect.configured ? `READY (${data.channels.telegramDirect.chatIdMasked})` : 'OFF'}`,
        );
        console.log(`Alert Rules (${data.rules.length}):`);
        for (const r of data.rules) {
          console.log(
            `  [${r.enabled ? 'ON ' : 'OFF'}] ${r.id.padEnd(18)} ${r.name} (threshold=${r.threshold}, duration=${r.duration_mins}m)`,
          );
        }
        console.log(`Recent Events (${data.events.length}):`);
        for (const e of data.events.slice(0, 10)) {
          console.log(`  ${e.ts.slice(0, 19)} [${e.severity.toUpperCase()}] ${e.title} (${e.channel})`);
        }
      });
      return;
    }

    if (sub === 'rule-set') {
      const id = rest[0] || getFlag(parsed, 'id');
      if (!id) {
        throw new Error('用法：mhm alerts rule-set <id> [--enabled true|false] [--threshold <数>] [--duration <分>]');
      }
      const enabledStr = getFlag(parsed, 'enabled');
      const thresholdStr = getFlag(parsed, 'threshold');
      const durationStr = getFlag(parsed, 'duration');
      const patch: { enabled?: boolean; threshold?: number; duration_mins?: number } = {};
      if (enabledStr !== undefined) patch.enabled = enabledStr === 'true' || enabledStr === '1';
      if (thresholdStr !== undefined && !Number.isNaN(Number(thresholdStr))) patch.threshold = Number(thresholdStr);
      if (durationStr !== undefined && !Number.isNaN(Number(durationStr))) patch.duration_mins = Number(durationStr);
      const updated = setAlertRule(id, patch);
      if (!updated) throw new Error(`未找到告警规则：${id}`);
      out({ updated: true, rule: updated }, asJson, () => {
        console.log(
          `[OK] 规则已更新：${updated.id} (enabled=${updated.enabled}, threshold=${updated.threshold}, duration=${updated.duration_mins}m)`,
        );
      });
      return;
    }

    if (sub === 'test') {
      const mode = parsed.booleans.has('direct') ? 'direct' : 'webhook';
      const res = await triggerTestAlert(mode);
      out(res, asJson, () => {
        console.log(
          res.delivered
            ? `[OK] 测试通知已送达（通道：${res.channel}）`
            : `[FAIL] 测试通知发送失败（尝试通道：${res.channel}）`,
        );
      });
      if (!res.delivered) process.exitCode = 1;
      return;
    }

    throw new Error(`未知 alerts 子命令：${sub}（支持 list | rule-set | test）`);
  }

  if (cmd === 'version') {
    const meta = getBuildMeta();
    out(meta, asJson, () => {
      console.log(`Mac Host Monitor v${meta.version} (${meta.tag}, commit=${meta.commit}, source=${meta.source})`);
      if (meta.builtAt) console.log(`Built At: ${meta.builtAt}`);
    });
    return;
  }

  if (cmd === 'update') {
    const checkOnly = parsed.booleans.has('check');
    const force = parsed.booleans.has('force');
    const runJob = parsed.booleans.has('run-job');
    const skipRestart = parsed.booleans.has('skip-restart');
    const targetVersion = getFlag(parsed, 'version') || (sub && !sub.startsWith('-') ? sub : undefined);
    const jobId = getFlag(parsed, 'job-id');
    const localTarball = getFlag(parsed, 'local-tarball');

    if (checkOnly) {
      const res = await checkForUpdates({ force: true });
      out(res, asJson, () => {
        console.log(`Current: v${res.current.version} (${res.current.source}${res.current.builtAt ? `, ${res.current.builtAt}` : ''})`);
        if (!res.ok) {
          console.log(`Check failed: ${res.error}`);
        } else if (!res.latest) {
          console.log('Latest Release: none published yet');
        } else if (res.updateAvailable) {
          console.log(`Update Available: ${res.latest.tag} (${res.latest.publishedAt.slice(0, 10) || 'latest'})`);
          console.log(`Release URL: ${res.latest.htmlUrl}`);
          if (res.latest.notes.length) {
            console.log('Highlights:');
            for (const line of res.latest.notes) console.log(`  - ${line}`);
          }
          console.log('\nRun `mhm update` to upgrade.');
        } else {
          console.log(`Latest Release: ${res.latest.tag} — already up to date.`);
        }
      });
      if (!res.ok) process.exitCode = 1;
      return;
    }

    const result = await runAtomicUpdate({
      targetVersion,
      jobId,
      force,
      localDistTarball: localTarball,
      skipRestart,
      onProgress:
        !asJson && !runJob
          ? (st) => {
              const lastLog = st.logs[st.logs.length - 1] || st.message;
              console.log(`[${String(st.progress).padStart(3)}%] (${st.phase}) ${lastLog}`);
            }
          : undefined,
    });

    if (runJob) {
      // Background LaunchAgent job exits 0 so launchd does not treat handled errors as crashes
      console.log(JSON.stringify(result));
      return;
    }

    out(result, asJson, () => {
      if (result.phase === 'completed') {
        console.log(`[OK] ${result.message}`);
      } else {
        console.error(`[FAIL] ${result.message}`);
        if (result.error) console.error(`Detail: ${result.error}`);
      }
    });
    if (result.phase !== 'completed') process.exitCode = 1;
    return;
  }

  if (cmd === 'join') {
    const hubUrl = getFlag(parsed, 'hub') || '';
    const token = getFlag(parsed, 'token') || '';
    const res = await joinHub({
      hubUrl,
      token,
      name: getFlag(parsed, 'name'),
      cfClientId: getFlag(parsed, 'cf-client-id'),
      cfClientSecret: getFlag(parsed, 'cf-client-secret'),
      keepLocalWeb: parsed.booleans.has('keep-local-web'),
      skipLaunchd: parsed.booleans.has('skip-launchd'),
    });
    out(res, asJson, () => {
      console.log(`[OK] 已配对至 Hub (${res.hubName || res.hubUrl})`);
      console.log(`  Node:   ${res.nodeName} (id=${res.nodeId})`);
      console.log(`  Config: ${res.nodeEnvFile}`);
      if (res.nodePlist) console.log(`  Agent:  local.monitor.node (${res.nodePlist})`);
      if (res.vectorConfigured) console.log('  Vector: 已配置转发日志至 Hub (/api/node/logs/ingest)');
    });
    return;
  }

  if (cmd === 'leave') {
    const res = await leaveHub({ skipLaunchd: parsed.booleans.has('skip-launchd') });
    out(res, asJson, () => {
      console.log(res.previousNode ? `[OK] 已取消节点配对：${res.previousNode}` : '[OK] 本机当前未处于子节点模式');
    });
    return;
  }

  if (cmd === 'node-agent') {
    await runNodeAgent();
    return;
  }

  if (cmd === 'nodes') {
    const nodeCfg = loadNodeConfig();
    if (nodeCfg) {
      out({ role: 'node', hubUrl: nodeCfg.hubUrl, nodeId: nodeCfg.nodeId, nodeName: nodeCfg.nodeName }, asJson, () => {
        console.log(`当前机器运行在子 Node 模式：${nodeCfg.nodeName} -> Hub ${nodeCfg.hubUrl}`);
      });
      return;
    }
    const live = await queryHubInternal<{ hosts: any[] }>('/api/internal/nodes');
    const hosts = live?.hosts || nodeRegistry.listManagedHosts();
    out({ role: 'hub', total: hosts.length, hosts }, asJson, () => {
      console.log(`Managed Nodes (${hosts.length}):`);
      for (const h of hosts) {
        console.log(
          `  [${(h.status || 'up').toUpperCase().padEnd(4)}] ${h.name} (${h.role}) · ${h.chip || 'Mac'}${h.memoryGb ? ` ${h.memoryGb}GB` : ''} · ${h.agentVersion || '-'} · ${h.host}`,
        );
      }
    });
    return;
  }

  if (cmd === 'onboarding') {
    const info = await getNodeOnboardingInfo();
    out({ ...info, vectorDDir: VECTOR_D_DIR }, asJson, () => {
      console.log(`Hub Host: ${info.localHostName}  Recommended IP: ${info.hubIp}`);
      console.log(`Beszel Port: ${info.beszelAgentPort}  VictoriaLogs: ${info.victorialogsEndpoint}`);
      console.log(`Beszel Public Key: ${info.beszelPublicKey || '(not initialized yet)'}`);
      console.log(`services.d: ${info.servicesDDir}`);
      console.log(`vector.d:   ${VECTOR_D_DIR}`);
    });
    return;
  }

  throw new Error(`未知命令：${cmd}（运行 mhm --help 查看用法）`);
}

main().catch((err) => {
  const wantsJson = process.argv.includes('--json');
  if (wantsJson) {
    console.log(JSON.stringify({ ok: false, error: err?.message || String(err) }));
  } else {
    console.error(`Error: ${err?.message || String(err)}`);
  }
  process.exit(1);
});
