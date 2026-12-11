'use client';

import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { COPY, REPO_URL, SITE_URL, type Locale, type ProbeType } from '../lib/i18n';
import { ElasticChromeCanvas } from './ElasticChromeCanvas';
import { HostMonitorPreview } from './HostMonitorPreview';
import { MacSelect } from './MacSelect';

type CmdMode = 'agent' | 'hub' | 'node' | 'skill';
type OutMode = 'agent' | 'cli' | 'yaml';

const PRESETS: Record<ProbeType, { name: string; target: string; assert: string; log: string }> = {
  http: {
    name: 'hermes-gateway',
    target: 'http://127.0.0.1:8787/health',
    assert: 'status=ok',
    log: '~/Library/Logs/hermes-gateway.log',
  },
  tcp: {
    name: 'postgres-main',
    target: '127.0.0.1:5432',
    assert: '',
    log: '/opt/homebrew/var/log/postgresql.log',
  },
  docker: {
    name: 'redis-cache',
    target: 'redis-cache',
    assert: '',
    log: '',
  },
  launchd: {
    name: 'caddy-proxy',
    target: 'com.local.caddy',
    assert: '',
    log: '~/Library/Logs/caddy.log',
  },
  k8s_pod: {
    name: 'sandbox-mgr',
    target: 'sandbox-system/app=manager',
    assert: '',
    log: '',
  },
};

export default function HomeClient() {
  const [locale, setLocale] = useState<Locale>('zh');
  const [dark, setDark] = useState<boolean>(true);
  const [cmdMode, setCmdMode] = useState<CmdMode>('agent');
  const [copiedId, setCopiedId] = useState<string | null>(null);

  const [activeStep, setActiveStep] = useState<number>(0);
  const [bName, setBName] = useState(PRESETS.http.name);
  const [bType, setBType] = useState<ProbeType>('http');
  const [bTarget, setBTarget] = useState(PRESETS.http.target);
  const [bAssert, setBAssert] = useState(PRESETS.http.assert);
  const [bLog, setBLog] = useState(PRESETS.http.log);
  const [outMode, setOutMode] = useState<OutMode>('agent');
  const [probeState, setProbeState] = useState<'idle' | 'running' | 'pass'>('idle');
  const [probeMs, setProbeMs] = useState(11);
  const [mcpOpen, setMcpOpen] = useState(false);

  const heroRef = useRef<HTMLElement | null>(null);
  const frameRef = useRef<HTMLDivElement | null>(null);
  const builderRef = useRef<HTMLElement | null>(null);

  const t = COPY[locale];

  useEffect(() => {
    const savedTheme = window.localStorage.getItem('mhm-site-theme');
    if (savedTheme === 'light') setDark(false);
    else if (savedTheme === 'dark') setDark(true);

    const savedLang = window.localStorage.getItem('mhm-site-lang') as Locale | null;
    if (savedLang && (savedLang === 'zh' || savedLang === 'en' || savedLang === 'ja')) {
      setLocale(savedLang);
    } else if (typeof navigator !== 'undefined') {
      const l = navigator.language.toLowerCase();
      if (l.startsWith('ja')) setLocale('ja');
      else if (l.startsWith('en')) setLocale('en');
    }
  }, []);

  useEffect(() => {
    document.documentElement.lang = t.htmlLang;
  }, [t.htmlLang]);

  const handleSetLocale = (l: Locale) => {
    setLocale(l);
    window.localStorage.setItem('mhm-site-lang', l);
  };

  const handleSetDark = (d: boolean) => {
    setDark(d);
    window.localStorage.setItem('mhm-site-theme', d ? 'dark' : 'light');
  };

  const handlePointerFrame = useCallback((clientX: number, clientY: number) => {
    const el = frameRef.current;
    if (!el) return;
    const dr = el.getBoundingClientRect();
    el.style.setProperty('--dx', `${clientX - dr.left}px`);
    el.style.setProperty('--dy', `${clientY - dr.top}px`);
  }, []);

  const currentCmd = useMemo(() => {
    if (cmdMode === 'skill') return 'npx skills add Xeonice/mac-host-monitor';
    if (cmdMode === 'hub') return `curl -fsSL ${SITE_URL}/install.sh | bash`;
    if (cmdMode === 'node')
      return `curl -fsSL ${SITE_URL}/install.sh | bash -s -- --node --hub http://<HUB_IP>:8096 --token <MHM-XXXX-YYYY>`;
    return t.hero.agentPrompt;
  }, [cmdMode, t.hero.agentPrompt]);

  const copyText = (id: string, value: string) => {
    navigator.clipboard?.writeText(value).catch(() => {});
    setCopiedId(id);
    setTimeout(() => setCopiedId((cur) => (cur === id ? null : cur)), 1300);
  };

  const builderOutput = useMemo(() => {
    const id = bName.trim() || 'my-service';
    const tg = bTarget.trim() || 'http://127.0.0.1:8080/health';
    const as = bAssert.trim();
    const lg = bLog.trim();

    if (outMode === 'agent') {
      return t.act3.agentSentence(id, bType, tg, as, lg);
    }
    if (outMode === 'cli') {
      const targetFlagMap: Record<ProbeType, string> = {
        http: `--http ${JSON.stringify(tg)}`,
        tcp: `--tcp ${JSON.stringify(tg)}`,
        docker: `--docker ${JSON.stringify(tg)}`,
        launchd: `--launchd ${JSON.stringify(tg)}`,
        k8s_pod: `--k8s-pod ${JSON.stringify(tg)}`,
      };
      const af = bType === 'http' && as ? ` --assert ${JSON.stringify(as)}` : '';
      const groupFlag = bType === 'k8s_pod' ? ' --group k8s' : '';
      return (
        `mhm service add --id ${JSON.stringify(id)} --name ${JSON.stringify(id)}${groupFlag} ${targetFlagMap[bType]}${af} --test --json` +
        (lg ? `\nmhm log-source add --service ${JSON.stringify(id)} --path ${JSON.stringify(lg)} --json` : '')
      );
    }
    const checkBlockMap: Record<ProbeType, string> = {
      http: `  - type: http\n    url: ${tg}` + (as ? `\n    assert_json:\n      - path: ${as.split('=')[0]}\n        equals: ${as.includes('=') ? as.split('=').slice(1).join('=') : 'true'}` : ''),
      tcp: `  - type: tcp\n    host: ${tg.includes(':') ? tg.split(':')[0] : '127.0.0.1'}\n    port: ${tg.includes(':') ? tg.split(':')[1] : tg}`,
      docker: `  - type: docker\n    container: ${tg}`,
      launchd: `  - type: launchd\n    launchd_label: ${tg}`,
      k8s_pod: `  - type: k8s_pod\n    namespace: ${tg.includes('/') ? tg.split('/')[0] : 'default'}\n    prefix: ${tg.includes('/') ? tg.split('/')[1] : tg}`,
    };
    const groupYaml = bType === 'k8s_pod' ? 'k8s' : 'host';
    return `# ~/.config/macmini-monitor/services.d/${id}.yaml\nid: ${id}\nname: ${id}\nhost: local\ngroup: ${groupYaml}\ntype: composite\n${lg ? `log_service: ${id}\n` : ''}checks:\n${checkBlockMap[bType]}`;
  }, [bName, bType, bTarget, bAssert, bLog, outMode, t.act3]);

  const applyPreset = (tp: ProbeType) => {
    const p = PRESETS[tp];
    setBType(tp);
    setBName(p.name);
    setBTarget(p.target);
    setBAssert(p.assert);
    setBLog(p.log);
    setProbeState('idle');
  };

  const runSimProbe = () => {
    setProbeState('running');
    setTimeout(() => {
      setProbeMs(7 + Math.floor(Math.random() * 11));
      setProbeState('pass');
    }, 280);
  };

  const typeOptions = useMemo(
    () => [
      { value: 'http', label: 'http (URL + JSON)' },
      { value: 'tcp', label: 'tcp (Host:Port)' },
      { value: 'docker', label: 'docker' },
      { value: 'launchd', label: 'launchd' },
      { value: 'k8s_pod', label: 'k8s_pod' },
    ],
    [],
  );

  return (
    <div className="site" data-mode={dark ? 'dark' : 'light'}>
      {/* APPLE STICKY 44px NAVBAR */}
      <header className="nav">
        <div className="nav-in">
          <a className="brand" href="#top">
            <svg
              width="15"
              height="15"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.9"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <rect x="2" y="7" width="20" height="10" rx="3" />
              <circle cx="17.5" cy="12" r="1" fill="currentColor" stroke="none" />
            </svg>
            <span>Mac Host Monitor</span>
          </a>

          <nav className="nav-links" aria-label="Primary">
            <a href="#act2">{t.nav.features}</a>
            <a href="#act3">{t.nav.agent}</a>
            <a href="#act4">{t.nav.scale}</a>
            <a href={REPO_URL} target="_blank" rel="noreferrer">
              {t.nav.github}
            </a>
          </nav>

          <div className="nav-ctrls">
            <div className="pill-seg" role="group" aria-label="Language">
              {([['zh', '中'], ['en', 'EN'], ['ja', '日']] as Array<[Locale, string]>).map(([k, lbl]) => (
                <button key={k} type="button" className={locale === k ? 'active' : ''} onClick={() => handleSetLocale(k)}>
                  {lbl}
                </button>
              ))}
            </div>
            <div className="pill-seg" role="group" aria-label="Theme">
              <button type="button" className={!dark ? 'active' : ''} onClick={() => handleSetDark(false)}>
                {t.nav.light}
              </button>
              <button type="button" className={dark ? 'active' : ''} onClick={() => handleSetDark(true)}>
                {t.nav.dark}
              </button>
            </div>
          </div>
        </div>
      </header>

      {/* ACT 1: HERO (ELASTIC LIQUID CHROME + 1:1 HOST MONITOR) */}
      <section ref={heroRef} className="hero" id="top">
        <ElasticChromeCanvas dark={dark} containerRef={heroRef} onPointerMoveFrame={handlePointerFrame} />

        <div className="hero-in">
          <h1 className="hero-h1">
            {t.hero.h1a}
            <span>{t.hero.h1b}</span>
          </h1>
          <p className="hero-sub">{t.hero.sub}</p>

          <div className="cta-row">
            <button type="button" className="btn-apple" onClick={() => copyText('hero', t.hero.agentPrompt)}>
              {copiedId === 'hero' ? t.hero.copied : t.hero.ctaPrimary}
            </button>
            <a className="link-apple" href="#act3">
              {t.hero.ctaSecondary}
            </a>
          </div>

          <div className="cmd-strip">
            <div className="cmd-tabs">
              {(
                [
                  ['agent', t.hero.tabAgent],
                  ['hub', t.hero.tabHub],
                  ['node', t.hero.tabNode],
                  ['skill', t.hero.tabSkill],
                ] as Array<[CmdMode, string]>
              ).map(([k, lbl]) => (
                <button key={k} type="button" className={cmdMode === k ? 'active' : ''} onClick={() => setCmdMode(k)}>
                  {lbl}
                </button>
              ))}
            </div>
            <div className="cmd-code" title={currentCmd}>
              {currentCmd}
            </div>
            <button type="button" className="cmd-copy" onClick={() => copyText('strip', currentCmd)}>
              {copiedId === 'strip' ? t.hero.copied : t.hero.copy}
            </button>
          </div>

          <HostMonitorPreview
            locale={locale}
            onLocaleChange={handleSetLocale}
            dark={dark}
            onDarkChange={handleSetDark}
            onJumpBuilder={() => builderRef.current?.scrollIntoView({ behavior: 'smooth' })}
            frameRef={frameRef}
          />
        </div>
      </section>

      {/* ACT 2: APPLE OBSIDIAN HIGHLIGHTS */}
      <section className="act2" id="act2">
        <div className="sec-in">
          <h2 className="a-h2">
            {t.act2.h2Line1}
            <br />
            {t.act2.h2Line2}
          </h2>
          <p className="a-lead">{t.act2.lead}</p>

          <div className="spec-strip tnum">
            {t.act2.specs.map((s) => (
              <div key={s.val} className="spec-item">
                <div className="spec-val">{s.val}</div>
                <div className="spec-lbl">{s.lbl}</div>
              </div>
            ))}
          </div>

          <div className="apple-quad">
            {t.act2.tiles.map((tile) => (
              <article key={tile.title} className="apple-tile">
                <h3>{tile.title}</h3>
                <p>{tile.desc}</p>
              </article>
            ))}
          </div>
        </div>
      </section>

      {/* ACT 3: UNIFIED AI AGENT WORKFLOW + TASK BUILDER */}
      <section ref={builderRef} className="act3" id="act3">
        <div className="sec-in">
          <h2 className="a-h2">{t.act3.h2}</h2>
          <p className="a-lead">{t.act3.lead}</p>

          <div className="flow-rail">
            {t.act3.steps.map((s, idx) => (
              <button
                key={s.num}
                type="button"
                className={`flow-step ${activeStep === idx ? 'active' : ''}`}
                onClick={() => setActiveStep(idx)}
              >
                <div className="flow-k">{s.num}</div>
                <h3>{s.title}</h3>
                <p>{s.desc}</p>
                <div className="flow-cmd">{s.cmd}</div>
              </button>
            ))}
          </div>

          <div className="builder-box">
            <div className="builder-head">
              <h3>{t.act3.builderTitle}</h3>
              <div className="presets">
                {(['http', 'tcp', 'docker', 'launchd', 'k8s_pod'] as ProbeType[]).map((tp) => (
                  <button key={tp} type="button" className={bType === tp ? 'active' : ''} onClick={() => applyPreset(tp)}>
                    {t.act3.presets[tp]}
                  </button>
                ))}
              </div>
            </div>

            <div className="builder-cols">
              <div className="b-form">
                <div className="b-row2">
                  <div className="b-field">
                    <label htmlFor="bName">{t.act3.fName}</label>
                    <input
                      id="bName"
                      value={bName}
                      onChange={(e) => {
                        setBName(e.target.value);
                        setProbeState('idle');
                      }}
                    />
                  </div>
                  <div className="b-field">
                    <label>{t.act3.fType}</label>
                    <MacSelect
                      ariaLabel={t.act3.fType}
                      value={bType}
                      options={typeOptions}
                      fullWidth
                      onChange={(v) => {
                        setBType(v as ProbeType);
                        setProbeState('idle');
                      }}
                    />
                  </div>
                </div>

                <div className="b-field">
                  <label htmlFor="bTarget">{t.act3.fTarget}</label>
                  <input
                    id="bTarget"
                    value={bTarget}
                    onChange={(e) => {
                      setBTarget(e.target.value);
                      setProbeState('idle');
                    }}
                  />
                </div>

                <div className="b-row2">
                  <div className="b-field">
                    <label htmlFor="bAssert">{t.act3.fAssert}</label>
                    <input
                      id="bAssert"
                      value={bAssert}
                      onChange={(e) => {
                        setBAssert(e.target.value);
                        setProbeState('idle');
                      }}
                    />
                  </div>
                  <div className="b-field">
                    <label htmlFor="bLog">{t.act3.fLog}</label>
                    <input
                      id="bLog"
                      value={bLog}
                      onChange={(e) => {
                        setBLog(e.target.value);
                        setProbeState('idle');
                      }}
                    />
                  </div>
                </div>
              </div>

              <div className="b-out">
                <div className="b-out-top">
                  <div className="b-out-tabs">
                    {(
                      [
                        ['agent', t.act3.outAgent],
                        ['cli', t.act3.outCli],
                        ['yaml', t.act3.outYaml],
                      ] as Array<[OutMode, string]>
                    ).map(([k, lbl]) => (
                      <button key={k} type="button" className={outMode === k ? 'active' : ''} onClick={() => setOutMode(k)}>
                        {lbl}
                      </button>
                    ))}
                  </div>
                  <button type="button" className="dark-pill" onClick={() => copyText('out', builderOutput)}>
                    {copiedId === 'out' ? t.hero.copied : t.hero.copy}
                  </button>
                </div>

                <pre className="b-pre">{builderOutput}</pre>

                <div className="b-out-foot">
                  <button type="button" className="dark-pill" onClick={runSimProbe}>
                    {t.act3.simBtn}
                  </button>
                  <span className={`probe-msg ${probeState === 'pass' ? 'ok' : ''}`}>
                    {probeState === 'idle' && t.act3.simIdle}
                    {probeState === 'running' && t.act3.simRunning(bName || 'service')}
                    {probeState === 'pass' &&
                      `✓ PASS (${bType.toUpperCase()} · ${probeMs}ms${bAssert.trim() ? ' · assert_json ok' : ''}${
                        bLog.trim() ? ' · vector validate ok' : ''
                      })`}
                  </span>
                </div>
              </div>
            </div>
          </div>
        </div>
      </section>

      {/* ACT 4: EXTENSIBILITY, ZERO TRUST & QUIET APPLE FOOTER */}
      <section className="act4" id="act4">
        <div className="sec-in">
          <h2 className="a-h2">{t.act4.h2}</h2>

          <div className="clean-cols">
            {t.act4.cols.map((col) => (
              <div key={col.title} className="clean-col">
                <h3>{col.title}</h3>
                <p>{col.desc}</p>
                <code>{col.code}</code>
              </div>
            ))}
          </div>

          <footer className="foot-wrap">
            <div className="proto-line">
              <div className="proto-links">
                <a href="/install.md">/install.md</a>
                <a href="/install.sh">/install.sh</a>
                <a href="/SKILL.md">/SKILL.md</a>
                <a href="/llms.txt">/llms.txt</a>
                <span>Accept: text/markdown</span>
              </div>
              <button type="button" className="w-btn link" style={{ fontSize: 12 }} onClick={() => setMcpOpen((v) => !v)}>
                {mcpOpen ? t.act4.mcpClose : t.act4.mcpOpen}
              </button>
            </div>

            {mcpOpen && (
              <pre className="mcp-drawer">{`// 1. Local stdio MCP (20 tools + 3 prompts + 4 resources, read-only fleet inspection, zero open ports)
{
  "mcpServers": {
    "mac-host-monitor": {
      "command": "mhm",
      "args": ["mcp"]
    }
  }
}

// 2. Optional Remote Streamable HTTP MCP (enable in ~/.config/macmini-monitor/mcp.env)
{
  "url": "https://<your-monitor-host>/mcp",
  "headers": {
    "Authorization": "Bearer <MCP_API_TOKEN_OR_READONLY_TOKEN>"
  }
}`}</pre>
            )}

            <div className="legal">
              <span>{t.act4.license}</span>
              <span>
                <a href={REPO_URL} target="_blank" rel="noreferrer">
                  github.com/Xeonice/mac-host-monitor
                </a>{' '}
                · hostmonitor.douglasdong.com
              </span>
            </div>
          </footer>
        </div>
      </section>
    </div>
  );
}
