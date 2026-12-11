import React, { useEffect, useRef, useState } from 'react';
import { api } from './api';
import { useI18n, type Locale } from './i18n';
import type { HostSummary, OverviewPayload, ServiceStatus } from './types';
import { PerfView } from './components/PerfView';
import { ServicesView } from './components/ServicesView';
import { ContainersView } from './components/ContainersView';
import { LogsView } from './components/LogsView';
import { AlertsView } from './components/AlertsView';
import { NodeWizardModal } from './components/NodeWizardModal';

type TabKey = 'perf' | 'services' | 'containers' | 'logs' | 'alerts';

export const App: React.FC = () => {
  const { locale, setLocale, t } = useI18n();
  const initParams = new URLSearchParams(window.location.search);
  const initTab = (['perf', 'services', 'containers', 'logs', 'alerts'].includes(initParams.get('tab') || '')
    ? initParams.get('tab')
    : 'perf') as TabKey;
  const initTheme = initParams.get('theme');

  const [dark, setDark] = useState<boolean>(() => {
    if (initTheme === 'dark') return true;
    if (initTheme === 'light') return false;
    return localStorage.getItem('monitor-theme') === 'dark';
  });
  const [tab, setTab] = useState<TabKey>(initTab);
  const [hosts, setHosts] = useState<HostSummary[]>([]);
  const [selectedHost, setSelectedHost] = useState('');
  const [range, setRange] = useState<'1h' | '24h' | '7d' | '30d'>('1h');
  const [overview, setOverview] = useState<OverviewPayload | null>(null);
  const [services, setServices] = useState<ServiceStatus[]>([]);
  const [checkedAt, setCheckedAt] = useState(0);
  const [refreshingSvc, setRefreshingSvc] = useState(false);
  const [logTargetService, setLogTargetService] = useState('all');
  const [toast, setToast] = useState('');
  const [showNodeWizard, setShowNodeWizard] = useState(false);
  const mainRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    mainRef.current?.scrollTo({ top: 0 });
  }, [tab]);

  useEffect(() => {
    document.documentElement.classList.toggle('dark', dark);
    localStorage.setItem('monitor-theme', dark ? 'dark' : 'light');
  }, [dark]);

  const showToast = (msg: string) => {
    setToast(msg);
    setTimeout(() => setToast((cur) => (cur === msg ? '' : cur)), 2600);
  };

  useEffect(() => {
    void api.getHosts().then((r) => {
      setHosts(r.hosts);
      const preferred = r.hosts.find((h) => h.isLocal) || r.hosts[0];
      if (preferred) {
        setSelectedHost((cur) => (cur && r.hosts.some((h) => h.name === cur) ? cur : preferred.name));
      }
    });
  }, []);

  // Live SSE stream for overview metrics
  useEffect(() => {
    if (!selectedHost) return;
    void api.getOverview(selectedHost, range).then((ov) => {
      setOverview(ov);
      setServices(ov.services);
    });
    const es = new EventSource(
      `/api/stream?host=${encodeURIComponent(selectedHost)}&range=${encodeURIComponent(range)}`,
    );
    es.addEventListener('overview', (ev) => {
      try {
        const parsed = JSON.parse((ev as MessageEvent).data) as OverviewPayload;
        setOverview(parsed);
        setServices(parsed.services);
        if (parsed.services.length) {
          setCheckedAt(parsed.services[0].checkedAt || Date.now());
        }
      } catch {
        // ignore parse error
      }
    });
    return () => es.close();
  }, [selectedHost, range]);

  const handleRefreshServices = async () => {
    setRefreshingSvc(true);
    try {
      const res = await api.refreshServices();
      setServices(res.services);
      setCheckedAt(res.checkedAt);
      showToast(t.sidebar.toastRefreshed);
    } finally {
      setRefreshingSvc(false);
    }
  };

  const jumpToLogs = (svc: string) => {
    setLogTargetService(svc || 'all');
    setTab('logs');
  };

  const svcUp = services.filter((s) => s.status === 'up').length;
  const svcWarn = services.filter((s) => s.status === 'warn').length;
  const svcDown = services.filter((s) => s.status === 'down').length;
  const badgeCls = svcDown ? 'down' : svcWarn ? 'warn' : '';

  return (
    <div className="app-layout">
      <aside className="sidebar">
        <div>
          {/* Clean Apple-style Brand Header (no decorative traffic light dots) */}
          <div className="sb-brand">
            <div className="sb-brand-icon" aria-hidden="true">
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                <rect x="2" y="7" width="20" height="10" rx="3" />
                <circle cx="17.5" cy="12" r="1" fill="currentColor" stroke="none" />
              </svg>
            </div>
            <span className="sb-brand-name">Host Monitor</span>
          </div>

          <div className="sb-section sb-sec-row">
            <span>{t.sidebar.managedHosts}</span>
            <button
              type="button"
              className="sb-add-btn"
              title={t.sidebar.addNodeTitle}
              onClick={() => setShowNodeWizard(true)}
            >
              {t.sidebar.addNode}
            </button>
          </div>
          {(hosts.length
            ? hosts
            : [
                {
                  id: 'local',
                  name: overview?.host.name || 'local-host',
                  host: '127.0.0.1',
                  port: '45876',
                  status: 'up',
                  isLocal: true,
                  info: {},
                },
              ]
          ).map((h) => (
            <button
              key={h.id}
              className={`host-item ${(selectedHost || h.name) === h.name ? 'active' : ''}`}
              onClick={() => setSelectedHost(h.name)}
            >
              <div>
                <span style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                  <span className={`sdot ${h.status === 'up' ? 'up' : 'down'}`} />
                  {h.name}
                </span>
                <span className="host-sub">
                  {h.isLocal
                    ? `${overview?.host.meta.chip || 'macOS'} · ${overview?.memory.totalGb || '—'} GB`
                    : `${h.host}:${h.port}`}
                </span>
              </div>
              {selectedHost === h.name && overview && (
                <span className="tnum" style={{ fontSize: 11, color: 'var(--w-text-2)' }}>
                  {Math.round(overview.cpu.pct)}%
                </span>
              )}
            </button>
          ))}

          <div className="sb-section">{t.sidebar.views}</div>
          <button className={`nav-item ${tab === 'perf' ? 'active' : ''}`} onClick={() => setTab('perf')}>
            <span className="nav-left">
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
                <path d="M3 12h4l3-7 4 14 3-7h4" />
              </svg>
              {t.sidebar.perf}
            </span>
          </button>

          <button className={`nav-item ${tab === 'services' ? 'active' : ''}`} onClick={() => setTab('services')}>
            <span className="nav-left">
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
                <circle cx="12" cy="12" r="9" />
                <path d="m9 12 2 2 4-4" />
              </svg>
              {t.sidebar.services}
            </span>
            {services.length > 0 && (
              <span className={`nav-badge ${badgeCls}`}>
                {svcUp}/{services.length}
              </span>
            )}
          </button>

          <button className={`nav-item ${tab === 'containers' ? 'active' : ''}`} onClick={() => setTab('containers')}>
            <span className="nav-left">
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
                <rect x="3" y="4" width="18" height="7" rx="2" />
                <rect x="3" y="13" width="18" height="7" rx="2" />
              </svg>
              {t.sidebar.containers}
            </span>
          </button>

          <button className={`nav-item ${tab === 'logs' ? 'active' : ''}`} onClick={() => setTab('logs')}>
            <span className="nav-left">
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
                <path d="M4 6h16M4 12h12M4 18h8" />
              </svg>
              {t.sidebar.logs}
            </span>
          </button>

          <button className={`nav-item ${tab === 'alerts' ? 'active' : ''}`} onClick={() => setTab('alerts')}>
            <span className="nav-left">
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
                <path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9" />
                <path d="M13.73 21a2 2 0 0 1-3.46 0" />
              </svg>
              {t.sidebar.alerts}
            </span>
          </button>
        </div>

        <div className="sb-footer">
          <div className="seg sm" style={{ width: '100%' }} role="group" aria-label="Language">
            {(
              [
                ['zh', '中文'],
                ['en', 'EN'],
                ['ja', '日本語'],
              ] as Array<[Locale, string]>
            ).map(([k, lbl]) => (
              <button
                key={k}
                type="button"
                className={locale === k ? 'active' : ''}
                style={{ flex: 1, padding: '3px 4px' }}
                onClick={() => setLocale(k)}
              >
                {lbl}
              </button>
            ))}
          </div>
          <div className="seg sm" style={{ width: '100%' }}>
            <button className={!dark ? 'active' : ''} style={{ flex: 1 }} onClick={() => setDark(false)}>
              {t.sidebar.light}
            </button>
            <button className={dark ? 'active' : ''} style={{ flex: 1 }} onClick={() => setDark(true)}>
              {t.sidebar.dark}
            </button>
          </div>
          <div className="ts-line" title={t.sidebar.entryTooltip}>
            <span className="sdot up" />
            <span className="mono" style={{ fontSize: 10.5 }}>
              {window.location.hostname === '127.0.0.1' || window.location.hostname === 'localhost'
                ? overview?.host.meta.tailscaleIp || window.location.hostname
                : window.location.hostname}
            </span>
          </div>
        </div>
      </aside>

      <main ref={mainRef} className={`main ${tab === 'containers' || tab === 'logs' ? 'locked' : ''}`}>
        <div className="main-inner">
          {tab === 'perf' &&
            (overview ? (
              <PerfView
                data={overview}
                range={range}
                onRangeChange={setRange}
                onGoServices={() => setTab('services')}
              />
            ) : (
              <div className="card" style={{ padding: 36, textAlign: 'center', color: 'var(--w-text-3)' }}>
                {t.sidebar.connectingStream}
              </div>
            ))}

          {tab === 'services' && (
            <ServicesView
              services={services}
              hosts={hosts}
              checkedAt={checkedAt}
              refreshing={refreshingSvc}
              onRefresh={() => void handleRefreshServices()}
              onServicesUpdated={(items) => {
                const filtered = selectedHost ? items.filter((s) => s.host === selectedHost) : items;
                setServices(filtered);
                setCheckedAt(Date.now());
              }}
              onJumpLogs={jumpToLogs}
              onToast={showToast}
            />
          )}

          {tab === 'containers' && <ContainersView host={selectedHost} onJumpLogs={jumpToLogs} />}

          {tab === 'logs' && <LogsView initialService={logTargetService} />}

          {tab === 'alerts' && <AlertsView onToast={showToast} />}
        </div>
      </main>

      {showNodeWizard && (
        <NodeWizardModal onClose={() => setShowNodeWizard(false)} onToast={showToast} />
      )}
      {toast && <div className="toast">{toast}</div>}
    </div>
  );
};
