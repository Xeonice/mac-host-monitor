import React from 'react';
import { getDisplayUpdateProgress, type UpdateStatusSummary } from '../features/update/updateState';
import { LOCALE_OPTIONS, useI18n } from '../shared/i18n';
import { formatMetric } from '../shared/lib/format';
import { isHostOnline } from '../shared/lib/host';
import type { OverviewPayload } from '../shared/types';
import { createBackdropCloseHandler } from '../shared/ui/Modal';
import { SegmentedControl } from '../shared/ui/SegmentedControl';
import { ChevronRightIcon } from '../shared/ui/icons';
import { getHostCpuValue, getHostSubLabel } from './hostDisplay';
import { HostListSection, type HostListViewState } from './HostListState';

interface MobileSheetProps {
  mode: 'host' | 'more';
  hostList: HostListViewState;
  selectedHost: string;
  overview: OverviewPayload | null;
  dark: boolean;
  endpointHost: string;
  updateStatus: UpdateStatusSummary;
  onSelectHost: (name: string) => void;
  onSetDark: (dark: boolean) => void;
  onOpenNodeWizard: () => void;
  onOpenUpdateModal: () => void;
  onClose: () => void;
}

export const MobileSheet: React.FC<MobileSheetProps> = ({
  mode,
  hostList,
  selectedHost,
  overview,
  dark,
  endpointHost,
  updateStatus,
  onSelectHost,
  onSetDark,
  onOpenNodeWizard,
  onOpenUpdateModal,
  onClose,
}) => {
  const { versionInfo, job: updateJob, reconnecting: updateReconnecting, isRunning: isUpdateRunning } = updateStatus;
  const { locale, setLocale, t } = useI18n();

  return (
    <div className="m-sheet-bg" onClick={createBackdropCloseHandler(onClose)}>
      <div className="m-sheet" role="dialog" aria-modal="true">
        <div className="m-sheet-handle" />
        {mode === 'host' ? (
          <>
            <div className="m-sheet-hdr">
              <span>{t.sidebar.switchHost}</span>
              <button
                type="button"
                className="btn link"
                onClick={() => {
                  onClose();
                  onOpenNodeWizard();
                }}
              >
                {t.sidebar.addNode}
              </button>
            </div>
            <HostListSection
              hostList={hostList}
              renderHost={(h) => {
                const isSelected = (selectedHost || h.name) === h.name;
                const subLabel = getHostSubLabel(h, overview, t.wizard.offlineBadge, {
                  includeOsVersion: true,
                });
                const cpuVal = getHostCpuValue(h, overview, isSelected);
                return (
                  <button
                    key={h.id}
                    type="button"
                    className={`m-sheet-row ${isSelected ? 'active' : ''}`}
                    onClick={() => {
                      onSelectHost(h.name);
                      onClose();
                    }}
                  >
                    <div>
                      <div className="m-sheet-host-name">
                        <span className={`sdot ${isHostOnline(h) ? 'up' : 'off'}`} />
                        {h.name}
                      </div>
                      <div className="m-sheet-sub">{subLabel}</div>
                    </div>
                    {cpuVal !== null && (
                      <span className="tnum m-sheet-pct">{formatMetric(cpuVal, 0, '%')}</span>
                    )}
                  </button>
                );
              }}
            />
          </>
        ) : (
          <>
            <div className="m-sheet-hdr">
              <span>{t.sidebar.preferences}</span>
              <button type="button" className="btn link" onClick={onClose}>
                {t.sidebar.done}
              </button>
            </div>
            <div className="m-sheet-pref">
              <span>{t.sidebar.appearance}</span>
              <SegmentedControl
                value={dark ? 'dark' : 'light'}
                options={[
                  { value: 'light', label: t.sidebar.light },
                  { value: 'dark', label: t.sidebar.dark },
                ]}
                onChange={(v) => onSetDark(v === 'dark')}
              />
            </div>
            <div className="m-sheet-pref">
              <span>{t.sidebar.language}</span>
              <SegmentedControl value={locale} options={LOCALE_OPTIONS} onChange={setLocale} />
            </div>
            {versionInfo && (
              <button
                type="button"
                className={`m-sheet-pref clickable ${versionInfo.updateAvailable || isUpdateRunning ? 'has-update' : ''}`}
                onClick={() => {
                  onClose();
                  onOpenUpdateModal();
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
                      {t.update.updatingPill(getDisplayUpdateProgress(updateJob, updateReconnecting))}
                    </span>
                  ) : versionInfo.updateAvailable && versionInfo.latest ? (
                    <span className="m-upd-pill">{t.update.updatePill(versionInfo.latest.tag)}</span>
                  ) : null}
                  <ChevronRightIcon size={11} strokeWidth={1.8} style={{ color: 'var(--w-text-3)' }} />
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
  );
};
