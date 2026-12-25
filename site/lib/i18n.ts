export type Locale = 'zh' | 'en' | 'ja';
export type ProbeType = 'http' | 'tcp' | 'docker' | 'launchd' | 'k8s_pod';

export const SITE_URL = 'https://hostmonitor.douglasdong.com';
export const REPO_URL = 'https://github.com/Xeonice/mac-host-monitor';

export interface SiteCopy {
  htmlLang: string;
  nav: {
    features: string;
    agent: string;
    scale: string;
    github: string;
    light: string;
    dark: string;
  };
  hero: {
    h1a: string;
    h1b: string;
    sub: string;
    ctaPrimary: string;
    ctaSecondary: string;
    tabAgent: string;
    tabHub: string;
    tabNode: string;
    tabSkill: string;
    agentPrompt: string;
    copy: string;
    copied: string;
  };
  act2: {
    h2Line1: string;
    h2Line2: string;
    lead: string;
    specs: Array<{ val: string; lbl: string }>;
    tiles: Array<{ title: string; desc: string }>;
  };
  act3: {
    h2: string;
    lead: string;
    steps: Array<{ num: string; title: string; desc: string; cmd: string }>;
    builderTitle: string;
    presets: Record<ProbeType, string>;
    fName: string;
    fType: string;
    fTarget: string;
    fAssert: string;
    fLog: string;
    outAgent: string;
    outCli: string;
    outYaml: string;
    simBtn: string;
    simIdle: string;
    simRunning: (id: string) => string;
    agentSentence: (id: string, tp: ProbeType, tg: string, as: string, lg: string) => string;
  };
  act4: {
    h2: string;
    cols: Array<{ title: string; desc: string; code: string }>;
    mcpOpen: string;
    mcpClose: string;
    license: string;
  };
  app: {
    managedHosts: string;
    addNode: string;
    views: string;
    navPerf: string;
    navServices: string;
    navContainers: string;
    navLogs: string;
    navAlerts: string;
    perfShort: string;
    servicesShort: string;
    containersShort: string;
    logsShort: string;
    alertsShort: string;
    switchHost: string;
    light: string;
    dark: string;
    nodeModalTitle: string;
    nodeModalDesc: string;
    nodeModalCopy: string;
    nodeModalClose: string;
    nodeModalCopied: string;
    nodeTabPair: string;
    nodeTabNodes: (n: number) => string;
    nodeCodeLabel: string;
    nodeCodeHint: string;
    nodeWaiting: string;
    nodeCmdFresh: string;
    nodeCmdJoin: string;
    nodeHubBadge: string;
    nodeCurrentHub: string;
    nodeUpdateBtn: string;
    nodeUpdatingBtn: string;
    nodeOutboundHint: string;
    nodeUpdatedToast: (name: string) => string;
    perf: {
      title: string;
      unifiedMem: string;
      uptimePrefix: string;
      live2s: string;
      ranges: Record<'1h' | '24h' | '7d' | '30d', string>;
      cpuKicker: string;
      user: string;
      sys: string;
      coresTitle: string;
      loadAvg: string;
      cpuPower: string;
      activeRatio: string;
      idle: string;
      memKicker: string;
      pressure: string;
      pressureNormal: string;
      app: string;
      wired: string;
      compressed: string;
      cached: string;
      usedPct: string;
      avail: string;
      memPower: string;
      gpuKicker: (chip: string) => string;
      sysPower: string;
      vram: string;
      socPower: string;
      dcIn: string;
      gpuPower: string;
      anePower: string;
      ramDcs: string;
      thermalKicker: string;
      cpuAvg: string;
      peak: string;
      fan: string;
      svcAllUp: string;
      uptime24h: string;
      viewAllSvcs: string;
    };
    services: {
      title: string;
      sub: (ts: string) => string;
      all: string;
      host: string;
      k8s: string;
      monitor: string;
      scan: string;
      add: string;
      probeNow: string;
      groups: { host: string; k8s: string; monitor: string };
      statusUp: string;
      statusWarn: string;
      statusDown: string;
      now: string;
      tipUptime: string;
      tipProbes: string;
      tipLatency: string;
      tipAllOk: (n: number) => string;
      tipProbeBreakdown: (total: number, up: number, warn: number, down: number) => string;
      tipLatencyVal: (avg: number, max: number) => string;
      tipIncidentTitle: string;
      sampleIncHermes: string;
      sampleIncSandbox: string;
      viewLogs: string;
      toastProbed: string;
      toastScanned: string;
    };
    containers: {
      title: string;
      sub: string;
      tabC: string;
      tabP: string;
      search: string;
      sortLabel: string;
      unsorted: string;
      addSort: string;
      clear: string;
      hint: string;
      desc: string;
      asc: string;
      colContainer: string;
      colCategory: string;
      colStatus: string;
      colCpu: string;
      colMemory: string;
      colLogs: string;
      colPid: string;
      colProc: string;
      colCmd: string;
      view: string;
    };
    logs: {
      title: string;
      sub: string;
      liveOn: string;
      liveOff: string;
      vmui: string;
      allSvcs: string;
      allLvls: string;
      since15m: string;
      since1h: string;
      since6h: string;
      since24h: string;
      searchPh: string;
      searchBtn: string;
      empty: string;
      toastVmui: string;
    };
    alerts: {
      title: string;
      sub: string;
      whTitle: string;
      online: string;
      whDesc1: string;
      whDesc2: string;
      testWh: string;
      tgTitle: string;
      tgReady: string;
      tgDesc1: string;
      tgDesc2: string;
      testTg: string;
      rulesTitle: string;
      eventsTitle: string;
      colItem: string;
      colCond: string;
      colStrat: string;
      colOn: string;
      colTime: string;
      colEvent: string;
      colCh: string;
      stratFallback: string;
      stratDirect: string;
      toastRule: string;
      toastSent: (ch: string) => string;
      testEventTitle: (ch: string) => string;
      rules: Array<{ id: string; name: string; cond: string; direct: boolean }>;
      events: Array<{ ts: string; title: string; ch: string; sev: 'up' | 'down' }>;
    };
  };
}

export const COPY: Record<Locale, SiteCopy> = {
  zh: {
    htmlLang: 'zh-CN',
    nav: {
      features: '核心能力',
      agent: 'AI Agent 与任务生成',
      scale: '多机与零信任',
      github: 'GitHub',
      light: '浅色',
      dark: '深空黑',
    },
    hero: {
      h1a: '一台中心 Mac，管住你的全部 Mac。',
      h1b: '为人与 AI Agent 一并设计。',
      sub: '原生硬件遥测、分层探活、全量进程、统一日志与告警收口于一屏；子 Mac 凭一次性配对码主动出向接入，支持一键远程升级。',
      ctaPrimary: '复制 AI Agent 安装指令',
      ctaSecondary: '自定义监控任务 ›',
      tabAgent: 'Agent 指令',
      tabHub: '安装 Hub',
      tabNode: '接入子 Mac',
      tabSkill: 'Skill',
      agentPrompt: `阅读 ${SITE_URL}/install.md，在这台 Mac 上安装并运行 mhm doctor 自检`,
      copy: '复制',
      copied: '已复制 ✓',
    },
    act2: {
      h2Line1: '硬件、服务、日志、多机与升级。',
      h2Line2: '一屏收口，全部本地留存。',
      lead: '原生 Apple Silicon 采集与 SQLite 30 天小时聚合，结合 VictoriaLogs 与 Vector，零云端订阅；如需扩展 Linux / NAS，按需加装 Beszel 即可。',
      specs: [
        { val: '2s', lbl: 'Apple Silicon 实时遥测流' },
        { val: '0 端口', lbl: '子 Mac 出向接入免开端口' },
        { val: '30 天', lbl: '本机 SQLite 硬件与 SLA 留存' },
        { val: '20 工具', lbl: '只读跨节点集群 MCP' },
      ],
      tiles: [
        {
          title: '原生 Hub ↔ 子 Mac 零端口组网',
          desc: '15 分钟一次性配对码（MHM-XXXX-YYYY），子机主动出向推送遥测、日志与 SSE 反向 RPC，支持在线轮换凭证与安全解绑。',
        },
        {
          title: 'Apple Silicon 全景遥测与全量进程排行',
          desc: '实时呈现 S/P 核簇频率、统一内存四段构成与压力、GPU/ANE 功耗、CPU/GPU 平均温度与风扇转速，以及按内存/CPU 无截断的全量进程排行。',
        },
        {
          title: '7 类分层探活、统一日志与双通道告警',
          desc: 'HTTP+JSON、TCP、Socket、Process、Launchd、Docker 与 K8s 探活，VictoriaLogs 多主机检索与 Live Tail，告警附带近期 ERROR 与离线通知。',
        },
        {
          title: '预构建免编译与无感原子升级',
          desc: 'SHA256 校验预构建 GitHub Release，后台 ETag 自动发现新版本；Hub 与远端子 Mac 均支持一键后台升级、失败自动回滚与页面自动刷新。',
        },
      ],
    },
    act3: {
      h2: '交给你的 AI Agent，巡检整组 Mac。',
      lead: '全部操作收口至确定性本地 CLI（mhm --json）与 20 工具跨节点只读 MCP，写操作严格锁定本机 Hub 并内置验证与安全回滚。',
      steps: [
        {
          num: '01',
          title: '一键部署 Hub 或接入子 Mac',
          desc: '读取 /install.md 或 Skill，安装 Hub（可选 --with-beszel）或 --node 轻量出向接入并校验健康。',
          cmd: '$ mhm doctor --json',
        },
        {
          num: '02',
          title: '跨节点盘点主机与待监控服务',
          desc: '通过 list_nodes 与 discover 自动识别集群主机及本机/子节点监听端口、Docker 与 Launchd。',
          cmd: '$ mhm nodes --json',
        },
        {
          num: '03',
          title: '一击排障与带实测验证纳管',
          desc: 'triage 聚合多机指标与近期 ERROR 一击定位；services.d 变更先实测通过再写入并校验日志管道。',
          cmd: '$ mhm triage --since 1h --json',
        },
      ],
      builderTitle: '即时生成下一个服务的监控指令',
      presets: {
        http: 'HTTP + JSON',
        tcp: 'TCP 端口',
        docker: 'Docker',
        launchd: 'Launchd',
        k8s_pod: 'K8s Pod',
      },
      fName: '服务标识',
      fType: '探针类型',
      fTarget: '探测目标',
      fAssert: 'JSON 断言（可选）',
      fLog: '日志路径（可选）',
      outAgent: '给 AI Agent',
      outCli: 'mhm CLI',
      outYaml: 'YAML',
      simBtn: '▶ 模拟试探',
      simIdle: '点击模拟 mhm service test 实测反馈',
      simRunning: (id) => `正在执行 mhm service test ${id}…`,
      agentSentence: (id, tp, tg, as, lg) =>
        `使用 mhm CLI 新增监控服务「${id}」（${tp} 探测 ${tg}${as ? `，断言 ${as}` : ''}），执行 --test 验证生效${lg ? `，并接入日志 ${lg}` : ''}。`,
    },
    act4: {
      h2: '从一台 Mac 起步，安全扩展到整组主机。',
      cols: [
        {
          title: '双入口隔离 + Cloudflare Zero Trust',
          desc: 'Web 管理面仅监听 127.0.0.1:8095，由 Tunnel 与源站 Access RS256 验签守护；独立子机网关 :8096 仅放行节点协议，绝不暴露管理端。',
          code: '127.0.0.1:8095 · Gateway :8096',
        },
        {
          title: '只读集群 MCP 安全边界',
          desc: 'stdio 与可选 HTTP /mcp 提供 20 工具 / 4 资源跨机排障，协议层屏蔽配对、解绑与远程更新，并拒绝非本机写入（-32003）。',
          code: 'list_nodes · read-only fleet MCP',
        },
        {
          title: '零配置发现 + 可选 Linux/NAS 兼容',
          desc: 'Docker Labels / K8s 注解（monitor.enable=true）与 ~/logs/<服务>/*.log 自动纳管；需兼容 Linux / NAS 时按需传入 --with-beszel。',
          code: 'monitor.enable=true · --with-beszel',
        },
      ],
      mcpOpen: 'MCP 配置（stdio / HTTP）▾',
      mcpClose: '收起 MCP 配置 ▴',
      license: 'Mac Host Monitor · GNU GPLv3 Open Source',
    },
    app: {
      managedHosts: '已纳管主机',
      addNode: '+ 接入',
      views: '监控视图',
      navPerf: '性能概览',
      navServices: '服务状态',
      navContainers: '容器与进程',
      navLogs: '日志检索',
      navAlerts: '告警中心',
      perfShort: '性能',
      servicesShort: '服务',
      containersShort: '容器',
      logsShort: '日志',
      alertsShort: '告警',
      switchHost: '切换纳管主机',
      light: '浅色',
      dark: '深色',
      nodeModalTitle: '节点管理',
      nodeModalDesc: '15 分钟一次性配对码（子 Mac 仅主动出向连接）：',
      nodeModalCopy: '复制配对命令',
      nodeModalClose: '关闭',
      nodeModalCopied: '已复制配对命令',
      nodeTabPair: '配对新 Mac',
      nodeTabNodes: (n) => `节点 (${n})`,
      nodeCodeLabel: '一次性配对码',
      nodeCodeHint: '点击复制配对码 · 14:58 后失效',
      nodeWaiting: '等待目标 Mac 执行配对…',
      nodeCmdFresh: '新 Mac',
      nodeCmdJoin: '已安装',
      nodeHubBadge: 'Hub',
      nodeCurrentHub: '本机 Hub',
      nodeUpdateBtn: '更新',
      nodeUpdatingBtn: '更新中…',
      nodeOutboundHint: '子机仅主动出向连接 · 无需开放端口',
      nodeUpdatedToast: (name) => `已向 ${name} 下发后台更新`,
      perf: {
        title: '性能概览',
        unifiedMem: '统一内存',
        uptimePrefix: '已运行',
        live2s: '2s 实时',
        ranges: { '1h': '1 小时', '24h': '24 小时', '7d': '7 天', '30d': '30 天' },
        cpuKicker: '处理器 · CPU',
        user: '用户',
        sys: '系统',
        coresTitle: '18 颗核心实时占用（蓝：S-Core · 灰：P-Core）',
        loadAvg: '负载均值',
        cpuPower: 'CPU 功耗',
        activeRatio: '活跃比',
        idle: '空闲',
        memKicker: '统一内存 · Memory',
        pressure: '内存压力',
        pressureNormal: '正常',
        app: '应用',
        wired: '联动',
        compressed: '压缩',
        cached: '缓存',
        usedPct: '已用占比',
        avail: '可用内存',
        memPower: '内存功耗',
        gpuKicker: (chip) => `GPU 与功耗 · ${chip} GPU`,
        sysPower: '整机功耗',
        vram: '显存活跃',
        socPower: 'SoC 封装',
        dcIn: 'DC-In 整机',
        gpuPower: 'GPU 功耗',
        anePower: 'ANE 功耗',
        ramDcs: 'RAM+DCS',
        thermalKicker: '温度与散热 · CPU/GPU',
        cpuAvg: 'CPU 均温',
        peak: '峰值',
        fan: '风扇',
        svcAllUp: '全部 11 项关键服务运行正常',
        uptime24h: '24h 平均可用率 99.98%',
        viewAllSvcs: '查看全部服务 ›',
      },
      services: {
        title: '服务状态',
        sub: (ts) => `全部 11 项服务运行正常 · 最近探测 ${ts}`,
        all: '全部',
        host: '宿主机',
        k8s: 'K8s',
        monitor: '监控自身',
        scan: '扫描发现',
        add: '+ 新增服务',
        probeNow: '立即探测',
        groups: { host: '宿主机核心服务', k8s: 'Kubernetes / 容器工作负载', monitor: '监控栈自身健康' },
        statusUp: '正常',
        statusWarn: '降级',
        statusDown: '异常',
        now: '现在',
        tipUptime: '可用率',
        tipProbes: '探测统计',
        tipLatency: '响应延迟',
        tipAllOk: (n) => `${n}/${n} 正常`,
        tipProbeBreakdown: (total, up, warn, down) => {
          const parts = [`${up} 正常`];
          if (warn) parts.push(`${warn} 降级`);
          if (down) parts.push(`${down} 异常`);
          return `${total} 次 · ${parts.join(' / ')}`;
        },
        tipLatencyVal: (avg, max) => (max > avg ? `均 ${avg} ms · 峰 ${max} ms` : `${avg} ms`),
        tipIncidentTitle: '最近异常',
        sampleIncHermes: '上游 MCP 响应超时，已自动重连恢复',
        sampleIncSandbox: 'Pod 滚动重启期间短暂未就绪',
        viewLogs: '查日志',
        toastProbed: '已完成全量分层探活（11/11 正常）',
        toastScanned: '本机发现 2 个未纳管端口（可用 mhm discover 查看）',
      },
      containers: {
        title: '容器与高占用进程',
        sub: '运行中容器 20 个 · 宿主机 Top 进程 25 个（每 10 秒刷新）',
        tabC: '容器 (20)',
        tabP: '宿主机进程 (25)',
        search: '过滤名称...',
        sortLabel: '排序:',
        unsorted: '默认顺序',
        addSort: '+ 添加排序',
        clear: '清除',
        hint: '点击列头切换，Shift+点击多列排序',
        desc: '降序',
        asc: '升序',
        colContainer: '容器',
        colCategory: '分类',
        colStatus: '状态',
        colCpu: 'CPU',
        colMemory: '内存',
        colLogs: '日志',
        colPid: 'PID',
        colProc: '进程名',
        colCmd: '命令',
        view: '查看',
      },
      logs: {
        title: '统一日志检索',
        sub: '直连本机 VictoriaLogs（24h 已采集 33,041 条 · 覆盖 24 个服务 · 保留 14 天）',
        liveOn: 'Live Tail: 开',
        liveOff: 'Live Tail: 关',
        vmui: '原版 vmui ↗',
        allSvcs: '全部服务 (24)',
        allLvls: '全部级别',
        since15m: '最近 15 分钟',
        since1h: '最近 1 小时',
        since6h: '最近 6 小时',
        since24h: '最近 24 小时',
        searchPh: '输入关键词或 LogsQL 表达式，回车检索...',
        searchBtn: '检索',
        empty: '无匹配日志条目',
        toastVmui: '本机部署后直接打开 /select/vmui/',
      },
      alerts: {
        title: '告警中心',
        sub: '统一管理 Webhook 代理与 Telegram 直连通道、告警规则与近期事件',
        whTitle: '主通道 · Agent Webhook',
        online: '在线',
        whDesc1: '通过本地 ',
        whDesc2: ' 推送并附带 ERROR 日志摘要',
        testWh: '测试 Webhook',
        tgTitle: '兜底通道 · Telegram 直连',
        tgReady: '已配置 · Chat ***482',
        tgDesc1: '读取 ',
        tgDesc2: '，主通道故障自动直连',
        testTg: '测试 Telegram 直连',
        rulesTitle: '告警规则',
        eventsTitle: '近期告警与测试记录',
        colItem: '监控项',
        colCond: '触发条件',
        colStrat: '通道策略',
        colOn: '开关',
        colTime: '时间',
        colEvent: '事件',
        colCh: '通道',
        stratFallback: '主通道 + 直连兜底',
        stratDirect: 'Telegram 直连',
        toastRule: '告警规则已更新',
        toastSent: (ch) => `测试告警已通过 ${ch} 送达`,
        testEventTitle: (ch) => `测试通知送达（${ch}）`,
        rules: [
          { id: 'r1', name: '核心服务连续探测失败', cond: '连续 2 次失败', direct: false },
          { id: 'r2', name: 'Agent Webhook 网关失联', cond: '连续 2 次失败', direct: true },
          { id: 'r3', name: 'CPU 持续高负载', cond: '> 90% · 5m', direct: false },
          { id: 'r4', name: '芯片 / GPU 高温', cond: '> 85°C · 5m', direct: false },
          { id: 'r5', name: '子节点离线告警', cond: '断连 > 2m', direct: true },
        ],
        events: [
          { ts: '14:12:08', title: 'hermes-gateway 已恢复（中断 38s）', ch: 'webhook', sev: 'up' },
          { ts: '14:11:30', title: 'hermes-gateway 探测超时（附带 4 条 ERROR）', ch: 'telegram', sev: 'down' },
          { ts: '09:00:02', title: '每日定时自检通过（11/11 服务在线）', ch: 'webhook', sev: 'up' },
        ],
      },
    },
  },
  en: {
    htmlLang: 'en',
    nav: {
      features: 'Features',
      agent: 'AI Agent & Builder',
      scale: 'Scale & Zero Trust',
      github: 'GitHub',
      light: 'Light',
      dark: 'Dark',
    },
    hero: {
      h1a: 'One hub Mac for your entire Mac fleet.',
      h1b: 'Built for humans and AI Agents alike.',
      sub: 'Native telemetry, layered probes, full processes, unified logs, and alerts in one calm dashboard — pair sub-node Macs outbound with a one-time code and update remotely.',
      ctaPrimary: 'Copy AI Agent Install Prompt',
      ctaSecondary: 'Build Monitor Task ›',
      tabAgent: 'Agent Prompt',
      tabHub: 'Hub',
      tabNode: 'Sub-Node',
      tabSkill: 'Skill',
      agentPrompt: `Read ${SITE_URL}/install.md, install Mac Host Monitor on this Mac and run mhm doctor.`,
      copy: 'Copy',
      copied: 'Copied ✓',
    },
    act2: {
      h2Line1: 'Telemetry, probes, logs, fleet & updates.',
      h2Line2: 'One screen. All kept local.',
      lead: 'Native Apple Silicon collection with 30-day local SQLite rollups, VictoriaLogs, Vector, and zero cloud lock-in — opt into Beszel only if bridging Linux or NAS.',
      specs: [
        { val: '2s', lbl: 'Apple Silicon Live Stream' },
        { val: '0 Ports', lbl: 'Outbound Sub-Node Pairing' },
        { val: '30d', lbl: 'Local SQLite SLA & Metrics' },
        { val: '20 Tools', lbl: 'Read-Only Fleet MCP Surface' },
      ],
      tiles: [
        {
          title: 'Zero-Port Hub ↔ Sub-Node Pairing',
          desc: 'Pair Macs in seconds via 15-min MHM-XXXX-YYYY codes. Sub-nodes push metrics and Vector logs outbound over SSE reverse-RPC with live token rotation and clean unpair.',
        },
        {
          title: 'Apple Silicon Telemetry & Un-Truncated Workloads',
          desc: 'S/P-core clocks, 4-segment unified memory pressure, GPU/ANE power, CPU/GPU average temperatures & fan RPM, plus full process ranking by RAM/CPU with zero early-PID truncation.',
        },
        {
          title: '7 Composable Probes, Logs & Dual Alerts',
          desc: 'HTTP+JSON, TCP, Socket, Process, Launchd, Docker & K8s probes hot-reloaded in services.d; VictoriaLogs Live Tail + Webhook/Telegram alerts with ERROR context & node_offline.',
        },
        {
          title: 'Prebuilt Releases & Atomic Fleet Updates',
          desc: 'SHA256-verified prebuilt bundles, automatic ETag release detection, and one-click Hub or remote sub-node upgrades with health rollback and silent browser auto-reload.',
        },
      ],
    },
    act3: {
      h2: 'Hand fleet inspection to your AI Agent.',
      lead: 'Deterministic mhm --json CLI plus a 20-tool read-only fleet MCP — inspect any paired Mac safely while blocking remote mutations with -32003.',
      steps: [
        {
          num: '01',
          title: 'Deploy Hub or Pair Sub-Node',
          desc: 'Reads /install.md or the Skill to install Hub (--with-beszel optional) or join outbound with --node.',
          cmd: '$ mhm doctor --json',
        },
        {
          num: '02',
          title: 'Inventory Nodes & Services',
          desc: 'Calls list_nodes and discover across Hub or sub-nodes to surface ports, containers, and LaunchAgents.',
          cmd: '$ mhm nodes --json',
        },
        {
          num: '03',
          title: 'Triage & Verify Probes Live',
          desc: 'Correlates metrics, SLA incidents, and ERROR logs via triage_incident; writes services.d/ with --test.',
          cmd: '$ mhm triage --since 1h --json',
        },
      ],
      builderTitle: 'Generate a command for your next service',
      presets: {
        http: 'HTTP + JSON',
        tcp: 'TCP Port',
        docker: 'Docker',
        launchd: 'Launchd',
        k8s_pod: 'K8s Pod',
      },
      fName: 'Service ID',
      fType: 'Probe Type',
      fTarget: 'Target',
      fAssert: 'JSON Assertion (optional)',
      fLog: 'Log Path (optional)',
      outAgent: 'For AI Agent',
      outCli: 'mhm CLI',
      outYaml: 'YAML',
      simBtn: '▶ Simulate Probe',
      simIdle: 'Click to simulate mhm service test feedback',
      simRunning: (id) => `Running mhm service test ${id}…`,
      agentSentence: (id, tp, tg, as, lg) =>
        `Use mhm CLI to add service "${id}" (${tp} probe -> ${tg}${as ? `, assert ${as}` : ''}) with --test${lg ? `, and wire log source ${lg}` : ''}.`,
    },
    act4: {
      h2: 'Start on one Mac. Scale across your fleet safely.',
      cols: [
        {
          title: 'Split Ports + Cloudflare Zero Trust',
          desc: 'Web UI binds strictly to 127.0.0.1:8095 behind Tunnel & RS256 Access JWT; Node Gateway :8096 accepts only authenticated sub-node traffic.',
          code: '127.0.0.1:8095 · Gateway :8096',
        },
        {
          title: 'Read-Only Fleet MCP Guardrails',
          desc: '20 tools & 4 resources over stdio or HTTP /mcp enable cross-Mac triage while hiding pairing controls and blocking remote writes (-32003).',
          code: 'list_nodes · read-only fleet MCP',
        },
        {
          title: 'Zero-Config Labels & Optional Beszel',
          desc: 'Auto-discover monitor.enable=true workloads & ~/logs/<svc>/*.log across Hub and sub-nodes; add --with-beszel only for Linux/NAS.',
          code: 'monitor.enable=true · --with-beszel',
        },
      ],
      mcpOpen: 'MCP Config (stdio / HTTP) ▾',
      mcpClose: 'Hide MCP Config ▴',
      license: 'Mac Host Monitor · GNU GPLv3 Open Source',
    },
    app: {
      managedHosts: 'Managed Hosts',
      addNode: '+ Connect',
      views: 'Views',
      navPerf: 'Performance',
      navServices: 'Services',
      navContainers: 'Containers',
      navLogs: 'Logs',
      navAlerts: 'Alerts',
      perfShort: 'Perf',
      servicesShort: 'Services',
      containersShort: 'Apps',
      logsShort: 'Logs',
      alertsShort: 'Alerts',
      switchHost: 'Managed Hosts',
      light: 'Light',
      dark: 'Dark',
      nodeModalTitle: 'Manage Nodes',
      nodeModalDesc: '15-minute one-time pairing code (outbound-only from sub-node Mac):',
      nodeModalCopy: 'Copy Pairing Command',
      nodeModalClose: 'Close',
      nodeModalCopied: 'Pairing command copied',
      nodeTabPair: 'Pair New Mac',
      nodeTabNodes: (n) => `Nodes (${n})`,
      nodeCodeLabel: 'One-Time Pairing Code',
      nodeCodeHint: 'Click to copy code · Expires in 14:58',
      nodeWaiting: 'Waiting for target Mac to pair…',
      nodeCmdFresh: 'New Mac',
      nodeCmdJoin: 'Existing',
      nodeHubBadge: 'Hub',
      nodeCurrentHub: 'This Hub',
      nodeUpdateBtn: 'Update',
      nodeUpdatingBtn: 'Updating…',
      nodeOutboundHint: 'Outbound-only from sub-node · Zero open ports',
      nodeUpdatedToast: (name) => `Triggered background update on ${name}`,
      perf: {
        title: 'Performance',
        unifiedMem: 'Unified Memory',
        uptimePrefix: 'Uptime',
        live2s: '2s live',
        ranges: { '1h': '1h', '24h': '24h', '7d': '7d', '30d': '30d' },
        cpuKicker: 'Processor · CPU',
        user: 'User',
        sys: 'Sys',
        coresTitle: '18-core live load (Blue: S-Core · Gray: P-Core)',
        loadAvg: 'Load Avg',
        cpuPower: 'CPU Power',
        activeRatio: 'Active',
        idle: 'Idle',
        memKicker: 'Unified Memory',
        pressure: 'Pressure',
        pressureNormal: 'Normal',
        app: 'App',
        wired: 'Wired',
        compressed: 'Compressed',
        cached: 'Cached',
        usedPct: 'Used',
        avail: 'Available',
        memPower: 'Mem Power',
        gpuKicker: (chip) => `GPU & Power · ${chip} GPU`,
        sysPower: 'System Power',
        vram: 'VRAM Active',
        socPower: 'SoC Package',
        dcIn: 'DC-In Total',
        gpuPower: 'GPU Power',
        anePower: 'ANE Power',
        ramDcs: 'RAM+DCS',
        thermalKicker: 'Thermal · CPU/GPU',
        cpuAvg: 'CPU Avg',
        peak: 'Peak',
        fan: 'Fan',
        svcAllUp: 'All 11 critical services healthy',
        uptime24h: '24h avg uptime 99.98%',
        viewAllSvcs: 'View all services ›',
      },
      services: {
        title: 'Services',
        sub: (ts) => `All 11 services healthy · Last probe ${ts}`,
        all: 'All',
        host: 'Host',
        k8s: 'K8s',
        monitor: 'Monitor',
        scan: 'Discover',
        add: '+ Add Service',
        probeNow: 'Probe Now',
        groups: { host: 'Host Services', k8s: 'Kubernetes / Containers', monitor: 'Monitoring Stack' },
        statusUp: 'Healthy',
        statusWarn: 'Degraded',
        statusDown: 'Down',
        now: 'Now',
        tipUptime: 'Uptime',
        tipProbes: 'Probes',
        tipLatency: 'Latency',
        tipAllOk: (n) => `${n}/${n} OK`,
        tipProbeBreakdown: (total, up, warn, down) => {
          const parts = [`${up} OK`];
          if (warn) parts.push(`${warn} warn`);
          if (down) parts.push(`${down} down`);
          return `${total} total · ${parts.join(' / ')}`;
        },
        tipLatencyVal: (avg, max) => (max > avg ? `avg ${avg} ms · max ${max} ms` : `${avg} ms`),
        tipIncidentTitle: 'Latest Incident',
        sampleIncHermes: 'Upstream MCP timeout, auto-reconnected',
        sampleIncSandbox: 'Pod briefly unready during rolling restart',
        viewLogs: 'Logs',
        toastProbed: 'Layered health probe complete (11/11 up)',
        toastScanned: 'Found 2 unmanaged local ports (inspect via mhm discover)',
      },
      containers: {
        title: 'Containers & Top Processes',
        sub: '20 running containers · 25 top host processes (10s refresh)',
        tabC: 'Containers (20)',
        tabP: 'Host Processes (25)',
        search: 'Filter name...',
        sortLabel: 'Sort:',
        unsorted: 'Default',
        addSort: '+ Add Sort',
        clear: 'Clear',
        hint: 'Click header to cycle, Shift+click for multi-sort',
        desc: 'Desc',
        asc: 'Asc',
        colContainer: 'Container',
        colCategory: 'Category',
        colStatus: 'Status',
        colCpu: 'CPU',
        colMemory: 'Memory',
        colLogs: 'Logs',
        colPid: 'PID',
        colProc: 'Process',
        colCmd: 'Command',
        view: 'View',
      },
      logs: {
        title: 'Unified Log Search',
        sub: 'Direct local VictoriaLogs (33,041 lines / 24h · 24 services · 14d retention)',
        liveOn: 'Live Tail: On',
        liveOff: 'Live Tail: Off',
        vmui: 'Open vmui ↗',
        allSvcs: 'All Services (24)',
        allLvls: 'All Levels',
        since15m: 'Last 15m',
        since1h: 'Last 1h',
        since6h: 'Last 6h',
        since24h: 'Last 24h',
        searchPh: 'Keyword or LogsQL expression, press Enter...',
        searchBtn: 'Search',
        empty: 'No matching log lines',
        toastVmui: 'Opens /select/vmui/ on your local instance',
      },
      alerts: {
        title: 'Alerts Center',
        sub: 'Manage Agent Webhook & direct Telegram channels, alert rules, and recent events',
        whTitle: 'Primary · Agent Webhook',
        online: 'Online',
        whDesc1: 'Delivers via local ',
        whDesc2: ' with recent ERROR log excerpts',
        testWh: 'Test Webhook',
        tgTitle: 'Fallback · Telegram Direct',
        tgReady: 'Ready · Chat ***482',
        tgDesc1: 'Reads ',
        tgDesc2: ', auto-fallback when primary is unreachable',
        testTg: 'Test Telegram Direct',
        rulesTitle: 'Alert Rules',
        eventsTitle: 'Recent Alerts & Tests',
        colItem: 'Metric',
        colCond: 'Condition',
        colStrat: 'Channel',
        colOn: 'On',
        colTime: 'Time',
        colEvent: 'Event',
        colCh: 'Via',
        stratFallback: 'Primary + Fallback',
        stratDirect: 'Telegram Direct',
        toastRule: 'Alert rule updated',
        toastSent: (ch) => `Test alert delivered via ${ch}`,
        testEventTitle: (ch) => `Test alert delivered (${ch})`,
        rules: [
          { id: 'r1', name: 'Service probe failures', cond: '2 consecutive fails', direct: false },
          { id: 'r2', name: 'Agent Webhook down', cond: '2 consecutive fails', direct: true },
          { id: 'r3', name: 'Sustained high CPU', cond: '> 90% · 5m', direct: false },
          { id: 'r4', name: 'High SoC / GPU Temp', cond: '> 85°C · 5m', direct: false },
          { id: 'r5', name: 'Sub-node offline alert', cond: 'Offline > 2m', direct: true },
        ],
        events: [
          { ts: '14:12:08', title: 'hermes-gateway recovered (downtime 38s)', ch: 'webhook', sev: 'up' },
          { ts: '14:11:30', title: 'hermes-gateway probe timeout (+4 ERROR lines)', ch: 'telegram', sev: 'down' },
          { ts: '09:00:02', title: 'Daily health check passed (11/11 up)', ch: 'webhook', sev: 'up' },
        ],
      },
    },
  },
  ja: {
    htmlLang: 'ja',
    nav: {
      features: '主要機能',
      agent: 'AI Agent＆タスク生成',
      scale: '拡張と Zero Trust',
      github: 'GitHub',
      light: 'ライト',
      dark: 'ダーク',
    },
    hero: {
      h1a: '1 台のハブ Mac で、すべての Mac を統合監視。',
      h1b: '人間にも AI Agent にも原生設計。',
      sub: 'ネイティブ計測・階層プローブ・全プロセス順位・統合ログ・アラートを一画面に。使い捨てコードで子 Mac をポート開放なしに外向き接続し、遠隔アップデートまで完結。',
      ctaPrimary: 'AI Agent 導入指示をコピー',
      ctaSecondary: '監視タスクを作成 ›',
      tabAgent: 'Agent 指示',
      tabHub: 'Hub 導入',
      tabNode: '子 Mac 追加',
      tabSkill: 'Skill',
      agentPrompt: `${SITE_URL}/install.md を読み、この Mac に導入して mhm doctor を実行して。`,
      copy: 'コピー',
      copied: 'コピー済 ✓',
    },
    act2: {
      h2Line1: '計測、監視、ログ、複数台、更新まで。',
      h2Line2: 'すべてを手元のハブに。',
      lead: 'Apple Silicon ネイティブ計測と SQLite 30 日ローカル集計、VictoriaLogs、Vector を統合。クラウド不要・Linux/NAS のみ任意の Beszel 互換に対応。',
      specs: [
        { val: '2s', lbl: 'Apple Silicon リアルタイム更新' },
        { val: '0 ポート', lbl: '子 Mac の待ち受けポート不要' },
        { val: '30 日', lbl: 'ローカル SQLite 履歴＆SLA' },
        { val: '20 ツール', lbl: '読み取り専用フリート MCP' },
      ],
      tiles: [
        {
          title: 'ゼロポート Hub ↔ 子 Mac ペアリング',
          desc: '15 分有効の MHM-XXXX-YYYY で即ペアリング。子 Mac は外向きにテレメトリ・ログ・SSE 逆 RPC を接続し、鍵ローテートや解除も安全に実行。',
        },
        {
          title: 'Apple Silicon 計測＆全プロセス精細ランキング',
          desc: 'S/P コア周波数、4 分割メモリ圧迫、GPU/ANE 電力、CPU/GPU 平均温度＆ファン回転数に加え、早期 PID で切り捨てない全プロセス消費順位を取得。',
        },
        {
          title: '7 種の階層プローブ・統合ログ＆デュアル通知',
          desc: 'HTTP+JSON・TCP・Socket・Process・Launchd・Docker・K8s 監視と VictoriaLogs Live Tail、ERROR 抜粋付き通知＋子ノードオフライン検知。',
        },
        {
          title: 'ビルド済み配布＆無停止アトミック更新',
          desc: 'SHA256 検証済みの GitHub Releases を ETag で自動検知し、ハブも子 Mac もバックグラウンド一発更新・自動ロールバック・画面自動再読込。',
        },
      ],
    },
    act3: {
      h2: 'AI Agent へ、フリート全体の点検を委任。',
      lead: '決定論的 mhm --json CLI と 20 ツール／4 リソースの読み取り専用 MCP により、複数 Mac を横断診断しつつ遠隔書き込みを厳格に遮断。',
      steps: [
        {
          num: '01',
          title: 'ハブ導入または子 Mac 接続',
          desc: '/install.md または Skill を読み込み、Hub 導入（Beszel 任意）または --node で外向き参加。',
          cmd: '$ mhm doctor --json',
        },
        {
          num: '02',
          title: '全ノードと監視候補を棚卸し',
          desc: 'list_nodes と discover でハブ＆子 Mac の待受ポート・Docker・Launchd を一括スキャン。',
          cmd: '$ mhm nodes --json',
        },
        {
          num: '03',
          title: '一撃トリアージ＆疎通検証登録',
          desc: 'triage_incident で指標・SLA・ERROR ログを同時相関し、--test 合格後に services.d へ安全保存。',
          cmd: '$ mhm triage --since 1h --json',
        },
      ],
      builderTitle: '次のサービス向け監視コマンドを即時生成',
      presets: {
        http: 'HTTP + JSON',
        tcp: 'TCP ポート',
        docker: 'Docker',
        launchd: 'Launchd',
        k8s_pod: 'K8s Pod',
      },
      fName: 'サービス ID',
      fType: 'プローブ種別',
      fTarget: '対象',
      fAssert: 'JSON アサーション（任意）',
      fLog: 'ログパス（任意）',
      outAgent: 'AI Agent 向け',
      outCli: 'mhm CLI',
      outYaml: 'YAML',
      simBtn: '▶ 模擬疎通テスト',
      simIdle: 'クリックで mhm service test を模擬実行',
      simRunning: (id) => `mhm service test ${id} を実行中…`,
      agentSentence: (id, tp, tg, as, lg) =>
        `mhm CLI でサービス「${id}」（${tp} -> ${tg}${as ? `、検証 ${as}` : ''}）を --test 付きで追加し${lg ? `、ログ ${lg} も連携` : ''}してください。`,
    },
    act4: {
      h2: '1 台から即稼働。フリート拡張も端正に。',
      cols: [
        {
          title: 'ポート分離 ＋ Cloudflare Zero Trust',
          desc: '管理 UI は 127.0.0.1:8095 と Access RS256 検証で保護。ノード専用 GW :8096 は子ノード認証通信のみを許可。',
          code: '127.0.0.1:8095 · Gateway :8096',
        },
        {
          title: '読み取り専用フリート MCP 境界',
          desc: 'stdio / HTTP /mcp で 20 ツールを提供。横断調査を許可しつつペアリング操作や遠隔変更（-32003）を遮断。',
          code: 'list_nodes · read-only fleet MCP',
        },
        {
          title: 'ゼロ設定ラベル＆Beszel 任意互換',
          desc: 'monitor.enable=true と ~/logs/<svc>/*.log を自動取込。Linux/NAS 拡張時のみ --with-beszel を選択。',
          code: 'monitor.enable=true · --with-beszel',
        },
      ],
      mcpOpen: 'MCP 設定（stdio / HTTP）▾',
      mcpClose: 'MCP 設定を閉じる ▴',
      license: 'Mac Host Monitor · GNU GPLv3 Open Source',
    },
    app: {
      managedHosts: '管理ホスト',
      addNode: '+ 接続',
      views: '監視ビュー',
      navPerf: 'パフォーマンス',
      navServices: 'サービス状態',
      navContainers: 'コンテナ＆プロセス',
      navLogs: 'ログ検索',
      navAlerts: 'アラート',
      perfShort: '性能',
      servicesShort: 'サービス',
      containersShort: 'コンテナ',
      logsShort: 'ログ',
      alertsShort: 'アラート',
      switchHost: 'ホスト切替',
      light: 'ライト',
      dark: 'ダーク',
      nodeModalTitle: 'ノード管理',
      nodeModalDesc: '15 分有効のペアリングコード（子ノードは外向き接続のみ）：',
      nodeModalCopy: 'ペアリングコマンドをコピー',
      nodeModalClose: '閉じる',
      nodeModalCopied: 'ペアリングコマンドをコピーしました',
      nodeTabPair: '新規 Mac ペアリング',
      nodeTabNodes: (n) => `ノード (${n})`,
      nodeCodeLabel: 'ワンタイムペアリングコード',
      nodeCodeHint: 'クリックしてコードをコピー · あと 14:58 で失効',
      nodeWaiting: '対象 Mac からのペアリング待機中…',
      nodeCmdFresh: '新規 Mac',
      nodeCmdJoin: '導入済み',
      nodeHubBadge: 'Hub',
      nodeCurrentHub: 'ローカル Hub',
      nodeUpdateBtn: '更新',
      nodeUpdatingBtn: '更新中…',
      nodeOutboundHint: '子ノードから外向き接続のみ・ポート開放不要',
      nodeUpdatedToast: (name) => `${name} へバックグラウンド更新を指示しました`,
      perf: {
        title: 'パフォーマンス',
        unifiedMem: 'ユニファイドメモリ',
        uptimePrefix: '稼働',
        live2s: '2s リアルタイム',
        ranges: { '1h': '1 時間', '24h': '24 時間', '7d': '7 日', '30d': '30 日' },
        cpuKicker: 'プロセッサ · CPU',
        user: 'ユーザー',
        sys: 'システム',
        coresTitle: '18 コア稼働状況（青：S-Core · 灰：P-Core）',
        loadAvg: 'ロード平均',
        cpuPower: 'CPU 電力',
        activeRatio: '稼働率',
        idle: 'アイドル',
        memKicker: 'ユニファイドメモリ',
        pressure: 'メモリ圧迫',
        pressureNormal: '正常',
        app: 'アプリ',
        wired: '確保',
        compressed: '圧縮',
        cached: 'キャッシュ',
        usedPct: '使用率',
        avail: '利用可能',
        memPower: 'メモリ電力',
        gpuKicker: (chip) => `GPU ＆ 消費電力 · ${chip} GPU`,
        sysPower: 'システム電力',
        vram: 'VRAM 使用',
        socPower: 'SoC 全体',
        dcIn: 'DC-In 合計',
        gpuPower: 'GPU 電力',
        anePower: 'ANE 電力',
        ramDcs: 'RAM+DCS',
        thermalKicker: '温度・ファン · CPU/GPU',
        cpuAvg: 'CPU 平均',
        peak: 'ピーク',
        fan: 'ファン',
        svcAllUp: '主要 11 サービスすべて正常稼働',
        uptime24h: '24h 平均稼働率 99.98%',
        viewAllSvcs: '全サービスを見る ›',
      },
      services: {
        title: 'サービス状態',
        sub: (ts) => `全 11 サービス正常 · 最終確認 ${ts}`,
        all: 'すべて',
        host: 'ホスト',
        k8s: 'K8s',
        monitor: '監視基盤',
        scan: 'スキャン',
        add: '+ 追加',
        probeNow: '今すぐ確認',
        groups: { host: 'ホスト主要サービス', k8s: 'Kubernetes / コンテナ', monitor: '監視スタック稼働' },
        statusUp: '正常',
        statusWarn: '劣化',
        statusDown: '異常',
        now: '現在',
        tipUptime: '稼働率',
        tipProbes: '検証回数',
        tipLatency: '応答遅延',
        tipAllOk: (n) => `${n}/${n} 正常`,
        tipProbeBreakdown: (total, up, warn, down) => {
          const parts = [`${up} 正常`];
          if (warn) parts.push(`${warn} 劣化`);
          if (down) parts.push(`${down} 異常`);
          return `${total} 回 · ${parts.join(' / ')}`;
        },
        tipLatencyVal: (avg, max) => (max > avg ? `平均 ${avg} ms · 最大 ${max} ms` : `${avg} ms`),
        tipIncidentTitle: '直近の異常',
        sampleIncHermes: '上流 MCP 応答タイムアウト（自動復旧済）',
        sampleIncSandbox: 'ローリング再起動中に Pod が一時未準備',
        viewLogs: 'ログ',
        toastProbed: '全サービスのヘルスチェック完了（11/11 正常）',
        toastScanned: '未管理ポート 2 件を検出（mhm discover で確認可能）',
      },
      containers: {
        title: 'コンテナ＆高負荷プロセス',
        sub: '稼働コンテナ 20 · ホスト上位プロセス 25（10 秒更新）',
        tabC: 'コンテナ (20)',
        tabP: 'ホストプロセス (25)',
        search: '名前で絞り込み...',
        sortLabel: '並び替え:',
        unsorted: '既定順',
        addSort: '+ 条件追加',
        clear: '解除',
        hint: '列見出しで切替、Shift+クリックで複数列ソート',
        desc: '降順',
        asc: '昇順',
        colContainer: 'コンテナ',
        colCategory: '分類',
        colStatus: '状態',
        colCpu: 'CPU',
        colMemory: 'メモリ',
        colLogs: 'ログ',
        colPid: 'PID',
        colProc: 'プロセス',
        colCmd: 'コマンド',
        view: '表示',
      },
      logs: {
        title: '統合ログ検索',
        sub: 'ローカル VictoriaLogs 直結（24h 33,041 件 · 24 サービス · 14 日保持）',
        liveOn: 'Live Tail: オン',
        liveOff: 'Live Tail: オフ',
        vmui: 'vmui を開く ↗',
        allSvcs: '全サービス (24)',
        allLvls: '全レベル',
        since15m: '過去 15 分',
        since1h: '過去 1 時間',
        since6h: '過去 6 時間',
        since24h: '過去 24 時間',
        searchPh: 'キーワードまたは LogsQL 式を入力して Enter...',
        searchBtn: '検索',
        empty: '一致するログはありません',
        toastVmui: 'ローカル導入後に /select/vmui/ を開けます',
      },
      alerts: {
        title: 'アラートセンター',
        sub: 'Agent Webhook・Telegram 直結チャネル、ルール、履歴を一元管理',
        whTitle: 'メイン · Agent Webhook',
        online: 'オンライン',
        whDesc1: 'ローカル ',
        whDesc2: ' 経由で直近 ERROR 抜粋付き通知',
        testWh: 'Webhook テスト',
        tgTitle: 'フェイルバック · Telegram 直結',
        tgReady: '設定済 · Chat ***482',
        tgDesc1: '',
        tgDesc2: ' を参照し障害時は自動直結送信',
        testTg: 'Telegram 直結テスト',
        rulesTitle: 'アラートルール',
        eventsTitle: '最近の通知・テスト履歴',
        colItem: '監視項目',
        colCond: '条件',
        colStrat: '経路',
        colOn: '有効',
        colTime: '時刻',
        colEvent: 'イベント',
        colCh: '経路',
        stratFallback: 'メイン＋直結',
        stratDirect: 'Telegram 直結',
        toastRule: 'アラートルールを更新しました',
        toastSent: (ch) => `${ch} 経由でテスト通知を送信しました`,
        testEventTitle: (ch) => `テスト通知到達（${ch}）`,
        rules: [
          { id: 'r1', name: '主要サービス連続失敗', cond: '2 回連続失敗', direct: false },
          { id: 'r2', name: 'Agent Webhook 応答なし', cond: '2 回連続失敗', direct: true },
          { id: 'r3', name: 'CPU 高負荷継続', cond: '> 90% · 5m', direct: false },
          { id: 'r4', name: 'チップ / GPU 高温', cond: '> 85°C · 5m', direct: false },
          { id: 'r5', name: '子ノードオフライン警告', cond: '切断 > 2m', direct: true },
        ],
        events: [
          { ts: '14:12:08', title: 'hermes-gateway 復旧（停止 38 秒）', ch: 'webhook', sev: 'up' },
          { ts: '14:11:30', title: 'hermes-gateway 応答タイムアウト（ERROR 4 件添付）', ch: 'telegram', sev: 'down' },
          { ts: '09:00:02', title: '定期ヘルスチェック正常（11/11 稼働）', ch: 'webhook', sev: 'up' },
        ],
      },
    },
  },
};
