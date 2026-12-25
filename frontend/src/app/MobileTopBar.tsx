import React from 'react';
import { useI18n } from '../shared/i18n';
import { formatMetric } from '../shared/lib/format';
import { isHostOnline } from '../shared/lib/host';
import type { HostSummary, OverviewPayload } from '../shared/types';
import { ChevronDownIcon, MoonIcon, MoreDotsIcon, SunIcon } from '../shared/ui/icons';

interface MobileTopBarProps {
  activeHost?: HostSummary;
  overview: OverviewPayload | null;
  dark: boolean;
  hasUpdateIndicator: boolean;
  onOpenHostSheet: () => void;
  onToggleDark: () => void;
  onOpenMoreSheet: () => void;
}

export const MobileTopBar: React.FC<MobileTopBarProps> = ({
  activeHost,
  overview,
  dark,
  hasUpdateIndicator,
  onOpenHostSheet,
  onToggleDark,
  onOpenMoreSheet,
}) => {
  const { t } = useI18n();

  return (
    <header className="m-topbar">
      <button
        type="button"
        className="m-host-btn"
        onClick={onOpenHostSheet}
        aria-label={t.sidebar.switchHost}
      >
        <span className={`sdot ${isHostOnline(activeHost) ? 'up' : 'off'}`} />
        <span className="m-host-name">{activeHost?.name || 'Host Monitor'}</span>
        {overview && (
          <span className="m-host-cpu tnum">{formatMetric(overview.cpu.pct, 0, '%')}</span>
        )}
        <ChevronDownIcon size={10} strokeWidth={1.8} aria-hidden="true" />
      </button>

      <div className="m-top-actions">
        <button
          type="button"
          className="m-ico-btn"
          aria-label={dark ? t.sidebar.light : t.sidebar.dark}
          onClick={onToggleDark}
        >
          {dark ? <SunIcon size={14} strokeWidth={1.9} /> : <MoonIcon size={14} strokeWidth={1.9} />}
        </button>
        <button
          type="button"
          className={`m-ico-btn ${hasUpdateIndicator ? 'has-upd' : ''}`}
          aria-label={t.sidebar.preferences}
          onClick={onOpenMoreSheet}
        >
          <MoreDotsIcon size={15} dotRadius={1.8} aria-hidden="true" />
          {hasUpdateIndicator && <span className="m-upd-dot" />}
        </button>
      </div>
    </header>
  );
};
