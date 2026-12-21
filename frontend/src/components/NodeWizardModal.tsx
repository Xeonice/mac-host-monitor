import React, { useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../api';
import { useI18n } from '../i18n';
import type {
  HostSummary,
  NodeOnboardingInfo,
  NodesOverviewPayload,
  PairingTokenPayload,
} from '../types';

interface NodeWizardModalProps {
  hosts: HostSummary[];
  latestVersion?: string | null;
  pairedNotice?: { nodeId?: string; nodeName?: string; ts: number } | null;
  onHostsChanged: () => void;
  onOpenHubUpdate?: () => void;
  onSelectHost?: (name: string) => void;
  onClose: () => void;
  onToast: (msg: string) => void;
}

const INSTALL_SCRIPT_URL = 'https://hostmonitor.douglasdong.com/install.sh';

function parseSemverTuple(raw?: string | null): [number, number, number] | null {
  if (!raw) return null;
  const cleaned = String(raw).trim().replace(/^v/i, '');
  const m = cleaned.match(/^(\d+)\.(\d+)\.(\d+)/);
  if (!m) return null;
  return [Number(m[1]), Number(m[2]), Number(m[3])];
}

function isVersionOlder(current?: string | null, latest?: string | null): boolean {
  const c = parseSemverTuple(current);
  const l = parseSemverTuple(latest);
  if (!c || !l) return false;
  for (let i = 0; i < 3; i++) {
    if (l[i] > c[i]) return true;
    if (l[i] < c[i]) return false;
  }
  return false;
}

function formatCountdown(msRemaining: number): string {
  const totalSec = Math.max(0, Math.floor(msRemaining / 1000));
  const min = Math.floor(totalSec / 60);
  const sec = totalSec % 60;
  return `${String(min).padStart(2, '0')}:${String(sec).padStart(2, '0')}`;
}

function compactEndpointLabel(urlStr: string): string {
  try {
    const u = new URL(urlStr);
    return u.port ? `${u.hostname}:${u.port}` : u.hostname;
  } catch {
    return urlStr.replace(/^https?:\/\//, '').replace(/\/+$/, '');
  }
}

export const NodeWizardModal: React.FC<NodeWizardModalProps> = ({
  hosts: propHosts,
  latestVersion,
  pairedNotice,
  onHostsChanged,
  onOpenHubUpdate,
  onSelectHost,
  onClose,
  onToast,
}) => {
  const { t } = useI18n();
  const wz = t.wizard;

  const [tab, setTab] = useState<'pair' | 'nodes'>('pair');
  const [nodesPayload, setNodesPayload] = useState<NodesOverviewPayload | null>(null);
  const [token, setToken] = useState<PairingTokenPayload | null>(null);
  const [issuing, setIssuing] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const openedAtRef = useRef<number>(Date.now());

  const [cmdMode, setCmdMode] = useState<'fresh' | 'join'>('fresh');
  const [cmdExpanded, setCmdExpanded] = useState(false);
  const [copiedTarget, setCopiedTarget] = useState<'code' | 'cmd' | 'key' | null>(null);

  const [selectedHubUrl, setSelectedHubUrl] = useState<string>('');
  const [epOpen, setEpOpen] = useState(false);

  const [menuNodeId, setMenuNodeId] = useState<string | null>(null);
  const [confirmUnpairId, setConfirmUnpairId] = useState<string | null>(null);
  const [nodeUpdates, setNodeUpdates] = useState<
    Record<
      string,
      {
        nodeName: string;
        targetVersion: string;
        startedAt: number;
        active: boolean;
        phase: string;
        progress: number;
        restarting: boolean;
        error?: string | null;
      }
    >
  >({});
  const nodeUpdatesRef = useRef(nodeUpdates);
  nodeUpdatesRef.current = nodeUpdates;
  const [showBeszelNote, setShowBeszelNote] = useState(false);
  const [onboarding, setOnboarding] = useState<NodeOnboardingInfo | null>(null);

  const loadNodes = async (): Promise<NodesOverviewPayload | null> => {
    try {
      const payload = await api.getNodes();
      setNodesPayload(payload);
      return payload;
    } catch {
      return null;
    }
  };

  const issueToken = async (hubUrlOverride?: string, prevTokenId?: string | null) => {
    setIssuing(true);
    try {
      if (prevTokenId) {
        void api.revokePairingToken(prevTokenId).catch(() => {});
      }
      const issued = await api.createPairingToken(hubUrlOverride || selectedHubUrl || undefined);
      setToken(issued);
      setNowMs(Date.now());
    } catch {
      onToast(wz.toastRegenFailed);
    } finally {
      setIssuing(false);
    }
  };

  useEffect(() => {
    let active = true;
    void (async () => {
      const data = await loadNodes();
      if (!active) return;
      const defaultUrl = data?.gateway.recommendedUrl || '';
      setSelectedHubUrl((cur) => cur || defaultUrl);
      await issueToken(defaultUrl || undefined, null);
    })();
    return () => {
      active = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const timer = setInterval(() => setNowMs(Date.now()), 1000);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        if (epOpen || menuNodeId) {
          setEpOpen(false);
          setMenuNodeId(null);
          setConfirmUnpairId(null);
        } else {
          onClose();
        }
      }
    };
    const onDocDown = () => {
      setEpOpen(false);
      setMenuNodeId(null);
      setConfirmUnpairId(null);
    };
    document.addEventListener('keydown', onKey);
    document.addEventListener('mousedown', onDocDown);
    return () => {
      clearInterval(timer);
      document.removeEventListener('keydown', onKey);
      document.removeEventListener('mousedown', onDocDown);
    };
  }, [epOpen, menuNodeId, onClose]);

  useEffect(() => {
    if (pairedNotice && pairedNotice.ts >= openedAtRef.current) {
      void loadNodes();
    }
  }, [pairedNotice]);

  useEffect(() => {
    if (showBeszelNote && !onboarding) {
      void api.getNodeOnboarding().then(setOnboarding).catch(() => {});
    }
  }, [showBeszelNote, onboarding]);

  const effectiveHosts = nodesPayload?.hosts?.length ? nodesPayload.hosts : propHosts;

  const endpointOptions = useMemo(() => {
    const gw = nodesPayload?.gateway;
    const opts: Array<{ id: string; url: string; title: string; sub: string }> = [];
    const rec = gw?.recommendedUrl || selectedHubUrl || 'http://127.0.0.1:8096';
    opts.push({
      id: 'mesh',
      url: rec,
      title: wz.epMeshTitle,
      sub: wz.epMeshSub,
    });
    if (
      gw &&
      gw.tailscaleIp &&
      gw.lanIp &&
      gw.lanIp !== '127.0.0.1' &&
      gw.tailscaleIp !== gw.lanIp
    ) {
      const lanUrl = `http://${gw.lanIp}:${gw.port}`;
      if (lanUrl !== rec) {
        opts.push({
          id: 'lan',
          url: lanUrl,
          title: `LAN (${gw.lanIp}:${gw.port})`,
          sub: wz.epMeshSub,
        });
      }
    }
    const origin = window.location.origin;
    const isLocalOrigin =
      window.location.hostname === '127.0.0.1' || window.location.hostname === 'localhost';
    if (!isLocalOrigin && origin !== rec) {
      opts.push({
        id: 'https',
        url: origin,
        title: wz.epHttpsTitle,
        sub: wz.epHttpsSub,
      });
    }
    return opts;
  }, [nodesPayload?.gateway, selectedHubUrl, wz.epHttpsSub, wz.epHttpsTitle, wz.epMeshSub, wz.epMeshTitle]);

  const activeHubUrl = selectedHubUrl || token?.hubUrl || endpointOptions[0]?.url || 'http://127.0.0.1:8096';
  const pairingCode = token?.code || 'MHM-····-····';
  const remainingMs = token ? Math.max(0, token.expiresAt - nowMs) : 0;
  const isExpired = Boolean(token && remainingMs === 0);

  const pairCommand =
    cmdMode === 'fresh'
      ? `curl -fsSL ${INSTALL_SCRIPT_URL} | bash -s -- --node --hub ${activeHubUrl} --token ${pairingCode}`
      : `mhm join --hub ${activeHubUrl} --token ${pairingCode}`;

  const copyText = async (text: string, target: 'code' | 'cmd' | 'key') => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedTarget(target);
      onToast(wz.toastCopied);
      setTimeout(() => setCopiedTarget((cur) => (cur === target ? null : cur)), 1800);
    } catch {
      onToast(wz.toastCopyFailed);
    }
  };

  const sessionPaired = Boolean(pairedNotice && pairedNotice.ts >= openedAtRef.current);

  const macNodes = useMemo(
    () => effectiveHosts.filter((h) => h.source !== 'beszel'),
    [effectiveHosts],
  );
  const beszelNodes = useMemo(
    () => effectiveHosts.filter((h) => h.source === 'beszel'),
    [effectiveHosts],
  );

  const targetTag = latestVersion || nodesPayload?.hubVersion || '';

  const hasActiveUpdates = useMemo(
    () => Object.values(nodeUpdates).some((u) => u.active),
    [nodeUpdates],
  );

  useEffect(() => {
    if (!hasActiveUpdates) return;
    let cancelled = false;

    const pollOnce = async () => {
      const activeEntries = Object.entries(nodeUpdatesRef.current).filter(([, u]) => u.active);
      if (activeEntries.length === 0) return;

      void loadNodes();

      for (const [nodeId, track] of activeEntries) {
        if (cancelled) return;
        if (Date.now() - track.startedAt > 120_000) {
          setNodeUpdates((prev) => {
            const cur = prev[nodeId];
            if (!cur || !cur.active) return prev;
            return {
              ...prev,
              [nodeId]: {
                ...cur,
                active: false,
                restarting: false,
                error: wz.updateTimeoutErr,
              },
            };
          });
          onToast(wz.toastUpdateFailed(track.nodeName, wz.updateTimeoutErr));
          continue;
        }

        try {
          const res = await api.getNodeUpdateStatus(nodeId);
          if (cancelled) return;

          if (
            res.status === 'up' &&
            res.agentVersion &&
            track.targetVersion &&
            !isVersionOlder(res.agentVersion, track.targetVersion)
          ) {
            setNodeUpdates((prev) => {
              const next = { ...prev };
              delete next[nodeId];
              return next;
            });
            void loadNodes();
            onHostsChanged();
            onToast(wz.toastUpdateDone(track.nodeName, res.agentVersion));
            continue;
          }

          if (res.job && (res.job.phase === 'failed' || res.job.phase === 'rolled_back')) {
            const jobMs = Date.parse(res.job.startedAt || res.job.updatedAt || '');
            const matchesTrigger = !Number.isFinite(jobMs) || jobMs >= track.startedAt - 15_000;
            if (matchesTrigger) {
              const reason = res.job.error || res.job.message || 'Update failed';
              setNodeUpdates((prev) => {
                const cur = prev[nodeId];
                if (!cur) return prev;
                return {
                  ...prev,
                  [nodeId]: {
                    ...cur,
                    active: false,
                    restarting: false,
                    phase: res.job!.phase,
                    error: reason,
                  },
                };
              });
              onToast(wz.toastUpdateFailed(track.nodeName, reason));
              continue;
            }
          }

          const isBridgeHandoff = Boolean(
            res.legacyNode &&
              res.job?.phase === 'completed' &&
              track.targetVersion &&
              isVersionOlder(res.agentVersion, track.targetVersion),
          );
          const isRestarting = !res.rpcConnected || res.job?.phase === 'restarting' || isBridgeHandoff;
          const nextProgress =
            res.job && typeof res.job.progress === 'number' && res.job.progress > 0
              ? res.job.progress
              : track.progress;

          setNodeUpdates((prev) => {
            const cur = prev[nodeId];
            if (!cur || !cur.active) return prev;
            return {
              ...prev,
              [nodeId]: {
                ...cur,
                phase: res.job?.phase || cur.phase,
                progress: nextProgress,
                restarting: isRestarting,
                error: null,
              },
            };
          });
        } catch {
          // Transient error while restarting — keep polling until timeout.
          setNodeUpdates((prev) => {
            const cur = prev[nodeId];
            if (!cur || !cur.active) return prev;
            return {
              ...prev,
              [nodeId]: { ...cur, restarting: true },
            };
          });
        }
      }
    };

    const timer = setInterval(() => {
      void pollOnce();
    }, 2500);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hasActiveUpdates]);

  const handleTriggerNodeUpdate = async (node: HostSummary) => {
    const desired = targetTag || '';
    setNodeUpdates((prev) => ({
      ...prev,
      [node.id]: {
        nodeName: node.name,
        targetVersion: desired,
        startedAt: Date.now(),
        active: true,
        phase: 'queued',
        progress: 5,
        restarting: false,
        error: null,
      },
    }));
    try {
      await api.triggerNodeUpdate(node.id, desired || undefined);
      onToast(wz.toastUpdateSent(node.name));
    } catch (e: any) {
      const msg = e?.message || 'Update failed';
      setNodeUpdates((prev) => ({
        ...prev,
        [node.id]: {
          nodeName: node.name,
          targetVersion: desired,
          startedAt: Date.now(),
          active: false,
          phase: 'failed',
          progress: 0,
          restarting: false,
          error: msg,
        },
      }));
      onToast(wz.toastUpdateFailed(node.name, msg));
    }
  };

  const handleRotateToken = async (node: HostSummary) => {
    setMenuNodeId(null);
    setConfirmUnpairId(null);
    try {
      const res = await api.rotateNodeToken(node.id);
      onToast(wz.toastRotated(res.nodeName, res.pushedLive));
      await loadNodes();
    } catch (e: any) {
      onToast(e?.message || 'Rotate failed');
    }
  };

  const handleUnpairNode = async (node: HostSummary) => {
    setMenuNodeId(null);
    setConfirmUnpairId(null);
    try {
      await api.unpairNode(node.id);
      onToast(wz.toastUnpaired(node.name));
      await loadNodes();
      onHostsChanged();
    } catch (e: any) {
      onToast(e?.message || 'Unpair failed');
    }
  };

  return (
    <div className="modal-backdrop upd-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="nm-sheet" role="dialog" aria-modal="true" aria-label={wz.title}>
        <div className="upd-sheet-handle" aria-hidden="true" />

        <div className="nm-head">
          <button
            type="button"
            className="upd-close nm-close"
            onClick={onClose}
            aria-label={t.serviceModal.close}
          >
            <svg width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round">
              <path d="M2 2l8 8M10 2l-8 8" />
            </svg>
          </button>

          <div className="nm-seg" role="tablist" aria-label={wz.title}>
            <button
              type="button"
              role="tab"
              aria-selected={tab === 'pair'}
              className={`nm-seg-btn ${tab === 'pair' ? 'active' : ''}`}
              onClick={() => setTab('pair')}
            >
              {wz.tabPair}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === 'nodes'}
              className={`nm-seg-btn ${tab === 'nodes' ? 'active' : ''}`}
              onClick={() => {
                setTab('nodes');
                void loadNodes();
              }}
            >
              {wz.tabNodes(effectiveHosts.length)}
            </button>
          </div>
        </div>

        {tab === 'pair' ? (
          <div className="nm-body">
            {/* Hero Well: Pairing Code */}
            <div className="nm-well">
              <div className="nm-well-top">
                <span className="nm-label">{wz.codeLabel}</span>
                <div className="nm-well-meta">
                  <span className={`nm-ttl tnum ${isExpired ? 'expired' : ''}`}>
                    {token ? (isExpired ? wz.expired : wz.expiresIn(formatCountdown(remainingMs))) : '—'}
                  </span>
                  <button
                    type="button"
                    className="nm-link-btn"
                    disabled={issuing}
                    onClick={() => void issueToken(activeHubUrl, token?.id || null)}
                  >
                    {wz.regenCode}
                  </button>
                </div>
              </div>

              <button
                type="button"
                className="nm-code-hero"
                disabled={!token || isExpired}
                onClick={() => token && void copyText(token.code, 'code')}
                title={wz.clickCopyCode}
              >
                <span className="nm-code-val mono tnum">{pairingCode}</span>
                <span className="nm-code-hint">
                  {copiedTarget === 'code' ? wz.copied : wz.clickCopyCode}
                </span>
              </button>

              <div className="nm-pair-state">
                {sessionPaired ? (
                  <div className="nm-paired-pill">
                    <span className="sdot up" />
                    <span>{wz.pairedSuccess(pairedNotice?.nodeName || 'Mac')}</span>
                    <button
                      type="button"
                      className="nm-link-btn"
                      onClick={() => {
                        setTab('nodes');
                        void loadNodes();
                      }}
                    >
                      {wz.viewNodes} →
                    </button>
                  </div>
                ) : (
                  <div className="nm-waiting">
                    <span className="nm-pulse-dot" />
                    <span>{wz.waitingPair}</span>
                  </div>
                )}
              </div>
            </div>

            {/* Compact Command Strip */}
            <div className="nm-cmd-card">
              <div className="nm-cmd-bar">
                <div className="nm-mini-seg">
                  <button
                    type="button"
                    className={cmdMode === 'fresh' ? 'active' : ''}
                    onClick={() => setCmdMode('fresh')}
                  >
                    {wz.cmdFresh}
                  </button>
                  <button
                    type="button"
                    className={cmdMode === 'join' ? 'active' : ''}
                    onClick={() => setCmdMode('join')}
                  >
                    {wz.cmdJoin}
                  </button>
                </div>
                <button
                  type="button"
                  className="nm-link-btn"
                  onClick={() => setCmdExpanded((v) => !v)}
                >
                  {cmdExpanded ? wz.collapse : wz.expand}
                </button>
              </div>
              {cmdExpanded ? (
                <pre className="nm-cmd-pre mono">{pairCommand}</pre>
              ) : (
                <div className="nm-cmd-line mono" title={pairCommand}>
                  {pairCommand}
                </div>
              )}
            </div>

            {/* Primary Apple Blue CTA */}
            <button
              type="button"
              className="nm-cta"
              disabled={!token || isExpired}
              onClick={() => void copyText(pairCommand, 'cmd')}
            >
              {copiedTarget === 'cmd' ? wz.copiedCmd : wz.copyCmd}
            </button>

            {/* Quiet Footer with Upward Frosted Endpoint Popover */}
            <div className="nm-foot-row">
              <span className="nm-foot-hint">{wz.outboundHint}</span>
              <div className="nm-ep-wrap" onMouseDown={(e) => e.stopPropagation()}>
                <button
                  type="button"
                  className="nm-ep-btn mono"
                  onClick={() => setEpOpen((v) => !v)}
                >
                  <span>{compactEndpointLabel(activeHubUrl)}</span>
                  <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
                    <path d="M3 4.5l3 3 3-3" />
                  </svg>
                </button>

                {epOpen && (
                  <div className="nm-pop nm-ep-pop" role="menu">
                    {endpointOptions.map((opt) => (
                      <button
                        key={opt.id}
                        type="button"
                        className={`nm-pop-item ${activeHubUrl === opt.url ? 'active' : ''}`}
                        onClick={() => {
                          setSelectedHubUrl(opt.url);
                          setEpOpen(false);
                        }}
                      >
                        <div className="nm-pop-main">
                          <span className="nm-pop-title">{opt.title}</span>
                          <span className="nm-pop-sub mono">{opt.url}</span>
                          <span className="nm-pop-cap">{opt.sub}</span>
                        </div>
                        {activeHubUrl === opt.url && (
                          <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="var(--upd-blue)" strokeWidth="2.1" strokeLinecap="round" strokeLinejoin="round">
                            <path d="M3.5 8.5l3 3 6-6.5" />
                          </svg>
                        )}
                      </button>
                    ))}
                  </div>
                )}
              </div>
            </div>
          </div>
        ) : (
          <div className="nm-body">
            <div className="nm-group">
              {macNodes.map((h, rowIdx) => {
                const isHub = h.isLocal || h.role === 'hub';
                const isUp = h.status === 'up';
                const updTrack = nodeUpdates[h.id];
                const isUpdating = Boolean(updTrack?.active);
                const updError = updTrack?.error || null;
                const rawVer = (h.agentVersion || (isHub ? nodesPayload?.hubVersion : '') || '').replace(/^v/i, '');
                const verTag = rawVer ? `v${rawVer}` : '';
                const normTargetTag = targetTag
                  ? targetTag.startsWith('v') || targetTag.startsWith('V')
                    ? `v${targetTag.slice(1)}`
                    : `v${targetTag}`
                  : '';
                const hubCanUpdate =
                  isHub && Boolean(normTargetTag) && Boolean(verTag) && isVersionOlder(verTag, normTargetTag);
                const nodeIsOlder =
                  !isHub && Boolean(normTargetTag) && Boolean(verTag) && isVersionOlder(verTag, normTargetTag);
                const isVersionOutdated = isHub ? hubCanUpdate : nodeIsOlder;
                const canUpdate =
                  !isHub && (isUpdating || Boolean(updError) || (isUp && nodeIsOlder));
                const updLabel = isUpdating
                  ? updTrack?.restarting
                    ? wz.restartingBtn
                    : updTrack && updTrack.progress > 5
                      ? wz.updatingPctBtn(updTrack.progress)
                      : wz.updatingBtn
                  : updError
                    ? wz.retryUpdateBtn
                    : normTargetTag
                      ? wz.updateToBtn(normTargetTag)
                      : wz.updateBtn;
                const ipHint = h.tailscaleIp || (h.lanIp && h.lanIp !== '127.0.0.1' ? h.lanIp : '');
                const chipTxt = h.chip || 'Apple Silicon';
                const ramTxt = h.memoryGb ? `${h.memoryGb} GB` : 'macOS';
                const metaLine = [chipTxt, ramTxt, ipHint].filter(Boolean).join(' · ');
                const menuOpen = menuNodeId === h.id;
                const confirmingUnpair = confirmUnpairId === h.id;

                return (
                  <div
                    className={`nm-node-row ${menuOpen ? 'menu-open' : ''}`}
                    key={h.id}
                  >
                    <button
                      type="button"
                      className="nm-node-info"
                      onClick={() => {
                        onSelectHost?.(h.name);
                        onClose();
                      }}
                    >
                      <span className={`nm-dot ${isUp ? 'up' : 'off'}`} />
                      <div className="nm-node-txt">
                        <div className="nm-node-title-row">
                          <span className="nm-node-name">{h.name}</span>
                          {isHub && <span className="nm-role-pill hub">{wz.hubBadge}</span>}
                          {verTag && (
                            <span
                              className={`nm-ver-inline mono tnum${
                                isVersionOutdated ? ' old' : isUp ? ' latest' : ''
                              }`}
                            >
                              {verTag}
                            </span>
                          )}
                          {!isUp && <span className="nm-role-pill off">{wz.offlineBadge}</span>}
                        </div>
                        <div className="nm-node-sub">{metaLine}</div>
                        {updError && <div className="nm-node-err">{updError}</div>}
                      </div>
                    </button>

                    <div className="nm-node-actions">
                      {isHub ? (
                        hubCanUpdate && onOpenHubUpdate ? (
                          <button
                            type="button"
                            className="nm-upd-pill"
                            onClick={onOpenHubUpdate}
                          >
                            {normTargetTag ? wz.updateToBtn(normTargetTag) : wz.updateBtn}
                          </button>
                        ) : (
                          <span className="nm-hub-tag">{wz.upToDateTag}</span>
                        )
                      ) : (
                        <>
                          {canUpdate && (
                            <button
                              type="button"
                              className="nm-upd-pill"
                              disabled={isUpdating}
                              onClick={() => void handleTriggerNodeUpdate(h)}
                            >
                              {updLabel}
                            </button>
                          )}
                          <div className="nm-more-wrap" onMouseDown={(e) => e.stopPropagation()}>
                            <button
                              type="button"
                              className={`nm-more-btn ${menuOpen ? 'active' : ''}`}
                              aria-label={h.name}
                              onClick={() => {
                                setConfirmUnpairId(null);
                                setMenuNodeId((cur) => (cur === h.id ? null : h.id));
                              }}
                            >
                              <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                                <circle cx="5" cy="12" r="2" />
                                <circle cx="12" cy="12" r="2" />
                                <circle cx="19" cy="12" r="2" />
                              </svg>
                            </button>

                            {menuOpen && (
                              <div
                                className={`nm-pop nm-row-pop${
                                  rowIdx >= 2 && rowIdx === macNodes.length - 1 ? ' upward' : ''
                                }`}
                                role="menu"
                              >
                                {confirmingUnpair ? (
                                  <div className="nm-unpair-confirm">
                                    <div className="nm-unpair-title">{wz.confirmUnpairTitle(h.name)}</div>
                                    <div className="nm-unpair-btns">
                                      <button
                                        type="button"
                                        className="nm-unpair-btn cancel"
                                        onClick={() => setConfirmUnpairId(null)}
                                      >
                                        {wz.cancel}
                                      </button>
                                      <button
                                        type="button"
                                        className="nm-unpair-btn danger"
                                        onClick={() => void handleUnpairNode(h)}
                                      >
                                        {wz.confirmUnpairBtn}
                                      </button>
                                    </div>
                                  </div>
                                ) : (
                                  <>
                                    <button
                                      type="button"
                                      className="nm-pop-item"
                                      onClick={() => {
                                        setMenuNodeId(null);
                                        onSelectHost?.(h.name);
                                        onClose();
                                      }}
                                    >
                                      <span>{wz.viewDashboard}</span>
                                    </button>
                                    <button
                                      type="button"
                                      className="nm-pop-item"
                                      onClick={() => void handleRotateToken(h)}
                                    >
                                      <span>{wz.rotateToken}</span>
                                    </button>
                                    <div className="nm-pop-sep" />
                                    <button
                                      type="button"
                                      className="nm-pop-item danger"
                                      onClick={() => setConfirmUnpairId(h.id)}
                                    >
                                      <span>{wz.unpairNode}</span>
                                    </button>
                                  </>
                                )}
                              </div>
                            )}
                          </div>
                        </>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>

            {macNodes.length <= 1 && (
              <div className="nm-empty-hint">{wz.emptyNodesHint}</div>
            )}

            {beszelNodes.length > 0 && (
              <>
                <div className="nm-group-cap">{wz.beszelGroupTitle}</div>
                <div className="nm-group">
                  {beszelNodes.map((h) => (
                    <div className="nm-node-row" key={h.id}>
                      <button
                        type="button"
                        className="nm-node-info"
                        onClick={() => {
                          onSelectHost?.(h.name);
                          onClose();
                        }}
                      >
                        <span className={`nm-dot ${h.status === 'up' ? 'up' : 'off'}`} />
                        <div className="nm-node-txt">
                          <div className="nm-node-title-row">
                            <span className="nm-node-name">{h.name}</span>
                          </div>
                          <div className="nm-node-sub mono">{`${h.host}:${h.port}`}</div>
                        </div>
                      </button>
                    </div>
                  ))}
                </div>
              </>
            )}

            <div className="nm-beszel-foot">
              <span>{wz.beszelFooterPrompt}</span>
              <button
                type="button"
                className="nm-link-btn"
                onClick={() => setShowBeszelNote((v) => !v)}
              >
                {wz.beszelFooterAction}
              </button>
            </div>

            {showBeszelNote && (
              <div className="nm-beszel-note">
                <span>{wz.beszelFooterHint}</span>
                {onboarding?.beszelPublicKey && (
                  <button
                    type="button"
                    className="nm-link-btn"
                    onClick={() => void copyText(onboarding.beszelPublicKey, 'key')}
                  >
                    {copiedTarget === 'key' ? wz.copied : wz.copyKey}
                  </button>
                )}
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
};
