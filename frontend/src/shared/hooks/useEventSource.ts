import { useEffect, useRef, useState } from 'react';

export type EventSourceStatus = 'idle' | 'connecting' | 'open' | 'reconnecting';

interface UseEventSourceOptions {
  enabled?: boolean;
  reconnectDelayMs?: number;
  events: Record<string, (data: string) => void>;
}

export function useEventSource(
  url: string | null,
  { enabled = true, reconnectDelayMs = 5000, events }: UseEventSourceOptions,
) {
  const [status, setStatus] = useState<EventSourceStatus>(enabled && url ? 'connecting' : 'idle');
  const eventsRef = useRef(events);
  eventsRef.current = events;

  const eventNamesKey = Object.keys(events).sort().join('\0');

  useEffect(() => {
    if (!enabled || !url) {
      setStatus('idle');
      return;
    }

    let closed = false;
    let es: EventSource | null = null;
    let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
    const eventNames = eventNamesKey ? eventNamesKey.split('\0') : [];

    const clearReconnectTimer = () => {
      if (reconnectTimer !== null) {
        clearTimeout(reconnectTimer);
        reconnectTimer = null;
      }
    };

    const connect = (isReconnect: boolean) => {
      if (closed) return;
      clearReconnectTimer();
      setStatus(isReconnect ? 'reconnecting' : 'connecting');

      const source = new EventSource(url);
      es = source;

      source.onopen = () => {
        if (!closed && es === source) {
          setStatus('open');
        }
      };

      for (const name of eventNames) {
        source.addEventListener(name, (ev) => {
          if (closed || es !== source) return;
          setStatus('open');
          eventsRef.current[name]?.((ev as MessageEvent).data);
        });
      }

      source.onerror = () => {
        if (closed || es !== source) return;
        setStatus('reconnecting');
        // When server responds with 502/404/etc., browser transitions readyState to CLOSED and stops retrying.
        if (source.readyState === EventSource.CLOSED) {
          source.close();
          if (es === source) es = null;
          clearReconnectTimer();
          reconnectTimer = setTimeout(() => connect(true), reconnectDelayMs);
        }
      };
    };

    connect(false);

    return () => {
      closed = true;
      clearReconnectTimer();
      if (es) {
        es.close();
        es = null;
      }
    };
  }, [url, enabled, reconnectDelayMs, eventNamesKey]);

  return {
    status,
    connected: status === 'open',
    reconnecting: status === 'reconnecting',
  };
}
