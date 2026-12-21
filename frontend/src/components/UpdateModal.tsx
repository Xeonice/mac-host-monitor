import React, { useEffect, useState } from 'react';
import { useI18n } from '../i18n';
import type { UpdateJobStatePayload, UpdatePhase, VersionPayload } from '../types';

export function isUpdateActivePhase(phase?: UpdatePhase | null): boolean {
  return (
    phase === 'queued' ||
    phase === 'downloading' ||
    phase === 'preparing' ||
    phase === 'staging' ||
    phase === 'restarting'
  );
}

interface UpdateModalProps {
  versionInfo: VersionPayload | null;
  job: UpdateJobStatePayload | null;
  reconnecting: boolean;
  reloading: boolean;
  starting: boolean;
  checking: boolean;
  fromMobilePrefs?: boolean;
  onStartUpdate: (targetTag?: string) => void;
  onRecheck: () => void;
  onReloadNow: () => void;
  onBack?: () => void;
  onClose: () => void;
  onToast: (msg: string) => void;
}

function phaseToStepIndex(phase: UpdatePhase | undefined, reconnecting: boolean): number {
  if (reconnecting) return 3;
  switch (phase) {
    case 'queued':
    case 'downloading':
      return 0;
    case 'preparing':
      return 1;
    case 'staging':
      return 2;
    case 'restarting':
      return 3;
    case 'completed':
      return 4;
    default:
      return 0;
  }
}

function formatCheckedTime(iso: string | undefined, langTag: string): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '—';
  return d.toLocaleTimeString(langTag, { hour: '2-digit', minute: '2-digit' });
}

function formatReleaseDate(iso: string | undefined, langTag: string): string {
  if (!iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  return d.toLocaleDateString(langTag, { month: 'short', day: 'numeric' });
}

export const UpdateModal: React.FC<UpdateModalProps> = ({
  versionInfo,
  job,
  reconnecting,
  reloading,
  starting,
  checking,
  fromMobilePrefs,
  onStartUpdate,
  onRecheck,
  onReloadNow,
  onBack,
  onClose,
  onToast,
}) => {
  const { t } = useI18n();
  const u = t.update;
  const [showCli, setShowCli] = useState(false);
  const [copiedCli, setCopiedCli] = useState(false);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [onClose]);

  const currentVer = versionInfo?.current.version || '—';
  const currentTag = versionInfo?.current.tag || `v${currentVer}`;
  const currentCommit =
    versionInfo?.current.commit && versionInfo.current.commit !== 'unknown' && versionInfo.current.commit !== 'dev'
      ? versionInfo.current.commit
      : '';
  const latest = versionInfo?.latest || null;
  const targetTag = job?.targetTag || latest?.tag || '';
  const updateAvailable = Boolean(versionInfo?.updateAvailable && latest);

  const isRunning = isUpdateActivePhase(job?.phase) || reconnecting;
  const alreadyOnTarget = Boolean(
    job?.targetVersion &&
      versionInfo?.current.version &&
      job.targetVersion.replace(/^v/i, '') === versionInfo.current.version.replace(/^v/i, '') &&
      (!job.newBuiltAt || !versionInfo.current.builtAt || job.newBuiltAt === versionInfo.current.builtAt),
  );
  const isCompleted = reloading || (job?.phase === 'completed' && !alreadyOnTarget);
  const isRecentError =
    !alreadyOnTarget &&
    (job?.phase === 'rolled_back' || job?.phase === 'failed') &&
    Date.now() - Date.parse(job.updatedAt || job.startedAt || '') < 10 * 60_000;

  const mode: 'updating' | 'completed' | 'recovered' | 'failed' | 'available' | 'latest' = isCompleted
    ? 'completed'
    : isRunning
      ? 'updating'
      : isRecentError && job?.phase === 'rolled_back'
        ? 'recovered'
        : isRecentError && job?.phase === 'failed'
          ? 'failed'
          : updateAvailable
            ? 'available'
            : 'latest';

  const title =
    mode === 'updating'
      ? u.titleUpdating(targetTag || latest?.tag || '')
      : mode === 'completed'
        ? u.titleDone
        : mode === 'recovered'
          ? u.titleRecovered
          : mode === 'failed'
            ? u.titleFailed
            : mode === 'available'
              ? u.titleAvail
              : u.titleLatest;

  const releaseUrl = job?.releaseUrl || latest?.htmlUrl || versionInfo?.releasesUrl || '#';
  const releaseDate = formatReleaseDate(latest?.publishedAt, t.langTag);
  const releaseNotes = latest?.notes?.length ? latest.notes : u.notesFallback;
  const latestViewNotes = latest?.notes?.length ? latest.notes : u.notesLatest;
  const notesVersionTag = mode === 'available' ? latest?.tag || currentTag : latest?.tag || currentTag;
  const stepIdx = phaseToStepIndex(job?.phase, reconnecting);
  const progress = mode === 'completed' ? 100 : reconnecting ? Math.max(job?.progress ?? 88, 90) : job?.progress ?? 10;
  const lastLog = reconnecting
    ? u.reconnecting
    : job?.logs?.length
      ? job.logs[job.logs.length - 1]
      : job?.message || '';
  const checkedLabel = u.checkedAt(formatCheckedTime(versionInfo?.checkedAt, t.langTag));

  const copyCli = async () => {
    try {
      await navigator.clipboard.writeText('mhm update');
      setCopiedCli(true);
      onToast(u.toastCopied);
      setTimeout(() => setCopiedCli(false), 1800);
    } catch {
      onToast(t.wizard.toastCopyFailed);
    }
  };

  const ledTone =
    mode === 'available' || mode === 'updating'
      ? 'blue'
      : mode === 'recovered' || mode === 'failed'
        ? 'warn'
        : 'ok';

  const closeIcon = (
    <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round">
      <path d="M2.5 2.5l7 7M9.5 2.5l-7 7" />
    </svg>
  );

  return (
    <div
      className="upd-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="upd-modal" role="dialog" aria-modal="true" aria-label={title}>
        <div className="upd-sheet-handle" />

        {fromMobilePrefs && onBack ? (
          <div className="upd-mobile-nav">
            <button type="button" className="upd-mobile-back" onClick={onBack}>
              ‹ {u.back}
            </button>
            <button type="button" className="upd-close static" onClick={onClose} aria-label={t.serviceModal.close}>
              {closeIcon}
            </button>
          </div>
        ) : (
          <button type="button" className="upd-close" onClick={onClose} aria-label={t.serviceModal.close}>
            {closeIcon}
          </button>
        )}

        <div className="upd-scroll">
          {/* Centered Apple Hardware Identity Hero */}
          <div className="upd-hero">
            <div className="upd-hero-icon" aria-hidden="true">
              <div className="upd-mac-glyph">
                <span className="upd-mac-slot" />
                <span className={`upd-mac-led ${ledTone}`} />
              </div>

              {(mode === 'latest' || mode === 'completed') && (
                <span className="upd-hero-badge ok">
                  <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M2.4 6.2 4.9 8.7 9.6 3.4" />
                  </svg>
                </span>
              )}
              {mode === 'available' && (
                <span className="upd-hero-badge avail">
                  <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M6 2.2v6.6M3.3 6.2 6 8.9l2.7-2.7" />
                  </svg>
                </span>
              )}
              {mode === 'updating' && (
                <span className="upd-hero-badge run">
                  <span className="upd-spin xs white" />
                </span>
              )}
              {(mode === 'recovered' || mode === 'failed') && (
                <span className="upd-hero-badge warn">
                  <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="2.1" strokeLinecap="round">
                    <path d="M6 3v3.5" />
                    <circle cx="6" cy="9.1" r="0.6" fill="currentColor" stroke="none" />
                  </svg>
                </span>
              )}
            </div>

            <div className="upd-hero-text">
              <h2 className="upd-hero-title">{title}</h2>

              {mode === 'latest' && (
                <div className="upd-hero-sub">
                  <span className="upd-ver-strong mono">{currentTag}</span>
                  {currentCommit && (!latest || latest.tag === currentTag) && (
                    <>
                      <span className="upd-sep">·</span>
                      <span className="mono">{currentCommit}</span>
                    </>
                  )}
                  <span className="upd-sep">·</span>
                  <span>{latest ? checkedLabel : u.subNoRelease}</span>
                </div>
              )}

              {mode === 'available' && latest && (
                <div className="upd-hero-sub">
                  <span className="mono">{currentTag}</span>
                  <span className="upd-sep">→</span>
                  <span className="upd-ver-new mono">{latest.tag}</span>
                  {releaseDate && (
                    <>
                      <span className="upd-sep">·</span>
                      <span>{releaseDate}</span>
                    </>
                  )}
                </div>
              )}

              {mode === 'updating' && (
                <div className="upd-hero-sub">
                  <span>{u.subUpdating}</span>
                </div>
              )}

              {mode === 'completed' && (
                <div className="upd-hero-sub">
                  <span className="mono">{currentTag} → {targetTag || latest?.tag || currentTag}</span>
                  <span className="upd-sep">·</span>
                  <span>{u.subDone}</span>
                </div>
              )}

              {mode === 'recovered' && (
                <div className="upd-hero-sub">
                  <span>{u.subRecovered(currentVer)}</span>
                </div>
              )}

              {mode === 'failed' && (
                <div className="upd-hero-sub">
                  <span>{u.subFailed}</span>
                </div>
              )}
            </div>
          </div>

          {/* Serene Single Inset Surface */}
          {(mode === 'latest' || mode === 'available') && (
            <div className="upd-well">
              <div className="upd-well-hdr">
                <span className="upd-well-label">
                  <span className="mono">{notesVersionTag}</span> {u.whatsNew}
                </span>
                <a href={releaseUrl} target="_blank" rel="noreferrer" className="upd-gh-link">
                  {u.viewRelease}
                </a>
              </div>
              <ul className="upd-notes-list">
                {(mode === 'available' ? releaseNotes : latestViewNotes).map((line, i) => (
                  <li key={i}>{line}</li>
                ))}
              </ul>
            </div>
          )}

          {(mode === 'updating' || mode === 'completed') && (
            <div className="upd-well">
              <div className="upd-prog-wrap">
                <div className="upd-prog-top">
                  <span className="upd-prog-stage">
                    {mode === 'completed' ? u.titleDone : u.steps[Math.min(stepIdx, u.steps.length - 1)]}
                  </span>
                  <span className={`upd-prog-pct mono tnum ${mode === 'completed' ? 'is-done' : 'is-run'}`}>
                    {progress}%
                  </span>
                </div>
                <div className="upd-prog-bar">
                  <div
                    className={`upd-prog-fill ${mode === 'completed' ? 'done' : ''}`}
                    style={{ width: `${Math.max(6, Math.min(100, progress))}%` }}
                  />
                </div>
                <ul className="upd-step-list">
                  {u.steps.map((label, idx) => {
                    const done = mode === 'completed' || idx < stepIdx;
                    const active = mode !== 'completed' && idx === stepIdx;
                    return (
                      <li key={idx} className={`upd-step-item ${done ? 'done' : active ? 'active' : ''}`}>
                        <span className="upd-step-ico" aria-hidden="true">
                          {done ? (
                            <span className="upd-step-ok">
                              <svg width="8.5" height="8.5" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
                                <path d="M2.5 6.3 5 8.8 9.5 3.5" />
                              </svg>
                            </span>
                          ) : active ? (
                            <span className="upd-spin sm" />
                          ) : (
                            <span className="upd-step-idle" />
                          )}
                        </span>
                        <span>{label}</span>
                      </li>
                    );
                  })}
                </ul>
                {lastLog && <div className="upd-live-log mono">{lastLog}</div>}
              </div>
            </div>
          )}

          {(mode === 'recovered' || mode === 'failed') && (
            <div className="upd-well is-warn">
              <div className="upd-warn-wrap">
                <div className="upd-err-title">
                  {mode === 'recovered' ? u.recoveredTitle(currentVer) : u.failedTitle}
                </div>
                <div className="upd-err-desc">
                  {mode === 'recovered' ? u.recoveredDesc : job?.error || job?.message}
                </div>
                {(job?.error || lastLog) && (
                  <div className="upd-live-log mono">{job?.error || lastLog}</div>
                )}
              </div>
            </div>
          )}
        </div>

        {/* Native Apple Action Area (Gray / Tinted / Filled hierarchy — no heavy footer bar) */}
        <div className="upd-actions">
          {mode === 'latest' && (
            <div className="upd-btn-row">
              <button type="button" className="upd-btn gray" disabled={checking} onClick={onRecheck}>
                {checking ? (
                  <>
                    <span className="upd-spin sm" />
                    <span>{u.checking}</span>
                  </>
                ) : (
                  <>
                    <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
                      <path d="M13.5 8a5.5 5.5 0 1 1-1.4-3.65" />
                      <path d="M13.5 2.5v2.7h-2.7" />
                    </svg>
                    <span>{u.recheck}</span>
                  </>
                )}
              </button>
              <button type="button" className="upd-btn tinted" onClick={onClose}>
                {t.sidebar.done}
              </button>
            </div>
          )}

          {mode === 'available' && latest && (
            <>
              <button
                type="button"
                className="upd-btn filled"
                disabled={starting}
                onClick={() => onStartUpdate(latest.tag)}
              >
                {starting ? (
                  <>
                    <span className="upd-spin sm white" />
                    <span>{u.btnStarting}</span>
                  </>
                ) : (
                  u.btnUpdateNow(latest.tag)
                )}
              </button>

              {showCli && (
                <div className="upd-cli-pill">
                  <code className="mono">$ mhm update</code>
                  <button type="button" className="upd-gh-link" onClick={() => void copyCli()}>
                    {copiedCli ? u.copied : u.copy}
                  </button>
                </div>
              )}

              <div className="upd-caption-row">
                <span className="upd-caption-text">{u.safeHint}</span>
                <span className="upd-caption-links">
                  <button type="button" className="upd-inline-btn" disabled={checking} onClick={onRecheck}>
                    {checking ? u.checking : u.recheck}
                  </button>
                  <span className="upd-sep">·</span>
                  <button type="button" className="upd-inline-btn" onClick={() => setShowCli((s) => !s)}>
                    {u.cliToggle}
                  </button>
                </span>
              </div>
            </>
          )}

          {mode === 'updating' && (
            <>
              <button type="button" className="upd-btn tinted" onClick={onClose}>
                {u.btnBackground}
              </button>
              <div className="upd-caption-center">{u.subDone}</div>
            </>
          )}

          {mode === 'completed' && (
            <>
              <button type="button" className="upd-btn filled" onClick={onReloadNow}>
                {u.btnRefreshNow}
              </button>
              <div className="upd-caption-center">{u.doneMsg(targetTag || latest?.tag || currentTag)}</div>
            </>
          )}

          {(mode === 'recovered' || mode === 'failed') && (
            <div className="upd-btn-row">
              <button type="button" className="upd-btn gray" disabled={checking} onClick={onRecheck}>
                {checking ? u.checking : u.recheck}
              </button>
              {latest ? (
                <button
                  type="button"
                  className="upd-btn filled"
                  disabled={starting}
                  onClick={() => onStartUpdate(latest.tag)}
                >
                  {starting ? u.btnStarting : u.btnRetry}
                </button>
              ) : (
                <button type="button" className="upd-btn tinted" onClick={onClose}>
                  {t.sidebar.done}
                </button>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
};
