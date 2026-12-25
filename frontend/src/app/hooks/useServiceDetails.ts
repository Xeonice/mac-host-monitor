import { useEffect, useState } from 'react';
import { api, errorText } from '../../shared/api';
import { useI18n } from '../../shared/i18n';
import type { ServiceStatus, TimeRange } from '../../shared/types';
import type { TabKey } from '../navigation';

interface UseServiceDetailsParams {
  tab: TabKey;
  selectedHost: string;
  services: ServiceStatus[];
  setServices: (items: ServiceStatus[]) => void;
  setCheckedAt: React.Dispatch<React.SetStateAction<number>>;
  onToast: (msg: string) => void;
}

export function useServiceDetails({
  tab,
  selectedHost,
  services,
  setServices,
  setCheckedAt,
  onToast,
}: UseServiceDetailsParams) {
  const { t } = useI18n();
  const [svcRange, setSvcRange] = useState<TimeRange>('24h');
  const [detailedServices, setDetailedServices] = useState<ServiceStatus[] | null>(null);
  const [refreshingSvc, setRefreshingSvc] = useState(false);

  const lastProbeCycleTs = services[0]?.checkedAt || 0;

  // Fetch detailed service buckets for the active time range when viewing Services tab
  useEffect(() => {
    if (tab !== 'services' || !selectedHost) return;
    let cancelled = false;
    void api
      .getServices(selectedHost, svcRange)
      .then((res) => {
        if (cancelled) return;
        setDetailedServices(res.services);
        if (res.checkedAt) {
          setCheckedAt((cur) => (res.checkedAt > cur ? res.checkedAt : cur));
        }
      })
      .catch(() => {
        // fallback to lightweight SSE services list
      });
    return () => {
      cancelled = true;
    };
  }, [tab, selectedHost, svcRange, lastProbeCycleTs, setCheckedAt]);

  const handleRefreshServices = async () => {
    setRefreshingSvc(true);
    try {
      const res = await api.refreshServices(selectedHost || undefined, svcRange);
      setServices(res.services);
      setDetailedServices(res.services);
      setCheckedAt(res.checkedAt);
      onToast(t.sidebar.toastRefreshed);
    } catch (err) {
      onToast(errorText(err));
    } finally {
      setRefreshingSvc(false);
    }
  };

  const handleServicesUpdated = (items: ServiceStatus[]) => {
    const filtered = selectedHost ? items.filter((s) => s.host === selectedHost) : items;
    setServices(filtered);
    setDetailedServices(filtered);
    setCheckedAt(Date.now());
  };

  return {
    svcRange,
    setSvcRange,
    displayedServices: detailedServices ?? services,
    refreshingSvc,
    handleRefreshServices,
    handleServicesUpdated,
  };
}
