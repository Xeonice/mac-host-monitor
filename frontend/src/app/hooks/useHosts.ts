import { useCallback, useEffect, useMemo, useState } from 'react';
import { api } from '../../shared/api';
import { useAsyncResource } from '../../shared/hooks/useAsyncResource';
import type { HostSummary, NodesStreamPayload } from '../../shared/types';
import { pickSelectedHost } from '../hostDisplay';
import type { HostListViewState } from '../HostListState';

export interface PairedNotice {
  nodeId?: string;
  nodeName?: string;
  ts: number;
}

const EMPTY_HOSTS: HostSummary[] = [];

export function useHosts() {
  const { data, loading, error, lastLoadedAt, reload, setData } = useAsyncResource<HostSummary[]>(
    () => api.getHosts().then((r) => r.hosts),
    [],
  );

  const hosts = data ?? EMPTY_HOSTS;
  const [selectedHost, setSelectedHost] = useState('');
  const [latestPairedNotice, setLatestPairedNotice] = useState<PairedNotice | null>(null);

  useEffect(() => {
    if (data && data.length > 0) {
      setSelectedHost((cur) => pickSelectedHost(data, cur));
    }
  }, [data]);

  const refreshHosts = useCallback(() => {
    void reload();
  }, [reload]);

  const handleNodesEvent = useCallback(
    (parsed: NodesStreamPayload) => {
      if (Array.isArray(parsed.hosts) && parsed.hosts.length > 0) {
        setData(parsed.hosts, { clearError: true });
      }
      if (parsed.event === 'paired') {
        setLatestPairedNotice({
          nodeId: parsed.nodeId,
          nodeName: parsed.nodeName,
          ts: Date.now(),
        });
      }
    },
    [setData],
  );

  const hostList = useMemo<HostListViewState>(
    () => ({
      hosts,
      loading,
      error,
      lastLoadedAt,
      retry: refreshHosts,
    }),
    [hosts, loading, error, lastLoadedAt, refreshHosts],
  );

  return {
    hosts,
    hostList,
    selectedHost,
    setSelectedHost,
    latestPairedNotice,
    refreshHosts,
    handleNodesEvent,
  };
}
