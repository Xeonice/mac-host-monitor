export type Locale = 'zh' | 'en' | 'ja';

export const SITE_URL = 'https://hostmonitor.douglasdong.com';
export const REPO_URL = 'https://github.com/Xeonice/mac-host-monitor';

export interface CopyDict {
  langLabel: string;
  nav: {
    install: string;
    builder: string;
    features: string;
    agent: string;
    github: string;
  };
  theme: {
    light: string;
    dark: string;
  };
  hero: {
    eyebrow: string;
    title: string;
    subtitle: string;
    tabAgent: string;
    tabTerminal: string;
    agentPromptLabel: string;
    agentPrompt: string;
    skillLabel: string;
    skillHint: string;
    terminalLabel: string;
    terminalHint: string;
    compatPrefix: string;
    copy: string;
    copied: string;
    badges: [string, string, string];
  };
  preview: {
    title: string;
    subtitle: string;
    tabLight: string;
    tabDark: string;
    tabServices: string;
    captionLight: string;
    captionDark: string;
    captionServices: string;
  };
  workflow: {
    eyebrow: string;
    title: string;
    subtitle: string;
    steps: Array<{ num: string; title: string; desc: string; cmd: string }>;
  };
  builder: {
    eyebrow: string;
    title: string;
    subtitle: string;
    kindLabel: string;
    kinds: {
      http: string;
      tcp: string;
      docker: string;
      k8s_pod: string;
      launchd: string;
      process: string;
    };
    nameLabel: string;
    targetLabel: Record<'http' | 'tcp' | 'docker' | 'k8s_pod' | 'launchd' | 'process', string>;
    assertLabel: string;
    assertPlaceholder: string;
    logPathLabel: string;
    logPathPlaceholder: string;
    groupLabel: string;
    groups: { host: string; k8s: string; monitor: string };
    outTabs: {
      prompt: string;
      cli: string;
      yaml: string;
    };
    outNote: {
      prompt: string;
      cli: string;
      yaml: string;
    };
  };
  features: {
    eyebrow: string;
    title: string;
    subtitle: string;
    items: Array<{ tag: string; title: string; desc: string }>;
  };
  agentHub: {
    eyebrow: string;
    title: string;
    subtitle: string;
    endpoints: Array<{ path: string; title: string; desc: string }>;
    contentNegNote: string;
    mcpToggleShow: string;
    mcpToggleHide: string;
    mcpTitle: string;
    mcpDesc: string;
    mcpToolsLabel: string;
  };
  footer: {
    tagline: string;
    license: string;
  };
}

export const DICT: Record<Locale, CopyDict> = {
  zh: {
    langLabel: '中文',
    nav: {
      install: '一键安装',
      builder: '任务生成器',
      features: '核心架构',
      agent: 'Agent 协议',
      github: 'GitHub',
    },
    theme: { light: '浅色', dark: '深色' },
    hero: {
      eyebrow: '开源 GPLv3 · 专为 Apple Silicon & Intel Mac 打造',
      title: '给 Mac 与 AI Agent 的\n一体化主机监控面板',
      subtitle:
        '硬件功耗与每核负载、组合式服务探针、统一日志检索与 Telegram 告警收口于同一 Apple 风格面板。一句指令交给你的 AI Agent 自动安装，并随时托管新增监控任务。',
      tabAgent: '交给 AI Agent 一键安装（推荐）',
      tabTerminal: '终端一键安装',
      agentPromptLabel: '复制发给你的 Coding Agent（Claude Code / Codex / Cursor / Antigravity / Hermes）',
      agentPrompt: `请阅读 ${SITE_URL}/install.md，在这台 Mac 上安装并启动 Mac Host Monitor，执行 mhm doctor --json 验证通过后，运行 mhm discover --unmonitored-only --json 列出本机正在运行的服务清单让我勾选需要监控的项目。`,
      skillLabel: '或安装标准 Agent Skill（让 Agent 长期拥有加监控、接日志、查报错能力）',
      skillHint: '装完 Skill 后，以后只需说「帮我监控 :8080/health 并接入 ~/logs/api/*.log」即可自动试探并生效。',
      terminalLabel: '任意 macOS 终端直接运行（自动检查 Homebrew 依赖并保留既有配置）',
      terminalHint: '可选环境变量：MHM_HOST_NAME="mac-studio" 自定义节点名，MHM_INSTALL_DIR 指定目录。',
      compatPrefix: '原生适配：',
      copy: '复制',
      copied: '已复制',
      badges: ['Apple Silicon 功耗/温度/风扇', 'services.d / vector.d 热加载', 'Zero Trust 单入口兼容'],
    },
    preview: {
      title: '克制的原生 macOS 视觉体验',
      subtitle: '默认浅色与石墨深色双主题，性能概览、服务状态、容器进程、日志检索与告警中心全部收口一屏。',
      tabLight: '性能概览 · 浅色',
      tabDark: '性能概览 · 石墨深色',
      tabServices: '服务状态与扫描纳管',
      captionLight: 'Apple Silicon 逐核负载（S 核 / P 核）、统一内存压力、GPU/ANE 功耗与 19 路温度传感器实时曲线。',
      captionDark: '石墨深色模式，针对夜间值守与低眩光显示器调校的高对比层次。',
      captionServices: '组合探针实时状态条（24h 可用率）+ 一键「扫描本机」与可视化「+ 添加服务」。',
    },
    workflow: {
      eyebrow: 'Agent-Native 运维闭环',
      title: '为什么 Agent 操作它如此稳定？',
      subtitle: '不硬闯受 Cloudflare Access 保护的 HTTP API，也不靠 Agent 手改易错的主配置——一切走本机确定性 mhm CLI 与隔离 Drop-in 目录。',
      steps: [
        {
          num: '01',
          title: '冷启动一键安装',
          desc: 'Agent 拉取 /install.md 与 /install.sh，自动补齐依赖、构建前后端与全局 mhm 命令并拉起全部 LaunchAgents。',
          cmd: 'curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash',
        },
        {
          num: '02',
          title: '扫描本机并由你拍板',
          desc: '扫描监听端口、Docker/K8s 容器与 LaunchAgents，生成结构化 JSON 清单由你勾选核心业务，绝不静默乱加。',
          cmd: 'mhm discover --unmonitored-only --json',
        },
        {
          num: '03',
          title: '先试探、再原子写入',
          desc: '支持 HTTP + JSON 断言、TCP、进程、容器等组合探针。--test 验证通过后才写入 services.d/，30 秒热生效。',
          cmd: 'mhm service add --name "My API" --http http://127.0.0.1:8080/health --assert status=ok --test --json',
        },
        {
          num: '04',
          title: '日志挂载与故障直查',
          desc: '一键把应用日志接入 vector.d/（自动跑 vector validate），告警自动附带最近 ERROR 日志，Agent 也能随时检索排错。',
          cmd: 'mhm log-source add --service my-api --path "~/logs/my-api/*.log" --json',
        },
      ],
    },
    builder: {
      eyebrow: '交互式任务生成器',
      title: '3 秒生成监控任务指令',
      subtitle: '选定你的服务类型与检查条件，实时生成发给 AI Agent 的自然语言指令、本机 mhm CLI 命令，或标准 services.d YAML。',
      kindLabel: '探针类型',
      kinds: {
        http: 'HTTP / JSON 接口',
        tcp: 'TCP 端口',
        docker: 'Docker 容器',
        k8s_pod: 'Kubernetes Pod',
        launchd: 'macOS LaunchAgent',
        process: '宿主机进程',
      },
      nameLabel: '服务显示名称',
      targetLabel: {
        http: '健康检查 URL',
        tcp: '主机与端口（host:port）',
        docker: '容器名称',
        k8s_pod: 'Namespace / Pod 前缀',
        launchd: 'LaunchAgent Label',
        process: '进程匹配关键字',
      },
      assertLabel: 'JSON 路径断言（可选，格式 path=value）',
      assertPlaceholder: '例如：status=ok 或 gateway.state=running',
      logPathLabel: '关联日志路径（可选，写入 vector.d）',
      logPathPlaceholder: '例如：~/logs/my-api/*.log',
      groupLabel: '面板分组',
      groups: { host: '宿主机核心服务', k8s: '容器 / Kubernetes', monitor: '监控与底座' },
      outTabs: {
        prompt: '发给 AI Agent 的指令',
        cli: 'mhm CLI 命令',
        yaml: 'services.d YAML',
      },
      outNote: {
        prompt: '直接粘贴给已装好本 Skill（或连接 mhm mcp）的 AI Agent，它会自动试探并在通过后落盘生效。',
        cli: '直接在目标 Mac 终端执行；带 --test 会在探针失败时拒绝写入，避免脏配置。',
        yaml: '保存至 ~/.config/macmini-monitor/services.d/<id>.yaml，30 秒内热加载生效，适合 GitOps 管理。',
      },
    },
    features: {
      eyebrow: '完整架构能力',
      title: '轻量化底座，覆盖单机到多节点',
      subtitle: '整合 macmon、Beszel、VictoriaLogs 与 Vector，资源占用低，每层都保持可移植与零硬编码。',
      items: [
        {
          tag: 'TELEMETRY',
          title: 'Apple Silicon 深度硬件遥测',
          desc: '通过 macmon + Beszel 实时采集 P/S 逐核负载、SoC/CPU/GPU/ANE 功耗、19 路温度传感器、风扇转速与统一内存压力。',
        },
        {
          tag: 'PROBES',
          title: '通用组合探针 + services.d 热加载',
          desc: '单个服务支持叠加多条检查（HTTP JSON 路径断言、TCP、Unix Socket、Launchd、进程、Docker、K8s Pod）与 critical / warn 分级。',
        },
        {
          tag: 'ZERO-CONFIG',
          title: '容器标签零配置自动纳管',
          desc: '给 Docker Compose 或 K8s Pod 打上 monitor.enable=true 及 monitor.http 标签，上线自动出现并探活，销毁自动下线。',
        },
        {
          tag: 'LOGS + ALERTS',
          title: '统一日志检索与报错附带告警',
          desc: 'Vector 自动采集容器与 ~/logs/<服务>/*.log 并推送本机 VictoriaLogs；服务故障触发 Telegram 告警时自动附带最近 ERROR 日志。',
        },
        {
          tag: 'MULTI-NODE',
          title: '一键扩展 Linux / NAS / 多台 Mac',
          desc: '侧边栏「+ 接入」向导自动回填 Beszel SSH 公钥与回连地址，多机性能视图与跨主机日志筛选开箱即用。',
        },
        {
          tag: 'SECURITY',
          title: 'Zero Trust 单入口安全边界',
          desc: '原生内置 Cloudflare Access RS256 JWT 验签中间件与 Tunnel 模板；mhm CLI 走纯本机文件与进程通道，不妥协公网安全。',
        },
      ],
    },
    agentHub: {
      eyebrow: 'AI AGENT PROTOCOLS',
      title: '面向 Agent 的原生协议与可选 MCP',
      subtitle: '本站点直接提供机器可读的纯 Markdown / Shell 协议文件，并支持根目录 Accept: text/markdown 内容协商。',
      endpoints: [
        { path: '/llms.txt', title: 'llms.txt', desc: '项目结构索引与核心能力速查（符合 llms.txt 规范）。' },
        { path: '/install.md', title: 'install.md', desc: '写给 Coding Agent 的结构化安装、扫描与验活 SOP。' },
        { path: '/install.sh', title: 'install.sh', desc: '幂等 macOS 一键安装脚本，支持环境变量与重复升级。' },
        { path: '/SKILL.md', title: 'SKILL.md', desc: '与 npx skills add Xeonice/mac-host-monitor 同源的完整技能规范。' },
      ],
      contentNegNote: '试试直接用 curl 体验内容协商：curl -s -H "Accept: text/markdown" https://hostmonitor.douglasdong.com/',
      mcpToggleShow: '展开可选本机 stdio MCP 配置（适用于无 Shell 客户端 / Claude Desktop / AgentGateway）',
      mcpToggleHide: '收起本机 stdio MCP 配置',
      mcpTitle: '内置轻量本机 MCP Server（mhm mcp）',
      mcpDesc:
        '无需额外守护进程、不监听任何网络端口；客户端按需拉起 stdio 进程，复用与 mhm CLI 完全一致的本地校验与写入逻辑。Coding Agent 仍推荐优先使用 Skill + CLI 以节省上下文 Token。',
      mcpToolsLabel: '内置 8 个标准工具：',
    },
    footer: {
      tagline: 'Mac Host Monitor · 开源、克制、为 Mac 与 AI Agent 而生',
      license: 'GNU GPLv3 开源协议',
    },
  },

  en: {
    langLabel: 'EN',
    nav: {
      install: 'Install',
      builder: 'Task Builder',
      features: 'Architecture',
      agent: 'Agent Docs',
      github: 'GitHub',
    },
    theme: { light: 'Light', dark: 'Dark' },
    hero: {
      eyebrow: 'Open Source GPLv3 · Built for Apple Silicon & Intel Macs',
      title: 'Unified Mac Host Monitor,\nBuilt for Humans & AI Agents',
      subtitle:
        'Hardware power & per-core telemetry, composable service probes, VictoriaLogs search, and Telegram alerts in one calm macOS interface. Hand one prompt to your AI Agent to install and continuously onboard services.',
      tabAgent: 'One-Prompt AI Agent Install (Recommended)',
      tabTerminal: 'Terminal One-Liner',
      agentPromptLabel: 'Copy and send to your Coding Agent (Claude Code / Codex / Cursor / Antigravity / Hermes)',
      agentPrompt: `Read ${SITE_URL}/install.md, install and start Mac Host Monitor on this Mac, verify with \`mhm doctor --json\`, then run \`mhm discover --unmonitored-only --json\` and show me the discovered local services so I can pick which ones to monitor.`,
      skillLabel: 'Or install the Agent Skill (for ongoing service onboarding, log wiring & triage)',
      skillHint: 'Once installed, simply tell your Agent: "Monitor :8080/health and collect ~/logs/api/*.log" — it tests first and writes cleanly.',
      terminalLabel: 'Run directly in any macOS terminal (auto-installs Homebrew deps & preserves existing configs)',
      terminalHint: 'Optional env vars: MHM_HOST_NAME="mac-studio" to customize hostname, MHM_INSTALL_DIR for install path.',
      compatPrefix: 'Works seamlessly with:',
      copy: 'Copy',
      copied: 'Copied',
      badges: ['Apple Silicon Power / Thermal / Fan', 'Hot-Reload services.d & vector.d', 'Cloudflare Zero Trust Ready'],
    },
    preview: {
      title: 'Calm, Native macOS Visual Craft',
      subtitle: 'Light & Graphite Dark themes uniting performance overview, service probes, containers & processes, logs, and alerts.',
      tabLight: 'Overview · Light',
      tabDark: 'Overview · Graphite Dark',
      tabServices: 'Services & Discovery',
      captionLight: 'Per-core S/P utilization, unified memory pressure, GPU/ANE power draw, and 19 thermal sensors with hover inspection.',
      captionDark: 'Graphite Dark mode tuned for low-glare continuous monitoring.',
      captionServices: 'Composable probe status strips (24h uptime) with one-click Local Discovery and visual Add Service sheet.',
    },
    workflow: {
      eyebrow: 'Agent-Native Operations Loop',
      title: 'Why AI Agents Operate It Reliably',
      subtitle: 'No fighting Cloudflare Access 401s on localhost and no fragile hand-edits to base YAML — everything runs through the deterministic local mhm CLI and isolated drop-ins.',
      steps: [
        {
          num: '01',
          title: 'Zero-Friction Cold Start',
          desc: 'Your Agent reads /install.md, runs /install.sh, installs Homebrew dependencies, builds the dashboard + mhm CLI, and boots all LaunchAgents.',
          cmd: 'curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash',
        },
        {
          num: '02',
          title: 'Discover First, Confirm With You',
          desc: 'Scans listening TCP ports, Docker/K8s containers, and user LaunchAgents into structured JSON so you choose what matters.',
          cmd: 'mhm discover --unmonitored-only --json',
        },
        {
          num: '03',
          title: 'Probe-Verified Drop-In Writes',
          desc: 'Compose HTTP + JSON path assertions, TCP, process, container, or Launchd checks. --test verifies health before writing to services.d/.',
          cmd: 'mhm service add --name "My API" --http http://127.0.0.1:8080/health --assert status=ok --test --json',
        },
        {
          num: '04',
          title: 'Validated Logs & Instant Triage',
          desc: 'Register log globs into vector.d/ (with automatic vector validate + rollback) and query VictoriaLogs right from the CLI.',
          cmd: 'mhm log-source add --service my-api --path "~/logs/my-api/*.log" --json',
        },
      ],
    },
    builder: {
      eyebrow: 'Interactive Task Builder',
      title: 'Generate Monitoring Tasks in Seconds',
      subtitle: 'Configure your service check and immediately copy a natural-language Agent prompt, a deterministic mhm command, or a GitOps services.d YAML.',
      kindLabel: 'Probe Type',
      kinds: {
        http: 'HTTP / JSON Endpoint',
        tcp: 'TCP Port',
        docker: 'Docker Container',
        k8s_pod: 'Kubernetes Pod',
        launchd: 'macOS LaunchAgent',
        process: 'Host Process',
      },
      nameLabel: 'Service Display Name',
      targetLabel: {
        http: 'Health Check URL',
        tcp: 'Host & Port (host:port)',
        docker: 'Container Name',
        k8s_pod: 'Namespace / Pod Prefix',
        launchd: 'LaunchAgent Label',
        process: 'Process Match Pattern',
      },
      assertLabel: 'JSON Path Assertion (optional, path=value)',
      assertPlaceholder: 'e.g. status=ok or gateway.state=running',
      logPathLabel: 'Application Log Glob (optional, writes to vector.d)',
      logPathPlaceholder: 'e.g. ~/logs/my-api/*.log',
      groupLabel: 'Dashboard Group',
      groups: { host: 'Host Core Services', k8s: 'Containers / Kubernetes', monitor: 'Monitoring Stack' },
      outTabs: {
        prompt: 'Prompt for AI Agent',
        cli: 'mhm CLI Command',
        yaml: 'services.d YAML',
      },
      outNote: {
        prompt: 'Paste into any Agent with the Mac Host Monitor Skill (or mhm mcp) enabled — it tests live before persisting.',
        cli: 'Run directly in Terminal on your Mac. --test aborts without writing if the probe fails.',
        yaml: 'Save to ~/.config/macmini-monitor/services.d/<id>.yaml — hot-reloaded within 30 seconds.',
      },
    },
    features: {
      eyebrow: 'Architecture',
      title: 'Lightweight Stack, Ready for Multi-Node',
      subtitle: 'Powered by macmon, Beszel, VictoriaLogs, and Vector — portable across any Mac with zero machine-specific hardcoding.',
      items: [
        {
          tag: 'TELEMETRY',
          title: 'Deep Apple Silicon Telemetry',
          desc: 'Real-time per-core P/S utilization, SoC/CPU/GPU/ANE wattage, 19 thermal sensors, fan RPM, and unified memory pressure.',
        },
        {
          tag: 'PROBES',
          title: 'Composable Probes + services.d',
          desc: 'Stack multiple atomic checks per service (HTTP JSON assertions, TCP, Unix socket, Launchd, process, Docker, K8s Pod) with critical/warn severity.',
        },
        {
          tag: 'ZERO-CONFIG',
          title: 'Container Label Auto-Discovery',
          desc: 'Annotate Docker Compose services or K8s Pods with monitor.enable=true and monitor.http — auto-onboarded on start, auto-removed on stop.',
        },
        {
          tag: 'LOGS + ALERTS',
          title: 'Unified Logs & Error-Enriched Alerts',
          desc: 'Auto-collect container logs and ~/logs/<service>/*.log into VictoriaLogs. Telegram failure alerts automatically attach recent ERROR lines.',
        },
        {
          tag: 'MULTI-NODE',
          title: 'Scale to Linux, NAS & More Macs',
          desc: 'Built-in "+ Add Node" wizard auto-fills your Beszel SSH public key & Hub IP for instant multi-host metrics and cross-host log filtering.',
        },
        {
          tag: 'SECURITY',
          title: 'Zero Trust Single Entry',
          desc: 'Built-in Cloudflare Access RS256 JWT validation & Tunnel support, while local mhm keeps Agent operations secure without exposing unauthenticated HTTP.',
        },
      ],
    },
    agentHub: {
      eyebrow: 'AI AGENT PROTOCOLS',
      title: 'Agent-Readable Protocols & Optional Local MCP',
      subtitle: 'Clean Markdown & Shell endpoints built for low-token consumption, plus Accept: text/markdown content negotiation at root.',
      endpoints: [
        { path: '/llms.txt', title: 'llms.txt', desc: 'Concise machine-readable index following the llms.txt convention.' },
        { path: '/install.md', title: 'install.md', desc: 'Structured installation, discovery, and verification SOP for Coding Agents.' },
        { path: '/install.sh', title: 'install.sh', desc: 'Idempotent macOS bootstrapper supporting env overrides and upgrades.' },
        { path: '/SKILL.md', title: 'SKILL.md', desc: 'Canonical Agent Skill mirrored with npx skills add Xeonice/mac-host-monitor.' },
      ],
      contentNegNote: 'Try content negotiation: curl -s -H "Accept: text/markdown" https://hostmonitor.douglasdong.com/',
      mcpToggleShow: 'Show optional local stdio MCP config (for Claude Desktop / AgentGateway / shell-less clients)',
      mcpToggleHide: 'Hide local stdio MCP config',
      mcpTitle: 'Embedded Local stdio MCP Server (mhm mcp)',
      mcpDesc:
        'Zero background daemon and zero extra network ports. Spawned on demand over stdio and backed by the exact same handlers as mhm CLI. For Coding Agents with shell access, Skill + CLI remains recommended for lower token overhead.',
      mcpToolsLabel: '8 built-in MCP tools:',
    },
    footer: {
      tagline: 'Mac Host Monitor · Open source, calm macOS observability for humans & AI Agents',
      license: 'Licensed under GNU GPLv3',
    },
  },

  ja: {
    langLabel: '日本語',
    nav: {
      install: 'インストール',
      builder: 'タスク生成',
      features: 'アーキテクチャ',
      agent: 'Agent 仕様',
      github: 'GitHub',
    },
    theme: { light: 'ライト', dark: 'ダーク' },
    hero: {
      eyebrow: 'オープンソース GPLv3 · Apple Silicon & Intel Mac 対応',
      title: 'Mac と AI Agent のための\n統合ホスト監視ダッシュボード',
      subtitle:
        'Apple Silicon の電力・コア別負荷、複合サービス死活監視、VictoriaLogs 統合ログ検索、Telegram 通知を 1 つのネイティブ macOS 風 UI に集約。AI Agent に一言送るだけで導入から監視タスク追加まで完結します。',
      tabAgent: 'AI Agent に任せて一発導入（推奨）',
      tabTerminal: 'ターミナルで直接インストール',
      agentPromptLabel: 'お使いの Coding Agent にコピーして送信（Claude Code / Codex / Cursor / Antigravity / Hermes）',
      agentPrompt: `${SITE_URL}/install.md を読み、この Mac に Mac Host Monitor をインストールして起動してください。\`mhm doctor --json\` で正常起動を確認した後、\`mhm discover --unmonitored-only --json\` で稼働中サービス一覧を表示し、監視対象を私に選ばせてください。`,
      skillLabel: 'または標準 Agent Skill を導入（継続的な監視追加・ログ連携・障害調査に）',
      skillHint: 'Skill 導入後は「:8080/health を監視して ~/logs/api/*.log も取り込んで」と伝えるだけでテスト検証後に反映されます。',
      terminalLabel: 'macOS のターミナルで直接実行（Homebrew 依存を自動補完・既存設定を保持）',
      terminalHint: '任意の環境変数：MHM_HOST_NAME="mac-studio" で表示ホスト名指定、MHM_INSTALL_DIR で配置先を変更可能。',
      compatPrefix: '対応エージェント：',
      copy: 'コピー',
      copied: 'コピー済み',
      badges: ['Apple Silicon 電力・温度・ファン', 'services.d / vector.d ホットリロード', 'Cloudflare Zero Trust 対応'],
    },
    preview: {
      title: '落ち着いたネイティブ macOS デザイン',
      subtitle: 'ライトとグラファイトダークの 2 テーマ。性能概況・サービス状態・コンテナ・ログ検索・アラートを 1 画面に統合。',
      tabLight: 'パフォーマンス · ライト',
      tabDark: 'パフォーマンス · ダーク',
      tabServices: 'サービス監視とローカル検出',
      captionLight: 'S/P コア別負荷、ユニファイドメモリ圧迫度、GPU/ANE 消費電力、19 系統の温度センサーをリアルタイム表示。',
      captionDark: '長時間の常時監視でも目が疲れにくいグラファイトダークテーマ。',
      captionServices: '24 時間稼働バー付き複合プローブと、ワンクリックのローカル検出・サービス追加モーダル。',
    },
    workflow: {
      eyebrow: 'Agent-Native 運用ループ',
      title: 'AI Agent が壊さず確実に扱える理由',
      subtitle: 'Cloudflare Access 保護下のローカル HTTP API に無理にアクセスせず、ベース YAML も直接編集しません。すべてローカル専用 mhm CLI と分離された Drop-in ディレクトリ経由で実行します。',
      steps: [
        {
          num: '01',
          title: 'ゼロ前提の自動セットアップ',
          desc: 'Agent が /install.md と /install.sh を実行し、依存パッケージ導入・ビルド・mhm CLI 配置・LaunchAgents 起動まで一気通貫で完了。',
          cmd: 'curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash',
        },
        {
          num: '02',
          title: 'ローカル検出とユーザー確認',
          desc: '待受ポート・Docker/K8s コンテナ・LaunchAgents を JSON でスキャンし、重要なサービスだけをユーザーが選んで登録。',
          cmd: 'mhm discover --unmonitored-only --json',
        },
        {
          num: '03',
          title: '事前プローブ検証してから保存',
          desc: 'HTTP + JSON パス検証、TCP、プロセス、コンテナを自由に組み合わせ可能。--test 通過後にのみ services.d/ へ書き込み 30 秒以内に反映。',
          cmd: 'mhm service add --name "My API" --http http://127.0.0.1:8080/health --assert status=ok --test --json',
        },
        {
          num: '04',
          title: 'ログ収集の自動検証と即時調査',
          desc: 'vector.d/ へログソースを追加し vector validate（失敗時は自動ロールバック）後に再読み込み。mhm logs で Agent が即座に原因調査。',
          cmd: 'mhm log-source add --service my-api --path "~/logs/my-api/*.log" --json',
        },
      ],
    },
    builder: {
      eyebrow: 'インタラクティブ監視タスク生成',
      title: '数秒で監視タスクと Agent 指示を生成',
      subtitle: '監視したいサービス種別と条件を選ぶだけで、AI Agent 向けプロンプト・mhm コマンド・services.d YAML をリアルタイム生成します。',
      kindLabel: 'プローブ種別',
      kinds: {
        http: 'HTTP / JSON エンドポイント',
        tcp: 'TCP ポート',
        docker: 'Docker コンテナ',
        k8s_pod: 'Kubernetes Pod',
        launchd: 'macOS LaunchAgent',
        process: 'ホストプロセス',
      },
      nameLabel: 'サービス表示名',
      targetLabel: {
        http: 'ヘルスチェック URL',
        tcp: 'ホストとポート（host:port）',
        docker: 'コンテナ名',
        k8s_pod: 'Namespace / Pod プレフィックス',
        launchd: 'LaunchAgent ラベル',
        process: 'プロセス一致キーワード',
      },
      assertLabel: 'JSON パス検証（任意、形式 path=value）',
      assertPlaceholder: '例：status=ok または gateway.state=running',
      logPathLabel: '連携ログパス（任意、vector.d に登録）',
      logPathPlaceholder: '例：~/logs/my-api/*.log',
      groupLabel: '表示グループ',
      groups: { host: 'ホスト主要サービス', k8s: 'コンテナ / Kubernetes', monitor: '監視基盤' },
      outTabs: {
        prompt: 'AI Agent への指示',
        cli: 'mhm CLI コマンド',
        yaml: 'services.d YAML',
      },
      outNote: {
        prompt: 'Skill（または mhm mcp）を導入済みの AI Agent にそのまま貼り付けるだけで、事前検証後に監視登録されます。',
        cli: '対象の Mac ターミナルで実行できます。--test により異常時は保存せずエラー理由を返します。',
        yaml: '~/.config/macmini-monitor/services.d/<id>.yaml に配置すると 30 秒以内に自動反映されます。',
      },
    },
    features: {
      eyebrow: 'アーキテクチャ',
      title: '軽量な基盤で単機からマルチノードまで対応',
      subtitle: 'macmon・Beszel・VictoriaLogs・Vector を統合。環境固有のハードコードを排除し、どの Mac でもそのまま稼働します。',
      items: [
        {
          tag: 'TELEMETRY',
          title: 'Apple Silicon 向け詳細テレメトリ',
          desc: 'P/S コア別使用率、SoC/CPU/GPU/ANE 消費電力、19 箇所の温度センサー、ファン回転数、メモリ圧迫度を 2 秒間隔で可視化。',
        },
        {
          tag: 'PROBES',
          title: '複合プローブ + services.d ホットリロード',
          desc: '1 サービスに対し HTTP JSON 検証・TCP・Unix Socket・Launchd・プロセス・Docker・K8s Pod を組み合わせ、critical/warn を設定可能。',
        },
        {
          tag: 'ZERO-CONFIG',
          title: 'コンテナラベルによるゼロ設定自動検出',
          desc: 'Docker Compose や K8s Pod に monitor.enable=true と monitor.http を付与するだけで起動時に自動監視、終了時に自動解除。',
        },
        {
          tag: 'LOGS + ALERTS',
          title: '統合ログ検索とエラー抜粋付きアラート',
          desc: 'コンテナログと ~/logs/<サービス>/*.log を VictoriaLogs に集約。障害時の Telegram 通知には直近の ERROR ログを自動添付。',
        },
        {
          tag: 'MULTI-NODE',
          title: 'Linux / NAS / 他の Mac もすぐ拡張',
          desc: 'サイドバーの「+ 接続」ウィザードが Beszel SSH 公開鍵と接続先 IP を自動入力。複数ホストの性能・ログを横断管理。',
        },
        {
          tag: 'SECURITY',
          title: 'Zero Trust 単一入口の堅牢な保護',
          desc: 'Cloudflare Access の RS256 JWT 検証と Tunnel に対応。ローカルの mhm CLI により公網セキュリティを緩めず Agent 運用を両立。',
        },
      ],
    },
    agentHub: {
      eyebrow: 'AI AGENT PROTOCOLS',
      title: 'Agent 向けネイティブプロトコル & 任意 MCP',
      subtitle: '低トークンで読める Markdown / Shell エンドポイントを直接公開し、ルート URL では Accept: text/markdown コンテンツネゴシエーションに対応。',
      endpoints: [
        { path: '/llms.txt', title: 'llms.txt', desc: 'llms.txt 準拠のプロジェクト構成インデックス。' },
        { path: '/install.md', title: 'install.md', desc: 'Coding Agent 向けの構造化インストール・検出・検証手順書。' },
        { path: '/install.sh', title: 'install.sh', desc: '冪等な macOS 一発インストールスクリプト（アップグレード対応）。' },
        { path: '/SKILL.md', title: 'SKILL.md', desc: 'npx skills add Xeonice/mac-host-monitor と同一ソースの公式 Agent Skill。' },
      ],
      contentNegNote: 'コンテンツネゴシエーションを試す：curl -s -H "Accept: text/markdown" https://hostmonitor.douglasdong.com/',
      mcpToggleShow: '任意のローカル stdio MCP 設定を表示（Claude Desktop / AgentGateway / シェル非対応クライアント向け）',
      mcpToggleHide: 'ローカル stdio MCP 設定を閉じる',
      mcpTitle: '軽量ローカル stdio MCP サーバー内蔵（mhm mcp）',
      mcpDesc:
        '常駐プロセス不要・新規ポート開放なし。クライアントがオンデマンドで stdio 起動し、mhm CLI と全く同じ検証ロジックを利用します。シェルを使える Coding Agent ではトークン節約のため Skill + CLI を推奨します。',
      mcpToolsLabel: '内蔵する 8 つの標準ツール：',
    },
    footer: {
      tagline: 'Mac Host Monitor · Mac と AI Agent のためのオープンソース監視基盤',
      license: 'GNU GPLv3 ライセンス',
    },
  },
};
