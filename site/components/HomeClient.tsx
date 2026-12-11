'use client';

import React, { useEffect, useMemo, useState } from 'react';
import { DICT, REPO_URL, SITE_URL, type Locale } from '../lib/i18n';

type ProbeKind = 'http' | 'tcp' | 'docker' | 'k8s_pod' | 'launchd' | 'process';
type GroupKind = 'host' | 'k8s' | 'monitor';
type OutTab = 'prompt' | 'cli' | 'yaml';

const DEFAULTS_BY_KIND: Record<
  ProbeKind,
  { name: string; target: string; assertStr: string; logPath: string; group: GroupKind }
> = {
  http: {
    name: 'Order API',
    target: 'http://127.0.0.1:8080/health',
    assertStr: 'status=ok',
    logPath: '~/logs/order-api/*.log',
    group: 'host',
  },
  tcp: {
    name: 'Redis Cache',
    target: '127.0.0.1:6379',
    assertStr: '',
    logPath: '',
    group: 'host',
  },
  docker: {
    name: 'Postgres Container',
    target: 'postgres',
    assertStr: '',
    logPath: '',
    group: 'k8s',
  },
  k8s_pod: {
    name: 'Payment Pod',
    target: 'default/payment-api',
    assertStr: '',
    logPath: '',
    group: 'k8s',
  },
  launchd: {
    name: 'Sync Daemon',
    target: 'com.example.sync-worker',
    assertStr: '',
    logPath: '~/logs/sync-worker/*.log',
    group: 'host',
  },
  process: {
    name: 'Ollama Engine',
    target: 'ollama',
    assertStr: '',
    logPath: '~/logs/ollama/*.log',
    group: 'host',
  },
};

const MCP_SNIPPET = `{
  "mcpServers": {
    "mac-host-monitor": {
      "command": "mhm",
      "args": ["mcp"]
    }
  }
}`;

const MCP_TOOLS = [
  'get_host_health',
  'discover_services',
  'list_services',
  'test_service',
  'add_service',
  'remove_service',
  'add_log_source',
  'query_logs',
];

function slugifyId(name: string): string {
  const s = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 36);
  return s || 'my-service';
}

function shQuote(v: string): string {
  if (/^[a-zA-Z0-9_./:=~*-]+$/.test(v)) return v;
  return `"${v.replace(/"/g, '\\"')}"`;
}

export default function HomeClient() {
  const [locale, setLocale] = useState<Locale>('zh');
  const [theme, setTheme] = useState<'light' | 'dark'>('light');
  const [installTab, setInstallTab] = useState<'agent' | 'terminal'>('agent');
  const [previewTab, setPreviewTab] = useState<'light' | 'dark' | 'services'>('light');
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [mcpOpen, setMcpOpen] = useState(false);

  // Task Builder state
  const [kind, setKind] = useState<ProbeKind>('http');
  const [svcName, setSvcName] = useState(DEFAULTS_BY_KIND.http.name);
  const [target, setTarget] = useState(DEFAULTS_BY_KIND.http.target);
  const [assertStr, setAssertStr] = useState(DEFAULTS_BY_KIND.http.assertStr);
  const [logPath, setLogPath] = useState(DEFAULTS_BY_KIND.http.logPath);
  const [group, setGroup] = useState<GroupKind>('host');
  const [outTab, setOutTab] = useState<OutTab>('prompt');

  useEffect(() => {
    try {
      const savedLoc = localStorage.getItem('mhm_site_locale') as Locale | null;
      if (savedLoc && (savedLoc === 'zh' || savedLoc === 'en' || savedLoc === 'ja')) {
        setLocale(savedLoc);
      } else {
        const nav = (navigator.language || '').toLowerCase();
        if (nav.startsWith('ja')) setLocale('ja');
        else if (nav.startsWith('zh')) setLocale('zh');
        else setLocale('en');
      }
      const savedTheme = localStorage.getItem('mhm_site_theme') as 'light' | 'dark' | null;
      if (savedTheme === 'dark' || savedTheme === 'light') {
        setTheme(savedTheme);
        document.documentElement.setAttribute('data-theme', savedTheme);
        if (savedTheme === 'dark') setPreviewTab('dark');
      }
    } catch {
      // ignore storage errors
    }
  }, []);

  const changeLocale = (next: Locale) => {
    setLocale(next);
    document.documentElement.lang = next === 'zh' ? 'zh-CN' : next;
    try {
      localStorage.setItem('mhm_site_locale', next);
    } catch {
      // ignore
    }
  };

  const changeTheme = (next: 'light' | 'dark') => {
    setTheme(next);
    document.documentElement.setAttribute('data-theme', next);
    if (previewTab !== 'services') setPreviewTab(next);
    try {
      localStorage.setItem('mhm_site_theme', next);
    } catch {
      // ignore
    }
  };

  const handleKindSelect = (next: ProbeKind) => {
    setKind(next);
    const d = DEFAULTS_BY_KIND[next];
    setSvcName(d.name);
    setTarget(d.target);
    setAssertStr(d.assertStr);
    setLogPath(d.logPath);
    setGroup(d.group);
  };

  const copyText = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey((cur) => (cur === key ? null : cur)), 1800);
    } catch {
      // fallback
    }
  };

  const t = DICT[locale];

  const generated = useMemo(() => {
    const cleanName = svcName.trim() || 'My Service';
    const id = slugifyId(cleanName);
    const cleanTarget = target.trim() || DEFAULTS_BY_KIND[kind].target;
    const cleanAssert = kind === 'http' ? assertStr.trim() : '';
    const cleanLog = logPath.trim();

    // 1. CLI command
    const flagMap: Record<ProbeKind, string> = {
      http: `--http ${shQuote(cleanTarget)}`,
      tcp: `--tcp ${shQuote(cleanTarget)}`,
      docker: `--docker ${shQuote(cleanTarget)}`,
      k8s_pod: `--k8s-pod ${shQuote(cleanTarget)}`,
      launchd: `--launchd ${shQuote(cleanTarget)}`,
      process: `--process ${shQuote(cleanTarget)}`,
    };
    const cliParts = [
      `mhm service add`,
      `  --id ${id}`,
      `  --name ${shQuote(cleanName)}`,
      `  --group ${group}`,
      `  ${flagMap[kind]}`,
    ];
    if (cleanAssert) cliParts.push(`  --assert ${shQuote(cleanAssert)}`);
    if (cleanLog) cliParts.push(`  --log-service ${id}`);
    cliParts.push(`  --test --json`);

    let cli = cliParts.join(' \\\n');
    if (cleanLog) {
      cli += `\n\nmhm log-source add \\\n  --service ${id} \\\n  --path ${shQuote(cleanLog)} \\\n  --json`;
    }

    // 2. Drop-in YAML
    const checkYamlLines: string[] = [];
    if (kind === 'http') {
      checkYamlLines.push(`  - type: http`, `    label: HTTP Health`, `    url: ${cleanTarget}`, `    severity: critical`);
      if (cleanAssert) {
        const eq = cleanAssert.indexOf('=');
        if (eq > 0) {
          checkYamlLines.push(
            `    assert_json:`,
            `      - path: ${cleanAssert.slice(0, eq).trim()}`,
            `        equals: ${cleanAssert.slice(eq + 1).trim()}`,
          );
        } else {
          checkYamlLines.push(`    assert_json:`, `      - path: ${cleanAssert}`, `        not_empty: true`);
        }
      }
    } else if (kind === 'tcp') {
      const idx = cleanTarget.lastIndexOf(':');
      const host = idx > 0 ? cleanTarget.slice(0, idx) : '127.0.0.1';
      const port = idx > 0 ? cleanTarget.slice(idx + 1) : cleanTarget;
      checkYamlLines.push(`  - type: tcp`, `    label: TCP :${port}`, `    host: ${host}`, `    port: ${port}`, `    severity: critical`);
    } else if (kind === 'docker') {
      checkYamlLines.push(`  - type: docker`, `    label: Docker ${cleanTarget}`, `    container: ${cleanTarget}`, `    severity: critical`);
    } else if (kind === 'k8s_pod') {
      const slash = cleanTarget.indexOf('/');
      const ns = slash > 0 ? cleanTarget.slice(0, slash) : 'default';
      const prefix = slash > 0 ? cleanTarget.slice(slash + 1) : cleanTarget;
      checkYamlLines.push(`  - type: k8s_pod`, `    label: Pod ${ns}/${prefix}`, `    namespace: ${ns}`, `    prefix: ${prefix}`, `    severity: critical`);
    } else if (kind === 'launchd') {
      checkYamlLines.push(`  - type: launchd`, `    label: LaunchAgent`, `    launchd_label: ${cleanTarget}`, `    severity: critical`);
    } else {
      checkYamlLines.push(`  - type: process`, `    label: Process ${cleanTarget}`, `    match: ${cleanTarget}`, `    severity: critical`);
    }

    const yamlText = [
      `# Save to ~/.config/macmini-monitor/services.d/${id}.yaml`,
      `id: ${id}`,
      `name: ${cleanName}`,
      `host: local`,
      `group: ${group}`,
      `type: composite`,
      `log_service: ${cleanLog ? id : 'all'}`,
      `checks:`,
      ...checkYamlLines,
    ].join('\n');

    // 3. Localized Agent natural-language prompt
    let prompt = '';
    if (locale === 'zh') {
      const assertClause = cleanAssert ? `，并校验返回 JSON 满足 ${cleanAssert}` : '';
      const logClause = cleanLog ? `；同时通过 mhm log-source add 把 ${cleanLog} 接入日志检索（service=${id}）` : '';
      prompt = `请使用 Mac Host Monitor 的 mhm CLI 帮我新增一项服务监控：\n- 服务名：${cleanName}（id: ${id}，分组: ${group}）\n- 探测方式：${t.builder.kinds[kind]} -> ${cleanTarget}${assertClause}\n请先带 --test --json 试探验证通过后再写入 services.d/${logClause}，最后回报探测延迟与状态。`;
    } else if (locale === 'ja') {
      const assertClause = cleanAssert ? `（JSON 検証: ${cleanAssert}）` : '';
      const logClause = cleanLog ? ` さらに \`mhm log-source add\` で ${cleanLog} をログ収集（service=${id}）に登録してください。` : '';
      prompt = `Mac Host Monitor の \`mhm\` CLI を使って新しい監視タスクを追加してください：\n- サービス名: ${cleanName} (id: ${id}, グループ: ${group})\n- チェック種別: ${t.builder.kinds[kind]} -> ${cleanTarget}${assertClause}\n必ず \`--test --json\` で事前検証を通過させてから services.d/ へ保存してください。${logClause}`;
    } else {
      const assertClause = cleanAssert ? ` with JSON assertion \`${cleanAssert}\`` : '';
      const logClause = cleanLog ? ` Also register \`${cleanLog}\` via \`mhm log-source add --service ${id}\`.` : '';
      prompt = `Use the Mac Host Monitor \`mhm\` CLI to add a new monitored service:\n- Name: ${cleanName} (id: ${id}, group: ${group})\n- Probe: ${t.builder.kinds[kind]} -> ${cleanTarget}${assertClause}\nRun with \`--test --json\` so it verifies live health before saving to services.d/.${logClause}`;
    }

    return { prompt, cli, yaml: yamlText };
  }, [svcName, target, assertStr, logPath, kind, group, locale, t.builder.kinds]);

  const previewImg =
    previewTab === 'light'
      ? '/screenshots/overview-light.png'
      : previewTab === 'dark'
        ? '/screenshots/overview-dark.png'
        : '/screenshots/services-light.png';

  const previewCaption =
    previewTab === 'light'
      ? t.preview.captionLight
      : previewTab === 'dark'
        ? t.preview.captionDark
        : t.preview.captionServices;

  const skillCmd = 'npx skills add Xeonice/mac-host-monitor';
  const curlCmd = `curl -fsSL ${SITE_URL}/install.sh | bash`;

  return (
    <>
      {/* Sticky Apple Frosted Header */}
      <header className="top-header">
        <div className="header-inner">
          <a href="#" className="brand">
            <span className="brand-mark">M</span>
            <span>Mac Host Monitor</span>
          </a>

          <nav className="nav-links" aria-label="Primary">
            <a href="#install">{t.nav.install}</a>
            <a href="#builder">{t.nav.builder}</a>
            <a href="#features">{t.nav.features}</a>
            <a href="#agent-protocols">{t.nav.agent}</a>
          </nav>

          <div className="header-controls">
            <div className="seg-pill" role="group" aria-label="Language">
              {(['zh', 'en', 'ja'] as Locale[]).map((loc) => (
                <button
                  key={loc}
                  type="button"
                  className={locale === loc ? 'active' : ''}
                  onClick={() => changeLocale(loc)}
                >
                  {DICT[loc].langLabel}
                </button>
              ))}
            </div>

            <div className="seg-pill" role="group" aria-label="Theme">
              <button
                type="button"
                className={theme === 'light' ? 'active' : ''}
                onClick={() => changeTheme('light')}
              >
                {t.theme.light}
              </button>
              <button
                type="button"
                className={theme === 'dark' ? 'active' : ''}
                onClick={() => changeTheme('dark')}
              >
                {t.theme.dark}
              </button>
            </div>

            <a className="gh-link" href={REPO_URL} target="_blank" rel="noreferrer">
              {t.nav.github} ↗
            </a>
          </div>
        </div>
      </header>

      <main>
        {/* Hero + Dual Install Card */}
        <section id="install" className="hero container">
          <div className="eyebrow">
            <span className="dot-green" />
            <span>{t.hero.eyebrow}</span>
          </div>

          <h1>{t.hero.title}</h1>
          <p className="hero-sub">{t.hero.subtitle}</p>

          <div className="hero-badges">
            {t.hero.badges.map((b) => (
              <span key={b} className="hero-badge">
                {b}
              </span>
            ))}
          </div>

          <div className="install-card">
            <div className="install-tabs" role="tablist">
              <button
                type="button"
                role="tab"
                aria-selected={installTab === 'agent'}
                className={installTab === 'agent' ? 'active' : ''}
                onClick={() => setInstallTab('agent')}
              >
                {t.hero.tabAgent}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={installTab === 'terminal'}
                className={installTab === 'terminal' ? 'active' : ''}
                onClick={() => setInstallTab('terminal')}
              >
                {t.hero.tabTerminal}
              </button>
            </div>

            {installTab === 'agent' ? (
              <>
                <div className="code-block-wrap">
                  <div className="code-label">
                    <span>{t.hero.agentPromptLabel}</span>
                  </div>
                  <div className="code-surface prompt-surface">
                    <pre>{t.hero.agentPrompt}</pre>
                    <button
                      type="button"
                      className={`copy-btn primary ${copiedKey === 'agent-prompt' ? 'copied' : ''}`}
                      onClick={() => copyText('agent-prompt', t.hero.agentPrompt)}
                    >
                      {copiedKey === 'agent-prompt' ? t.hero.copied : t.hero.copy}
                    </button>
                  </div>
                </div>

                <div className="code-block-wrap">
                  <div className="code-label">
                    <span>{t.hero.skillLabel}</span>
                  </div>
                  <div className="code-surface">
                    <pre>{skillCmd}</pre>
                    <button
                      type="button"
                      className={`copy-btn ${copiedKey === 'skill-cmd' ? 'copied' : ''}`}
                      onClick={() => copyText('skill-cmd', skillCmd)}
                    >
                      {copiedKey === 'skill-cmd' ? t.hero.copied : t.hero.copy}
                    </button>
                  </div>
                  <p className="install-hint">{t.hero.skillHint}</p>
                </div>

                <div className="compat-row">
                  <span>{t.hero.compatPrefix}</span>
                  {['Claude Code', 'Codex', 'Cursor', 'Antigravity', 'Hermes'].map((tool) => (
                    <span key={tool} className="compat-chip">
                      {tool}
                    </span>
                  ))}
                </div>
              </>
            ) : (
              <>
                <div className="code-block-wrap">
                  <div className="code-label">
                    <span>{t.hero.terminalLabel}</span>
                  </div>
                  <div className="code-surface">
                    <pre>{curlCmd}</pre>
                    <button
                      type="button"
                      className={`copy-btn primary ${copiedKey === 'curl-cmd' ? 'copied' : ''}`}
                      onClick={() => copyText('curl-cmd', curlCmd)}
                    >
                      {copiedKey === 'curl-cmd' ? t.hero.copied : t.hero.copy}
                    </button>
                  </div>
                  <p className="install-hint">{t.hero.terminalHint}</p>
                </div>
              </>
            )}
          </div>
        </section>

        {/* Live Sanitized Dashboard Preview */}
        <section className="preview-section container">
          <div className="sec-head">
            <h2>{t.preview.title}</h2>
            <p>{t.preview.subtitle}</p>
          </div>

          <div className="preview-tabs-wrap">
            <div className="seg-pill" role="tablist">
              <button
                type="button"
                className={previewTab === 'light' ? 'active' : ''}
                onClick={() => setPreviewTab('light')}
              >
                {t.preview.tabLight}
              </button>
              <button
                type="button"
                className={previewTab === 'dark' ? 'active' : ''}
                onClick={() => setPreviewTab('dark')}
              >
                {t.preview.tabDark}
              </button>
              <button
                type="button"
                className={previewTab === 'services' ? 'active' : ''}
                onClick={() => setPreviewTab('services')}
              >
                {t.preview.tabServices}
              </button>
            </div>
          </div>

          <div className="preview-frame">
            <img src={previewImg} alt={previewCaption} />
          </div>
          <p className="preview-caption">{previewCaption}</p>
        </section>

        {/* 4-Step Agent-Native Operations Loop */}
        <section className="container">
          <div className="sec-head">
            <div className="sec-eyebrow">{t.workflow.eyebrow}</div>
            <h2>{t.workflow.title}</h2>
            <p>{t.workflow.subtitle}</p>
          </div>

          <div className="steps-grid">
            {t.workflow.steps.map((step) => (
              <div key={step.num} className="step-card">
                <div className="step-top">
                  <span className="step-num">{step.num}</span>
                  <h3>{step.title}</h3>
                </div>
                <p>{step.desc}</p>
                <div className="step-cmd">{step.cmd}</div>
              </div>
            ))}
          </div>
        </section>

        {/* Interactive Agent Task & Probe Builder */}
        <section id="builder" className="container">
          <div className="sec-head">
            <div className="sec-eyebrow">{t.builder.eyebrow}</div>
            <h2>{t.builder.title}</h2>
            <p>{t.builder.subtitle}</p>
          </div>

          <div className="builder-shell">
            <div className="builder-form">
              <div className="field">
                <label>{t.builder.kindLabel}</label>
                <div className="kind-pills">
                  {(['http', 'tcp', 'docker', 'k8s_pod', 'launchd', 'process'] as ProbeKind[]).map((k) => (
                    <button
                      key={k}
                      type="button"
                      className={kind === k ? 'active' : ''}
                      onClick={() => handleKindSelect(k)}
                    >
                      {t.builder.kinds[k]}
                    </button>
                  ))}
                </div>
              </div>

              <div className="field">
                <label htmlFor="mhm-svc-name">{t.builder.nameLabel}</label>
                <input
                  id="mhm-svc-name"
                  value={svcName}
                  onChange={(e) => setSvcName(e.target.value)}
                  placeholder="Order API"
                />
              </div>

              <div className="field">
                <label htmlFor="mhm-target">{t.builder.targetLabel[kind]}</label>
                <input
                  id="mhm-target"
                  value={target}
                  onChange={(e) => setTarget(e.target.value)}
                />
              </div>

              {kind === 'http' && (
                <div className="field">
                  <label htmlFor="mhm-assert">{t.builder.assertLabel}</label>
                  <input
                    id="mhm-assert"
                    value={assertStr}
                    onChange={(e) => setAssertStr(e.target.value)}
                    placeholder={t.builder.assertPlaceholder}
                  />
                </div>
              )}

              <div className="field">
                <label htmlFor="mhm-log">{t.builder.logPathLabel}</label>
                <input
                  id="mhm-log"
                  value={logPath}
                  onChange={(e) => setLogPath(e.target.value)}
                  placeholder={t.builder.logPathPlaceholder}
                />
              </div>

              <div className="field">
                <label>{t.builder.groupLabel}</label>
                <div className="kind-pills">
                  {(['host', 'k8s', 'monitor'] as GroupKind[]).map((g) => (
                    <button
                      key={g}
                      type="button"
                      className={group === g ? 'active' : ''}
                      onClick={() => setGroup(g)}
                    >
                      {t.builder.groups[g]}
                    </button>
                  ))}
                </div>
              </div>
            </div>

            <div className="builder-output">
              <div className="builder-out-head">
                <div className="seg-pill" role="tablist">
                  {(['prompt', 'cli', 'yaml'] as OutTab[]).map((tab) => (
                    <button
                      key={tab}
                      type="button"
                      className={outTab === tab ? 'active' : ''}
                      onClick={() => setOutTab(tab)}
                    >
                      {t.builder.outTabs[tab]}
                    </button>
                  ))}
                </div>
                <button
                  type="button"
                  className={`copy-btn primary ${copiedKey === `builder-${outTab}` ? 'copied' : ''}`}
                  onClick={() => copyText(`builder-${outTab}`, generated[outTab])}
                >
                  {copiedKey === `builder-${outTab}` ? t.hero.copied : t.hero.copy}
                </button>
              </div>

              <pre className={`builder-pre ${outTab === 'prompt' ? 'as-prompt' : ''}`}>
                {generated[outTab]}
              </pre>
              <p className="builder-note">{t.builder.outNote[outTab]}</p>
            </div>
          </div>
        </section>

        {/* Architecture & Features Grid */}
        <section id="features" className="container">
          <div className="sec-head">
            <div className="sec-eyebrow">{t.features.eyebrow}</div>
            <h2>{t.features.title}</h2>
            <p>{t.features.subtitle}</p>
          </div>

          <div className="features-grid">
            {t.features.items.map((item) => (
              <div key={item.tag} className="feature-card">
                <div className="feature-tag">{item.tag}</div>
                <h3>{item.title}</h3>
                <p>{item.desc}</p>
              </div>
            ))}
          </div>
        </section>

        {/* Agent Protocols & Optional Local MCP */}
        <section id="agent-protocols" className="container">
          <div className="sec-head">
            <div className="sec-eyebrow">{t.agentHub.eyebrow}</div>
            <h2>{t.agentHub.title}</h2>
            <p>{t.agentHub.subtitle}</p>
          </div>

          <div className="proto-grid">
            {t.agentHub.endpoints.map((ep) => (
              <a key={ep.path} href={ep.path} className="proto-card" target="_blank" rel="noreferrer">
                <span className="proto-path">{ep.path} ↗</span>
                <p>{ep.desc}</p>
              </a>
            ))}
          </div>

          <div className="neg-bar">
            <span>{t.agentHub.contentNegNote}</span>
            <button
              type="button"
              className={`copy-btn ${copiedKey === 'neg-curl' ? 'copied' : ''}`}
              onClick={() =>
                copyText('neg-curl', `curl -s -H "Accept: text/markdown" ${SITE_URL}/`)
              }
            >
              {copiedKey === 'neg-curl' ? t.hero.copied : t.hero.copy}
            </button>
          </div>

          <div className="mcp-box">
            <button
              type="button"
              className="mcp-toggle"
              aria-expanded={mcpOpen}
              onClick={() => setMcpOpen((v) => !v)}
            >
              <span>{mcpOpen ? t.agentHub.mcpToggleHide : t.agentHub.mcpToggleShow}</span>
              <span>{mcpOpen ? '−' : '+'}</span>
            </button>

            {mcpOpen && (
              <div className="mcp-body">
                <h4>{t.agentHub.mcpTitle}</h4>
                <p>{t.agentHub.mcpDesc}</p>
                <div className="code-surface">
                  <pre>{MCP_SNIPPET}</pre>
                  <button
                    type="button"
                    className={`copy-btn ${copiedKey === 'mcp-json' ? 'copied' : ''}`}
                    onClick={() => copyText('mcp-json', MCP_SNIPPET)}
                  >
                    {copiedKey === 'mcp-json' ? t.hero.copied : t.hero.copy}
                  </button>
                </div>
                <div className="tools-list">
                  <span style={{ fontSize: 12, color: 'var(--text-muted)', alignSelf: 'center', marginRight: 4 }}>
                    {t.agentHub.mcpToolsLabel}
                  </span>
                  {MCP_TOOLS.map((tool) => (
                    <span key={tool} className="tool-chip">
                      {tool}
                    </span>
                  ))}
                </div>
              </div>
            )}
          </div>
        </section>
      </main>

      <footer className="site-footer">
        <div className="container footer-inner">
          <div>
            <div>{t.footer.tagline}</div>
            <div style={{ marginTop: 4 }}>{t.footer.license}</div>
          </div>
          <div className="footer-links">
            <a href={REPO_URL} target="_blank" rel="noreferrer">
              GitHub
            </a>
            <a href="/llms.txt">llms.txt</a>
            <a href="/install.md">install.md</a>
            <a href="/install.sh">install.sh</a>
            <a href="/SKILL.md">SKILL.md</a>
          </div>
        </div>
      </footer>
    </>
  );
}
