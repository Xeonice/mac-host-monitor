import React, { createContext, useContext, useEffect, useMemo, useState } from 'react';

export type Locale = 'zh' | 'en' | 'ja';

export interface AppMessages {
  langTag: string;
  pageTitle: string;
  sidebar: {
    managedHosts: string;
    addNode: string;
    addNodeTitle: string;
    views: string;
    perf: string;
    services: string;
    containers: string;
    logs: string;
    alerts: string;
    light: string;
    dark: string;
    entryTooltip: string;
    connectingStream: string;
    toastRefreshed: string;
    perfShort: string;
    servicesShort: string;
    containersShort: string;
    logsShort: string;
    alertsShort: string;
    switchHost: string;
    preferences: string;
    appearance: string;
    language: string;
    done: string;
  };
  chart: {
    now: string;
    noData: string;
  };
  perf: {
    title: string;
    unifiedMemory: string;
    uptimePrefix: string;
    live2s: string;
    ranges: Record<'1h' | '24h' | '7d' | '30d', string>;
    coresUnit: (n: number) => string;
    uptimeDayHour: (d: number, h: number) => string;
    uptimeHourMin: (h: number, m: number) => string;
    uptimeMin: (m: number) => string;
    cpuKicker: string;
    cpuUser: string;
    cpuSystem: string;
    sCore: string;
    pCore: string;
    cpuUsage: string;
    coresTitle: string;
    loadAvg: string;
    cpuPower: string;
    activeRatio: string;
    idlePct: string;
    memKicker: string;
    memPressure: string;
    pressureHigh: string;
    pressureElevated: string;
    pressureNormal: string;
    memBarTitle: string;
    memApp: string;
    memWired: string;
    memCompressed: string;
    memCached: string;
    memUsedPct: string;
    memAvail: string;
    memPower: string;
    gpuAndPower: (name: string) => string;
    sysPower: string;
    vramActive: string;
    gpuLoad: string;
    socPower: string;
    dcInPower: string;
    gpuPower: string;
    anePower: string;
    ramDcsPower: string;
    thermalKicker: (count: number) => string;
    cpuAvg: string;
    peak: string;
    fan: string;
    peakTemp: string;
    cpuAvgTemp: string;
    gpuAvgTemp: string;
    diskKicker: string;
    read: string;
    write: string;
    nandTemp: string;
    totalThroughput: string;
    usedSpace: string;
    totalRead: string;
    totalWrite: string;
    netKicker: string;
    downlink: string;
    uplink: string;
    ifaceTunnel: string;
    ifaceBridge: string;
    ifaceLocal: string;
    svcAllUp: (total: number) => string;
    svcSummary: (up: number, warn: number, down: number) => string;
    uptime24h: (pct: string) => string;
    viewAllServices: string;
  };
  services: {
    title: string;
    allHealthy: (total: number) => string;
    mixedSummary: (up: number, warn: number, down: number) => string;
    lastChecked: (ts: string) => string;
    filterAll: string;
    filterHost: string;
    filterK8s: string;
    filterMonitor: string;
    scanLocal: string;
    addService: string;
    probing: string;
    probeNow: string;
    groups: { host: string; k8s: string; monitor: string };
    statusUp: string;
    statusWarn: string;
    statusDown: string;
    statusEmpty: string;
    autoDiscovered: string;
    uptimeTitle: (pct: number, summary: string) => string;
    rangeStart: { '1h': string; '24h': string; '7d': string; '30d': string };
    tipUptime: string;
    tipProbes: string;
    tipLatency: string;
    tipNoData: string;
    tipAllOk: (n: number) => string;
    tipProbeBreakdown: (total: number, up: number, warn: number, down: number) => string;
    tipLatencyVal: (avg: number, max: number) => string;
    tipIncidentTitle: string;
    edit: string;
    remove: string;
    viewLogs: string;
    toastLoadDefFailed: string;
    toastRemoved: (name: string) => string;
    toastRemoveFailed: string;
    toastAdded: (name: string) => string;
  };
  containers: {
    title: string;
    sub: (cCount: number, pCount: number) => string;
    tabContainers: (n: number) => string;
    tabProcesses: (n: number) => string;
    searchPlaceholder: string;
    sortLabel: string;
    unsorted: string;
    addSort: string;
    clearSort: string;
    sortHint: string;
    sortBtnTitle: string;
    sortFlipTitle: string;
    sortRemoveTitle: (lbl: string) => string;
    asc: string;
    desc: string;
    colContainer: string;
    colCategory: string;
    colStatus: string;
    colCpu: string;
    colMemory: string;
    colLogs: string;
    colPid: string;
    colProcName: string;
    colCommand: string;
    loading: string;
    view: string;
    emptyContainers: string;
    emptyProcesses: string;
  };
  logs: {
    title: string;
    sub: (total: string, svcCount: number, sinceLabel: string) => string;
    liveTailOn: string;
    liveTailOff: string;
    openVmui: string;
    allHosts: (n: number) => string;
    allServices: (n: number) => string;
    groupHost: string;
    groupK8s: string;
    allLevels: string;
    since15m: string;
    since1h: string;
    since6h: string;
    since24h: string;
    since7d: string;
    ariaHost: string;
    ariaService: string;
    ariaLevel: string;
    ariaSince: string;
    searchPlaceholder: string;
    searching: string;
    search: string;
    empty: string;
    expand24h: string;
    expand7d: string;
    resetFilters: string;
    queryFailed: string;
  };
  alerts: {
    loading: string;
    title: string;
    sub: string;
    toastRuleUpdated: string;
    toastDelivered: (ch: string) => string;
    toastFailed: string;
    webhookKicker: string;
    statusOnline: string;
    statusNotReady: string;
    statusDisabled: string;
    webhookDescPrefix: string;
    webhookDescSuffix: string;
    sending: string;
    testWebhook: string;
    telegramKicker: string;
    telegramReady: (chatId: string) => string;
    telegramUnconfigured: string;
    telegramDescPrefix: string;
    telegramDescSuffix: string;
    testTelegram: string;
    rulesTitle: string;
    colItem: string;
    colCondition: string;
    colStrategy: string;
    colEnabled: string;
    consecutiveFails: (n: number) => string;
    strategyDirect: string;
    strategyFallback: string;
    eventsTitle: string;
    eventsEmpty: string;
    colTime: string;
    colEvent: string;
    colChannel: string;
  };
  serviceModal: {
    checkTypes: {
      http: string;
      tcp: string;
      process: string;
      launchd: string;
      docker: string;
      k8s_pod: string;
      unix_socket: string;
    };
    severityCritical: string;
    severityWarn: string;
    groups: { host: string; k8s: string; monitor: string };
    hostLocal: string;
    hostLocalTag: string;
    logAll: string;
    editTitle: string;
    addTitle: string;
    sub: string;
    close: string;
    nameLabel: string;
    namePlaceholder: string;
    idLabel: string;
    idPlaceholder: string;
    groupLabel: string;
    hostLabel: string;
    logLabel: string;
    forceDirectLabel: string;
    forceDirectOn: string;
    forceDirectOff: string;
    checksSection: (n: number) => string;
    addCheck: string;
    labelPlaceholder: string;
    deleteCheck: string;
    jsonAssertLabel: string;
    jsonPathPlaceholder: string;
    jsonValPlaceholder: string;
    tcpHostPlaceholder: string;
    tcpPortPlaceholder: string;
    procPlaceholder: string;
    launchdPlaceholder: string;
    dockerPlaceholder: string;
    k8sNsPlaceholder: string;
    k8sPrefixPlaceholder: string;
    sockPathPlaceholder: string;
    sockHttpPlaceholder: string;
    probeResultPrefix: string;
    testing: string;
    testProbe: string;
    cancel: string;
    saving: string;
    saveEnable: string;
    errNameRequired: string;
    errCheckRequired: string;
    errTestFailed: string;
    errSaveFailed: string;
    toastUpdated: (name: string) => string;
    toastAdded: (name: string) => string;
    zeroCfgTitle: string;
    zeroCfgDesc: string;
  };
  discoverModal: {
    title: string;
    sub: string;
    filterAll: (n: number) => string;
    filterPort: (n: number) => string;
    filterContainer: (n: number) => string;
    filterLaunchAgent: (n: number) => string;
    scanning: string;
    rescan: string;
    scanningBody: string;
    empty: string;
    kindPort: string;
    kindContainer: string;
    alreadyMonitored: string;
    customize: string;
    adding: string;
    quickAdd: string;
  };
  wizard: {
    title: string;
    tabPair: string;
    tabNodes: (n: number) => string;
    codeLabel: string;
    clickCopyCode: string;
    regenCode: string;
    waitingPair: string;
    expiresIn: (mmss: string) => string;
    expired: string;
    pairedSuccess: (name: string) => string;
    viewNodes: string;
    cmdFresh: string;
    cmdJoin: string;
    expand: string;
    collapse: string;
    copyCmd: string;
    copiedCmd: string;
    outboundHint: string;
    epMeshTitle: string;
    epMeshSub: string;
    epHttpsTitle: string;
    epHttpsSub: string;
    hubBadge: string;
    currentHub: string;
    upToDateTag: string;
    offlineBadge: string;
    updateBtn: string;
    updateToBtn: (tag: string) => string;
    updatingBtn: string;
    updatingPctBtn: (pct: number) => string;
    restartingBtn: string;
    retryUpdateBtn: string;
    viewDashboard: string;
    rotateToken: string;
    toastRotated: (name: string, live: boolean) => string;
    unpairNode: string;
    confirmUnpairTitle: (name: string) => string;
    confirmUnpairBtn: string;
    cancel: string;
    toastUnpaired: (name: string) => string;
    toastUpdateSent: (name: string) => string;
    toastUpdateDone: (name: string, ver: string) => string;
    toastUpdateFailed: (name: string, reason: string) => string;
    updateTimeoutErr: string;
    toastRegenFailed: string;
    emptyNodesHint: string;
    beszelGroupTitle: string;
    beszelFooterPrompt: string;
    beszelFooterAction: string;
    beszelFooterHint: string;
    copyKey: string;
    copied: string;
    copy: string;
    toastCopied: string;
    toastCopyFailed: string;
  };
  update: {
    menuLabel: string;
    upToDate: string;
    updatePill: (tag: string) => string;
    updatingPill: (pct: number) => string;
    titleAvail: string;
    titleUpdating: (tag: string) => string;
    titleDone: string;
    titleRecovered: string;
    titleFailed: string;
    titleLatest: string;
    subAvail: (date: string) => string;
    subUpdating: string;
    subDone: string;
    subRecovered: (ver: string) => string;
    subFailed: string;
    subLatest: string;
    subNoRelease: string;
    viewRelease: string;
    whatsNew: string;
    btnUpdateNow: (tag: string) => string;
    btnStarting: string;
    btnRetry: string;
    btnRefreshNow: string;
    btnBackground: string;
    recheck: string;
    checking: string;
    back: string;
    safeHint: string;
    cliToggle: string;
    copy: string;
    copied: string;
    checkedAt: (ts: string) => string;
    reconnecting: string;
    reloading: (tag: string) => string;
    doneMsg: (tag: string) => string;
    recoveredTitle: (ver: string) => string;
    recoveredDesc: string;
    failedTitle: string;
    notesLatest: string[];
    notesFallback: string[];
    steps: [string, string, string, string, string];
    toastUpgraded: (tag: string) => string;
    toastChecked: string;
    toastCheckFailed: string;
    toastCopied: string;
    toastStartFailed: (err: string) => string;
  };
}

const MESSAGES: Record<Locale, AppMessages> = {
  zh: {
    langTag: 'zh-CN',
    pageTitle: 'Mac Host Monitor — 主机状态监控',
    sidebar: {
      managedHosts: '已纳管主机',
      addNode: '+ 接入',
      addNodeTitle: '接入新主机 / 容器自动发现指南',
      views: '监控视图',
      perf: '性能概览',
      services: '服务状态',
      containers: '容器与进程',
      logs: '日志检索',
      alerts: '告警中心',
      light: '浅色',
      dark: '深色',
      entryTooltip: '当前访问入口',
      connectingStream: '正在连接本机监控流…',
      toastRefreshed: '服务探活已刷新',
      perfShort: '性能',
      servicesShort: '服务',
      containersShort: '容器',
      logsShort: '日志',
      alertsShort: '告警',
      switchHost: '切换纳管主机',
      preferences: '偏好与设置',
      appearance: '外观主题',
      language: '界面语言',
      done: '完成',
    },
    chart: { now: '现在', noData: '暂无数据' },
    perf: {
      title: '性能概览',
      unifiedMemory: '统一内存',
      uptimePrefix: '运行',
      live2s: '实时 2s',
      ranges: { '1h': '1 小时', '24h': '24 小时', '7d': '7 天', '30d': '30 天' },
      coresUnit: (n) => `${n} 核`,
      uptimeDayHour: (d, h) => `${d} 天 ${h} 小时`,
      uptimeHourMin: (h, m) => `${h} 小时 ${m} 分钟`,
      uptimeMin: (m) => `${m} 分钟`,
      cpuKicker: '处理器 · CPU',
      cpuUser: '用户',
      cpuSystem: '系统',
      sCore: 'S 核',
      pCore: 'P 核',
      cpuUsage: 'CPU 使用率',
      coresTitle: '逐核实时负载：灰色 P-Core，蓝色 S-Core',
      loadAvg: '平均负载',
      cpuPower: 'CPU 功耗',
      activeRatio: '活跃比率',
      idlePct: '空闲率',
      memKicker: '统一内存 · Memory',
      memPressure: '内存压力',
      pressureHigh: '高压',
      pressureElevated: '偏高',
      pressureNormal: '正常',
      memBarTitle: '应用 / 联动 / 压缩 / 文件缓存',
      memApp: '应用',
      memWired: '联动',
      memCompressed: '压缩',
      memCached: '缓存',
      memUsedPct: '已用占比',
      memAvail: '可用内存',
      memPower: '内存功耗',
      gpuAndPower: (name) => `${name} 与整机功耗`,
      sysPower: '整机功耗',
      vramActive: '显存活跃',
      gpuLoad: 'GPU 负载',
      socPower: '芯片总功耗 (SoC)',
      dcInPower: '电源输入 (DC-In)',
      gpuPower: 'GPU 功耗',
      anePower: '神经网络引擎 (ANE)',
      ramDcsPower: 'DCS / RAM 功耗',
      thermalKicker: (count) => `温度与散热 · ${count} 路传感器`,
      cpuAvg: 'CPU 平均',
      peak: '峰值',
      fan: '风扇',
      peakTemp: '峰值温度',
      cpuAvgTemp: 'CPU 均温',
      gpuAvgTemp: 'GPU 均温',
      diskKicker: '存储与磁盘 I/O · disk0 (NVMe)',
      read: '读取',
      write: '写入',
      nandTemp: 'NAND 温度',
      totalThroughput: '总吞吐',
      usedSpace: '已用空间',
      totalRead: '累计读取',
      totalWrite: '累计写入',
      netKicker: '网络吞吐与接口',
      downlink: '下行',
      uplink: '上行',
      ifaceTunnel: 'Tailscale / 隧道',
      ifaceBridge: '容器网桥',
      ifaceLocal: '本地接口',
      svcAllUp: (total) => `${total} 项核心服务全部运行正常`,
      svcSummary: (up, warn, down) => `${up} 项正常 · ${warn} 项降级 · ${down} 项故障`,
      uptime24h: (pct) => `24h 可用率 ${pct}%`,
      viewAllServices: '查看全部服务详情 →',
    },
    services: {
      title: '核心服务状态',
      allHealthy: (total) => `全部 ${total} 项核心服务运行正常`,
      mixedSummary: (up, warn, down) => `${up} 正常 · ${warn} 降级 · ${down} 故障`,
      lastChecked: (ts) => `最近巡检 ${ts}（每 30 秒自动探测）`,
      filterAll: '全部',
      filterHost: '宿主机',
      filterK8s: 'K8s',
      filterMonitor: '监控',
      scanLocal: '扫描本机',
      addService: '+ 添加服务',
      probing: '探测中…',
      probeNow: '立即探测',
      groups: {
        host: '宿主机核心服务',
        k8s: '容器 / Kubernetes 业务与端口转发',
        monitor: '监控与日志底座（独立自监控）',
      },
      statusUp: '正常',
      statusWarn: '降级',
      statusDown: '异常',
      statusEmpty: '无数据',
      autoDiscovered: '自动发现',
      uptimeTitle: (pct, summary) => `可用率 ${pct}% · ${summary}`,
      rangeStart: { '1h': '-1h', '24h': '-24h', '7d': '-7d', '30d': '-30d' },
      tipUptime: '可用率',
      tipProbes: '探测统计',
      tipLatency: '响应延迟',
      tipNoData: '该时段暂无采集记录',
      tipAllOk: (n) => `${n}/${n} 正常`,
      tipProbeBreakdown: (total, up, warn, down) => {
        const parts = [`${up} 正常`];
        if (warn) parts.push(`${warn} 降级`);
        if (down) parts.push(`${down} 异常`);
        return `${total} 次 · ${parts.join(' / ')}`;
      },
      tipLatencyVal: (avg, max) => (max > avg ? `均 ${avg} ms · 峰 ${max} ms` : `${avg} ms`),
      tipIncidentTitle: '最近异常',
      edit: '编辑',
      remove: '移除',
      viewLogs: '查日志',
      toastLoadDefFailed: '读取服务定义失败',
      toastRemoved: (name) => `已移除监控服务：${name}`,
      toastRemoveFailed: '移除失败',
      toastAdded: (name) => `已纳管服务：${name}`,
    },
    containers: {
      title: '容器与高占用进程',
      sub: (c, p) => `运行中容器 ${c} 个 · 宿主机高占用进程 ${p} 个（每 10 秒刷新）`,
      tabContainers: (n) => `容器 (${n})`,
      tabProcesses: (n) => `宿主机进程 (${n})`,
      searchPlaceholder: '过滤名称 / PID…',
      sortLabel: '排序',
      unsorted: '未排序',
      addSort: '添加排序',
      clearSort: '清空',
      sortHint: 'Shift / ⌘ + 点击列头可叠加排序',
      sortBtnTitle: '点击循环：降序 → 升序 → 清除 · Shift/⌘+点击叠加多列',
      sortFlipTitle: '点击切换升序 / 降序',
      sortRemoveTitle: (lbl) => `清除 ${lbl} 排序`,
      asc: '升序',
      desc: '降序',
      colContainer: '容器',
      colCategory: '分类',
      colStatus: '状态',
      colCpu: 'CPU',
      colMemory: '内存',
      colLogs: '日志',
      colPid: 'PID',
      colProcName: '进程名',
      colCommand: '命令行',
      loading: '加载中…',
      view: '查看',
      emptyContainers: '暂无匹配容器',
      emptyProcesses: '暂无匹配进程',
    },
    logs: {
      title: '统一日志检索',
      sub: (total, svcCount, sinceLabel) => `直连本机 VictoriaLogs（${sinceLabel} 已采集 ${total} 条 · 覆盖 ${svcCount} 个服务 · 保留 14 天）`,
      liveTailOn: 'Live Tail：开',
      liveTailOff: 'Live Tail：关',
      openVmui: '原版 vmui ↗',
      allHosts: (n) => `全部主机 (${n})`,
      allServices: (n) => `全部服务 (${n})`,
      groupHost: '宿主机服务',
      groupK8s: 'K8s / 容器',
      allLevels: '全部级别',
      since15m: '最近 15 分钟',
      since1h: '最近 1 小时',
      since6h: '最近 6 小时',
      since24h: '最近 24 小时',
      since7d: '最近 7 天',
      ariaHost: '选择主机',
      ariaService: '选择服务',
      ariaLevel: '选择日志级别',
      ariaSince: '选择时间范围',
      searchPlaceholder: '输入关键词或 LogsQL 表达式，回车检索…',
      searching: '查询中…',
      search: '检索',
      empty: '当前时间范围与条件下无匹配日志',
      expand24h: '查看最近 24 小时',
      expand7d: '查看最近 7 天',
      resetFilters: '重置筛选条件',
      queryFailed: '日志查询失败',
    },
    alerts: {
      loading: '加载告警配置…',
      title: '告警中心',
      sub: 'Webhook 告警网关 + Telegram Bot API 独立直发兜底，无单点盲区',
      toastRuleUpdated: '告警规则已更新',
      toastDelivered: (ch) => `测试告警已送达（通道：${ch}）`,
      toastFailed: '发送失败，请检查日志',
      webhookKicker: '主通道 · Webhook 告警网关（可选）',
      statusOnline: '在线',
      statusNotReady: '未就绪',
      statusDisabled: '未启用',
      webhookDescPrefix: '目标地址：',
      webhookDescSuffix: '。可对接 AI 排障网关（如 Hermes）或任意告警 Webhook；不可用或未配置时自动走 Telegram 直发。',
      sending: '发送中…',
      testWebhook: '测试 Webhook 通道',
      telegramKicker: '直发通道 · Telegram Bot API',
      telegramReady: (chatId) => `已就绪 (${chatId})`,
      telegramUnconfigured: '未配置',
      telegramDescPrefix: '在 ',
      telegramDescSuffix: ' 配置 Bot Token 与 Chat ID 即可独立生效；另有独立看门狗每 2 分钟巡检监控主进程。',
      testTelegram: '测试 Telegram 直发',
      rulesTitle: '告警规则开关',
      colItem: '监控项',
      colCondition: '条件',
      colStrategy: '策略',
      colEnabled: '启用',
      consecutiveFails: (n) => `连续 ${n} 次`,
      strategyDirect: '强制直发',
      strategyFallback: 'Webhook + 降级',
      eventsTitle: '最近告警与测试记录',
      eventsEmpty: '暂无告警记录，当前全部运行平稳',
      colTime: '时间',
      colEvent: '事件',
      colChannel: '通道',
    },
    serviceModal: {
      checkTypes: {
        http: 'HTTP / JSON 接口',
        tcp: 'TCP 端口连通',
        process: '进程存活 (pgrep)',
        launchd: 'macOS LaunchAgent',
        docker: 'Docker 容器',
        k8s_pod: 'Kubernetes Pod',
        unix_socket: 'Unix Socket',
      },
      severityCritical: '异常 (故障)',
      severityWarn: '异常 (降级)',
      groups: { host: '宿主机核心服务', k8s: '容器 / Kubernetes', monitor: '监控与日志底座' },
      hostLocal: '本机 (local · 自动绑定)',
      hostLocalTag: '本机',
      logAll: '不限 / 全部日志',
      editTitle: '编辑监控服务',
      addTitle: '添加监控服务',
      sub: '将保存为独立声明文件 ~/.config/macmini-monitor/services.d/ui-*.yaml，30 秒热生效',
      close: '关闭',
      nameLabel: '服务名称',
      namePlaceholder: '例如：Redis 缓存 / My API',
      idLabel: '服务标识 ID（可选）',
      idPlaceholder: '自动生成，如 my-api',
      groupLabel: '服务分组',
      hostLabel: '归属主机',
      logLabel: '关联日志服务（查日志 & 告警附带报错）',
      forceDirectLabel: '强制 Telegram 直发告警',
      forceDirectOn: '绕过 Webhook 直接发 Telegram',
      forceDirectOff: '遵循默认通道策略（Webhook + 降级）',
      checksSection: (n) => `组合探测检查（${n} 项）`,
      addCheck: '+ 添加检查项',
      labelPlaceholder: '展示标签（可选）',
      deleteCheck: '删除',
      jsonAssertLabel: 'JSON 断言（可选）：',
      jsonPathPlaceholder: '路径如 gateway_state',
      jsonValPlaceholder: '期望值（留空仅判存在）',
      tcpHostPlaceholder: '主机（默认 127.0.0.1）',
      tcpPortPlaceholder: '端口',
      procPlaceholder: '进程名或命令行关键字（pgrep 匹配）',
      launchdPlaceholder: 'LaunchAgent Label，如 com.example.worker',
      dockerPlaceholder: 'Docker 容器名或关键字',
      k8sNsPlaceholder: 'Namespace（默认 default）',
      k8sPrefixPlaceholder: 'Pod 名称前缀，如 order-api',
      sockPathPlaceholder: 'Socket 路径，如 ~/.colima/default/docker.sock',
      sockHttpPlaceholder: 'HTTP 路径（可选如 /_ping）',
      probeResultPrefix: '探测结果：',
      testing: '测试中…',
      testProbe: '测试探测',
      cancel: '取消',
      saving: '保存中…',
      saveEnable: '保存并启用',
      errNameRequired: '请填写服务名称',
      errCheckRequired: '请至少保留一项探测检查',
      errTestFailed: '测试探测失败',
      errSaveFailed: '保存失败',
      toastUpdated: (name) => `已更新服务：${name}`,
      toastAdded: (name) => `已纳管服务：${name}`,
      zeroCfgTitle: '进阶：容器标签与 Drop-in 零配置约定',
      zeroCfgDesc:
        '在任意 Hub 或子 Mac 上按下方约定声明，无需逐个手工建单，每 30 秒自动纳管并同步日志：',
    },
    discoverModal: {
      title: '扫描本机可监控服务',
      sub: '自动发现本机监听端口、Docker / K8s 容器与用户 LaunchAgents，一键生成探针',
      filterAll: (n) => `全部 (${n})`,
      filterPort: (n) => `监听端口 (${n})`,
      filterContainer: (n) => `容器与 K8s (${n})`,
      filterLaunchAgent: (n) => `LaunchAgents (${n})`,
      scanning: '扫描中…',
      rescan: '重新扫描',
      scanningBody: '正在扫描本机端口、容器与 LaunchAgents…',
      empty: '当前分类下未发现候选项',
      kindPort: '端口',
      kindContainer: '容器',
      alreadyMonitored: '疑似已纳管',
      customize: '自定义',
      adding: '添加中…',
      quickAdd: '+ 纳管',
    },
    wizard: {
      title: '接入新主机',
      tabPair: '配对新 Mac',
      tabNodes: (n) => `节点 (${n})`,
      codeLabel: '一次性配对码',
      clickCopyCode: '点击复制配对码',
      regenCode: '换一个',
      waitingPair: '等待目标 Mac 执行配对…',
      expiresIn: (mmss) => `${mmss} 后失效`,
      expired: '配对码已失效',
      pairedSuccess: (name) => `已成功配对：${name}`,
      viewNodes: '查看节点',
      cmdFresh: '新 Mac',
      cmdJoin: '已安装',
      expand: '展开',
      collapse: '收起',
      copyCmd: '复制配对命令',
      copiedCmd: '已复制配对命令 ✓',
      outboundHint: '子机仅主动出向连接 · 无需开放端口',
      epMeshTitle: 'Tailnet / LAN 网关',
      epMeshSub: '直连免 CF Access · 推荐',
      epHttpsTitle: '公网 HTTPS 入口',
      epHttpsSub: '适合跨网临时配对',
      hubBadge: 'Hub',
      currentHub: '本机 Hub',
      upToDateTag: '已最新',
      offlineBadge: '离线',
      updateBtn: '更新',
      updateToBtn: (tag) => `更新至 ${tag}`,
      updatingBtn: '更新中…',
      updatingPctBtn: (pct) => `更新中 ${pct}%`,
      restartingBtn: '重启中…',
      retryUpdateBtn: '重试更新',
      viewDashboard: '查看监控面板',
      rotateToken: '轮换节点凭证',
      toastRotated: (name, live) =>
        live ? `已轮换凭证并实时推送给 ${name}` : `已轮换 ${name} 凭证（节点重连时需重新 join）`,
      unpairNode: '解绑节点…',
      confirmUnpairTitle: (name) => `确认解绑「${name}」？`,
      confirmUnpairBtn: '确认解绑',
      cancel: '取消',
      toastUnpaired: (name) => `已解绑节点：${name}`,
      toastUpdateSent: (name) => `已向 ${name} 下发后台更新`,
      toastUpdateDone: (name, ver) => `${name} 已更新至 ${ver}`,
      toastUpdateFailed: (name, reason) => `${name} 更新失败：${reason}`,
      updateTimeoutErr: '更新等待超时，请检查子节点日志后重试',
      toastRegenFailed: '刷新配对码失败',
      emptyNodesHint: '当前仅本机 Hub，点击上方「配对新 Mac」接入更多 Mac。',
      beszelGroupTitle: 'Linux / NAS (Beszel)',
      beszelFooterPrompt: '需要监控 Linux / 群晖 NAS？',
      beszelFooterAction: 'Beszel 兼容接入',
      beszelFooterHint:
        '可选兼容：在目标 Linux / NAS 运行 beszel-agent，再打开本机 Beszel (127.0.0.1:8090) 点击 Add System 填入 IP 与端口 45876。',
      copyKey: '复制公钥',
      copied: '已复制 ✓',
      copy: '复制',
      toastCopied: '已复制到剪贴板',
      toastCopyFailed: '复制失败，请手动选中复制',
    },
    update: {
      menuLabel: '版本与更新',
      upToDate: '已是最新',
      updatePill: (tag) => `更新 ${tag}`,
      updatingPill: (pct) => `更新中 ${pct}%`,
      titleAvail: '发现新版本',
      titleUpdating: (tag) => `正在更新至 ${tag}`,
      titleDone: '更新完成',
      titleRecovered: '更新未完成（已自动恢复）',
      titleFailed: '更新失败',
      titleLatest: '已是最新版本',
      subAvail: (date) => `GitHub Release${date ? ` · ${date}` : ''}`,
      subUpdating: '后台原子升级中，可收起窗口继续查看监控',
      subDone: '服务已就绪，即将自动刷新页面',
      subRecovered: (ver) => `当前服务仍稳定运行在 v${ver}`,
      subFailed: '本次升级未能完成，当前监控未受影响',
      subLatest: '当前已运行最新正式 Release',
      subNoRelease: '仓库暂未发布正式 Release',
      viewRelease: 'GitHub Release ↗',
      whatsNew: '更新内容',
      btnUpdateNow: (tag) => `立即更新至 ${tag}`,
      btnStarting: '正在启动更新…',
      btnRetry: '重试更新',
      btnRefreshNow: '立即刷新',
      btnBackground: '后台继续',
      recheck: '重新检查',
      checking: '检查中…',
      back: '返回',
      safeHint: '仅重启 Web，日志与 Tunnel 不断流',
      cliToggle: '终端命令',
      copy: '复制',
      copied: '✓ 已复制',
      checkedAt: (ts) => `上次检查 ${ts}`,
      reconnecting: 'Web 服务正在平滑重启，等待健康检查恢复…',
      reloading: (tag) => `服务已切换至 ${tag}，正在刷新页面…`,
      doneMsg: (tag) => `已升级至 ${tag}，即将自动刷新页面…`,
      recoveredTitle: (ver) => `升级未能完成，已自动恢复至 v${ver}`,
      recoveredDesc: '新版本验证未通过，旧版运行目录已原样恢复，监控采集与公网访问未受影响。',
      failedTitle: '本次更新未能完成',
      notesLatest: [
        '当前主机已运行最新正式 Release（无需操作）',
        '新 Release 发布后将在此静默提示并支持一键更新',
      ],
      notesFallback: ['包含性能优化、问题修复与最新功能改进，详情请点击右上角查看 Release。'],
      steps: [
        '下载官方 GitHub Release 产物并校验',
        '准备前后端与 CLI 运行文件',
        '原子切换运行目录并同步本地 Skill',
        '平滑重启 Web 服务并执行健康检查',
        '新版本就绪，自动刷新页面',
      ],
      toastUpgraded: (tag) => `已成功更新至 ${tag}`,
      toastChecked: '已刷新 GitHub Releases 状态',
      toastCheckFailed: '检查更新失败，请稍后重试',
      toastCopied: '已复制：mhm update',
      toastStartFailed: (err) => `启动更新失败：${err}`,
    },
  },

  en: {
    langTag: 'en-US',
    pageTitle: 'Mac Host Monitor',
    sidebar: {
      managedHosts: 'Managed Hosts',
      addNode: '+ Add',
      addNodeTitle: 'Onboard new hosts & container auto-discovery guide',
      views: 'Views',
      perf: 'Overview',
      services: 'Services',
      containers: 'Containers & Procs',
      logs: 'Logs',
      alerts: 'Alerts',
      light: 'Light',
      dark: 'Dark',
      entryTooltip: 'Active Access Endpoint',
      connectingStream: 'Connecting to live host stream…',
      toastRefreshed: 'Service probes refreshed',
      perfShort: 'Perf',
      servicesShort: 'Services',
      containersShort: 'Apps',
      logsShort: 'Logs',
      alertsShort: 'Alerts',
      switchHost: 'Managed Hosts',
      preferences: 'Preferences',
      appearance: 'Appearance',
      language: 'Language',
      done: 'Done',
    },
    chart: { now: 'Now', noData: 'No data' },
    perf: {
      title: 'Performance Overview',
      unifiedMemory: 'Unified Memory',
      uptimePrefix: 'Uptime',
      live2s: 'Live 2s',
      ranges: { '1h': '1h', '24h': '24h', '7d': '7d', '30d': '30d' },
      coresUnit: (n) => `${n} Cores`,
      uptimeDayHour: (d, h) => `${d}d ${h}h`,
      uptimeHourMin: (h, m) => `${h}h ${m}m`,
      uptimeMin: (m) => `${m}m`,
      cpuKicker: 'Processor · CPU',
      cpuUser: 'User',
      cpuSystem: 'Sys',
      sCore: 'S-Core',
      pCore: 'P-Core',
      cpuUsage: 'CPU Usage',
      coresTitle: 'Per-core load: gray P-Core, blue S-Core',
      loadAvg: 'Load Avg',
      cpuPower: 'CPU Power',
      activeRatio: 'Active Ratio',
      idlePct: 'Idle',
      memKicker: 'Unified Memory',
      memPressure: 'Pressure',
      pressureHigh: 'High',
      pressureElevated: 'Elevated',
      pressureNormal: 'Normal',
      memBarTitle: 'App / Wired / Compressed / Cached',
      memApp: 'App',
      memWired: 'Wired',
      memCompressed: 'Compressed',
      memCached: 'Cached',
      memUsedPct: 'Used',
      memAvail: 'Available',
      memPower: 'DRAM Power',
      gpuAndPower: (name) => `${name} & System Power`,
      sysPower: 'System Power',
      vramActive: 'VRAM Active',
      gpuLoad: 'GPU Load',
      socPower: 'SoC Package',
      dcInPower: 'DC-In Power',
      gpuPower: 'GPU Power',
      anePower: 'Neural Engine (ANE)',
      ramDcsPower: 'DCS / RAM Power',
      thermalKicker: (count) => `Thermals & Cooling · ${count} Sensors`,
      cpuAvg: 'CPU Avg',
      peak: 'Peak',
      fan: 'Fan',
      peakTemp: 'Peak Temp',
      cpuAvgTemp: 'CPU Avg',
      gpuAvgTemp: 'GPU Avg',
      diskKicker: 'Storage & Disk I/O · disk0 (NVMe)',
      read: 'Read',
      write: 'Write',
      nandTemp: 'NAND Temp',
      totalThroughput: 'Throughput',
      usedSpace: 'Used Space',
      totalRead: 'Total Read',
      totalWrite: 'Total Written',
      netKicker: 'Network & Interfaces',
      downlink: 'Down',
      uplink: 'Up',
      ifaceTunnel: 'Tailscale / Tunnel',
      ifaceBridge: 'Container Bridge',
      ifaceLocal: 'Local Interface',
      svcAllUp: (total) => `All ${total} core services operational`,
      svcSummary: (up, warn, down) => `${up} Healthy · ${warn} Degraded · ${down} Down`,
      uptime24h: (pct) => `24h Uptime ${pct}%`,
      viewAllServices: 'View all services →',
    },
    services: {
      title: 'Core Services',
      allHealthy: (total) => `All ${total} services healthy`,
      mixedSummary: (up, warn, down) => `${up} Up · ${warn} Warn · ${down} Down`,
      lastChecked: (ts) => `Last check ${ts} (every 30s)`,
      filterAll: 'All',
      filterHost: 'Host',
      filterK8s: 'K8s',
      filterMonitor: 'Monitor',
      scanLocal: 'Scan Host',
      addService: '+ Add Service',
      probing: 'Probing…',
      probeNow: 'Probe Now',
      groups: {
        host: 'Host Core Services',
        k8s: 'Containers / Kubernetes & Port-Forwards',
        monitor: 'Monitoring & Log Stack (Self-Monitored)',
      },
      statusUp: 'Healthy',
      statusWarn: 'Degraded',
      statusDown: 'Down',
      statusEmpty: 'No Data',
      autoDiscovered: 'Auto',
      uptimeTitle: (pct, summary) => `Uptime ${pct}% · ${summary}`,
      rangeStart: { '1h': '-1h', '24h': '-24h', '7d': '-7d', '30d': '-30d' },
      tipUptime: 'Uptime',
      tipProbes: 'Probes',
      tipLatency: 'Latency',
      tipNoData: 'No probes recorded in this window',
      tipAllOk: (n) => `${n}/${n} OK`,
      tipProbeBreakdown: (total, up, warn, down) => {
        const parts = [`${up} OK`];
        if (warn) parts.push(`${warn} warn`);
        if (down) parts.push(`${down} down`);
        return `${total} total · ${parts.join(' / ')}`;
      },
      tipLatencyVal: (avg, max) => (max > avg ? `avg ${avg} ms · max ${max} ms` : `${avg} ms`),
      tipIncidentTitle: 'Latest Incident',
      edit: 'Edit',
      remove: 'Remove',
      viewLogs: 'Logs',
      toastLoadDefFailed: 'Failed to load service definition',
      toastRemoved: (name) => `Removed service: ${name}`,
      toastRemoveFailed: 'Failed to remove service',
      toastAdded: (name) => `Added service: ${name}`,
    },
    containers: {
      title: 'Containers & Top Processes',
      sub: (c, p) => `${c} running containers · ${p} top host processes (refreshes every 10s)`,
      tabContainers: (n) => `Containers (${n})`,
      tabProcesses: (n) => `Processes (${n})`,
      searchPlaceholder: 'Filter name / PID…',
      sortLabel: 'Sort',
      unsorted: 'Unsorted',
      addSort: 'Add Sort',
      clearSort: 'Clear',
      sortHint: 'Shift / ⌘ + Click header to multi-sort',
      sortBtnTitle: 'Click to cycle: desc → asc → clear · Shift/⌘+Click to stack',
      sortFlipTitle: 'Click to flip asc / desc',
      sortRemoveTitle: (lbl) => `Clear ${lbl} sort`,
      asc: 'Asc',
      desc: 'Desc',
      colContainer: 'Container',
      colCategory: 'Category',
      colStatus: 'Status',
      colCpu: 'CPU',
      colMemory: 'Memory',
      colLogs: 'Logs',
      colPid: 'PID',
      colProcName: 'Process',
      colCommand: 'Command',
      loading: 'Loading…',
      view: 'View',
      emptyContainers: 'No matching containers',
      emptyProcesses: 'No matching processes',
    },
    logs: {
      title: 'Unified Logs',
      sub: (total, svcCount, sinceLabel) => `Connected to local VictoriaLogs (${sinceLabel}: ${total} entries · ${svcCount} services · 14d retention)`,
      liveTailOn: 'Live Tail: On',
      liveTailOff: 'Live Tail: Off',
      openVmui: 'Open vmui ↗',
      allHosts: (n) => `All Hosts (${n})`,
      allServices: (n) => `All Services (${n})`,
      groupHost: 'Host Services',
      groupK8s: 'K8s / Containers',
      allLevels: 'All Levels',
      since15m: 'Last 15m',
      since1h: 'Last 1h',
      since6h: 'Last 6h',
      since24h: 'Last 24h',
      since7d: 'Last 7d',
      ariaHost: 'Select host',
      ariaService: 'Select service',
      ariaLevel: 'Select level',
      ariaSince: 'Select time range',
      searchPlaceholder: 'Search keywords or LogsQL expression, press Enter…',
      searching: 'Querying…',
      search: 'Query',
      empty: 'No matching logs for the selected time range and filters',
      expand24h: 'Expand to 24h',
      expand7d: 'Expand to 7d',
      resetFilters: 'Reset filters',
      queryFailed: 'Log query failed',
    },
    alerts: {
      loading: 'Loading alert configuration…',
      title: 'Alert Center',
      sub: 'Optional Webhook gateway + independent Telegram Bot API direct fallback with zero single point of failure',
      toastRuleUpdated: 'Alert rule updated',
      toastDelivered: (ch) => `Test alert delivered (${ch})`,
      toastFailed: 'Delivery failed — check logs',
      webhookKicker: 'Primary · Webhook Gateway (Optional)',
      statusOnline: 'Online',
      statusNotReady: 'Not Ready',
      statusDisabled: 'Disabled',
      webhookDescPrefix: 'Target: ',
      webhookDescSuffix: '. Connects to AI triage gateways (e.g. Hermes) or any Webhook; falls back to direct Telegram when offline.',
      sending: 'Sending…',
      testWebhook: 'Test Webhook',
      telegramKicker: 'Direct · Telegram Bot API',
      telegramReady: (chatId) => `Ready (${chatId})`,
      telegramUnconfigured: 'Unconfigured',
      telegramDescPrefix: 'Configure Bot Token & Chat ID in ',
      telegramDescSuffix: ' for standalone delivery; an independent watchdog also checks the monitor every 2 minutes.',
      testTelegram: 'Test Direct Telegram',
      rulesTitle: 'Alert Rules',
      colItem: 'Target',
      colCondition: 'Condition',
      colStrategy: 'Routing',
      colEnabled: 'Enabled',
      consecutiveFails: (n) => `${n} consecutive`,
      strategyDirect: 'Direct',
      strategyFallback: 'Webhook',
      eventsTitle: 'Recent Alerts & Tests',
      eventsEmpty: 'No recent alerts — all systems nominal',
      colTime: 'Time',
      colEvent: 'Event',
      colChannel: 'Channel',
    },
    serviceModal: {
      checkTypes: {
        http: 'HTTP / JSON Endpoint',
        tcp: 'TCP Port',
        process: 'Process (pgrep)',
        launchd: 'macOS LaunchAgent',
        docker: 'Docker Container',
        k8s_pod: 'Kubernetes Pod',
        unix_socket: 'Unix Socket',
      },
      severityCritical: 'Critical (Down)',
      severityWarn: 'Warning (Degraded)',
      groups: { host: 'Host Core Services', k8s: 'Containers / Kubernetes', monitor: 'Monitoring Stack' },
      hostLocal: 'This Host (local · auto)',
      hostLocalTag: 'Local',
      logAll: 'Any / All Logs',
      editTitle: 'Edit Monitored Service',
      addTitle: 'Add Monitored Service',
      sub: 'Saved to ~/.config/macmini-monitor/services.d/ui-*.yaml and hot-reloaded within 30s',
      close: 'Close',
      nameLabel: 'Service Name',
      namePlaceholder: 'e.g. Redis Cache / My API',
      idLabel: 'Service ID (optional)',
      idPlaceholder: 'Auto-generated, e.g. my-api',
      groupLabel: 'Group',
      hostLabel: 'Host',
      logLabel: 'Linked Log Service (logs & alert error snippets)',
      forceDirectLabel: 'Force Direct Telegram Alert',
      forceDirectOn: 'Bypass Webhook and send directly via Telegram',
      forceDirectOff: 'Use default policy (Webhook + Fallback)',
      checksSection: (n) => `Composable Checks (${n})`,
      addCheck: '+ Add Check',
      labelPlaceholder: 'Badge label (optional)',
      deleteCheck: 'Remove',
      jsonAssertLabel: 'JSON Assertion (optional):',
      jsonPathPlaceholder: 'Path e.g. status',
      jsonValPlaceholder: 'Expected value (blank = exists)',
      tcpHostPlaceholder: 'Host (default 127.0.0.1)',
      tcpPortPlaceholder: 'Port',
      procPlaceholder: 'Process name or cmdline pattern (pgrep)',
      launchdPlaceholder: 'LaunchAgent label e.g. com.example.worker',
      dockerPlaceholder: 'Docker container name or substring',
      k8sNsPlaceholder: 'Namespace (default)',
      k8sPrefixPlaceholder: 'Pod name prefix e.g. order-api',
      sockPathPlaceholder: 'Socket path e.g. ~/.colima/default/docker.sock',
      sockHttpPlaceholder: 'HTTP path (optional e.g. /_ping)',
      probeResultPrefix: 'Probe Result: ',
      testing: 'Testing…',
      testProbe: 'Test Probe',
      cancel: 'Cancel',
      saving: 'Saving…',
      saveEnable: 'Save & Enable',
      errNameRequired: 'Please enter a service name',
      errCheckRequired: 'Keep at least one check',
      errTestFailed: 'Probe test failed',
      errSaveFailed: 'Save failed',
      toastUpdated: (name) => `Updated service: ${name}`,
      toastAdded: (name) => `Added service: ${name}`,
      zeroCfgTitle: 'Advanced: Zero-Config Container Labels & Drop-In',
      zeroCfgDesc:
        'Declare workloads directly on any Hub or Sub-Node Mac using labels or YAML drop-ins — discovered automatically every 30s:',
    },
    discoverModal: {
      title: 'Scan Local Services',
      sub: 'Automatically discovers listening TCP ports, Docker/K8s containers, and user LaunchAgents',
      filterAll: (n) => `All (${n})`,
      filterPort: (n) => `Ports (${n})`,
      filterContainer: (n) => `Containers (${n})`,
      filterLaunchAgent: (n) => `LaunchAgents (${n})`,
      scanning: 'Scanning…',
      rescan: 'Rescan',
      scanningBody: 'Scanning local ports, containers, and LaunchAgents…',
      empty: 'No candidates found in this category',
      kindPort: 'Port',
      kindContainer: 'Container',
      alreadyMonitored: 'Likely Monitored',
      customize: 'Customize',
      adding: 'Adding…',
      quickAdd: '+ Monitor',
    },
    wizard: {
      title: 'Add & Manage Nodes',
      tabPair: 'Pair New Mac',
      tabNodes: (n) => `Nodes (${n})`,
      codeLabel: 'One-Time Pairing Code',
      clickCopyCode: 'Click to copy pairing code',
      regenCode: 'Regenerate',
      waitingPair: 'Waiting for target Mac to pair…',
      expiresIn: (mmss) => `Expires in ${mmss}`,
      expired: 'Code expired',
      pairedSuccess: (name) => `Paired: ${name}`,
      viewNodes: 'View Nodes',
      cmdFresh: 'New Mac',
      cmdJoin: 'Existing',
      expand: 'Expand',
      collapse: 'Collapse',
      copyCmd: 'Copy Pairing Command',
      copiedCmd: 'Pairing Command Copied ✓',
      outboundHint: 'Outbound-only from sub-node · Zero open ports',
      epMeshTitle: 'Tailnet / LAN Gateway',
      epMeshSub: 'Direct · Bypasses CF Access · Recommended',
      epHttpsTitle: 'Public HTTPS Origin',
      epHttpsSub: 'For temporary remote pairing',
      hubBadge: 'Hub',
      currentHub: 'This Hub',
      upToDateTag: 'Up to date',
      offlineBadge: 'Offline',
      updateBtn: 'Update',
      updateToBtn: (tag) => `Update to ${tag}`,
      updatingBtn: 'Updating…',
      updatingPctBtn: (pct) => `Updating ${pct}%`,
      restartingBtn: 'Restarting…',
      retryUpdateBtn: 'Retry',
      viewDashboard: 'Open Dashboard',
      rotateToken: 'Rotate Node Credential',
      toastRotated: (name, live) =>
        live ? `Credential rotated & pushed live to ${name}` : `Credential rotated for ${name}`,
      unpairNode: 'Unpair Node…',
      confirmUnpairTitle: (name) => `Unpair "${name}"?`,
      confirmUnpairBtn: 'Unpair',
      cancel: 'Cancel',
      toastUnpaired: (name) => `Unpaired node: ${name}`,
      toastUpdateSent: (name) => `Triggered background update on ${name}`,
      toastUpdateDone: (name, ver) => `${name} updated to ${ver}`,
      toastUpdateFailed: (name, reason) => `${name} update failed: ${reason}`,
      updateTimeoutErr: 'Update timed out — check sub-node logs and retry',
      toastRegenFailed: 'Failed to issue pairing code',
      emptyNodesHint: 'Only this Hub is connected. Switch to Pair New Mac to add sub-nodes.',
      beszelGroupTitle: 'Linux / NAS (Beszel)',
      beszelFooterPrompt: 'Need Linux / NAS support?',
      beszelFooterAction: 'Beszel compatibility',
      beszelFooterHint:
        'Optional compatibility: deploy beszel-agent on Linux / NAS, then open local Beszel (127.0.0.1:8090) -> Add System (port 45876).',
      copyKey: 'Copy Key',
      copied: 'Copied ✓',
      copy: 'Copy',
      toastCopied: 'Copied to clipboard',
      toastCopyFailed: 'Copy failed — please copy manually',
    },
    update: {
      menuLabel: 'Software Update',
      upToDate: 'Up to date',
      updatePill: (tag) => tag,
      updatingPill: (pct) => `Updating ${pct}%`,
      titleAvail: 'Update Available',
      titleUpdating: (tag) => `Updating to ${tag}`,
      titleDone: 'Update Installed',
      titleRecovered: 'Update Automatically Recovered',
      titleFailed: 'Update Failed',
      titleLatest: 'Up to Date',
      subAvail: (date) => `GitHub Release${date ? ` · ${date}` : ''}`,
      subUpdating: 'Running atomically in background — safe to hide',
      subDone: 'Service healthy — reloading page automatically',
      subRecovered: (ver) => `Monitor remains online on v${ver}`,
      subFailed: 'Update could not complete; monitor remains online',
      subLatest: 'Running the latest official Release',
      subNoRelease: 'No official GitHub Releases published yet',
      viewRelease: 'GitHub Release ↗',
      whatsNew: "What's New",
      btnUpdateNow: (tag) => `Update to ${tag}`,
      btnStarting: 'Starting…',
      btnRetry: 'Retry Update',
      btnRefreshNow: 'Reload Now',
      btnBackground: 'Hide',
      recheck: 'Check Again',
      checking: 'Checking…',
      back: 'Back',
      safeHint: 'Restarts web only · zero log/Tunnel drop',
      cliToggle: 'CLI',
      copy: 'Copy',
      copied: '✓ Copied',
      checkedAt: (ts) => `Checked ${ts}`,
      reconnecting: 'Web process restarting — waiting for health check…',
      reloading: (tag) => `Switched to ${tag} — reloading page…`,
      doneMsg: (tag) => `Updated to ${tag} — reloading page…`,
      recoveredTitle: (ver) => `Update failed — automatically restored v${ver}`,
      recoveredDesc: 'Post-update verification did not pass; the previous runtime was restored with zero downtime.',
      failedTitle: 'Update could not be completed',
      notesLatest: [
        'This host is already running the latest official Release',
        'Future Releases will appear quietly here with one-click update',
      ],
      notesFallback: ['Includes improvements and fixes. Open Release Notes above for full details.'],
      steps: [
        'Download & verify official GitHub Release',
        'Prepare web, server & CLI bundles',
        'Atomically swap runtime & sync local skills',
        'Smoothly restart web service & verify health',
        'Ready — reload page automatically',
      ],
      toastUpgraded: (tag) => `Successfully updated to ${tag}`,
      toastChecked: 'Refreshed from GitHub Releases',
      toastCheckFailed: 'Could not reach GitHub Releases',
      toastCopied: 'Copied: mhm update',
      toastStartFailed: (err) => `Failed to start update: ${err}`,
    },
  },

  ja: {
    langTag: 'ja-JP',
    pageTitle: 'Mac Host Monitor — ホスト状態監視',
    sidebar: {
      managedHosts: '管理ホスト',
      addNode: '+ 接続',
      addNodeTitle: '新規ホスト接続・コンテナ自動検出ガイド',
      views: '監視ビュー',
      perf: 'パフォーマンス',
      services: 'サービス状態',
      containers: 'コンテナ・プロセス',
      logs: 'ログ検索',
      alerts: 'アラート',
      light: 'ライト',
      dark: 'ダーク',
      entryTooltip: '現在のアクセス入口',
      connectingStream: 'ローカル監視ストリームへ接続中…',
      toastRefreshed: 'サービス死活監視を更新しました',
      perfShort: '性能',
      servicesShort: 'サービス',
      containersShort: 'コンテナ',
      logsShort: 'ログ',
      alertsShort: 'アラート',
      switchHost: 'ホスト切替',
      preferences: '環境設定',
      appearance: '外観モード',
      language: '表示言語',
      done: '完了',
    },
    chart: { now: '現在', noData: 'データなし' },
    perf: {
      title: 'パフォーマンス概況',
      unifiedMemory: 'ユニファイドメモリ',
      uptimePrefix: '稼働',
      live2s: 'リアルタイム 2s',
      ranges: { '1h': '1時間', '24h': '24時間', '7d': '7日', '30d': '30日' },
      coresUnit: (n) => `${n} コア`,
      uptimeDayHour: (d, h) => `${d}日 ${h}時間`,
      uptimeHourMin: (h, m) => `${h}時間 ${m}分`,
      uptimeMin: (m) => `${m}分`,
      cpuKicker: 'プロセッサ · CPU',
      cpuUser: 'ユーザー',
      cpuSystem: 'システム',
      sCore: 'S コア',
      pCore: 'P コア',
      cpuUsage: 'CPU 使用率',
      coresTitle: 'コア別リアルタイム負荷：グレー P-Core、ブルー S-Core',
      loadAvg: 'ロードアベレージ',
      cpuPower: 'CPU 電力',
      activeRatio: 'アクティブ率',
      idlePct: 'アイドル率',
      memKicker: 'ユニファイドメモリ',
      memPressure: 'メモリ圧迫度',
      pressureHigh: '高負荷',
      pressureElevated: 'やや高',
      pressureNormal: '正常',
      memBarTitle: 'アプリ / 確保済み / 圧縮 / キャッシュ',
      memApp: 'アプリ',
      memWired: '確保済み',
      memCompressed: '圧縮',
      memCached: 'キャッシュ',
      memUsedPct: '使用率',
      memAvail: '空きメモリ',
      memPower: 'メモリ電力',
      gpuAndPower: (name) => `${name} とシステム電力`,
      sysPower: 'システム電力',
      vramActive: 'VRAM 使用中',
      gpuLoad: 'GPU 負荷',
      socPower: 'SoC 合計電力',
      dcInPower: '電源入力 (DC-In)',
      gpuPower: 'GPU 電力',
      anePower: 'Neural Engine (ANE)',
      ramDcsPower: 'DCS / RAM 電力',
      thermalKicker: (count) => `温度と冷却 · ${count} センサー`,
      cpuAvg: 'CPU 平均',
      peak: 'ピーク',
      fan: 'ファン',
      peakTemp: 'ピーク温度',
      cpuAvgTemp: 'CPU 平均温度',
      gpuAvgTemp: 'GPU 平均温度',
      diskKicker: 'ストレージ & ディスク I/O · disk0 (NVMe)',
      read: '読込',
      write: '書込',
      nandTemp: 'NAND 温度',
      totalThroughput: '合計スループット',
      usedSpace: '使用率',
      totalRead: '累計読込',
      totalWrite: '累計書込',
      netKicker: 'ネットワーク & インターフェース',
      downlink: '受信',
      uplink: '送信',
      ifaceTunnel: 'Tailscale / トンネル',
      ifaceBridge: 'コンテナブリッジ',
      ifaceLocal: 'ローカル IF',
      svcAllUp: (total) => `全 ${total} 件の主要サービスが正常稼働中`,
      svcSummary: (up, warn, down) => `正常 ${up} · 劣化 ${warn} · 障害 ${down}`,
      uptime24h: (pct) => `24h 稼働率 ${pct}%`,
      viewAllServices: '全サービス詳細を見る →',
    },
    services: {
      title: '主要サービス状態',
      allHealthy: (total) => `全 ${total} 件のサービスが正常稼働中`,
      mixedSummary: (up, warn, down) => `正常 ${up} · 劣化 ${warn} · 障害 ${down}`,
      lastChecked: (ts) => `最終巡回 ${ts}（30 秒ごとに自動監視）`,
      filterAll: 'すべて',
      filterHost: 'ホスト',
      filterK8s: 'K8s',
      filterMonitor: '監視基盤',
      scanLocal: 'ローカル検出',
      addService: '+ サービス追加',
      probing: '検証中…',
      probeNow: '今すぐ検証',
      groups: {
        host: 'ホスト主要サービス',
        k8s: 'コンテナ / Kubernetes・ポート転送',
        monitor: '監視・ログ基盤（独立自己監視）',
      },
      statusUp: '正常',
      statusWarn: '劣化',
      statusDown: '異常',
      statusEmpty: 'データなし',
      autoDiscovered: '自動検出',
      uptimeTitle: (pct, summary) => `稼働率 ${pct}% · ${summary}`,
      rangeStart: { '1h': '-1h', '24h': '-24h', '7d': '-7d', '30d': '-30d' },
      tipUptime: '稼働率',
      tipProbes: '検証回数',
      tipLatency: '応答遅延',
      tipNoData: 'この期間の計測データなし',
      tipAllOk: (n) => `${n}/${n} 正常`,
      tipProbeBreakdown: (total, up, warn, down) => {
        const parts = [`${up} 正常`];
        if (warn) parts.push(`${warn} 劣化`);
        if (down) parts.push(`${down} 異常`);
        return `${total} 回 · ${parts.join(' / ')}`;
      },
      tipLatencyVal: (avg, max) => (max > avg ? `平均 ${avg} ms · 最大 ${max} ms` : `${avg} ms`),
      tipIncidentTitle: '直近の異常',
      edit: '編集',
      remove: '削除',
      viewLogs: 'ログ',
      toastLoadDefFailed: 'サービス定義の読み込みに失敗しました',
      toastRemoved: (name) => `監視サービスを削除しました：${name}`,
      toastRemoveFailed: '削除に失敗しました',
      toastAdded: (name) => `監視対象に追加しました：${name}`,
    },
    containers: {
      title: 'コンテナ・高負荷プロセス',
      sub: (c, p) => `稼働中コンテナ ${c} 件 · ホスト上位プロセス ${p} 件（10 秒更新）`,
      tabContainers: (n) => `コンテナ (${n})`,
      tabProcesses: (n) => `ホストプロセス (${n})`,
      searchPlaceholder: '名前 / PID で絞り込み…',
      sortLabel: '並び替え',
      unsorted: '未指定',
      addSort: '条件追加',
      clearSort: 'クリア',
      sortHint: 'Shift / ⌘ + 列ヘッダークリックで複数ソート',
      sortBtnTitle: 'クリックで切替：降順 → 昇順 → 解除 · Shift/⌘+クリックで複数条件',
      sortFlipTitle: 'クリックで昇順 / 降順を切替',
      sortRemoveTitle: (lbl) => `${lbl} の並び替えを解除`,
      asc: '昇順',
      desc: '降順',
      colContainer: 'コンテナ',
      colCategory: '分類',
      colStatus: '状態',
      colCpu: 'CPU',
      colMemory: 'メモリ',
      colLogs: 'ログ',
      colPid: 'PID',
      colProcName: 'プロセス名',
      colCommand: 'コマンドライン',
      loading: '読み込み中…',
      view: '表示',
      emptyContainers: '一致するコンテナがありません',
      emptyProcesses: '一致するプロセスがありません',
    },
    logs: {
      title: '統合ログ検索',
      sub: (total, svcCount, sinceLabel) => `ローカル VictoriaLogs 直結（${sinceLabel} 収集 ${total} 件 · ${svcCount} サービス · 14 日保持）`,
      liveTailOn: 'Live Tail：オン',
      liveTailOff: 'Live Tail：オフ',
      openVmui: 'vmui を開く ↗',
      allHosts: (n) => `全ホスト (${n})`,
      allServices: (n) => `全サービス (${n})`,
      groupHost: 'ホストサービス',
      groupK8s: 'K8s / コンテナ',
      allLevels: '全レベル',
      since15m: '直近 15 分',
      since1h: '直近 1 時間',
      since6h: '直近 6 時間',
      since24h: '直近 24 時間',
      since7d: '直近 7 日',
      ariaHost: 'ホストを選択',
      ariaService: 'サービスを選択',
      ariaLevel: 'ログレベルを選択',
      ariaSince: '期間を選択',
      searchPlaceholder: 'キーワードまたは LogsQL 式を入力して Enter…',
      searching: '検索中…',
      search: '検索',
      empty: '指定条件に一致するログがありません',
      expand24h: '直近 24 時間に拡大',
      expand7d: '直近 7 日間に拡大',
      resetFilters: '条件をリセット',
      queryFailed: 'ログ検索に失敗しました',
    },
    alerts: {
      loading: 'アラート設定を読み込み中…',
      title: 'アラートセンター',
      sub: 'Webhook ゲートウェイ + Telegram Bot API 独立直送信フォールバックで単一障害点を排除',
      toastRuleUpdated: 'アラートルールを更新しました',
      toastDelivered: (ch) => `テスト通知を送信しました（経路：${ch}）`,
      toastFailed: '送信に失敗しました。ログを確認してください',
      webhookKicker: '主経路 · Webhook アラートゲートウェイ（任意）',
      statusOnline: 'オンライン',
      statusNotReady: '未準備',
      statusDisabled: '無効',
      webhookDescPrefix: '送信先：',
      webhookDescSuffix: '。AI 障害調査ゲートウェイ（Hermes 等）や任意の Webhook へ連携。未設定または障害時は Telegram 直送信へ自動切替。',
      sending: '送信中…',
      testWebhook: 'Webhook テスト',
      telegramKicker: '直送信 · Telegram Bot API',
      telegramReady: (chatId) => `準備完了 (${chatId})`,
      telegramUnconfigured: '未設定',
      telegramDescPrefix: '',
      telegramDescSuffix: ' に Bot Token と Chat ID を設定するだけで単独動作。独立 Watchdog が 2 分ごとに監視本体も巡回します。',
      testTelegram: 'Telegram 直送信テスト',
      rulesTitle: 'アラートルール',
      colItem: '対象',
      colCondition: '条件',
      colStrategy: '通知経路',
      colEnabled: '有効',
      consecutiveFails: (n) => `連続 ${n} 回`,
      strategyDirect: '直送信',
      strategyFallback: 'Webhook',
      eventsTitle: '最近のアラート・テスト履歴',
      eventsEmpty: 'アラート履歴はありません。すべて安定稼働中です',
      colTime: '時刻',
      colEvent: 'イベント',
      colChannel: '経路',
    },
    serviceModal: {
      checkTypes: {
        http: 'HTTP / JSON エンドポイント',
        tcp: 'TCP ポート疎通',
        process: 'プロセス生存 (pgrep)',
        launchd: 'macOS LaunchAgent',
        docker: 'Docker コンテナ',
        k8s_pod: 'Kubernetes Pod',
        unix_socket: 'Unix Socket',
      },
      severityCritical: '障害 (Critical)',
      severityWarn: '劣化 (Warning)',
      groups: { host: 'ホスト主要サービス', k8s: 'コンテナ / Kubernetes', monitor: '監視・ログ基盤' },
      hostLocal: 'この Mac (local · 自動紐付け)',
      hostLocalTag: 'ローカル',
      logAll: '指定なし / 全ログ',
      editTitle: '監視サービスを編集',
      addTitle: '監視サービスを追加',
      sub: '~/.config/macmini-monitor/services.d/ui-*.yaml へ保存され、30 秒以内に自動反映されます',
      close: '閉じる',
      nameLabel: 'サービス名',
      namePlaceholder: '例：Redis キャッシュ / My API',
      idLabel: 'サービス ID（任意）',
      idPlaceholder: '自動生成（例：my-api）',
      groupLabel: 'グループ',
      hostLabel: '対象ホスト',
      logLabel: '連携ログサービス（ログ遷移 & 障害通知のエラー抜粋）',
      forceDirectLabel: 'Telegram 直送信を強制',
      forceDirectOn: 'Webhook を経由せず Telegram へ直接送信',
      forceDirectOff: '標準ポリシーを使用（Webhook + 自動切替）',
      checksSection: (n) => `複合チェック項目（${n} 件）`,
      addCheck: '+ チェック追加',
      labelPlaceholder: '表示ラベル（任意）',
      deleteCheck: '削除',
      jsonAssertLabel: 'JSON パス検証（任意）：',
      jsonPathPlaceholder: 'パス例 status',
      jsonValPlaceholder: '期待値（空欄は存在確認）',
      tcpHostPlaceholder: 'ホスト（既定 127.0.0.1）',
      tcpPortPlaceholder: 'ポート',
      procPlaceholder: 'プロセス名またはコマンド一致文字列 (pgrep)',
      launchdPlaceholder: 'LaunchAgent ラベル（例：com.example.worker）',
      dockerPlaceholder: 'Docker コンテナ名またはキーワード',
      k8sNsPlaceholder: 'Namespace（既定 default）',
      k8sPrefixPlaceholder: 'Pod 名プレフィックス（例：order-api）',
      sockPathPlaceholder: 'Socket パス（例：~/.colima/default/docker.sock）',
      sockHttpPlaceholder: 'HTTP パス（任意 例：/_ping）',
      probeResultPrefix: '検証結果：',
      testing: 'テスト中…',
      testProbe: '疎通テスト',
      cancel: 'キャンセル',
      saving: '保存中…',
      saveEnable: '保存して有効化',
      errNameRequired: 'サービス名を入力してください',
      errCheckRequired: '少なくとも 1 件のチェックを残してください',
      errTestFailed: '疎通テストに失敗しました',
      errSaveFailed: '保存に失敗しました',
      toastUpdated: (name) => `サービスを更新しました：${name}`,
      toastAdded: (name) => `サービスを追加しました：${name}`,
      zeroCfgTitle: '詳細：コンテナラベル & Drop-in ゼロ設定規約',
      zeroCfgDesc:
        'Hub や子 Mac 上で以下の規約に従って定義すると、手動登録なしで 30 秒ごとに自動検出・ログ連携されます：',
    },
    discoverModal: {
      title: 'ローカル監視対象をスキャン',
      sub: '待受 TCP ポート・Docker/K8s コンテナ・ユーザー LaunchAgents を自動検出し、ワンクリックで監視登録します',
      filterAll: (n) => `すべて (${n})`,
      filterPort: (n) => `待受ポート (${n})`,
      filterContainer: (n) => `コンテナ・K8s (${n})`,
      filterLaunchAgent: (n) => `LaunchAgents (${n})`,
      scanning: 'スキャン中…',
      rescan: '再スキャン',
      scanningBody: 'ローカルポート・コンテナ・LaunchAgents をスキャン中…',
      empty: 'このカテゴリに候補が見つかりません',
      kindPort: 'ポート',
      kindContainer: 'コンテナ',
      alreadyMonitored: '登録済みの可能性',
      customize: '詳細設定',
      adding: '追加中…',
      quickAdd: '+ 監視追加',
    },
    wizard: {
      title: 'ノード接続と管理',
      tabPair: '新規 Mac ペアリング',
      tabNodes: (n) => `ノード (${n})`,
      codeLabel: 'ワンタイムペアリングコード',
      clickCopyCode: 'クリックしてコードをコピー',
      regenCode: '再生成',
      waitingPair: '対象 Mac からのペアリング待機中…',
      expiresIn: (mmss) => `あと ${mmss} で失効`,
      expired: 'コード失効',
      pairedSuccess: (name) => `ペアリング完了：${name}`,
      viewNodes: 'ノードを見る',
      cmdFresh: '新規 Mac',
      cmdJoin: '導入済み',
      expand: '展開',
      collapse: '閉じる',
      copyCmd: 'ペアリングコマンドをコピー',
      copiedCmd: 'コピーしました ✓',
      outboundHint: '子ノードから外向き接続のみ・ポート開放不要',
      epMeshTitle: 'Tailnet / LAN ゲートウェイ',
      epMeshSub: 'CF Access 不要の直接通信・推奨',
      epHttpsTitle: '公開 HTTPS エントリ',
      epHttpsSub: '別ネットワークからの一時接続向け',
      hubBadge: 'Hub',
      currentHub: 'ローカル Hub',
      upToDateTag: '最新',
      offlineBadge: 'オフライン',
      updateBtn: '更新',
      updateToBtn: (tag) => `${tag} へ更新`,
      updatingBtn: '更新中…',
      updatingPctBtn: (pct) => `更新中 ${pct}%`,
      restartingBtn: '再起動中…',
      retryUpdateBtn: '再試行',
      viewDashboard: 'ダッシュボードを開く',
      rotateToken: '認証トークンをローテート',
      toastRotated: (name, live) =>
        live ? `${name} のトークンを更新・配信しました` : `${name} のトークンを更新しました`,
      unpairNode: 'ペアリング解除…',
      confirmUnpairTitle: (name) => `「${name}」を解除しますか？`,
      confirmUnpairBtn: '解除する',
      cancel: 'キャンセル',
      toastUnpaired: (name) => `ノードを解除しました：${name}`,
      toastUpdateSent: (name) => `${name} へバックグラウンド更新を指示しました`,
      toastUpdateDone: (name, ver) => `${name} を ${ver} に更新しました`,
      toastUpdateFailed: (name, reason) => `${name} の更新に失敗：${reason}`,
      updateTimeoutErr: '更新がタイムアウトしました。ログを確認して再試行してください',
      toastRegenFailed: 'コードの発行に失敗しました',
      emptyNodesHint: 'ローカル Hub のみ接続中です。「新規 Mac ペアリング」から追加できます。',
      beszelGroupTitle: 'Linux / NAS (Beszel)',
      beszelFooterPrompt: 'Linux / NAS を監視しますか？',
      beszelFooterAction: 'Beszel 互換モード',
      beszelFooterHint:
        '任意互換：Linux / NAS 側で beszel-agent を起動し、ローカル Beszel (127.0.0.1:8090) の Add System（ポート 45876）から追加してください。',
      copyKey: '公開鍵をコピー',
      copied: 'コピー済み ✓',
      copy: 'コピー',
      toastCopied: 'クリップボードへコピーしました',
      toastCopyFailed: 'コピーに失敗しました。手動で選択してください',
    },
    update: {
      menuLabel: 'バージョンと更新',
      upToDate: '最新です',
      updatePill: (tag) => `${tag} 更新`,
      updatingPill: (pct) => `更新中 ${pct}%`,
      titleAvail: 'アップデートが利用可能',
      titleUpdating: (tag) => `${tag} へ更新中`,
      titleDone: 'アップデート完了',
      titleRecovered: '更新失敗（自動復旧済）',
      titleFailed: '更新に失敗しました',
      titleLatest: '最新バージョンです',
      subAvail: (date) => `GitHub Release${date ? ` · ${date}` : ''}`,
      subUpdating: 'バックグラウンドで安全に更新中（閉じても継続）',
      subDone: 'ヘルスチェック通過・自動で再読み込みします',
      subRecovered: (ver) => `v${ver} のまま正常稼働を継続中`,
      subFailed: '更新を完了できませんでした（監視は継続中）',
      subLatest: '最新の公式 Release を実行中',
      subNoRelease: '公式 GitHub Release はまだ公開されていません',
      viewRelease: 'GitHub Release ↗',
      whatsNew: '変更点',
      btnUpdateNow: (tag) => `${tag} に更新`,
      btnStarting: '開始中…',
      btnRetry: '再試行',
      btnRefreshNow: '今すぐ再読込',
      btnBackground: '閉じる',
      recheck: '再確認',
      checking: '確認中…',
      back: '戻る',
      safeHint: 'Web のみ再起動・ログと Tunnel 維持',
      cliToggle: 'CLI',
      copy: 'コピー',
      copied: '✓ 済',
      checkedAt: (ts) => `最終確認 ${ts}`,
      reconnecting: 'Web サービスを再起動中・ヘルスチェック待機中…',
      reloading: (tag) => `${tag} へ切替完了・ページを再読み込み中…`,
      doneMsg: (tag) => `${tag} へ更新完了・まもなく再読み込みします…`,
      recoveredTitle: (ver) => `更新に失敗したため v${ver} へ自動復旧しました`,
      recoveredDesc: '新バージョンの起動確認に失敗したため、旧バージョンをそのまま復元しました。',
      failedTitle: 'アップデートを完了できませんでした',
      notesLatest: [
        'このホストは最新の公式 Release で稼働中です',
        '次回 Release 公開時にここへ通知され、ワンクリックで更新できます',
      ],
      notesFallback: ['機能改善と不具合修正が含まれます。詳細は右上の Release からご確認ください。'],
      steps: [
        '公式 GitHub Release を取得・検証',
        'フロントエンド・サーバー・CLI を準備',
        'アトミック切替とローカル Skill を同期',
        'Web サービスを再起動してヘルスチェック',
        '準備完了・ページを自動再読み込み',
      ],
      toastUpgraded: (tag) => `${tag} への更新が完了しました`,
      toastChecked: 'GitHub Releases を再確認しました',
      toastCheckFailed: 'GitHub Releases の確認に失敗しました',
      toastCopied: 'コピーしました: mhm update',
      toastStartFailed: (err) => `更新の開始に失敗しました: ${err}`,
    },
  },
};

/** Translate well-known built-in backend phrases/rule names when viewing in EN or JA. */
export function translateDynamic(text: string, locale: Locale): string {
  if (!text || locale === 'zh') return text;
  const exactMap: Record<string, { en: string; ja: string }> = {
    'CPU 持续高负载': { en: 'Sustained High CPU Load', ja: 'CPU 高負荷継続' },
    '统一内存高占用': { en: 'High Unified Memory Usage', ja: 'ユニファイドメモリ高使用率' },
    '内存压力过高': { en: 'High Memory Pressure', ja: 'メモリ圧迫度上昇' },
    '芯片 / GPU 高温': { en: 'High SoC / GPU Temp', ja: 'チップ / GPU 高温' },
    'SoC / GPU 温度过高': { en: 'High SoC / GPU Temp', ja: 'SoC / GPU 高温' },
    '磁盘空间不足': { en: 'Low Disk Space', ja: 'ディスク空き容量低下' },
    '系统盘空间告警': { en: 'Disk Usage High', ja: 'ディスク容量逼迫' },
    '核心业务服务中断': { en: 'Core Service Down', ja: '主要サービス障害' },
    'Hermes Telegram 通道健康': { en: 'Hermes Telegram Channel Health', ja: 'Hermes Telegram 経路正常性' },
    'Hermes 网关失联 (强制直发)': { en: 'Gateway Disconnected (Direct)', ja: 'ゲートウェイ断絶（直送信）' },
    '采集与日志底座正常': { en: 'Telemetry & log stack healthy', ja: '監視・ログ基盤正常' },
    '监控底座组件异常': { en: 'Monitoring stack degraded', ja: '監視基盤コンポーネント異常' },
    '全部 Pod Ready': { en: 'All Pods Ready', ja: '全 Pod Ready' },
    'Tailnet 组网模式': { en: 'Tailnet Mesh Mode', ja: 'Tailnet メッシュ接続' },
    'CF Tunnel 在线': { en: 'CF Tunnel Online', ja: 'CF Tunnel オンライン' },
    'CF Tunnel 离线': { en: 'CF Tunnel Offline', ja: 'CF Tunnel オフライン' },
    'Vector 运行中': { en: 'Vector Running', ja: 'Vector 稼働中' },
    'Vector 离线': { en: 'Vector Offline', ja: 'Vector 停止中' },
    'TCP 不可达': { en: 'TCP Unreachable', ja: 'TCP 到達不可' },
    'HTTP 探测失败': { en: 'HTTP Probe Failed', ja: 'HTTP 検証失敗' },
    'Pod 未就绪': { en: 'Pod Not Ready', ja: 'Pod 未準備' },
    '存在未就绪 Pod': { en: 'Unready Pod Detected', ja: '未準備の Pod あり' },
    '正常': { en: 'Healthy', ja: '正常' },
    '子节点离线告警': { en: 'Sub-Node Offline Alert', ja: '子ノードオフライン警告' },
    'Node Agent 运行中': { en: 'Node Agent Running', ja: 'Node Agent 稼働中' },
    'Node Agent 离线': { en: 'Node Agent Offline', ja: 'Node Agent オフライン' },
    'Hub 网关在线': { en: 'Hub Gateway Online', ja: 'Hub ゲートウェイ接続済み' },
    'Hub 网关不可达': { en: 'Hub Gateway Unreachable', ja: 'Hub ゲートウェイ到達不可' },
    'Vector 转发中': { en: 'Vector Forwarding', ja: 'Vector 転送中' },
    'Vector 停止': { en: 'Vector Stopped', ja: 'Vector 停止中' },
    'Vector 未安装': { en: 'Vector Not Installed', ja: 'Vector 未導入' },
    '节点网关离线': { en: 'Node Gateway Offline', ja: 'ノードゲートウェイ停止' },
    '子节点采集与转发正常': { en: 'Sub-node telemetry & log forwarding healthy', ja: '子ノード監視・ログ転送正常' },
    '子节点运行中（未启用日志转发）': { en: 'Sub-node running (log forwarding disabled)', ja: '子ノード稼働中（ログ転送無効）' },
    '子节点底座组件异常': { en: 'Sub-node stack degraded', ja: '子ノード基盤コンポーネント異常' },
  };
  if (exactMap[text]) return exactMap[text][locale];

  let out = text;
  if (locale === 'en') {
    out = out
      .replace(/^核心服务存活\s*\((\d+)\s*项\)$/, 'Core Services Alive ($1)')
      .replace(/^核心服务存活$/, 'Core Services Alive')
      .replace(/^已恢复[：:]\s*/, 'Recovered: ')
      .replace(/^节点已恢复上线[：:]\s*/, 'Node Back Online: ')
      .replace(/^子节点离线[：:]\s*/, 'Sub-Node Offline: ')
      .replace(/^服务异常[：:]\s*/, 'Service Down: ')
      .replace(/^服务降级[：:]\s*/, 'Service Degraded: ')
      .replace(/(\d+)\s*模型就绪/g, '$1 models ready')
      .replace(/^正常\s*\((\d+\s*ms)\)$/, 'Healthy ($1)')
      .replace(/^TCP 连通\s*\((\d+\s*ms)\)$/, 'TCP OK ($1)')
      .replace(/^节点网关 :(\d+)$/, 'Node Gateway :$1')
      .replace(/进程\s+(.+?)\s*\(PID\s+(\d+)\)\s*·\s*监听\s+(.+)/, 'Process $1 (PID $2) · Listen $3')
      .replace(/LaunchAgent · 运行中 \(PID (\d+)\)/, 'LaunchAgent · Running (PID $1)')
      .replace(/LaunchAgent · 已安装（当前未常驻）/, 'LaunchAgent · Installed (idle)');
  } else if (locale === 'ja') {
    out = out
      .replace(/^核心服务存活\s*\((\d+)\s*项\)$/, '主要サービス生存 ($1 件)')
      .replace(/^核心服务存活$/, '主要サービス生存')
      .replace(/^已恢复[：:]\s*/, '復旧：')
      .replace(/^节点已恢复上线[：:]\s*/, 'ノード復旧：')
      .replace(/^子节点离线[：:]\s*/, '子ノードオフライン：')
      .replace(/^服务异常[：:]\s*/, 'サービス障害：')
      .replace(/^服务降级[：:]\s*/, 'サービス劣化：')
      .replace(/(\d+)\s*模型就绪/g, '$1 モデル待機中')
      .replace(/^TCP 连通\s*\((\d+\s*ms)\)$/, 'TCP 疎通 ($1)')
      .replace(/^节点网关 :(\d+)$/, 'ノード GW :$1')
      .replace(/进程\s+(.+?)\s*\(PID\s+(\d+)\)\s*·\s*监听\s+(.+)/, 'プロセス $1 (PID $2) · 待受 $3')
      .replace(/LaunchAgent · 运行中 \(PID (\d+)\)/, 'LaunchAgent · 稼働中 (PID $1)')
      .replace(/LaunchAgent · 已安装（当前未常驻）/, 'LaunchAgent · 導入済み（非常駐）');
  }
  return out;
}

interface I18nCtxValue {
  locale: Locale;
  setLocale: (loc: Locale) => void;
  t: AppMessages;
  td: (text: string) => string;
}

const I18nContext = createContext<I18nCtxValue>({
  locale: 'zh',
  setLocale: () => {},
  t: MESSAGES.zh,
  td: (s) => s,
});

function detectInitialLocale(): Locale {
  try {
    const params = new URLSearchParams(window.location.search);
    const qLang = (params.get('lang') || '').toLowerCase();
    if (qLang === 'zh' || qLang === 'en' || qLang === 'ja') return qLang;
    const saved = localStorage.getItem('monitor-locale');
    if (saved === 'zh' || saved === 'en' || saved === 'ja') return saved;
    const nav = (navigator.language || '').toLowerCase();
    if (nav.startsWith('ja')) return 'ja';
    if (nav.startsWith('zh')) return 'zh';
    return 'en';
  } catch {
    return 'zh';
  }
}

export const I18nProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const [locale, setLocaleState] = useState<Locale>(detectInitialLocale);

  useEffect(() => {
    document.documentElement.lang = MESSAGES[locale].langTag;
    document.title = MESSAGES[locale].pageTitle;
    try {
      localStorage.setItem('monitor-locale', locale);
    } catch {
      // ignore
    }
  }, [locale]);

  const value = useMemo<I18nCtxValue>(
    () => ({
      locale,
      setLocale: setLocaleState,
      t: MESSAGES[locale],
      td: (s: string) => translateDynamic(s, locale),
    }),
    [locale],
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
};

export function useI18n() {
  return useContext(I18nContext);
}
