import { useCallback, useRef } from 'react';
import { api, apiUrl } from '../../shared/api';
import { useAsyncResource } from '../../shared/hooks/useAsyncResource';
import { useEventSource } from '../../shared/hooks/useEventSource';
import type {
  NodesStreamPayload,
  OverviewPayload,
  ServiceStatus,
  TimeRange,
  VersionStreamPayload,
} from '../../shared/types';

const EMPTY_SERVICES: ServiceStatus[] = [];

interface UseOverviewStreamParams {
  selectedHost: string;
  range: TimeRange;
  onVersionEvent: (payload: VersionStreamPayload) => void;
  onNodesEvent: (payload: NodesStreamPayload) => void;
}

export function useOverviewStream({
  selectedHost,
  range,
  onVersionEvent,
  onNodesEvent,
}: UseOverviewStreamParams) {
  const onVersionEventRef = useRef(onVersionEvent);
  onVersionEventRef.current = onVersionEvent;
  const onNodesEventRef = useRef(onNodesEvent);
  onNodesEventRef.current = onNodesEvent;

  const {
    data: overview,
    loading,
    error,
    lastLoadedAt,
    reload,
    setData,
  } = useAsyncResource<OverviewPayload>(
    () => api.getOverview(selectedHost, range),
    [selectedHost, range],
    { enabled: Boolean(selectedHost), resetKey: selectedHost },
  );

  const streamUrl = selectedHost ? apiUrl('/api/stream', { host: selectedHost, range }) : null;

  const { reconnecting: streamReconnecting } = useEventSource(streamUrl, {
    enabled: Boolean(selectedHost),
    events: {
      overview: (raw) => {
        try {
          const parsed = JSON.parse(raw) as OverviewPayload;
          setData(parsed, { clearError: true });
        } catch {
          // ignore parse error
        }
      },
      version: (raw) => {
        try {
          const parsed = JSON.parse(raw) as VersionStreamPayload;
          onVersionEventRef.current(parsed);
        } catch {
          // ignore parse error
        }
      },
      nodes: (raw) => {
        try {
          const parsed = JSON.parse(raw) as NodesStreamPayload;
          onNodesEventRef.current(parsed);
        } catch {
          // ignore parse error
        }
      },
    },
  });

  const setServices = useCallback(
    (items: ServiceStatus[]) => {
      setData((prev) => (prev ? { ...prev, services: items } : prev));
    },
    [setData],
  );

  const retry = useCallback(() => {
    void reload();
  }, [reload]);

  const services = overview?.services ?? EMPTY_SERVICES;
  const checkedAt = services[0]?.checkedAt || 0;

  return {
    overview,
    services,
    checkedAt,
    lastLoadedAt,
    loading,
    error,
    streamReconnecting,
    setServices,
    retry,
  };
}
