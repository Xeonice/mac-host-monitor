import React, { useRef, useState } from 'react';
import { getDisplayUpdateProgress, type UpdateStatusSummary } from '../features/update/updateState';
import { LOCALE_OPTIONS, useI18n } from '../shared/i18n';
import { copyToClipboard } from '../shared/lib/clipboard';
import { formatMetric } from '../shared/lib/format';
import { isHostOnline } from '../shared/lib/host';
import { getFallbackAppVersionTag } from '../shared/lib/version';
import type { OverviewPayload } from '../shared/types';
import { BrandHostIcon, GlobeIcon, MoonIcon, SunIcon } from '../shared/ui/icons';
import { SegmentedControl } from '../shared/ui/SegmentedControl';
import { useDismiss } from '../shared/ui/useDismiss';
import { getHostCpuValue, getHostSubLabel } from './hostDisplay';
import { HostListSection, type HostListViewState } from './HostListState';
import { NAV_ITEMS, type ServiceBadgeState, type TabKey } from './navigation';

interface SidebarProps {
  hostList: HostListViewState;
  selectedHost: string;
  overview: OverviewPayload | null;
  tab: TabKey;
  serviceBadge: ServiceBadgeState;
  dark: boolean;
  endpointHost: string;
  updateStatus: UpdateStatusSummary;
  onSelectHost: (name: string) => void;
  onSelectTab: (tab: TabKey) => void;
  onOpenNodeWizard: () => void;
  onOpenUpdateModal: () => void;
  onToggleDark: () => void;
  onToast: (msg: string) => void;
}

export const Sidebar: React.FC<SidebarProps> = ({
  hostList,
  selectedHost,
  overview,
  tab,
  serviceBadge,
  dark,
  endpointHost,
  updateStatus,
  onSelectHost,
  onSelectTab,
  onOpenNodeWizard,
  onOpenUpdateModal,
  onToggleDark,
  onToast,
}) => {
  const { versionInfo, job: updateJob, reconnecting: updateReconnecting, isRunning: isUpdateRunning } = updateStatus;
  const { locale, setLocale, t } = useI18n();
  const [langPopOpen, setLangPopOpen] = useState(false);
  const langPopRef = useRef<HTMLDivElement | null>(null);

  useDismiss(langPopRef, () => setLangPopOpen(false), langPopOpen);

  return (
    <aside className="sidebar">
      <div>
        {/* Clean Apple-style Brand Header (no decorative traffic light dots) */}
        <div className="sb-brand">
          <div className="sb-brand-icon" aria-hidden="true">
            <BrandHostIcon size={14} strokeWidth={1.9} />
          </div>
          <span className="sb-brand-name">Host Monitor</span>
        </div>

        <div className="sb-section sb-sec-row">
          <span>{t.sidebar.managedHosts}</span>
          <button
            type="button"
            className="sb-add-btn"
            title={t.sidebar.addNodeTitle}
            onClick={onOpenNodeWizard}
          >
            {t.sidebar.addNode}
          </button>
        </div>

        <HostListSection
          hostList={hostList}
          renderHost={(h) => {
            const subLabel = getHostSubLabel(h, overview, t.wizard.offlineBadge);
            const cpuVal = getHostCpuValue(h, overview, selectedHost === h.name);
            return (
              <button
                key={h.id}
                className={`host-item ${(selectedHost || h.name) === h.name ? 'active' : ''}`}
                title={h.name}
                onClick={() => onSelectHost(h.name)}
              >
                <div className="host-main">
                  <span className="host-name-line">
                    <span className={`sdot ${isHostOnline(h) ? 'up' : 'off'}`} />
                    <span className="host-name-txt">{h.name}</span>
                  </span>
                  <span className="host-sub">{subLabel}</span>
                </div>
                {cpuVal !== null && (
                  <span className="tnum host-cpu-pct">{formatMetric(cpuVal, 0, '%')}</span>
                )}
              </button>
            );
          }}
        />

        <div className="sb-section">{t.sidebar.views}</div>
        {NAV_ITEMS.map((item) => {
          const Icon = item.icon;
          return (
            <button
              key={item.key}
              className={`nav-item ${tab === item.key ? 'active' : ''}`}
              onClick={() => onSelectTab(item.key)}
            >
              <span className="nav-left">
                <Icon size={15} strokeWidth={1.8} />
                {item.getLabel(t)}
              </span>
              {item.hasServiceBadge && serviceBadge.total > 0 && (
                <span className={`nav-badge ${serviceBadge.badgeCls}`}>
                  {serviceBadge.up}/{serviceBadge.total}
                </span>
              )}
            </button>
          );
        })}
      </div>

      <div className="sb-footer" ref={langPopRef}>
        {langPopOpen && (
          <div className="sb-pop" role="dialog" aria-label={t.sidebar.language}>
            <div className="sb-pop-sec">
              <span className="sb-pop-lbl">{t.sidebar.language}</span>
              <SegmentedControl
                value={locale}
                options={LOCALE_OPTIONS}
                onChange={setLocale}
                style={{ width: '100%' }}
                buttonStyle={{ flex: 1, padding: '3px 4px' }}
                role="group"
                ariaLabel={t.sidebar.language}
              />
            </div>
            <div className="sb-pop-div" />
            <button
              type="button"
              className="sb-pop-endpoint mono"
              title={t.sidebar.entryTooltip}
              onClick={() => {
                void copyToClipboard(endpointHost).then((ok) => {
                  if (ok) onToast(t.wizard.toastCopied);
                });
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
              onOpenUpdateModal();
            }}
          >
            {isUpdateRunning ? (
              <>
                <span className="upd-spin sm" />
                <span className="tnum">
                  {t.update.updatingPill(getDisplayUpdateProgress(updateJob, updateReconnecting))}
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
                <span>{versionInfo?.current.tag || getFallbackAppVersionTag()}</span>
              </>
            )}
          </button>

          <div className="sb-mini-actions">
            <button
              type="button"
              className="sb-ico-btn"
              title={dark ? t.sidebar.light : t.sidebar.dark}
              aria-label={dark ? t.sidebar.light : t.sidebar.dark}
              onClick={onToggleDark}
            >
              {dark ? <SunIcon size={14} strokeWidth={1.85} /> : <MoonIcon size={14} strokeWidth={1.85} />}
            </button>
            <button
              type="button"
              className={`sb-ico-btn ${langPopOpen ? 'open' : ''}`}
              title={`${t.sidebar.language} · ${endpointHost}`}
              aria-label={t.sidebar.language}
              aria-expanded={langPopOpen}
              onClick={() => setLangPopOpen((o) => !o)}
            >
              <GlobeIcon size={14} strokeWidth={1.85} />
            </button>
          </div>
        </div>
      </div>
    </aside>
  );
};
