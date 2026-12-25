import React, { useEffect, useRef, useState } from 'react';
import { AlertsView } from '../features/alerts/AlertsView';
import { ContainersView } from '../features/containers/ContainersView';
import { LogsView } from '../features/logs/LogsView';
import { NodeWizardModal } from '../features/nodes/NodeWizardModal';
import { PerfView } from '../features/perf/PerfView';
import { ServicesView } from '../features/services/ServicesView';
import { UpdateModal } from '../features/update/UpdateModal';
import { useUpdateFlow } from '../features/update/useUpdateFlow';
import { useI18n } from '../shared/i18n';
import type { TimeRange } from '../shared/types';
import { useHosts } from './hooks/useHosts';
import { useOverviewStream } from './hooks/useOverviewStream';
import { useServiceDetails } from './hooks/useServiceDetails';
import { useTheme } from './hooks/useTheme';
import { useToast } from './hooks/useToast';
import { getEndpointHost, resolveHostItems } from './hostDisplay';
import { MobileSheet } from './MobileSheet';
import { MobileTabBar } from './MobileTabBar';
import { MobileTopBar } from './MobileTopBar';
import { getServiceBadge, isTabKey, shouldResetLogService, type TabKey } from './navigation';
import { Sidebar } from './Sidebar';

export const App: React.FC = () => {
  const { t } = useI18n();
  const { dark, setDark, toggleDark } = useTheme();
  const { toast, showToast } = useToast();
  const {
    hosts,
    selectedHost,
    setSelectedHost,
    latestPairedNotice,
    refreshHosts,
    handleNodesEvent,
  } = useHosts();

  const [tab, setTab] = useState<TabKey>(() => {
    const param = new URLSearchParams(window.location.search).get('tab');
    return isTabKey(param) ? param : 'perf';
  });
  const [range, setRange] = useState<TimeRange>('1h');
  const [logTargetService, setLogTargetService] = useState('all');
  const [showNodeWizard, setShowNodeWizard] = useState(false);
  const [mobileSheet, setMobileSheet] = useState<'host' | 'more' | null>(null);
  const mainRef = useRef<HTMLElement | null>(null);

  const update = useUpdateFlow({ onToast: showToast });
  const { overview, services, setServices, checkedAt, setCheckedAt } = useOverviewStream({
    selectedHost,
    range,
    onVersionEvent: update.handleVersionStreamEvent,
    onNodesEvent: handleNodesEvent,
  });
  const {
    svcRange,
    setSvcRange,
    displayedServices,
    refreshingSvc,
    handleRefreshServices,
    handleServicesUpdated,
  } = useServiceDetails({
    tab,
    selectedHost,
    services,
    setServices,
    setCheckedAt,
    onToast: showToast,
  });

  useEffect(() => {
    mainRef.current?.scrollTo({ top: 0 });
  }, [tab]);

  const handleSelectTab = (nextTab: TabKey) => {
    if (shouldResetLogService(nextTab)) setLogTargetService('all');
    setTab(nextTab);
  };

  const jumpToLogs = (svc: string) => {
    setLogTargetService(svc || 'all');
    setTab('logs');
  };

  const serviceBadge = getServiceBadge(services);
  const hostItems = resolveHostItems(hosts, overview);
  const activeHostObj = hostItems.find((h) => h.name === selectedHost) || hostItems[0];
  const endpointHost = getEndpointHost(overview);

  return (
    <div className="app-layout">
      <MobileTopBar
        activeHost={activeHostObj}
        overview={overview}
        dark={dark}
        hasUpdateIndicator={Boolean(update.versionInfo?.updateAvailable || update.isUpdateRunning)}
        onOpenHostSheet={() => setMobileSheet('host')}
        onToggleDark={toggleDark}
        onOpenMoreSheet={() => setMobileSheet('more')}
      />

      <Sidebar
        hostItems={hostItems}
        selectedHost={selectedHost}
        overview={overview}
        tab={tab}
        serviceBadge={serviceBadge}
        dark={dark}
        endpointHost={endpointHost}
        versionInfo={update.versionInfo}
        updateJob={update.updateJob}
        updateReconnecting={update.updateReconnecting}
        isUpdateRunning={update.isUpdateRunning}
        onSelectHost={setSelectedHost}
        onSelectTab={handleSelectTab}
        onOpenNodeWizard={() => setShowNodeWizard(true)}
        onOpenUpdateModal={() => {
          update.setUpdateFromMobilePrefs(false);
          update.setShowUpdateModal(true);
        }}
        onToggleDark={toggleDark}
        onToast={showToast}
      />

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
              services={displayedServices}
              hosts={hosts}
              hostName={selectedHost}
              range={svcRange}
              onRangeChange={setSvcRange}
              checkedAt={checkedAt}
              refreshing={refreshingSvc}
              onRefresh={() => void handleRefreshServices()}
              onServicesUpdated={handleServicesUpdated}
              onJumpLogs={jumpToLogs}
              onToast={showToast}
            />
          )}

          {tab === 'containers' && <ContainersView host={selectedHost} onJumpLogs={jumpToLogs} />}

          {tab === 'logs' && (
            <LogsView initialService={logTargetService} selectedHost={selectedHost} managedHosts={hosts} />
          )}

          {tab === 'alerts' && <AlertsView onToast={showToast} />}
        </div>
      </main>

      <MobileTabBar tab={tab} serviceBadge={serviceBadge} onSelectTab={handleSelectTab} />

      {mobileSheet && (
        <MobileSheet
          mode={mobileSheet}
          hostItems={hostItems}
          selectedHost={selectedHost}
          overview={overview}
          dark={dark}
          endpointHost={endpointHost}
          versionInfo={update.versionInfo}
          updateJob={update.updateJob}
          updateReconnecting={update.updateReconnecting}
          isUpdateRunning={update.isUpdateRunning}
          onSelectHost={setSelectedHost}
          onSetDark={setDark}
          onOpenNodeWizard={() => setShowNodeWizard(true)}
          onOpenUpdateModal={() => {
            update.setUpdateFromMobilePrefs(true);
            update.setShowUpdateModal(true);
          }}
          onClose={() => setMobileSheet(null)}
        />
      )}

      {showNodeWizard && (
        <NodeWizardModal
          hosts={hosts}
          latestVersion={update.versionInfo?.latest?.tag || update.versionInfo?.current?.tag || null}
          pairedNotice={latestPairedNotice}
          onHostsChanged={refreshHosts}
          onOpenHubUpdate={() => {
            setShowNodeWizard(false);
            update.setShowUpdateModal(true);
          }}
          onSelectHost={(name) => {
            setSelectedHost(name);
            setShowNodeWizard(false);
          }}
          onClose={() => setShowNodeWizard(false)}
          onToast={showToast}
        />
      )}

      {update.showUpdateModal && (
        <UpdateModal
          versionInfo={update.versionInfo}
          job={update.updateJob}
          reconnecting={update.updateReconnecting}
          reloading={update.updateReloading}
          starting={update.startingUpdate}
          checking={update.checkingUpdate}
          fromMobilePrefs={update.updateFromMobilePrefs}
          onStartUpdate={(tag) => void update.handleStartUpdate(tag)}
          onRecheck={() => void update.handleRecheckUpdate()}
          onReloadNow={() => window.location.reload()}
          onBack={
            update.updateFromMobilePrefs
              ? () => {
                  update.setShowUpdateModal(false);
                  setMobileSheet('more');
                }
              : undefined
          }
          onClose={() => update.setShowUpdateModal(false)}
          onToast={showToast}
        />
      )}

      {update.updateReloading && (
        <div className="upd-reload-curtain" role="status" aria-live="polite">
          <span className="upd-spin lg" />
          <span>
            {t.update.reloading(
              update.reloadingTag || update.updateJob?.targetTag || update.versionInfo?.latest?.tag || '',
            )}
          </span>
        </div>
      )}
      {toast && <div className="toast">{toast}</div>}
    </div>
  );
};
