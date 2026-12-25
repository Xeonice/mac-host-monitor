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
import { isHostOnline, isMacHost } from '../shared/lib/host';
import type { TimeRange } from '../shared/types';
import { AsyncState, OfflineHostNotice, StaleNotice } from '../shared/ui/AsyncState';
import { useHosts } from './hooks/useHosts';
import { useOverviewStream } from './hooks/useOverviewStream';
import { useServiceDetails } from './hooks/useServiceDetails';
import { useTheme } from './hooks/useTheme';
import { useToast } from './hooks/useToast';
import { getEndpointHost } from './hostDisplay';
import { MobileSheet } from './MobileSheet';
import { MobileTabBar } from './MobileTabBar';
import { MobileTopBar } from './MobileTopBar';
import { getServiceBadge, isTabKey, shouldResetLogService, type TabKey } from './navigation';
import { Sidebar } from './Sidebar';

export const App: React.FC = () => {
  const { t } = useI18n();
  const { dark, setDark, toggleDark } = useTheme();
  const { toast, showToast, dismissToast } = useToast();
  const {
    hosts,
    hostList,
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
  const {
    overview,
    services,
    checkedAt: overviewCheckedAt,
    lastLoadedAt: overviewLastLoadedAt,
    loading: overviewLoading,
    error: overviewError,
    streamReconnecting,
    setServices,
    retry: retryOverview,
  } = useOverviewStream({
    selectedHost,
    range,
    onVersionEvent: update.handleVersionStreamEvent,
    onNodesEvent: handleNodesEvent,
  });
  const {
    svcRange,
    setSvcRange,
    displayedServices,
    checkedAt: servicesCheckedAt,
    hasLoadedServices,
    intervalSeconds,
    configIssues,
    servicesLoading,
    servicesError,
    servicesLastLoadedAt,
    refreshingSvc,
    handleRefreshServices,
    handleServicesUpdated,
    retryServices,
  } = useServiceDetails({
    tab,
    selectedHost,
    overviewLoaded: overview !== null,
    overviewLastLoadedAt,
    overviewCheckedAt,
    services,
    setServices,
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

  const activeHostObj = hosts.find((h) => h.name === selectedHost) || hosts[0];
  const activeHostOffline = Boolean(activeHostObj && !isHostOnline(activeHostObj));
  const activeHostIsMac = isMacHost(activeHostObj);
  const serviceBadge = getServiceBadge(services, activeHostOffline);
  const endpointHost = getEndpointHost(overview);
  const needsHost = tab === 'perf' || tab === 'services' || tab === 'containers';
  const updateStatus = {
    versionInfo: update.versionInfo,
    job: update.updateJob,
    reconnecting: update.updateReconnecting,
    isRunning: update.isUpdateRunning,
  };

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
        hostList={hostList}
        selectedHost={selectedHost}
        overview={overview}
        tab={tab}
        serviceBadge={serviceBadge}
        dark={dark}
        endpointHost={endpointHost}
        updateStatus={updateStatus}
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
          {needsHost && !selectedHost ? (
            <AsyncState
              card
              loading={hostList.loading}
              error={hostList.error}
              empty={!hostList.loading && !hostList.error}
              loadingText={t.common.loadingHosts}
              emptyText={t.common.noHosts}
              onRetry={hostList.retry}
            />
          ) : (
            <>
              {needsHost && activeHostOffline && (
                <OfflineHostNotice lastSeenAt={activeHostObj?.lastSeenAt} />
              )}

              {tab === 'perf' &&
                (overview ? (
                  <>
                    {overviewError && (
                      <StaleNotice
                        error={overviewError}
                        lastLoadedAt={overviewLastLoadedAt}
                        onRetry={retryOverview}
                      />
                    )}
                    <PerfView
                      data={overview}
                      range={range}
                      onRangeChange={setRange}
                      onGoServices={() => setTab('services')}
                      endpointHost={endpointHost}
                      hostOffline={activeHostOffline}
                      isMac={activeHostIsMac}
                      streamDisconnected={Boolean(overviewError || streamReconnecting)}
                      onToast={showToast}
                    />
                  </>
                ) : (
                  <AsyncState
                    card
                    loading={overviewLoading}
                    error={overviewError}
                    loadingText={t.sidebar.connectingStream}
                    onRetry={retryOverview}
                  />
                ))}

              {tab === 'services' && (
                <ServicesView
                  services={displayedServices}
                  hasLoaded={hasLoadedServices}
                  loading={servicesLoading}
                  error={servicesError}
                  lastLoadedAt={servicesLastLoadedAt}
                  intervalSeconds={intervalSeconds}
                  configIssues={configIssues}
                  hosts={hosts}
                  hostName={selectedHost}
                  hostOffline={activeHostOffline}
                  range={svcRange}
                  onRangeChange={setSvcRange}
                  checkedAt={servicesCheckedAt}
                  refreshing={refreshingSvc}
                  onRefresh={() => void handleRefreshServices()}
                  onRetry={retryServices}
                  onServicesUpdated={handleServicesUpdated}
                  onJumpLogs={jumpToLogs}
                  onToast={showToast}
                />
              )}

              {tab === 'containers' && <ContainersView host={selectedHost} onJumpLogs={jumpToLogs} />}
            </>
          )}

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
          hostList={hostList}
          selectedHost={selectedHost}
          overview={overview}
          dark={dark}
          endpointHost={endpointHost}
          updateStatus={updateStatus}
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
      {toast && (
        <div className="toast" role="status" aria-live="polite" onClick={dismissToast}>
          {toast}
        </div>
      )}
    </div>
  );
};
