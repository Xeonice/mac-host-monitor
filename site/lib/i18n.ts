export type Locale = 'zh' | 'en' | 'ja';

export const SITE_URL = 'https://hostmonitor.douglasdong.com';
export const REPO_URL = 'https://github.com/Xeonice/mac-host-monitor';

export type ProbeKind = 'http' | 'tcp' | 'container' | 'launchd';

export interface CopyDict {
  langLabel: string;
  nav: {
    install: string;
    highlights: string;
    builder: string;
    github: string;
  };
  themeToggleLabel: string;
  hero: {
    kicker: string;
    titleLine1: string;
    titleLine2: string;
    subtitle: string;
    modes: {
      agent: string;
      skill: string;
      terminal: string;
    };
    agentPrompt: string;
    modeHint: {
      agent: string;
      skill: string;
      terminal: string;
    };
    copy: string;
    copied: string;
    previewTabs: {
      light: string;
      dark: string;
      services: string;
    };
  };
  bento: {
    eyebrow: string;
    title: string;
    subtitle: string;
    silicon: {
      eyebrow: string;
      title: string;
      desc: string;
      statChip: string;
      statPower: string;
    };
    agentLoop: {
      eyebrow: string;
      title: string;
      desc: string;
      s1: string;
      s2: string;
      s3: string;
    };
    multiNode: {
      eyebrow: string;
      title: string;
      desc: string;
      hubLabel: string;
    };
    logsTrust: {
      eyebrow: string;
      title: string;
      desc: string;
      badge1: string;
      badge2: string;
    };
  };
  builder: {
    eyebrow: string;
    title: string;
    subtitle: string;
    kinds: Record<ProbeKind, string>;
    nameLabel: string;
    targetLabel: Record<ProbeKind, string>;
    extraLabel: {
      http: string;
      other: string;
    };
    extraPlaceholder: {
      http: string;
      other: string;
    };
    outTabs: {
      prompt: string;
      cli: string;
      yaml: string;
    };
    outCaption: {
      prompt: string;
      cli: string;
      yaml: string;
    };
  };
  specs: {
    title: string;
    negotiationHint: string;
    mcpButton: string;
    mcpDesc: string;
  };
  footer: {
    copyright: string;
  };
}

export const DICT: Record<Locale, CopyDict> = {
  zh: {
    langLabel: '中文',
    nav: {
      install: '安装',
      highlights: '特性',
      builder: '任务生成',
      github: 'GitHub',
    },
    themeToggleLabel: '切换浅色或深色外观',
    hero: {
      kicker: 'Mac Host Monitor · GPLv3 开源',
      titleLine1: '为 Mac 与 AI Agent 而生。',
      titleLine2: '克制，一眼洞悉全机。',
      subtitle: 'Apple Silicon 硬件遥测、组合服务探针与统一日志，收口于原生 macOS 面板。一句指令即可安装并随时添加监控任务。',
      modes: {
        agent: 'AI Agent 一键装',
        skill: '安装 Skill',
        terminal: '终端命令',
      },
      agentPrompt: `请阅读 ${SITE_URL}/install.md，在这台 Mac 安装并启动 Mac Host Monitor，运行 mhm doctor --json 验活后，执行 mhm discover --unmonitored-only --json 列出服务让我勾选监控。`,
      modeHint: {
        agent: '复制发给 Claude Code / Codex / Cursor / Antigravity / Hermes，自动装机并列出本机服务待你勾选。',
        skill: '装入 Agent 技能库后，随时一句话新增服务监控、接入日志或直接排查线上报错。',
        terminal: '自动补齐 Homebrew 依赖、编译面板与全局 mhm CLI，保留全部既有配置。',
      },
      copy: '复制',
      copied: '已复制',
      previewTabs: {
        light: '性能概览',
        dark: '石墨深色',
        services: '服务状态',
      },
    },
    bento: {
      eyebrow: 'DESIGNED FOR MACOS',
      title: '简洁之下，全链路就绪。',
      subtitle: '不堆砌复杂运维组件，从芯片功耗到多节点集群都保持原生的克制与高效。',
      silicon: {
        eyebrow: 'APPLE SILICON',
        title: '每一颗核心，每一瓦功耗。',
        desc: '免 sudo 直采 S/P 逐核负载、SoC/GPU/ANE 功耗、19 路温度与内存压力；Intel Mac 自动平滑降级。',
        statChip: '18 核实时',
        statPower: '2s 实时流',
      },
      agentLoop: {
        eyebrow: 'DETERMINISTIC CLI',
        title: '交给 Agent，零出错落盘。',
        desc: '纯本机 mhm CLI 绕开 Cloudflare Access 401；先试探再写入 services.d/，30 秒热生效。',
        s1: '扫描本机服务',
        s2: '实时探针验活',
        s3: '写入 services.d',
      },
      multiNode: {
        eyebrow: 'ZERO-CONFIG & MULTI-NODE',
        title: '容器自动纳管，多机一键连入。',
        desc: '打上 monitor.enable=true 标签即自动上线探活；内置向导自动回填公钥，轻松接入 Linux、NAS 与多台 Mac。',
        hubLabel: 'Mac Hub',
      },
      logsTrust: {
        eyebrow: 'LOGS & ZERO TRUST',
        title: '报错直达告警，单入口零信任。',
        desc: 'VictoriaLogs 自动聚合容器与 ~/logs/<服务>/*.log，故障告警附带最近 ERROR 日志；原生支持 Cloudflare Access 鉴权。',
        badge1: 'VictoriaLogs + Vector',
        badge2: 'Cloudflare Access RS256',
      },
    },
    builder: {
      eyebrow: 'TASK BUILDER',
      title: '一句话，添加新的监控任务。',
      subtitle: '选定探测方式，即时生成发给 Agent 的精准指令、mhm CLI 命令或 Drop-in YAML。',
      kinds: {
        http: 'HTTP / JSON',
        tcp: 'TCP 端口',
        container: 'Docker / K8s',
        launchd: 'LaunchAgent',
      },
      nameLabel: '服务名称',
      targetLabel: {
        http: '健康检查地址',
        tcp: '主机与端口',
        container: '容器名或 Namespace/Pod',
        launchd: 'LaunchAgent Label',
      },
      extraLabel: {
        http: 'JSON 断言（可选）',
        other: '关联日志路径（可选）',
      },
      extraPlaceholder: {
        http: '例如：status=ok',
        other: '例如：~/logs/my-app/*.log',
      },
      outTabs: {
        prompt: 'Agent 指令',
        cli: 'mhm 命令',
        yaml: 'YAML',
      },
      outCaption: {
        prompt: '直接发给已安装 Skill 或挂载 mhm mcp 的 AI Agent，自动先试探再落盘。',
        cli: '本机终端直接运行，带 --test 在异常时自动阻止写入。',
        yaml: '放入 ~/.config/macmini-monitor/services.d/ 后 30 秒内热加载生效。',
      },
    },
    specs: {
      title: 'Agent 原生协议',
      negotiationHint: '根路径支持 Accept: text/markdown 内容协商',
      mcpButton: 'stdio MCP 配置',
      mcpDesc: '适用于无 Shell 权限的桌面客户端（Claude Desktop / AgentGateway）；按需拉起，零常驻进程，不占网络端口。',
    },
    footer: {
      copyright: 'Mac Host Monitor · 开源协议 GNU GPLv3',
    },
  },

  en: {
    langLabel: 'EN',
    nav: {
      install: 'Install',
      highlights: 'Highlights',
      builder: 'Task Builder',
      github: 'GitHub',
    },
    themeToggleLabel: 'Toggle light or dark appearance',
    hero: {
      kicker: 'Mac Host Monitor · Open Source GPLv3',
      titleLine1: 'Built for Mac & AI Agents.',
      titleLine2: 'Calm clarity at a glance.',
      subtitle: 'Apple Silicon telemetry, composable service probes, and unified logs in one native macOS interface. Install and add monitors with a single prompt.',
      modes: {
        agent: 'AI Agent Prompt',
        skill: 'Install Skill',
        terminal: 'Terminal',
      },
      agentPrompt: `Read ${SITE_URL}/install.md, install and start Mac Host Monitor on this Mac, verify with mhm doctor --json, then run mhm discover --unmonitored-only --json so I can pick which services to monitor.`,
      modeHint: {
        agent: 'Send to Claude Code, Codex, Cursor, Antigravity, or Hermes to install and present discovered local services.',
        skill: 'Add the official Skill once — then ask your Agent anytime to monitor a service, connect logs, or triage errors.',
        terminal: 'Installs Homebrew deps, builds the dashboard & global mhm CLI, and preserves all existing configs.',
      },
      copy: 'Copy',
      copied: 'Copied',
      previewTabs: {
        light: 'Overview',
        dark: 'Graphite Dark',
        services: 'Services',
      },
    },
    bento: {
      eyebrow: 'DESIGNED FOR MACOS',
      title: 'Minimal surface. Complete stack.',
      subtitle: 'From per-core wattage to multi-host clusters — native precision without operational bloat.',
      silicon: {
        eyebrow: 'APPLE SILICON',
        title: 'Every core. Every watt.',
        desc: 'Sudo-free per-core S/P load, SoC/GPU/ANE power draw, 19 thermal sensors, and memory pressure — with automatic Intel fallback.',
        statChip: 'Per-Core Live',
        statPower: '2s Stream',
      },
      agentLoop: {
        eyebrow: 'DETERMINISTIC CLI',
        title: 'Safe for Agents by design.',
        desc: 'Local mhm CLI operates cleanly alongside Cloudflare Access 401s — verifying probes live before writing to services.d/.',
        s1: 'Discover host',
        s2: 'Probe live',
        s3: 'Write drop-in',
      },
      multiNode: {
        eyebrow: 'ZERO-CONFIG & MULTI-NODE',
        title: 'Auto-discover containers. Scale beyond one Mac.',
        desc: 'Label containers with monitor.enable=true for instant onboarding, or connect Linux, NAS, and extra Macs via the built-in SSH key wizard.',
        hubLabel: 'Mac Hub',
      },
      logsTrust: {
        eyebrow: 'LOGS & ZERO TRUST',
        title: 'Errors in every alert. Zero Trust at the edge.',
        desc: 'VictoriaLogs indexes containers and ~/logs/<service>/*.log, enriching Telegram alerts with recent ERROR lines behind Cloudflare Access.',
        badge1: 'VictoriaLogs + Vector',
        badge2: 'Cloudflare Access RS256',
      },
    },
    builder: {
      eyebrow: 'TASK BUILDER',
      title: 'Add a monitor in one sentence.',
      subtitle: 'Pick a probe type to generate an Agent instruction, deterministic mhm command, or services.d YAML.',
      kinds: {
        http: 'HTTP / JSON',
        tcp: 'TCP Port',
        container: 'Docker / K8s',
        launchd: 'LaunchAgent',
      },
      nameLabel: 'Service Name',
      targetLabel: {
        http: 'Health Endpoint URL',
        tcp: 'Host & Port',
        container: 'Container or Namespace/Pod',
        launchd: 'LaunchAgent Label',
      },
      extraLabel: {
        http: 'JSON Assertion (optional)',
        other: 'Log Path Glob (optional)',
      },
      extraPlaceholder: {
        http: 'e.g. status=ok',
        other: 'e.g. ~/logs/my-app/*.log',
      },
      outTabs: {
        prompt: 'Agent Prompt',
        cli: 'mhm CLI',
        yaml: 'YAML',
      },
      outCaption: {
        prompt: 'Paste to any Agent with the Skill or mhm mcp enabled — verifies live before persisting.',
        cli: 'Run directly in Terminal. --test aborts cleanly if the probe fails.',
        yaml: 'Drop into ~/.config/macmini-monitor/services.d/ — hot-reloads in 30s.',
      },
    },
    specs: {
      title: 'Agent Protocols',
      negotiationHint: 'Supports Accept: text/markdown at root',
      mcpButton: 'stdio MCP Config',
      mcpDesc: 'For shell-less desktop clients (Claude Desktop / AgentGateway). Spawned on demand over stdio with zero open ports.',
    },
    footer: {
      copyright: 'Mac Host Monitor · Open Source GNU GPLv3',
    },
  },

  ja: {
    langLabel: '日本語',
    nav: {
      install: '導入',
      highlights: '特長',
      builder: 'タスク生成',
      github: 'GitHub',
    },
    themeToggleLabel: 'ライト / ダーク外観を切替',
    hero: {
      kicker: 'Mac Host Monitor · GPLv3 オープンソース',
      titleLine1: 'Mac と AI Agent のために。',
      titleLine2: '静かに、すべてを見渡す。',
      subtitle: 'Apple Silicon の詳細テレメトリ、複合死活監視、統合ログをネイティブ macOS デザインに集約。一言の指示で導入から監視追加まで完結します。',
      modes: {
        agent: 'AI Agent に任せる',
        skill: 'Skill を導入',
        terminal: 'ターミナル',
      },
      agentPrompt: `${SITE_URL}/install.md を読み、この Mac に Mac Host Monitor をインストールして起動してください。mhm doctor --json で検証後、mhm discover --unmonitored-only --json で候補一覧を表示し監視対象を選ばせてください。`,
      modeHint: {
        agent: 'Claude Code / Codex / Cursor / Antigravity / Hermes に送るだけで自動構築し、稼働サービス一覧を提示します。',
        skill: 'Skill を追加しておけば、以降は一言で新規サービスの監視登録・ログ連携・障害調査が行えます。',
        terminal: 'Homebrew 依存導入からビルド・mhm CLI 配置まで既存設定を保持したまま一括実行します。',
      },
      copy: 'コピー',
      copied: 'コピー済み',
      previewTabs: {
        light: 'パフォーマンス',
        dark: 'グラファイト',
        services: 'サービス監視',
      },
    },
    bento: {
      eyebrow: 'DESIGNED FOR MACOS',
      title: '研ぎ澄まされた外観、妥協のない基盤。',
      subtitle: 'チップの消費電力から複数ノード監視まで、余計な複雑さを削ぎ落としました。',
      silicon: {
        eyebrow: 'APPLE SILICON',
        title: '全コアも、ワット数も。',
        desc: 'sudo 不要で S/P コア別負荷・SoC/GPU/ANE 電力・19 系統温度・メモリ圧迫度を取得。Intel Mac でも自動動作。',
        statChip: 'コア別リアルタイム',
        statPower: '2 秒更新',
      },
      agentLoop: {
        eyebrow: 'DETERMINISTIC CLI',
        title: 'Agent 運用を、壊れない仕組みに。',
        desc: 'ローカル専用 mhm CLI により Cloudflare Access と両立。事前疎通テスト合格後にのみ services.d/ へ保存。',
        s1: 'サービス検出',
        s2: '事前プローブ',
        s3: 'services.d 反映',
      },
      multiNode: {
        eyebrow: 'ZERO-CONFIG & MULTI-NODE',
        title: 'コンテナ自動検出、マルチノード拡張。',
        desc: 'monitor.enable=true ラベルだけで即座に監視開始。内蔵ウィザードで Linux・NAS・他の Mac もすぐ接続。',
        hubLabel: 'Mac Hub',
      },
      logsTrust: {
        eyebrow: 'LOGS & ZERO TRUST',
        title: 'エラー抜粋付き通知、単一入口の防御。',
        desc: 'VictoriaLogs がコンテナと ~/logs/<サービス>/*.log を集約し、障害通知に直近 ERROR を添付。Cloudflare Access 標準対応。',
        badge1: 'VictoriaLogs + Vector',
        badge2: 'Cloudflare Access RS256',
      },
    },
    builder: {
      eyebrow: 'TASK BUILDER',
      title: '一言で、新しい監視タスクを追加。',
      subtitle: 'プローブ種別を選ぶだけで、Agent への指示文・mhm コマンド・YAML を即座に生成。',
      kinds: {
        http: 'HTTP / JSON',
        tcp: 'TCP ポート',
        container: 'Docker / K8s',
        launchd: 'LaunchAgent',
      },
      nameLabel: 'サービス名',
      targetLabel: {
        http: 'ヘルスチェック URL',
        tcp: 'ホストとポート',
        container: 'コンテナ名 / Namespace/Pod',
        launchd: 'LaunchAgent ラベル',
      },
      extraLabel: {
        http: 'JSON 検証（任意）',
        other: 'ログパス（任意）',
      },
      extraPlaceholder: {
        http: '例：status=ok',
        other: '例：~/logs/my-app/*.log',
      },
      outTabs: {
        prompt: 'Agent 指示',
        cli: 'mhm コマンド',
        yaml: 'YAML',
      },
      outCaption: {
        prompt: 'Skill または mhm mcp を導入済みの Agent へ貼り付けるだけで検証後に反映されます。',
        cli: 'ターミナルでそのまま実行可能。--test により異常時は保存を中断します。',
        yaml: '~/.config/macmini-monitor/services.d/ へ配置すると 30 秒以内に反映。',
      },
    },
    specs: {
      title: 'Agent ネイティブ仕様',
      negotiationHint: 'ルート URL で Accept: text/markdown に対応',
      mcpButton: 'stdio MCP 設定',
      mcpDesc: 'シェル非対応クライアント（Claude Desktop / AgentGateway）向け。オンデマンド起動・ポート開放なし。',
    },
    footer: {
      copyright: 'Mac Host Monitor · オープンソース GNU GPLv3',
    },
  },
};
