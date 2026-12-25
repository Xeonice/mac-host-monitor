import React from 'react';
import { useI18n } from '../../shared/i18n';
import { formatCountdown } from '../../shared/lib/format';
import type { PairingTokenPayload } from '../../shared/types';
import { AsyncState } from '../../shared/ui/AsyncState';
import { ChevronDownIcon } from '../../shared/ui/icons';
import { useCopyFeedback } from '../../shared/ui/useCopyFeedback';

const INSTALL_SCRIPT_URL = 'https://hostmonitor.douglasdong.com/install.sh';

export interface EndpointOption {
  id: string;
  url: string;
  title: string;
  sub: string;
}

function compactEndpointLabel(urlStr: string): string {
  try {
    const u = new URL(urlStr);
    return u.port ? `${u.hostname}:${u.port}` : u.hostname;
  } catch {
    return urlStr.replace(/^https?:\/\//, '').replace(/\/+$/, '');
  }
}

interface PairingPanelProps {
  token: PairingTokenPayload | null;
  tokenError: string;
  issuing: boolean;
  nowMs: number;
  cmdMode: 'fresh' | 'join';
  cmdExpanded: boolean;
  activeHubUrl: string;
  endpointOptions: EndpointOption[];
  epOpen: boolean;
  sessionPaired: boolean;
  pairedNodeName?: string;
  onRegenCode: () => void;
  onChangeCmdMode: (mode: 'fresh' | 'join') => void;
  onToggleCmdExpanded: () => void;
  onToggleEpOpen: () => void;
  onSelectHubUrl: (url: string) => void;
  onViewNodes: () => void;
  onToast: (msg: string) => void;
}

export const PairingPanel: React.FC<PairingPanelProps> = ({
  token,
  tokenError,
  issuing,
  nowMs,
  cmdMode,
  cmdExpanded,
  activeHubUrl,
  endpointOptions,
  epOpen,
  sessionPaired,
  pairedNodeName,
  onRegenCode,
  onChangeCmdMode,
  onToggleCmdExpanded,
  onToggleEpOpen,
  onSelectHubUrl,
  onViewNodes,
  onToast,
}) => {
  const { t } = useI18n();
  const wz = t.wizard;
  const { copiedKey: copiedTarget, copy } = useCopyFeedback<'code' | 'cmd'>();

  const pairingCode = token?.code || 'MHM-····-····';
  const remainingMs = token ? Math.max(0, token.expiresAt - nowMs) : 0;
  const isExpired = Boolean(token && remainingMs === 0);
  const canCopyCode = Boolean(token && !isExpired);
  const canCopyCmd = Boolean(token && activeHubUrl && !isExpired);

  const pairCommand = activeHubUrl
    ? cmdMode === 'fresh'
      ? `curl -fsSL ${INSTALL_SCRIPT_URL} | bash -s -- --node --hub ${activeHubUrl} --token ${pairingCode}`
      : `mhm join --hub ${activeHubUrl} --token ${pairingCode}`
    : '';

  const copyText = async (text: string, target: 'code' | 'cmd') => {
    const ok = await copy(text, target);
    onToast(ok ? wz.toastCopied : wz.toastCopyFailed);
  };

  return (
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
              onClick={onRegenCode}
            >
              {wz.regenCode}
            </button>
          </div>
        </div>

        {tokenError && !token ? (
          <AsyncState compact error={tokenError} onRetry={onRegenCode} />
        ) : (
          <button
            type="button"
            className="nm-code-hero"
            disabled={!canCopyCode}
            onClick={() => token && void copyText(token.code, 'code')}
            title={wz.clickCopyCode}
          >
            <span className="nm-code-val mono tnum">{pairingCode}</span>
            <span className="nm-code-hint">
              {copiedTarget === 'code' ? wz.copied : wz.clickCopyCode}
            </span>
          </button>
        )}

        <div className="nm-pair-state">
          {sessionPaired ? (
            <div className="nm-paired-pill">
              <span className="sdot up" />
              <span>{wz.pairedSuccess(pairedNodeName || 'Mac')}</span>
              <button type="button" className="nm-link-btn" onClick={onViewNodes}>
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
              onClick={() => onChangeCmdMode('fresh')}
            >
              {wz.cmdFresh}
            </button>
            <button
              type="button"
              className={cmdMode === 'join' ? 'active' : ''}
              onClick={() => onChangeCmdMode('join')}
            >
              {wz.cmdJoin}
            </button>
          </div>
          {pairCommand && (
            <button type="button" className="nm-link-btn" onClick={onToggleCmdExpanded}>
              {cmdExpanded ? wz.collapse : wz.expand}
            </button>
          )}
        </div>
        {!activeHubUrl ? (
          <div className="nm-cmd-line" style={{ color: 'var(--w-text-3)' }}>
            {issuing ? wz.loadingGateway : wz.noGatewayUrl}
          </div>
        ) : cmdExpanded ? (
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
        disabled={!canCopyCmd}
        onClick={() => pairCommand && void copyText(pairCommand, 'cmd')}
      >
        {copiedTarget === 'cmd' ? wz.copiedCmd : wz.copyCmd}
      </button>

      {/* Quiet Footer with Upward Frosted Endpoint Popover */}
      <div className="nm-foot-row">
        <span className="nm-foot-hint">{wz.outboundHint}</span>
        {activeHubUrl && (
          <div className="nm-ep-wrap" onMouseDown={(e) => e.stopPropagation()}>
            <button type="button" className="nm-ep-btn mono" onClick={onToggleEpOpen}>
              <span>{compactEndpointLabel(activeHubUrl)}</span>
              <ChevronDownIcon size={10} strokeWidth={1.8} />
            </button>

            {epOpen && (
              <div className="nm-pop nm-ep-pop" role="menu">
                {endpointOptions.map((opt) => (
                  <button
                    key={opt.id}
                    type="button"
                    className={`nm-pop-item ${activeHubUrl === opt.url ? 'active' : ''}`}
                    onClick={() => onSelectHubUrl(opt.url)}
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
        )}
      </div>
    </div>
  );
};
