import React, { useEffect, useRef, useState } from 'react';
import { api, apiUrl } from './api';
import { useI18n, type Locale } from './i18n';
import type {
  HostSummary,
  OverviewPayload,
  ServiceRange,
  ServiceStatus,
  UpdateJobStatePayload,
  VersionPayload,
  VersionStreamPayload,
} from './types';
import { PerfView } from './components/PerfView';
import { ServicesView } from './components/ServicesView';
import { ContainersView } from './components/ContainersView';
import { LogsView } from './components/LogsView';
import { AlertsView } from './components/AlertsView';
import { NodeWizardModal } from './components/NodeWizardModal';
import { UpdateModal, isUpdateActivePhase } from './components/UpdateModal';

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
  const [svcRange, setSvcRange] = useState<ServiceRange>('24h');
  const [overview, setOverview] = useState<OverviewPayload | null>(null);
  const [services, setServices] = useState<ServiceStatus[]>([]);
  const [detailedServices, setDetailedServices] = useState<ServiceStatus[] | null>(null);
  const [checkedAt, setCheckedAt] = useState(0);
  const [refreshingSvc, setRefreshingSvc] = useState(false);
  const [logTargetService, setLogTargetService] = useState('all');
  const [toast, setToast] = useState('');
  const [showNodeWizard, setShowNodeWizard] = useState(false);
  const [mobileSheet, setMobileSheet] = useState<'host' | 'more' | null>(null);
  const [langPopOpen, setLangPopOpen] = useState(false);
  const [versionInfo, setVersionInfo] = useState<VersionPayload | null>(null);
  const [updateJob, setUpdateJob] = useState<UpdateJobStatePayload | null>(null);
  const [showUpdateModal, setShowUpdateModal] = useState(false);
  const [updateFromMobilePrefs, setUpdateFromMobilePrefs] = useState(false);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [startingUpdate, setStartingUpdate] = useState(false);
  const [updateReconnecting, setUpdateReconnecting] = useState(false);
  const [updateReloading, setUpdateReloading] = useState(false);
  const [reloadingTag, setReloadingTag] = useState('');
  const [pendingReload, setPendingReload] = useState<{ tag: string; serverKey: string } | null>(null);
  const bootBuiltAtRef = useRef<string>('');
  const initialServerBuildRef = useRef<string>('');
  const reloadScheduledRef = useRef<boolean>(false);
  const reloadDueRef = useRef<boolean>(false);
  const pendingReloadRef = useRef<{ tag: string; serverKey: string } | null>(null);
  const lastVersionSyncAtRef = useRef<number>(0);
  const langPopRef = useRef<HTMLDivElement | null>(null);
  const mainRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (!langPopOpen) return;
    const onDocDown = (e: MouseEvent) => {
      if (langPopRef.current && !langPopRef.current.contains(e.target as Node)) {
        setLangPopOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setLangPopOpen(false);
    };
    document.addEventListener('mousedown', onDocDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDocDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [langPopOpen]);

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

  const [latestPairedNotice, setLatestPairedNotice] = useState<{
    nodeId?: string;
    nodeName?: string;
    ts: number;
  } | null>(null);

  const refreshHosts = () => {
    void api.getHosts().then((r) => {
      setHosts(r.hosts);
      const preferred = r.hosts.find((h) => h.isLocal) || r.hosts[0];
      if (preferred) {
        setSelectedHost((cur) => (cur && r.hosts.some((h) => h.name === cur) ? cur : preferred.name));
      }
    });
  };

  useEffect(() => {
    refreshHosts();
  }, []);

  // Show one-shot toast after an automated post-update page reload
  useEffect(() => {
    try {
      const upgradedTag = sessionStorage.getItem('mhm-just-updated');
      if (upgradedTag) {
        sessionStorage.removeItem('mhm-just-updated');
        showToast(t.update.toastUpgraded(upgradedTag));
      }
    } catch {
      // ignore storage errors
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const buildKeyOf = (
    boot: { version?: string; tag?: string; commit?: string; builtAt?: string } | null | undefined,
  ): string => {
    if (!boot || (!boot.version && !boot.tag)) return '';
    return `${boot.tag || boot.version || ''}|${boot.commit || ''}|${boot.builtAt || ''}`;
  };

  const applyHydratedJob = (job: UpdateJobStatePayload | null, updateAvailable: boolean) => {
    if (!job) {
      setUpdateJob(null);
      return;
    }
    const jobIsActive = isUpdateActivePhase(job.phase);
    const jobIsRecentError =
      (job.phase === 'rolled_back' || job.phase === 'failed') &&
      updateAvailable &&
      Date.now() - Date.parse(job.updatedAt || job.startedAt || '') < 10 * 60_000;
    setUpdateJob(jobIsActive || jobIsRecentError ? job : null);
  };

  const hasBlockingFormModal = (): boolean => Boolean(document.querySelector('.modal-backdrop'));

  const scheduleAutoReload = (tag: string, serverKey = '') => {
    if (reloadScheduledRef.current) return;
    if (serverKey) {
      try {
        if (sessionStorage.getItem('mhm-reloaded-build') === serverKey) return;
      } catch {
        // ignore storage errors
      }
    }
    if (hasBlockingFormModal()) {
      const next = { tag, serverKey };
      pendingReloadRef.current = next;
      setPendingReload(next);
      return;
    }
    reloadScheduledRef.current = true;
    reloadDueRef.current = true;
    pendingReloadRef.current = null;
    setPendingReload(null);
    setReloadingTag(tag);
    setUpdateReconnecting(false);
    setUpdateReloading(true);
    try {
      sessionStorage.setItem('mhm-just-updated', tag);
      if (serverKey) {
        sessionStorage.setItem('mhm-reloaded-build', serverKey);
      }
    } catch {
      // ignore
    }
    setTimeout(() => {
      window.location.reload();
    }, 900);
  };

  const handleServerBootMeta = (
    boot: { version?: string; tag?: string; commit?: string; builtAt?: string } | null | undefined,
  ) => {
    const key = buildKeyOf(boot);
    if (!key || !boot?.version) return;
    if (!initialServerBuildRef.current) {
      initialServerBuildRef.current = key;
      if (!bootBuiltAtRef.current && boot.builtAt) {
        bootBuiltAtRef.current = boot.builtAt;
      }
      const bundleVer = typeof __APP_VERSION__ === 'string' ? __APP_VERSION__.replace(/^v/i, '') : '';
      const serverVer = boot.version.replace(/^v/i, '');
      const isDev = boot.commit === 'dev' || boot.commit === 'unknown';
      if (bundleVer && serverVer && !isDev && bundleVer !== serverVer) {
        scheduleAutoReload(boot.tag || `v${serverVer}`, key);
      }
      return;
    }
    if (initialServerBuildRef.current !== key) {
      scheduleAutoReload(boot.tag || `v${boot.version}`, key);
    }
  };

  // Deferred auto-reload watcher when user was editing a form modal during server upgrade
  useEffect(() => {
    if (!pendingReload) return;
    const timer = setInterval(() => {
      if (!hasBlockingFormModal() && pendingReloadRef.current) {
        const { tag, serverKey } = pendingReloadRef.current;
        scheduleAutoReload(tag, serverKey);
      }
    }, 1000);
    return () => clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingReload]);

  // Load current version + release status on mount, foreground return, and as SSE fallback
  useEffect(() => {
    let cancelled = false;
    const loadVersion = () => {
      void api
        .getVersion(false)
        .then((res) => {
          if (cancelled) return;
          lastVersionSyncAtRef.current = Date.now();
          handleServerBootMeta(res.current);
          setVersionInfo(res);
          applyHydratedJob(res.job, res.updateAvailable);
        })
        .catch(() => {
          // ignore transient error
        });
    };
    const onForegroundWake = () => {
      if (document.visibilityState !== 'visible') return;
      if (reloadDueRef.current) {
        window.location.reload();
        return;
      }
      if (Date.now() - lastVersionSyncAtRef.current > 30_000) {
        loadVersion();
      }
    };
    loadVersion();
    const timer = setInterval(() => {
      if (Date.now() - lastVersionSyncAtRef.current >= 90_000) {
        loadVersion();
      }
    }, 2 * 60_000);
    document.addEventListener('visibilitychange', onForegroundWake);
    window.addEventListener('focus', onForegroundWake);
    window.addEventListener('online', onForegroundWake);
    return () => {
      cancelled = true;
      clearInterval(timer);
      document.removeEventListener('visibilitychange', onForegroundWake);
      window.removeEventListener('focus', onForegroundWake);
      window.removeEventListener('online', onForegroundWake);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const isUpdateRunning = isUpdateActivePhase(updateJob?.phase) || updateReconnecting;

  // Poll live update progress & survive brief web restart before auto-reloading
  useEffect(() => {
    if (!isUpdateRunning || updateReloading) return;
    let cancelled = false;
    const expectedTag = updateJob?.targetTag || versionInfo?.latest?.tag || '';

    const poll = async () => {
      if (cancelled) return;
      try {
        const res = await api.getUpdateStatus();
        if (cancelled) return;
        const job = res.job;
        if (job) setUpdateJob(job);
        handleServerBootMeta(res.boot);

        const newBootDetected = Boolean(
          bootBuiltAtRef.current && res.boot.builtAt && res.boot.builtAt !== bootBuiltAtRef.current,
        );
        const targetMatchesBoot = Boolean(
          expectedTag &&
            res.boot.version &&
            res.boot.version.replace(/^v/i, '') === expectedTag.replace(/^v/i, ''),
        );

        if (job?.phase === 'completed' || (updateReconnecting && (newBootDetected || targetMatchesBoot))) {
          setUpdateReconnecting(false);
          scheduleAutoReload(job?.targetTag || expectedTag || res.boot.tag, buildKeyOf(res.boot));
          return;
        }
        if (job?.phase === 'rolled_back' || job?.phase === 'failed') {
          setUpdateReconnecting(false);
          return;
        }
        if (updateReconnecting) {
          setUpdateReconnecting(false);
        }
      } catch {
        // Expected brief disconnect while local.monitor.web restarts
        if (!cancelled) {
          setUpdateReconnecting(true);
          try {
            const health = await api.getHealth();
            if (cancelled) return;
            handleServerBootMeta(health);
            const newBoot = Boolean(
              bootBuiltAtRef.current && health.builtAt && health.builtAt !== bootBuiltAtRef.current,
            );
            if (health.status === 'ok' && newBoot) {
              scheduleAutoReload(health.tag || expectedTag, buildKeyOf(health));
            }
          } catch {
            // still restarting
          }
        }
      }
    };

    const timer = setInterval(() => void poll(), 1000);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isUpdateRunning, updateReloading, updateJob?.targetTag]);

  const handleRecheckUpdate = async () => {
    setCheckingUpdate(true);
    try {
      const res = await api.getVersion(true);
      lastVersionSyncAtRef.current = Date.now();
      handleServerBootMeta(res.current);
      setVersionInfo(res);
      applyHydratedJob(res.job, res.updateAvailable);
      showToast(res.ok ? t.update.toastChecked : t.update.toastCheckFailed);
    } catch {
      showToast(t.update.toastCheckFailed);
    } finally {
      setCheckingUpdate(false);
    }
  };

  const handleStartUpdate = async (targetTag?: string) => {
    setStartingUpdate(true);
    reloadScheduledRef.current = false;
    reloadDueRef.current = false;
    pendingReloadRef.current = null;
    setPendingReload(null);
    try {
      const res = await api.startUpdate(targetTag);
      setUpdateJob(res.state);
      setUpdateReconnecting(false);
    } catch (err: any) {
      showToast(t.update.toastStartFailed(err?.message || 'error'));
    } finally {
      setStartingUpdate(false);
    }
  };

  // Live SSE stream for overview metrics + real-time version / backend-upgrade push
  useEffect(() => {
    if (!selectedHost) return;
    void api.getOverview(selectedHost, range).then((ov) => {
      setOverview(ov);
      setServices(ov.services);
    });
    const es = new EventSource(
      apiUrl(`/api/stream?host=${encodeURIComponent(selectedHost)}&range=${encodeURIComponent(range)}`),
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
    es.addEventListener('version', (ev) => {
      try {
        const parsed = JSON.parse((ev as MessageEvent).data) as VersionStreamPayload;
        handleServerBootMeta(parsed.boot);
        if (parsed.version) {
          lastVersionSyncAtRef.current = Date.now();
          setVersionInfo({ ...parsed.version, current: parsed.boot, job: parsed.job });
        }
        applyHydratedJob(parsed.job, Boolean(parsed.version?.updateAvailable));
      } catch {
        // ignore parse error
      }
    });
    es.addEventListener('nodes', (ev) => {
      try {
        const parsed = JSON.parse((ev as MessageEvent).data) as {
          hosts?: HostSummary[];
          event?: string;
          nodeId?: string;
          nodeName?: string;
        };
        if (Array.isArray(parsed.hosts) && parsed.hosts.length > 0) {
          setHosts(parsed.hosts);
          setSelectedHost((cur) => {
            if (cur && parsed.hosts!.some((h) => h.name === cur)) return cur;
            const preferred = parsed.hosts!.find((h) => h.isLocal) || parsed.hosts![0];
            return preferred ? preferred.name : cur;
          });
        }
        if (parsed.event === 'paired') {
          setLatestPairedNotice({
            nodeId: parsed.nodeId,
            nodeName: parsed.nodeName,
            ts: Date.now(),
          });
        }
      } catch {
        // ignore parse error
      }
    });
    return () => es.close();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedHost, range]);

  const lastProbeCycleTs = services[0]?.checkedAt || 0;

  // Fetch detailed service buckets for the active time range when viewing Services tab
  useEffect(() => {
    if (tab !== 'services' || !selectedHost) return;
    let cancelled = false;
    void api
      .getServices(selectedHost, svcRange)
      .then((res) => {
        if (cancelled) return;
        setDetailedServices(res.services);
        if (res.checkedAt) {
          setCheckedAt((cur) => (res.checkedAt > cur ? res.checkedAt : cur));
        }
      })
      .catch(() => {
        // fallback to lightweight SSE services list
      });
    return () => {
      cancelled = true;
    };
  }, [tab, selectedHost, svcRange, lastProbeCycleTs]);

  const handleRefreshServices = async () => {
    setRefreshingSvc(true);
    try {
      const res = await api.refreshServices(selectedHost || undefined, svcRange);
      setServices(res.services);
      setDetailedServices(res.services);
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
  const hostItems = hosts.length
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
      ];
  const activeHostObj = hostItems.find((h) => h.name === selectedHost) || hostItems[0];
  const endpointHost =
    window.location.hostname === '127.0.0.1' || window.location.hostname === 'localhost'
      ? overview?.host.meta.tailscaleIp || window.location.hostname
      : window.location.hostname;

  return (
    <div className="app-layout">
      {/* Compact Mobile Top Bar (hidden on desktop > 900px) */}
      <header className="m-topbar">
        <button
          type="button"
          className="m-host-btn"
          onClick={() => setMobileSheet('host')}
          aria-label={t.sidebar.switchHost}
        >
          <span className={`sdot ${activeHostObj?.status === 'up' ? 'up' : 'off'}`} />
          <span className="m-host-name">{activeHostObj?.name || 'Host Monitor'}</span>
          {overview && <span className="m-host-cpu tnum">{Math.round(overview.cpu.pct)}%</span>}
          <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
            <path d="M3 4.5 6 7.5l3-3" />
          </svg>
        </button>

        <div className="m-top-actions">
          <button
            type="button"
            className="m-ico-btn"
            aria-label={dark ? t.sidebar.light : t.sidebar.dark}
            onClick={() => setDark((d) => !d)}
          >
            {dark ? (
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round">
                <circle cx="12" cy="12" r="4" />
                <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M4.93 19.07l1.41-1.41M17.66 6.34l1.41-1.41" />
              </svg>
            ) : (
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round">
                <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" />
              </svg>
            )}
          </button>
          <button
            type="button"
            className={`m-ico-btn ${versionInfo?.updateAvailable || isUpdateRunning ? 'has-upd' : ''}`}
            aria-label={t.sidebar.preferences}
            onClick={() => setMobileSheet('more')}
          >
            <svg width="15" height="15" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
              <circle cx="5" cy="12" r="1.8" />
              <circle cx="12" cy="12" r="1.8" />
              <circle cx="19" cy="12" r="1.8" />
            </svg>
            {(versionInfo?.updateAvailable || isUpdateRunning) && <span className="m-upd-dot" />}
          </button>
        </div>
      </header>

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
          {hostItems.map((h) => {
            const subLabel = h.isLocal
              ? `${h.chip || overview?.host.meta.chip || 'macOS'} · ${h.memoryGb || overview?.memory.totalGb || '—'} GB`
              : h.source === 'paired'
                ? `${h.chip || 'Mac'} · ${h.memoryGb ? `${h.memoryGb} GB` : 'macOS'}${h.status === 'up' ? '' : ` · ${t.wizard.offlineBadge}`}`
                : `${h.host}:${h.port}`;
            const cpuVal =
              selectedHost === h.name && overview
                ? Math.round(overview.cpu.pct)
                : h.status === 'up' && typeof h.cpuPct === 'number'
                  ? Math.round(h.cpuPct)
                  : null;
            return (
              <button
                key={h.id}
                className={`host-item ${(selectedHost || h.name) === h.name ? 'active' : ''}`}
                title={h.name}
                onClick={() => setSelectedHost(h.name)}
              >
                <div className="host-main">
                  <span className="host-name-line">
                    <span className={`sdot ${h.status === 'up' ? 'up' : 'off'}`} />
                    <span className="host-name-txt">{h.name}</span>
                  </span>
                  <span className="host-sub">{subLabel}</span>
                </div>
                {cpuVal !== null && (
                  <span className="tnum host-cpu-pct">{cpuVal}%</span>
                )}
              </button>
            );
          })}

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

          <button
            className={`nav-item ${tab === 'logs' ? 'active' : ''}`}
            onClick={() => {
              setLogTargetService('all');
              setTab('logs');
            }}
          >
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

        <div className="sb-footer" ref={langPopRef}>
          {langPopOpen && (
            <div className="sb-pop" role="dialog" aria-label={t.sidebar.language}>
              <div className="sb-pop-sec">
                <span className="sb-pop-lbl">{t.sidebar.language}</span>
                <div className="seg sm" style={{ width: '100%' }} role="group" aria-label={t.sidebar.language}>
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
              </div>
              <div className="sb-pop-div" />
              <button
                type="button"
                className="sb-pop-endpoint mono"
                title={t.sidebar.entryTooltip}
                onClick={() => {
                  void navigator.clipboard?.writeText(endpointHost).then(
                    () => showToast(t.wizard.toastCopied),
                    () => {},
                  );
                }}
              >
                <span className="sb-pop-ep-left">
                  <span className="sdot up" />
                  <span className="sb-pop-ep-host">{endpointHost}</span>
                </span>
                <span className="sb-pop-ep-copy">{t.wizard.copy}</span>
              </button>
            </div>
          )}

          <div className="sb-mini-bar">
            <button
              type="button"
              className={`sb-ver-chip mono ${
                isUpdateRunning
                  ? 'is-running'
                  : versionInfo?.updateAvailable
                    ? 'has-update'
                    : ''
              }`}
              title={`${t.update.menuLabel} · ${endpointHost}`}
              onClick={() => {
                setLangPopOpen(false);
                setUpdateFromMobilePrefs(false);
                setShowUpdateModal(true);
              }}
            >
              {isUpdateRunning ? (
                <>
                  <span className="upd-spin sm" />
                  <span className="tnum">
                    {t.update.updatingPill(
                      updateReconnecting ? Math.max(updateJob?.progress ?? 88, 90) : updateJob?.progress ?? 10,
                    )}
                  </span>
                </>
              ) : versionInfo?.updateAvailable && versionInfo.latest ? (
                <>
                  <span className="ver-dot" />
                  <span>{t.update.updatePill(versionInfo.latest.tag)}</span>
                </>
              ) : (
                <>
                  <span className="sdot up" />
                  <span>{versionInfo?.current.tag || 'v2.0.3'}</span>
                </>
              )}
            </button>

            <div className="sb-mini-actions">
              <button
                type="button"
                className="sb-ico-btn"
                title={dark ? t.sidebar.light : t.sidebar.dark}
                aria-label={dark ? t.sidebar.light : t.sidebar.dark}
                onClick={() => setDark((d) => !d)}
              >
                {dark ? (
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.85" strokeLinecap="round">
                    <circle cx="12" cy="12" r="4" />
                    <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M4.93 19.07l1.41-1.41M17.66 6.34l1.41-1.41" />
                  </svg>
                ) : (
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.85" strokeLinecap="round">
                    <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" />
                  </svg>
                )}
              </button>
              <button
                type="button"
                className={`sb-ico-btn ${langPopOpen ? 'open' : ''}`}
                title={`${t.sidebar.language} · ${endpointHost}`}
                aria-label={t.sidebar.language}
                aria-expanded={langPopOpen}
                onClick={() => setLangPopOpen((o) => !o)}
              >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.85" strokeLinecap="round" strokeLinejoin="round">
                  <circle cx="12" cy="12" r="9" />
                  <path d="M3.6 9h16.8M3.6 15h16.8M12 3a14 14 0 0 0 0 18M12 3a14 14 0 0 1 0 18" />
                </svg>
              </button>
            </div>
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
                endpointHost={endpointHost}
                onToast={showToast}
              />
            ) : (
              <div className="card" style={{ padding: 36, textAlign: 'center', color: 'var(--w-text-3)' }}>
                {t.sidebar.connectingStream}
              </div>
            ))}

          {tab === 'services' && (
            <ServicesView
              services={detailedServices ?? services}
              hosts={hosts}
              hostName={selectedHost}
              range={svcRange}
              onRangeChange={setSvcRange}
              checkedAt={checkedAt}
              refreshing={refreshingSvc}
              onRefresh={() => void handleRefreshServices()}
              onServicesUpdated={(items) => {
                const filtered = selectedHost ? items.filter((s) => s.host === selectedHost) : items;
                setServices(filtered);
                setDetailedServices(filtered);
                setCheckedAt(Date.now());
              }}
              onJumpLogs={jumpToLogs}
              onToast={showToast}
            />
          )}

          {tab === 'containers' && <ContainersView host={selectedHost} onJumpLogs={jumpToLogs} />}

          {tab === 'logs' && (
            <LogsView
              initialService={logTargetService}
              selectedHost={selectedHost}
              managedHosts={hosts}
            />
          )}

          {tab === 'alerts' && <AlertsView onToast={showToast} />}
        </div>
      </main>

      {/* Native iOS Frosted Bottom Tab Bar (hidden on desktop > 900px) */}
      <nav className="m-tabbar" aria-label={t.sidebar.views}>
        <button type="button" className={`m-tab ${tab === 'perf' ? 'active' : ''}`} onClick={() => setTab('perf')}>
          <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round">
            <path d="M3 12h4l3-7 4 14 3-7h4" />
          </svg>
          <span>{t.sidebar.perfShort}</span>
        </button>

        <button type="button" className={`m-tab ${tab === 'services' ? 'active' : ''}`} onClick={() => setTab('services')}>
          {services.length > 0 && <span className={`m-tab-dot ${badgeCls || 'up'}`} />}
          <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round">
            <circle cx="12" cy="12" r="9" />
            <path d="m9 12 2 2 4-4" />
          </svg>
          <span>{t.sidebar.servicesShort}</span>
        </button>

        <button type="button" className={`m-tab ${tab === 'containers' ? 'active' : ''}`} onClick={() => setTab('containers')}>
          <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round">
            <rect x="3" y="4" width="18" height="7" rx="2" />
            <rect x="3" y="13" width="18" height="7" rx="2" />
          </svg>
          <span>{t.sidebar.containersShort}</span>
        </button>

        <button
          type="button"
          className={`m-tab ${tab === 'logs' ? 'active' : ''}`}
          onClick={() => {
            setLogTargetService('all');
            setTab('logs');
          }}
        >
          <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round">
            <path d="M4 6h16M4 12h12M4 18h8" />
          </svg>
          <span>{t.sidebar.logsShort}</span>
        </button>

        <button type="button" className={`m-tab ${tab === 'alerts' ? 'active' : ''}`} onClick={() => setTab('alerts')}>
          <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round">
            <path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9" />
            <path d="M13.73 21a2 2 0 0 1-3.46 0" />
          </svg>
          <span>{t.sidebar.alertsShort}</span>
        </button>
      </nav>

      {/* Mobile Bottom Sheet: Host Switcher / Preferences */}
      {mobileSheet && (
        <div
          className="m-sheet-bg"
          onClick={(e) => {
            if (e.target === e.currentTarget) setMobileSheet(null);
          }}
        >
          <div className="m-sheet" role="dialog" aria-modal="true">
            <div className="m-sheet-handle" />
            {mobileSheet === 'host' ? (
              <>
                <div className="m-sheet-hdr">
                  <span>{t.sidebar.switchHost}</span>
                  <button
                    type="button"
                    className="btn link"
                    onClick={() => {
                      setMobileSheet(null);
                      setShowNodeWizard(true);
                    }}
                  >
                    {t.sidebar.addNode}
                  </button>
                </div>
                {hostItems.map((h) => {
                  const subLabel = h.isLocal
                    ? `${h.chip || overview?.host.meta.chip || 'macOS'} · ${h.memoryGb || overview?.memory.totalGb || '—'} GB · ${h.osVersion || overview?.host.meta.osVersion || ''}`
                    : h.source === 'paired'
                      ? `${h.chip || 'Mac'} · ${h.memoryGb ? `${h.memoryGb} GB` : 'macOS'}${h.osVersion ? ` · ${h.osVersion}` : ''}${h.status === 'up' ? '' : ` · ${t.wizard.offlineBadge}`}`
                      : `${h.host}:${h.port}`;
                  const cpuVal =
                    (selectedHost || h.name) === h.name && overview
                      ? Math.round(overview.cpu.pct)
                      : h.status === 'up' && typeof h.cpuPct === 'number'
                        ? Math.round(h.cpuPct)
                        : null;
                  return (
                    <button
                      key={h.id}
                      type="button"
                      className={`m-sheet-row ${(selectedHost || h.name) === h.name ? 'active' : ''}`}
                      onClick={() => {
                        setSelectedHost(h.name);
                        setMobileSheet(null);
                      }}
                    >
                      <div>
                        <div className="m-sheet-host-name">
                          <span className={`sdot ${h.status === 'up' ? 'up' : 'off'}`} />
                          {h.name}
                        </div>
                        <div className="m-sheet-sub">{subLabel}</div>
                      </div>
                      {cpuVal !== null && (
                        <span className="tnum m-sheet-pct">{cpuVal}%</span>
                      )}
                    </button>
                  );
                })}
              </>
            ) : (
              <>
                <div className="m-sheet-hdr">
                  <span>{t.sidebar.preferences}</span>
                  <button type="button" className="btn link" onClick={() => setMobileSheet(null)}>
                    {t.sidebar.done}
                  </button>
                </div>
                <div className="m-sheet-pref">
                  <span>{t.sidebar.appearance}</span>
                  <div className="seg sm">
                    <button type="button" className={!dark ? 'active' : ''} onClick={() => setDark(false)}>
                      {t.sidebar.light}
                    </button>
                    <button type="button" className={dark ? 'active' : ''} onClick={() => setDark(true)}>
                      {t.sidebar.dark}
                    </button>
                  </div>
                </div>
                <div className="m-sheet-pref">
                  <span>{t.sidebar.language}</span>
                  <div className="seg sm">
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
                        onClick={() => setLocale(k)}
                      >
                        {lbl}
                      </button>
                    ))}
                  </div>
                </div>
                {versionInfo && (
                  <button
                    type="button"
                    className={`m-sheet-pref clickable ${versionInfo.updateAvailable || isUpdateRunning ? 'has-update' : ''}`}
                    onClick={() => {
                      setMobileSheet(null);
                      setUpdateFromMobilePrefs(true);
                      setShowUpdateModal(true);
                    }}
                  >
                    <span>{t.update.menuLabel}</span>
                    <span className="m-ver-right">
                      <span className="mono" style={{ color: 'var(--w-text-2)', fontSize: 11 }}>
                        {isUpdateRunning || versionInfo.updateAvailable
                          ? versionInfo.current.tag
                          : `${versionInfo.current.tag} · ${t.update.upToDate}`}
                      </span>
                      {isUpdateRunning ? (
                        <span className="m-upd-pill tnum">
                          {t.update.updatingPill(updateReconnecting ? Math.max(updateJob?.progress ?? 88, 90) : updateJob?.progress ?? 10)}
                        </span>
                      ) : versionInfo.updateAvailable && versionInfo.latest ? (
                        <span className="m-upd-pill">{t.update.updatePill(versionInfo.latest.tag)}</span>
                      ) : null}
                      <svg width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" style={{ color: 'var(--w-text-3)' }}>
                        <path d="M4.5 2.5 8 6l-3.5 3.5" />
                      </svg>
                    </span>
                  </button>
                )}
                <div className="m-sheet-foot mono">
                  <span className="sdot up" />
                  <span>{endpointHost}</span>
                </div>
              </>
            )}
          </div>
        </div>
      )}

      {showNodeWizard && (
        <NodeWizardModal
          hosts={hosts}
          latestVersion={versionInfo?.latest?.tag || versionInfo?.current?.tag || null}
          pairedNotice={latestPairedNotice}
          onHostsChanged={refreshHosts}
          onOpenHubUpdate={() => {
            setShowNodeWizard(false);
            setShowUpdateModal(true);
          }}
          onSelectHost={(name) => {
            setSelectedHost(name);
            setShowNodeWizard(false);
          }}
          onClose={() => setShowNodeWizard(false)}
          onToast={showToast}
        />
      )}
      {showUpdateModal && (
        <UpdateModal
          versionInfo={versionInfo}
          job={updateJob}
          reconnecting={updateReconnecting}
          reloading={updateReloading}
          starting={startingUpdate}
          checking={checkingUpdate}
          fromMobilePrefs={updateFromMobilePrefs}
          onStartUpdate={(tag) => void handleStartUpdate(tag)}
          onRecheck={() => void handleRecheckUpdate()}
          onReloadNow={() => window.location.reload()}
          onBack={
            updateFromMobilePrefs
              ? () => {
                  setShowUpdateModal(false);
                  setMobileSheet('more');
                }
              : undefined
          }
          onClose={() => setShowUpdateModal(false)}
          onToast={showToast}
        />
      )}
      {updateReloading && (
        <div className="upd-reload-curtain" role="status" aria-live="polite">
          <span className="upd-spin lg" />
          <span>{t.update.reloading(reloadingTag || updateJob?.targetTag || versionInfo?.latest?.tag || '')}</span>
        </div>
      )}
      {toast && <div className="toast">{toast}</div>}
    </div>
  );
};
