import { useEffect, useRef, useState } from 'react';
import { api, apiUrl } from '../../shared/api';
import type {
  NodesStreamPayload,
  OverviewPayload,
  ServiceStatus,
  TimeRange,
  VersionStreamPayload,
} from '../../shared/types';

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
  const [overview, setOverview] = useState<OverviewPayload | null>(null);
  const [services, setServices] = useState<ServiceStatus[]>([]);
  const [checkedAt, setCheckedAt] = useState(0);

  const onVersionEventRef = useRef(onVersionEvent);
  onVersionEventRef.current = onVersionEvent;
  const onNodesEventRef = useRef(onNodesEvent);
  onNodesEventRef.current = onNodesEvent;

  // Live SSE stream for overview metrics + real-time version / backend-upgrade push
  useEffect(() => {
    if (!selectedHost) return;
    void api.getOverview(selectedHost, range).then((ov) => {
      setOverview(ov);
      setServices(ov.services);
    });
    const es = new EventSource(apiUrl('/api/stream', { host: selectedHost, range }));
    es.addEventListener('overview', (ev) => {
      try {
        const parsed = JSON.parse((ev as MessageEvent).data) as OverviewPayload;
        setOverview(parsed);
        setServices(parsed.services);
        if (parsed.services.length) {
          setCheckedAt(parsed.services[0].checkedAt || Date.now());
        }
      } catch {
        // ignore parse error
      }
    });
    es.addEventListener('version', (ev) => {
      try {
        const parsed = JSON.parse((ev as MessageEvent).data) as VersionStreamPayload;
        onVersionEventRef.current(parsed);
      } catch {
        // ignore parse error
      }
    });
    es.addEventListener('nodes', (ev) => {
      try {
        const parsed = JSON.parse((ev as MessageEvent).data) as NodesStreamPayload;
        onNodesEventRef.current(parsed);
      } catch {
        // ignore parse error
      }
    });
    return () => es.close();
  }, [selectedHost, range]);

  return {
    overview,
    services,
    setServices,
    checkedAt,
    setCheckedAt,
  };
}
