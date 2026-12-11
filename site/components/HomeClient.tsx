'use client';

import React, { useEffect, useMemo, useRef, useState } from 'react';
import { DICT, REPO_URL, SITE_URL, type Locale, type ProbeKind } from '../lib/i18n';

type InstallMode = 'agent' | 'skill' | 'terminal';
type PreviewTab = 'light' | 'dark' | 'services';
type OutTab = 'prompt' | 'cli' | 'yaml';

const INSTALL_MODES: InstallMode[] = ['agent', 'skill', 'terminal'];
const PREVIEW_TABS: PreviewTab[] = ['light', 'dark', 'services'];
const PROBE_KINDS: ProbeKind[] = ['http', 'tcp', 'container', 'launchd'];
const OUT_TABS: OutTab[] = ['prompt', 'cli', 'yaml'];

const BUILDER_DEFAULTS: Record<ProbeKind, { name: string; target: string; extra: string }> = {
  http: { name: 'Order API', target: 'http://127.0.0.1:8080/health', extra: 'status=ok' },
  tcp: { name: 'Redis Cache', target: '127.0.0.1:6379', extra: '~/logs/redis/*.log' },
  container: { name: 'Payment Pod', target: 'default/payment-api', extra: '' },
  launchd: { name: 'Sync Worker', target: 'com.example.sync-worker', extra: '~/logs/sync-worker/*.log' },
};

const CORE_SPEC = [
  { s: false, min: 0.16, max: 0.42, dur: 3.1, delay: 0.0 },
  { s: false, min: 0.12, max: 0.36, dur: 2.8, delay: 0.2 },
  { s: false, min: 0.18, max: 0.46, dur: 3.5, delay: 0.4 },
  { s: false, min: 0.14, max: 0.34, dur: 2.9, delay: 0.1 },
  { s: false, min: 0.20, max: 0.52, dur: 3.3, delay: 0.5 },
  { s: false, min: 0.15, max: 0.38, dur: 3.0, delay: 0.3 },
  { s: false, min: 0.22, max: 0.55, dur: 3.4, delay: 0.7 },
  { s: false, min: 0.18, max: 0.44, dur: 2.7, delay: 0.2 },
  { s: false, min: 0.24, max: 0.58, dur: 3.2, delay: 0.6 },
  { s: false, min: 0.16, max: 0.40, dur: 2.9, delay: 0.4 },
  { s: false, min: 0.20, max: 0.48, dur: 3.6, delay: 0.1 },
  { s: false, min: 0.14, max: 0.36, dur: 3.0, delay: 0.5 },
  { s: true, min: 0.42, max: 0.88, dur: 2.6, delay: 0.0 },
  { s: true, min: 0.36, max: 0.78, dur: 2.9, delay: 0.3 },
  { s: true, min: 0.48, max: 0.94, dur: 2.5, delay: 0.6 },
  { s: true, min: 0.32, max: 0.72, dur: 3.1, delay: 0.2 },
  { s: true, min: 0.44, max: 0.86, dur: 2.7, delay: 0.4 },
  { s: true, min: 0.38, max: 0.80, dur: 3.0, delay: 0.7 },
];

const MCP_SNIPPET = `{
  "mcpServers": {
    "mac-host-monitor": {
      "command": "mhm",
      "args": ["mcp"]
    }
  }
}`;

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
  const [installMode, setInstallMode] = useState<InstallMode>('agent');
  const [previewTab, setPreviewTab] = useState<PreviewTab>('light');
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [mcpOpen, setMcpOpen] = useState(false);

  // Builder state
  const [kind, setKind] = useState<ProbeKind>('http');
  const [svcName, setSvcName] = useState(BUILDER_DEFAULTS.http.name);
  const [target, setTarget] = useState(BUILDER_DEFAULTS.http.target);
  const [extra, setExtra] = useState(BUILDER_DEFAULTS.http.extra);
  const [outTab, setOutTab] = useState<OutTab>('prompt');

  const stageRef = useRef<HTMLDivElement | null>(null);

  // Locale + theme init
  useEffect(() => {
    try {
      const savedLoc = localStorage.getItem('mhm_site_locale') as Locale | null;
      if (savedLoc === 'zh' || savedLoc === 'en' || savedLoc === 'ja') {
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

  // Scroll-linked 3D perspective flatten for Hero Mac stage (GPU transform only)
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    let raf = 0;
    const update = () => {
      raf = 0;
      const rect = el.getBoundingClientRect();
      const vh = window.innerHeight || 900;
      // 0 when lower in viewport -> 1 once centered/top
      const progress = Math.max(0, Math.min(1, (vh * 0.92 - rect.top) / (vh * 0.58)));
      el.style.setProperty('--reveal', progress.toFixed(3));
    };
    const onScroll = () => {
      if (!raf) raf = window.requestAnimationFrame(update);
    };
    update();
    window.addEventListener('scroll', onScroll, { passive: true });
    window.addEventListener('resize', onScroll, { passive: true });
    return () => {
      if (raf) window.cancelAnimationFrame(raf);
      window.removeEventListener('scroll', onScroll);
      window.removeEventListener('resize', onScroll);
    };
  }, []);

  // IntersectionObserver for smooth Apple scroll reveals
  useEffect(() => {
    const nodes = Array.from(document.querySelectorAll<HTMLElement>('.reveal'));
    if (!('IntersectionObserver' in window)) {
      nodes.forEach((n) => n.classList.add('is-visible'));
      return;
    }
    const io = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (entry.isIntersecting) {
            entry.target.classList.add('is-visible');
            io.unobserve(entry.target);
          }
        }
      },
      { threshold: 0.12, rootMargin: '0px 0px -40px 0px' },
    );
    nodes.forEach((n) => io.observe(n));
    return () => io.disconnect();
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

  const toggleTheme = () => {
    const next = theme === 'light' ? 'dark' : 'light';
    setTheme(next);
    document.documentElement.setAttribute('data-theme', next);
    if (previewTab !== 'services') setPreviewTab(next);
    try {
      localStorage.setItem('mhm_site_theme', next);
    } catch {
      // ignore
    }
  };

  const selectKind = (next: ProbeKind) => {
    setKind(next);
    const d = BUILDER_DEFAULTS[next];
    setSvcName(d.name);
    setTarget(d.target);
    setExtra(d.extra);
  };

  const copyText = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey((cur) => (cur === key ? null : cur)), 1700);
    } catch {
      // ignore
    }
  };

  const t = DICT[locale];

  const activeInstallText =
    installMode === 'agent'
      ? t.hero.agentPrompt
      : installMode === 'skill'
        ? 'npx skills add Xeonice/mac-host-monitor'
        : `curl -fsSL ${SITE_URL}/install.sh | bash`;

  const generated = useMemo(() => {
    const cleanName = svcName.trim() || 'My Service';
    const id = slugifyId(cleanName);
    const cleanTarget = target.trim() || BUILDER_DEFAULTS[kind].target;
    const cleanExtra = extra.trim();
    const isK8s = kind === 'container' && cleanTarget.includes('/');
    const group = kind === 'container' ? 'k8s' : 'host';

    const flag =
      kind === 'http'
        ? `--http ${shQuote(cleanTarget)}`
        : kind === 'tcp'
          ? `--tcp ${shQuote(cleanTarget)}`
          : kind === 'launchd'
            ? `--launchd ${shQuote(cleanTarget)}`
            : isK8s
              ? `--k8s-pod ${shQuote(cleanTarget)}`
              : `--docker ${shQuote(cleanTarget)}`;

    const cliLines = [
      `mhm service add --id ${id} --name ${shQuote(cleanName)} --group ${group} \\`,
      `  ${flag}${kind === 'http' && cleanExtra ? ` --assert ${shQuote(cleanExtra)}` : ''} --test --json`,
    ];
    if (kind !== 'http' && cleanExtra) {
      cliLines.push('', `mhm log-source add --service ${id} --path ${shQuote(cleanExtra)} --json`);
    }
    const cli = cliLines.join('\n');

    let checkYaml = '';
    if (kind === 'http') {
      const eq = cleanExtra.indexOf('=');
      const assertBlock = cleanExtra
        ? eq > 0
          ? `\n    assert_json:\n      - { path: ${cleanExtra.slice(0, eq).trim()}, equals: ${cleanExtra.slice(eq + 1).trim()} }`
          : `\n    assert_json:\n      - { path: ${cleanExtra}, not_empty: true }`
        : '';
      checkYaml = `  - type: http\n    url: ${cleanTarget}\n    severity: critical${assertBlock}`;
    } else if (kind === 'tcp') {
      const idx = cleanTarget.lastIndexOf(':');
      const host = idx > 0 ? cleanTarget.slice(0, idx) : '127.0.0.1';
      const port = idx > 0 ? cleanTarget.slice(idx + 1) : cleanTarget;
      checkYaml = `  - type: tcp\n    host: ${host}\n    port: ${port}\n    severity: critical`;
    } else if (kind === 'launchd') {
      checkYaml = `  - type: launchd\n    launchd_label: ${cleanTarget}\n    severity: critical`;
    } else if (isK8s) {
      const [ns, prefix] = cleanTarget.split('/');
      checkYaml = `  - type: k8s_pod\n    namespace: ${ns}\n    prefix: ${prefix}\n    severity: critical`;
    } else {
      checkYaml = `  - type: docker\n    container: ${cleanTarget}\n    severity: critical`;
    }

    const yaml = `id: ${id}\nname: ${cleanName}\nhost: local\ngroup: ${group}\ntype: composite\nchecks:\n${checkYaml}`;

    let prompt = '';
    if (locale === 'zh') {
      const extraClause =
        kind === 'http' && cleanExtra
          ? `，校验 JSON 满足 ${cleanExtra}`
          : kind !== 'http' && cleanExtra
            ? `，并将 ${cleanExtra} 接入日志检索`
            : '';
      prompt = `使用 mhm CLI 新增服务监控「${cleanName}」（${t.builder.kinds[kind]}: ${cleanTarget}${extraClause}），带 --test --json 验活通过后写入 services.d/。`;
    } else if (locale === 'ja') {
      const extraClause =
        kind === 'http' && cleanExtra
          ? `（JSON 検証: ${cleanExtra}）`
          : kind !== 'http' && cleanExtra
            ? `、および ${cleanExtra} のログ連携`
            : '';
      prompt = `mhm CLI で「${cleanName}」（${t.builder.kinds[kind]}: ${cleanTarget}${extraClause}）を監視追加し、--test --json 通過後に services.d/ へ保存してください。`;
    } else {
      const extraClause =
        kind === 'http' && cleanExtra
          ? ` asserting ${cleanExtra}`
          : kind !== 'http' && cleanExtra
            ? ` and collect logs from ${cleanExtra}`
            : '';
      prompt = `Use the mhm CLI to monitor "${cleanName}" (${t.builder.kinds[kind]}: ${cleanTarget}${extraClause}) with --test --json so it verifies live before saving to services.d/.`;
    }

    return { prompt, cli, yaml };
  }, [svcName, target, extra, kind, locale, t.builder.kinds]);

  const installIdx = INSTALL_MODES.indexOf(installMode);
  const previewIdx = PREVIEW_TABS.indexOf(previewTab);
  const outIdx = OUT_TABS.indexOf(outTab);
  const kindIdx = PROBE_KINDS.indexOf(kind);

  return (
    <>
      {/* 48px Ultra-Clean Apple Navigation */}
      <header className="nav-bar">
        <div className="nav-inner">
          <a href="#" className="nav-brand">
            <span className="nav-brand-dot" aria-hidden="true">
              <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round">
                <rect x="2" y="7" width="20" height="10" rx="3" />
                <circle cx="17.5" cy="12" r="1.2" fill="currentColor" stroke="none" />
              </svg>
            </span>
            <span>Mac Host Monitor</span>
          </a>

          <nav className="nav-links" aria-label="Primary">
            <a href="#install">{t.nav.install}</a>
            <a href="#highlights">{t.nav.highlights}</a>
            <a href="#builder">{t.nav.builder}</a>
          </nav>

          <div className="nav-right">
            <div className="lang-switch" role="group" aria-label="Language">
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

            <button
              type="button"
              className="icon-btn"
              onClick={toggleTheme}
              aria-label={t.themeToggleLabel}
              title={t.themeToggleLabel}
            >
              {theme === 'light' ? (
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                  <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" />
                </svg>
              ) : (
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                  <circle cx="12" cy="12" r="4" />
                  <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41" />
                </svg>
              )}
            </button>

            <a className="nav-gh" href={REPO_URL} target="_blank" rel="noreferrer">
              {t.nav.github} ↗
            </a>
          </div>
        </div>
      </header>

      <main>
        {/* ACT 1: HERO + SPOTLIGHT INSTALL + SCROLL-LINKED 3D STAGE */}
        <section id="install" className="hero-section">
          <div className="hero-glow" aria-hidden="true" />
          <div className="wrap" style={{ position: 'relative' }}>
            <div className="hero-kicker anim-rise anim-d1">{t.hero.kicker}</div>
            <h1 className="hero-title anim-rise anim-d2">
              {t.hero.titleLine1}
              <span className="hero-title-muted">{t.hero.titleLine2}</span>
            </h1>
            <p className="hero-sub anim-rise anim-d3">{t.hero.subtitle}</p>

            {/* Spotlight Command Bar */}
            <div className="spotlight-wrap anim-rise anim-d4">
              <div className="sliding-seg" role="tablist">
                <span
                  className="sliding-seg-thumb"
                  style={{
                    width: `calc((100% - 6px) / 3)`,
                    transform: `translateX(${installIdx * 100}%)`,
                  }}
                />
                {INSTALL_MODES.map((m) => (
                  <button
                    key={m}
                    type="button"
                    role="tab"
                    aria-selected={installMode === m}
                    className={installMode === m ? 'active' : ''}
                    onClick={() => setInstallMode(m)}
                  >
                    {t.hero.modes[m]}
                  </button>
                ))}
              </div>

              <div className="spotlight-bar">
                <div
                  key={`${installMode}-${locale}`}
                  className={`spotlight-cmd ${installMode === 'agent' ? 'is-prompt' : ''}`}
                >
                  {activeInstallText}
                </div>
                <button
                  type="button"
                  className={`apple-btn ${copiedKey === 'hero' ? 'copied' : ''}`}
                  onClick={() => copyText('hero', activeInstallText)}
                >
                  {copiedKey === 'hero' ? (
                    <>
                      <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.6" strokeLinecap="round" strokeLinejoin="round">
                        <path d="m5 13 4 4L19 7" />
                      </svg>
                      {t.hero.copied}
                    </>
                  ) : (
                    t.hero.copy
                  )}
                </button>
              </div>

              <p key={`hint-${installMode}-${locale}`} className="spotlight-hint">
                {t.hero.modeHint[installMode]}
              </p>
            </div>

            {/* Hardware Display Stage with Scroll-Linked 3D Perspective Reveal */}
            <div className="stage-outer anim-rise anim-d5">
              <div ref={stageRef} className="stage-frame">
                <img
                  src="/screenshots/overview-light.png"
                  alt="Mac Host Monitor Overview Light"
                  className={`stage-img ${previewTab === 'light' ? 'active' : ''}`}
                />
                <img
                  src="/screenshots/overview-dark.png"
                  alt="Mac Host Monitor Overview Dark"
                  className={`stage-img ${previewTab === 'dark' ? 'active' : ''}`}
                />
                <img
                  src="/screenshots/services-light.png"
                  alt="Mac Host Monitor Services View"
                  className={`stage-img ${previewTab === 'services' ? 'active' : ''}`}
                />
              </div>

              <div className="stage-controls">
                <div className="sliding-seg" role="tablist">
                  <span
                    className="sliding-seg-thumb"
                    style={{
                      width: `calc((100% - 6px) / 3)`,
                      transform: `translateX(${previewIdx * 100}%)`,
                    }}
                  />
                  {PREVIEW_TABS.map((p) => (
                    <button
                      key={p}
                      type="button"
                      role="tab"
                      aria-selected={previewTab === p}
                      className={previewTab === p ? 'active' : ''}
                      onClick={() => setPreviewTab(p)}
                    >
                      {t.hero.previewTabs[p]}
                    </button>
                  ))}
                </div>
              </div>
            </div>
          </div>
        </section>

        {/* ACT 2: 4-CARD APPLE BENTO WITH LIVE AMBIENT MOTION */}
        <section id="highlights" className="band-tinted bento-section">
          <div className="wrap">
            <div className="section-header reveal">
              <div className="section-eyebrow">{t.bento.eyebrow}</div>
              <h2>{t.bento.title}</h2>
              <p>{t.bento.subtitle}</p>
            </div>

            <div className="bento-grid">
              {/* Card 1: Apple Silicon Live Core Visualizer */}
              <article className="bento-card span-7 reveal reveal-d1">
                <div>
                  <div className="bento-eyebrow">{t.bento.silicon.eyebrow}</div>
                  <h3>{t.bento.silicon.title}</h3>
                  <p>{t.bento.silicon.desc}</p>
                </div>
                <div className="viz-silicon" aria-hidden="true">
                  <div className="viz-silicon-top">
                    <span>
                      <strong>22.6%</strong> · 29.6 W SoC
                    </span>
                    <span>
                      {t.bento.silicon.statChip} · {t.bento.silicon.statPower}
                    </span>
                  </div>
                  <div className="core-bars">
                    {CORE_SPEC.map((c, idx) => (
                      <div className="core-bar-track" key={idx}>
                        <div
                          className={`core-bar-fill ${c.s ? 'is-s' : ''}`}
                          style={
                            {
                              '--min-s': c.min,
                              '--max-s': c.max,
                              '--dur': `${c.dur}s`,
                              '--delay': `${c.delay}s`,
                            } as React.CSSProperties
                          }
                        />
                      </div>
                    ))}
                  </div>
                </div>
              </article>

              {/* Card 2: Agent Safe Pipeline */}
              <article className="bento-card span-5 reveal reveal-d2">
                <div>
                  <div className="bento-eyebrow">{t.bento.agentLoop.eyebrow}</div>
                  <h3>{t.bento.agentLoop.title}</h3>
                  <p>{t.bento.agentLoop.desc}</p>
                </div>
                <div className="viz-pipeline" aria-hidden="true">
                  <div className="pipe-row">
                    <span className="pipe-left">
                      <span className="pipe-dot" />
                      {t.bento.agentLoop.s1}
                    </span>
                    <span className="pipe-cmd">mhm discover</span>
                  </div>
                  <div className="pipe-row p2">
                    <span className="pipe-left">
                      <span className="pipe-dot" />
                      {t.bento.agentLoop.s2}
                    </span>
                    <span className="pipe-cmd">--test ✓ 7ms</span>
                  </div>
                  <div className="pipe-row p3">
                    <span className="pipe-left">
                      <span className="pipe-dot" />
                      {t.bento.agentLoop.s3}
                    </span>
                    <span className="pipe-cmd">hot-reload 30s</span>
                  </div>
                </div>
              </article>

              {/* Card 3: Zero-Config & Multi-Node Topology */}
              <article className="bento-card span-5 reveal reveal-d3">
                <div>
                  <div className="bento-eyebrow">{t.bento.multiNode.eyebrow}</div>
                  <h3>{t.bento.multiNode.title}</h3>
                  <p>{t.bento.multiNode.desc}</p>
                </div>
                <div className="viz-topo" aria-hidden="true">
                  <svg className="topo-svg" viewBox="0 0 340 118" fill="none">
                    <line x1="170" y1="59" x2="54" y2="26" className="topo-line" />
                    <line x1="170" y1="59" x2="54" y2="92" className="topo-line" />
                    <line x1="170" y1="59" x2="286" y2="26" className="topo-line" />
                    <line x1="170" y1="59" x2="286" y2="92" className="topo-line" />

                    <circle cx="170" cy="59" r="24" stroke="var(--accent)" strokeWidth="1.5" className="topo-pulse" />
                    <rect x="132" y="42" width="76" height="34" rx="11" fill="var(--surface)" stroke="var(--accent)" strokeWidth="1.5" />
                    <text x="170" y="63" textAnchor="middle" fill="var(--text)" fontSize="11.5" fontWeight="600">
                      {t.bento.multiNode.hubLabel}
                    </text>

                    {[
                      { x: 14, y: 12, label: 'Docker' },
                      { x: 14, y: 78, label: 'K8s Pods' },
                      { x: 248, y: 12, label: 'Linux' },
                      { x: 248, y: 78, label: 'NAS / Mac' },
                    ].map((n) => (
                      <g key={n.label}>
                        <rect x={n.x} y={n.y} width="78" height="28" rx="9" fill="var(--surface)" stroke="var(--border-strong)" strokeWidth="1" />
                        <text x={n.x + 39} y={n.y + 18} textAnchor="middle" fill="var(--text-secondary)" fontSize="11" fontWeight="500">
                          {n.label}
                        </text>
                      </g>
                    ))}
                  </svg>
                </div>
              </article>

              {/* Card 4: Logs + Zero Trust */}
              <article className="bento-card span-7 reveal reveal-d4">
                <div>
                  <div className="bento-eyebrow">{t.bento.logsTrust.eyebrow}</div>
                  <h3>{t.bento.logsTrust.title}</h3>
                  <p>{t.bento.logsTrust.desc}</p>
                </div>
                <div className="viz-logs" aria-hidden="true">
                  <div className="viz-log-lines">
                    <div className="viz-log-row">
                      <span>14:32:01</span>
                      <span className="log-lvl-info">INFO</span>
                      <span>order-api · healthz 200 OK (6ms)</span>
                    </div>
                    <div className="viz-log-row">
                      <span>14:32:18</span>
                      <span className="log-lvl-warn">WARN</span>
                      <span>worker-pool · queue depth elevated (42)</span>
                    </div>
                    <div className="viz-log-row">
                      <span>14:32:31</span>
                      <span className="log-lvl-err">ERROR</span>
                      <span>redis · connection refused → attached to Telegram alert</span>
                    </div>
                  </div>
                  <div className="viz-badges">
                    <span className="mini-pill">
                      <span className="pipe-dot" />
                      {t.bento.logsTrust.badge1}
                    </span>
                    <span className="mini-pill">
                      <span className="pipe-dot" />
                      {t.bento.logsTrust.badge2}
                    </span>
                  </div>
                </div>
              </article>
            </div>
          </div>
        </section>

        {/* ACT 3: STREAMLINED MACOS SETTINGS TASK BUILDER */}
        <section id="builder" className="band-canvas builder-section">
          <div className="wrap">
            <div className="section-header reveal">
              <div className="section-eyebrow">{t.builder.eyebrow}</div>
              <h2>{t.builder.title}</h2>
              <p>{t.builder.subtitle}</p>
            </div>

            <div className="builder-card reveal reveal-d1">
              <div className="settings-pane">
                <div className="sliding-seg" role="tablist" style={{ width: '100%' }}>
                  <span
                    className="sliding-seg-thumb"
                    style={{
                      width: `calc((100% - 6px) / 4)`,
                      transform: `translateX(${kindIdx * 100}%)`,
                    }}
                  />
                  {PROBE_KINDS.map((k) => (
                    <button
                      key={k}
                      type="button"
                      role="tab"
                      aria-selected={kind === k}
                      className={kind === k ? 'active' : ''}
                      style={{ padding: '6px 8px' }}
                      onClick={() => selectKind(k)}
                    >
                      {t.builder.kinds[k]}
                    </button>
                  ))}
                </div>

                <div className="settings-group">
                  <div className="settings-row">
                    <label htmlFor="mhm-name">{t.builder.nameLabel}</label>
                    <input
                      id="mhm-name"
                      value={svcName}
                      onChange={(e) => setSvcName(e.target.value)}
                    />
                  </div>
                  <div className="settings-row">
                    <label htmlFor="mhm-target">{t.builder.targetLabel[kind]}</label>
                    <input
                      id="mhm-target"
                      value={target}
                      onChange={(e) => setTarget(e.target.value)}
                    />
                  </div>
                  <div className="settings-row">
                    <label htmlFor="mhm-extra">
                      {kind === 'http' ? t.builder.extraLabel.http : t.builder.extraLabel.other}
                    </label>
                    <input
                      id="mhm-extra"
                      value={extra}
                      onChange={(e) => setExtra(e.target.value)}
                      placeholder={
                        kind === 'http'
                          ? t.builder.extraPlaceholder.http
                          : t.builder.extraPlaceholder.other
                      }
                    />
                  </div>
                </div>
              </div>

              <div className="output-pane">
                <div className="output-top">
                  <div className="sliding-seg" role="tablist">
                    <span
                      className="sliding-seg-thumb"
                      style={{
                        width: `calc((100% - 6px) / 3)`,
                        transform: `translateX(${outIdx * 100}%)`,
                      }}
                    />
                    {OUT_TABS.map((tab) => (
                      <button
                        key={tab}
                        type="button"
                        role="tab"
                        aria-selected={outTab === tab}
                        className={outTab === tab ? 'active' : ''}
                        onClick={() => setOutTab(tab)}
                      >
                        {t.builder.outTabs[tab]}
                      </button>
                    ))}
                  </div>

                  <button
                    type="button"
                    className={`apple-btn ${copiedKey === `out-${outTab}` ? 'copied' : ''}`}
                    style={{ padding: '6px 14px', fontSize: 12.5 }}
                    onClick={() => copyText(`out-${outTab}`, generated[outTab])}
                  >
                    {copiedKey === `out-${outTab}` ? t.hero.copied : t.hero.copy}
                  </button>
                </div>

                <pre
                  key={`${outTab}-${kind}-${locale}`}
                  className={`output-code ${outTab === 'prompt' ? 'is-prompt' : ''}`}
                >
                  {generated[outTab]}
                </pre>
                <p className="output-caption">{t.builder.outCaption[outTab]}</p>
              </div>
            </div>
          </div>
        </section>

        {/* ACT 4: COMPACT AGENT PROTOCOL STRIP + OPTIONAL MCP DRAWER */}
        <section className="band-tinted specs-band">
          <div className="wrap">
            <div className="specs-row">
              <div className="specs-links">
                <span className="specs-title">{t.specs.title}</span>
                {['/install.md', '/install.sh', '/SKILL.md', '/llms.txt', '/llms-full.txt'].map((p) => (
                  <a key={p} href={p} className="spec-chip" target="_blank" rel="noreferrer">
                    {p}
                  </a>
                ))}
              </div>

              <button
                type="button"
                className="mcp-trigger"
                aria-expanded={mcpOpen}
                onClick={() => setMcpOpen((v) => !v)}
              >
                <span>{t.specs.mcpButton}</span>
                <span style={{ display: 'inline-block', transform: mcpOpen ? 'rotate(180deg)' : 'none', transition: 'transform 0.25s ease' }}>
                  ▾
                </span>
              </button>
            </div>

            <div className={`mcp-drawer ${mcpOpen ? 'open' : ''}`}>
              <div className="mcp-drawer-inner">
                <div className="mcp-panel">
                  <div>
                    <p>{t.specs.mcpDesc}</p>
                    <pre className="mcp-pre">{MCP_SNIPPET}</pre>
                  </div>
                  <button
                    type="button"
                    className={`apple-btn ${copiedKey === 'mcp' ? 'copied' : ''}`}
                    onClick={() => copyText('mcp', MCP_SNIPPET)}
                  >
                    {copiedKey === 'mcp' ? t.hero.copied : t.hero.copy}
                  </button>
                </div>
              </div>
            </div>

            <div className="specs-meta">
              {t.specs.negotiationHint} ·{' '}
              <span style={{ fontFamily: 'var(--font-mono)' }}>
                curl -s -H &quot;Accept: text/markdown&quot; {SITE_URL}/
              </span>
            </div>
          </div>
        </section>
      </main>

      <footer className="band-tinted quiet-footer">
        <div className="wrap footer-row">
          <span>{t.footer.copyright}</span>
          <a href={REPO_URL} target="_blank" rel="noreferrer">
            github.com/Xeonice/mac-host-monitor ↗
          </a>
        </div>
      </footer>
    </>
  );
}
