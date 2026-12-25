import { useCallback, useState } from 'react';
import { api, errorText } from '../../shared/api';
import { useAsyncResource } from '../../shared/hooks/useAsyncResource';
import { useI18n } from '../../shared/i18n';
import type { ServiceConfigIssue, ServicesResponse, ServiceStatus, TimeRange } from '../../shared/types';
import type { TabKey } from '../navigation';

const EMPTY_CONFIG_ISSUES: ServiceConfigIssue[] = [];

interface UseServiceDetailsParams {
  tab: TabKey;
  selectedHost: string;
  overviewLoaded: boolean;
  overviewLastLoadedAt: number;
  overviewCheckedAt: number;
  services: ServiceStatus[];
  setServices: (items: ServiceStatus[]) => void;
  onToast: (msg: string) => void;
}

export function useServiceDetails({
  tab,
  selectedHost,
  overviewLoaded,
  overviewLastLoadedAt,
  overviewCheckedAt,
  services,
  setServices,
  onToast,
}: UseServiceDetailsParams) {
  const { t } = useI18n();
  const [svcRange, setSvcRange] = useState<TimeRange>('24h');
  const [refreshingSvc, setRefreshingSvc] = useState(false);

  const lastProbeCycleTs = services[0]?.checkedAt || 0;

  const {
    data: detail,
    loading: detailLoading,
    error,
    lastLoadedAt: detailLastLoadedAt,
    reload,
    setData: setDetail,
  } = useAsyncResource<ServicesResponse>(
    () => api.getServices(selectedHost, svcRange),
    [selectedHost, svcRange, lastProbeCycleTs],
    { enabled: tab === 'services' && Boolean(selectedHost), resetKey: selectedHost },
  );

  const handleRefreshServices = async () => {
    setRefreshingSvc(true);
    try {
      const res = await api.refreshServices(selectedHost || undefined, svcRange);
      setServices(res.services);
      setDetail(res, { clearError: true });
      onToast(t.sidebar.toastRefreshed);
    } catch (err) {
      onToast(errorText(err));
    } finally {
      setRefreshingSvc(false);
    }
  };

  const handleServicesUpdated = useCallback(
    (items: ServiceStatus[]) => {
      const filtered = selectedHost ? items.filter((s) => s.host === selectedHost) : items;
      setServices(filtered);
      setDetail(
        (prev) => ({
          checkedAt: Date.now(),
          range: svcRange,
          intervalSeconds: prev?.intervalSeconds ?? null,
          configIssues: prev?.configIssues ?? [],
          services: filtered,
        }),
        { clearError: true },
      );
    },
    [selectedHost, svcRange, setDetail, setServices],
  );

  const retryServices = useCallback(() => {
    void reload();
  }, [reload]);

  const displayedServices = detail?.services ?? services;
  const hasLoadedServices = detail !== null || overviewLoaded;
  const checkedAt = Math.max(detail?.checkedAt ?? 0, overviewCheckedAt);
  const effectiveLastLoadedAt =
    detailLastLoadedAt || overviewLastLoadedAt || (displayedServices[0]?.checkedAt ?? 0);

  return {
    svcRange,
    setSvcRange,
    displayedServices,
    checkedAt,
    hasLoadedServices,
    intervalSeconds: detail?.intervalSeconds ?? null,
    configIssues: detail?.configIssues ?? EMPTY_CONFIG_ISSUES,
    servicesLoading: Boolean(selectedHost) && !hasLoadedServices && detailLoading,
    servicesError: error,
    servicesLastLoadedAt: effectiveLastLoadedAt,
    refreshingSvc,
    handleRefreshServices,
    handleServicesUpdated,
    retryServices,
  };
}
