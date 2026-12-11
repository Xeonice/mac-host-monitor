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
  return d.toLocaleDateString(langTag, { year: 'numeric', month: 'short', day: 'numeric' });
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

  const subtitle =
    mode === 'updating'
      ? u.subUpdating
      : mode === 'completed'
        ? u.subDone
        : mode === 'recovered'
          ? u.subRecovered(currentVer)
          : mode === 'failed'
            ? u.subFailed
            : mode === 'available'
              ? u.subAvail(formatReleaseDate(latest?.publishedAt, t.langTag))
              : latest
                ? u.subLatest
                : u.subNoRelease;

  const releaseUrl = job?.releaseUrl || latest?.htmlUrl || versionInfo?.releasesUrl || '#';
  const releaseNotes = latest?.notes?.length ? latest.notes : u.notesFallback;
  const latestViewNotes = latest?.notes?.length ? latest.notes : u.notesLatest;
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

  return (
    <div
      className="upd-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="upd-modal" role="dialog" aria-modal="true" aria-label={title}>
        <div className="upd-sheet-handle" />

        {/* Mobile-friendly header when coming from Preferences sheet */}
        <div className="upd-head">
          <div className="upd-head-left">
            {fromMobilePrefs && onBack ? (
              <button type="button" className="btn link upd-back-btn" onClick={onBack}>
                ‹ {u.back}
              </button>
            ) : (
              <div className="upd-app-ico" aria-hidden="true">
                <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                  <rect x="2" y="7" width="20" height="10" rx="3" />
                  <circle cx="17.5" cy="12" r="1" fill="currentColor" stroke="none" />
                </svg>
                {(mode === 'available' || mode === 'updating') && <span className="upd-ico-dot" />}
              </div>
            )}
            <div style={{ minWidth: 0 }}>
              <div className="upd-title">{title}</div>
              <div className="upd-sub">{subtitle}</div>
            </div>
          </div>
          <button type="button" className="modal-close" onClick={onClose} aria-label={t.serviceModal.close}>
            ×
          </button>
        </div>

        <div className="upd-body">
          {/* Mode: Available */}
          {mode === 'available' && latest && (
            <>
              <div className="ver-compare">
                <div className="ver-pair mono">
                  <span className="v-chip">{currentTag}</span>
                  <span className="v-arrow">→</span>
                  <span className="v-chip target">{latest.tag}</span>
                </div>
                <a href={releaseUrl} target="_blank" rel="noreferrer" className="upd-gh-link">
                  {u.viewRelease}
                </a>
              </div>

              <div className="upd-notes-box">
                <div className="upd-notes-hdr">
                  <span>{u.whatsNew}</span>
                  <span className="mono">{latest.tag}</span>
                </div>
                <ul className="upd-notes-list">
                  {releaseNotes.map((line, i) => (
                    <li key={i}>{line}</li>
                  ))}
                </ul>
              </div>

              <button
                type="button"
                className="btn primary upd-mobile-cta"
                disabled={starting}
                onClick={() => onStartUpdate(latest.tag)}
              >
                {starting ? u.btnStarting : u.btnUpdateNow(latest.tag)}
              </button>

              <div className="upd-meta-note">
                <span>{u.safeHint}</span>
                <button type="button" className="upd-mini-link" onClick={() => setShowCli((s) => !s)}>
                  {u.cliToggle}
                </button>
              </div>

              {showCli && (
                <div className="upd-cli-box">
                  <code className="mono">$ mhm update</code>
                  <button type="button" className="btn link" onClick={() => void copyCli()}>
                    {copiedCli ? u.copied : u.copy}
                  </button>
                </div>
              )}
            </>
          )}

          {/* Mode: Updating / Completed */}
          {(mode === 'updating' || mode === 'completed') && (
            <>
              <div className="upd-prog-card">
                <div className="upd-prog-top">
                  <span>{mode === 'completed' ? u.titleDone : u.steps[Math.min(stepIdx, u.steps.length - 1)]}</span>
                  <span className={`mono tnum ${mode === 'completed' ? 'is-done' : 'is-run'}`}>{progress}%</span>
                </div>
                <div className="upd-prog-bar">
                  <div
                    className={`upd-prog-fill ${mode === 'completed' ? 'done' : ''}`}
                    style={{ width: `${Math.max(5, Math.min(100, progress))}%` }}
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
                              <svg width="9" height="9" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="2.1" strokeLinecap="round" strokeLinejoin="round">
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

              {mode === 'completed' && (
                <div className="upd-done-banner">
                  <strong>{u.doneMsg(targetTag || latest?.tag || currentTag)}</strong>
                  <button type="button" className="btn" onClick={onReloadNow}>
                    {u.btnRefreshNow}
                  </button>
                </div>
              )}
            </>
          )}

          {/* Mode: Automatically Recovered / Failed */}
          {(mode === 'recovered' || mode === 'failed') && (
            <>
              <div className="upd-err-banner">
                <div className="upd-err-title">
                  {mode === 'recovered' ? u.recoveredTitle(currentVer) : u.failedTitle}
                </div>
                <div className="upd-err-desc">
                  {mode === 'recovered' ? u.recoveredDesc : job?.error || job?.message}
                </div>
                {(job?.error || lastLog) && (
                  <div className="upd-err-log mono">{job?.error || lastLog}</div>
                )}
              </div>

              {latest && (
                <button
                  type="button"
                  className="btn primary upd-mobile-cta"
                  disabled={starting}
                  onClick={() => onStartUpdate(latest.tag)}
                >
                  {starting ? u.btnStarting : u.btnRetry}
                </button>
              )}
            </>
          )}

          {/* Mode: Latest / Up to Date */}
          {mode === 'latest' && (
            <>
              <div className="ver-compare">
                <div className="ver-pair mono">
                  <span className="v-chip ok">
                    {currentTag} · {u.upToDate}
                  </span>
                </div>
                <a href={releaseUrl} target="_blank" rel="noreferrer" className="upd-gh-link">
                  {u.viewRelease}
                </a>
              </div>

              <div className="upd-notes-box">
                <div className="upd-notes-hdr">
                  <span>{u.whatsNew}</span>
                  <span className="mono">
                    {latest?.tag || currentTag}
                    {versionInfo?.current.commit &&
                    versionInfo.current.commit !== 'unknown' &&
                    (!latest || latest.tag === currentTag)
                      ? ` · ${versionInfo.current.commit}`
                      : ''}
                  </span>
                </div>
                <ul className="upd-notes-list">
                  {latestViewNotes.map((line, i) => (
                    <li key={i}>{line}</li>
                  ))}
                </ul>
              </div>
            </>
          )}
        </div>

        <div className="upd-foot">
          <span className="upd-checked">
            {mode === 'updating' ? u.subUpdating : mode === 'completed' ? `${currentTag} → ${targetTag}` : checkedLabel}
          </span>
          <div className="upd-foot-btns">
            {mode === 'available' && latest && (
              <>
                <button type="button" className="btn" disabled={checking} onClick={onRecheck}>
                  {checking ? u.checking : u.recheck}
                </button>
                <button
                  type="button"
                  className="btn primary upd-desktop-cta"
                  disabled={starting}
                  onClick={() => onStartUpdate(latest.tag)}
                >
                  {starting ? u.btnStarting : u.btnUpdateNow(latest.tag)}
                </button>
              </>
            )}

            {mode === 'updating' && (
              <button type="button" className="btn" onClick={onClose}>
                {u.btnBackground}
              </button>
            )}

            {mode === 'completed' && (
              <button type="button" className="btn primary" onClick={onReloadNow}>
                {u.btnRefreshNow}
              </button>
            )}

            {(mode === 'recovered' || mode === 'failed') && (
              <>
                <button type="button" className="btn" onClick={onRecheck} disabled={checking}>
                  {checking ? u.checking : u.recheck}
                </button>
                {latest && (
                  <button
                    type="button"
                    className="btn primary upd-desktop-cta"
                    disabled={starting}
                    onClick={() => onStartUpdate(latest.tag)}
                  >
                    {starting ? u.btnStarting : u.btnRetry}
                  </button>
                )}
              </>
            )}

            {mode === 'latest' && (
              <>
                <button type="button" className="btn" disabled={checking} onClick={onRecheck}>
                  {checking ? u.checking : u.recheck}
                </button>
                <button type="button" className="btn" onClick={onClose}>
                  {t.sidebar.done}
                </button>
              </>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
