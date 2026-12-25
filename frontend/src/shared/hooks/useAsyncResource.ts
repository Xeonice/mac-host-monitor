import { useCallback, useEffect, useRef, useState } from 'react';
import { errorText } from '../api';

export interface UseAsyncResourceOptions {
  enabled?: boolean;
  /** Changing this key clears previous data immediately (e.g. switching host or filter). */
  resetKey?: string;
  pollIntervalMs?: number;
}

interface ResourceSnapshot<T> {
  key: string;
  data: T | null;
  error: string;
  lastLoadedAt: number;
  fetching: boolean;
}

export interface SetDataOptions {
  clearError?: boolean;
  loadedAt?: number;
}

export function useAsyncResource<T>(
  fetcher: () => Promise<T>,
  deps: readonly unknown[],
  options: UseAsyncResourceOptions = {},
) {
  const { enabled = true, resetKey = '', pollIntervalMs } = options;

  const [state, setState] = useState<ResourceSnapshot<T>>({
    key: resetKey,
    data: null,
    error: '',
    lastLoadedAt: 0,
    fetching: false,
  });

  const fetcherRef = useRef(fetcher);
  fetcherRef.current = fetcher;
  const resetKeyRef = useRef(resetKey);
  resetKeyRef.current = resetKey;
  const stateRef = useRef(state);
  stateRef.current = state;

  const seqRef = useRef(0);
  const inFlightRef = useRef(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      seqRef.current += 1;
      inFlightRef.current = false;
    };
  }, []);

  const runFetch = useCallback(async (mode: 'auto' | 'manual' | 'poll' = 'manual'): Promise<T | null> => {
    if (mode === 'poll' && inFlightRef.current) return null;

    const seq = ++seqRef.current;
    const keyAtStart = resetKeyRef.current;
    inFlightRef.current = true;

    const cur = stateRef.current;
    const isSameKey = cur.key === keyAtStart;
    const hasExistingData = isSameKey && cur.data !== null;
    const hasExistingError = isSameKey && Boolean(cur.error);

    if (!hasExistingData) {
      if (mode !== 'manual' && hasExistingError) {
        // Keep previous error visible during polling/auto-retry so UI never flashes back to loading
        setState((prev) => (prev.key === keyAtStart ? { ...prev, fetching: true } : prev));
      } else {
        setState({
          key: keyAtStart,
          data: null,
          error: '',
          lastLoadedAt: 0,
          fetching: true,
        });
      }
    } else {
      // Keep existing data and any visible error until request finishes (no banner flicker)
      setState((prev) => (prev.key === keyAtStart ? { ...prev, fetching: true } : prev));
    }

    try {
      const result = await fetcherRef.current();
      if (!mountedRef.current || seq !== seqRef.current || keyAtStart !== resetKeyRef.current) {
        return null;
      }
      setState({
        key: keyAtStart,
        data: result,
        error: '',
        lastLoadedAt: Date.now(),
        fetching: false,
      });
      return result;
    } catch (err) {
      if (!mountedRef.current || seq !== seqRef.current || keyAtStart !== resetKeyRef.current) {
        return null;
      }
      const msg = errorText(err);
      setState((prev) =>
        prev.key === keyAtStart
          ? { ...prev, error: msg, fetching: false }
          : { key: keyAtStart, data: null, error: msg, lastLoadedAt: 0, fetching: false },
      );
      return null;
    } finally {
      if (seq === seqRef.current) {
        inFlightRef.current = false;
      }
    }
  }, []);

  useEffect(() => {
    if (!enabled) {
      seqRef.current += 1;
      inFlightRef.current = false;
      setState((prev) => (prev.fetching ? { ...prev, fetching: false } : prev));
      return;
    }

    setState((prev) =>
      prev.key === resetKey
        ? prev
        : { key: resetKey, data: null, error: '', lastLoadedAt: 0, fetching: true },
    );
    void runFetch('auto');

    if (!pollIntervalMs) {
      return () => {
        seqRef.current += 1;
        inFlightRef.current = false;
      };
    }

    const timer = setInterval(() => {
      void runFetch('poll');
    }, pollIntervalMs);

    return () => {
      seqRef.current += 1;
      inFlightRef.current = false;
      clearInterval(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled, resetKey, pollIntervalMs, runFetch, ...deps]);

  const setData = useCallback(
    (next: T | null | ((prev: T | null) => T | null), opts?: SetDataOptions) => {
      setState((prev) => {
        const key = resetKeyRef.current;
        const curData = prev.key === key ? prev.data : null;
        const resolved =
          typeof next === 'function' ? (next as (p: T | null) => T | null)(curData) : next;
        return {
          key,
          data: resolved,
          error: opts?.clearError ? '' : prev.key === key ? prev.error : '',
          lastLoadedAt:
            opts?.loadedAt !== undefined
              ? opts.loadedAt
              : resolved !== null
                ? Date.now()
                : prev.key === key
                  ? prev.lastLoadedAt
                  : 0,
          fetching: prev.key === key ? prev.fetching : false,
        };
      });
    },
    [],
  );

  const clearError = useCallback(() => {
    setState((prev) => (prev.error ? { ...prev, error: '' } : prev));
  }, []);

  const reload = useCallback(() => runFetch('manual'), [runFetch]);

  const isSameKey = state.key === resetKey;
  const activeData = isSameKey ? state.data : null;
  const activeError = isSameKey ? state.error : '';
  const activeLastLoadedAt = isSameKey ? state.lastLoadedAt : 0;
  // Derived directly so the very first frame after enabled=true or resetKey change is loading=true
  const loading = enabled && activeData === null && !activeError;
  const refreshing = enabled && isSameKey && state.fetching;

  return {
    data: activeData,
    loading,
    refreshing,
    error: activeError,
    lastLoadedAt: activeLastLoadedAt,
    reload,
    setData,
    clearError,
  };
}
