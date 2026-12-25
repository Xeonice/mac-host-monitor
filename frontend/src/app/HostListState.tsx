import React from 'react';
import { useI18n } from '../shared/i18n';
import type { HostSummary } from '../shared/types';
import { AsyncState, StaleNotice } from '../shared/ui/AsyncState';

export interface HostListViewState {
  hosts: HostSummary[];
  loading: boolean;
  error: string;
  lastLoadedAt: number;
  retry: () => void;
}

interface HostListSectionProps {
  hostList: HostListViewState;
  renderHost: (h: HostSummary) => React.ReactNode;
}

export const HostListSection: React.FC<HostListSectionProps> = ({ hostList, renderHost }) => {
  const { t } = useI18n();
  const { hosts, loading, error, lastLoadedAt, retry } = hostList;

  if (hosts.length === 0) {
    return (
      <AsyncState
        compact
        loading={loading}
        error={error}
        empty={!loading && !error}
        loadingText={t.common.loadingHosts}
        emptyText={t.common.noHosts}
        onRetry={retry}
      />
    );
  }

  return (
    <>
      {error && (
        <StaleNotice compact error={error} lastLoadedAt={lastLoadedAt} onRetry={retry} />
      )}
      {hosts.map(renderHost)}
    </>
  );
};
