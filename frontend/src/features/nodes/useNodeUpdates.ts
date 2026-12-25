import { useEffect, useMemo, useRef, useState } from 'react';
import { api, errorText } from '../../shared/api';
import { useI18n } from '../../shared/i18n';
import { isVersionOlder } from '../../shared/lib/version';
import type { HostSummary, NodesOverviewPayload } from '../../shared/types';

export interface NodeUpdateTrack {
  nodeName: string;
  targetVersion: string;
  startedAt: number;
  active: boolean;
  phase: string;
  progress: number;
  restarting: boolean;
  error?: string | null;
}

interface UseNodeUpdatesParams {
  targetTag: string;
  loadNodes: () => Promise<NodesOverviewPayload | null>;
  onHostsChanged: () => void;
  onToast: (msg: string) => void;
}

export function useNodeUpdates({
  targetTag,
  loadNodes,
  onHostsChanged,
  onToast,
}: UseNodeUpdatesParams) {
  const { t } = useI18n();
  const wz = t.wizard;

  const [nodeUpdates, setNodeUpdates] = useState<Record<string, NodeUpdateTrack>>({});
  const nodeUpdatesRef = useRef(nodeUpdates);
  nodeUpdatesRef.current = nodeUpdates;
  const loadNodesRef = useRef(loadNodes);
  loadNodesRef.current = loadNodes;
  const onHostsChangedRef = useRef(onHostsChanged);
  onHostsChangedRef.current = onHostsChanged;
  const onToastRef = useRef(onToast);
  onToastRef.current = onToast;
  const wzRef = useRef(wz);
  wzRef.current = wz;

  const patchNodeUpdate = (
    nodeId: string,
    patch: Partial<NodeUpdateTrack>,
    requireActive = true,
  ) => {
    setNodeUpdates((prev) => {
      const cur = prev[nodeId];
      if (!cur || (requireActive && !cur.active)) return prev;
      return { ...prev, [nodeId]: { ...cur, ...patch } };
    });
  };

  const hasActiveUpdates = useMemo(
    () => Object.values(nodeUpdates).some((u) => u.active),
    [nodeUpdates],
  );

  useEffect(() => {
    if (!hasActiveUpdates) return;
    let cancelled = false;

    const pollOnce = async () => {
      const activeEntries = Object.entries(nodeUpdatesRef.current).filter(([, u]) => u.active);
      if (activeEntries.length === 0) return;

      void loadNodesRef.current();

      for (const [nodeId, track] of activeEntries) {
        if (cancelled) return;
        const curWz = wzRef.current;

        if (Date.now() - track.startedAt > 120_000) {
          patchNodeUpdate(nodeId, {
            active: false,
            restarting: false,
            error: curWz.updateTimeoutErr,
          });
          onToastRef.current(curWz.toastUpdateFailed(track.nodeName, curWz.updateTimeoutErr));
          continue;
        }

        try {
          const res = await api.getNodeUpdateStatus(nodeId);
          if (cancelled) return;

          if (
            res.status === 'up' &&
            res.agentVersion &&
            track.targetVersion &&
            !isVersionOlder(res.agentVersion, track.targetVersion)
          ) {
            setNodeUpdates((prev) => {
              const next = { ...prev };
              delete next[nodeId];
              return next;
            });
            void loadNodesRef.current();
            onHostsChangedRef.current();
            onToastRef.current(curWz.toastUpdateDone(track.nodeName, res.agentVersion));
            continue;
          }

          if (res.job && (res.job.phase === 'failed' || res.job.phase === 'rolled_back')) {
            const jobMs = Date.parse(res.job.startedAt || res.job.updatedAt || '');
            const matchesTrigger = !Number.isFinite(jobMs) || jobMs >= track.startedAt - 15_000;
            if (matchesTrigger) {
              const reason = res.job.error || res.job.message || 'Update failed';
              patchNodeUpdate(
                nodeId,
                {
                  active: false,
                  restarting: false,
                  phase: res.job.phase,
                  error: reason,
                },
                false,
              );
              onToastRef.current(curWz.toastUpdateFailed(track.nodeName, reason));
              continue;
            }
          }

          const isBridgeHandoff = Boolean(
            res.legacyNode &&
              res.job?.phase === 'completed' &&
              track.targetVersion &&
              isVersionOlder(res.agentVersion, track.targetVersion),
          );
          const isRestarting = !res.rpcConnected || res.job?.phase === 'restarting' || isBridgeHandoff;
          const nextProgress =
            res.job && typeof res.job.progress === 'number' && res.job.progress > 0
              ? res.job.progress
              : track.progress;

          patchNodeUpdate(nodeId, {
            ...(res.job?.phase ? { phase: res.job.phase } : {}),
            progress: nextProgress,
            restarting: isRestarting,
            error: null,
          });
        } catch {
          // Transient error while restarting — keep polling until timeout.
          patchNodeUpdate(nodeId, { restarting: true });
        }
      }
    };

    const timer = setInterval(() => {
      void pollOnce();
    }, 2500);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, [hasActiveUpdates]);

  const triggerNodeUpdate = async (node: HostSummary) => {
    const desired = targetTag || '';
    const initialTrack: NodeUpdateTrack = {
      nodeName: node.name,
      targetVersion: desired,
      startedAt: Date.now(),
      active: true,
      phase: 'queued',
      progress: 5,
      restarting: false,
      error: null,
    };
    setNodeUpdates((prev) => ({ ...prev, [node.id]: initialTrack }));
    try {
      await api.triggerNodeUpdate(node.id, desired || undefined);
      onToast(wz.toastUpdateSent(node.name));
    } catch (e) {
      const msg = errorText(e);
      setNodeUpdates((prev) => ({
        ...prev,
        [node.id]: {
          ...initialTrack,
          startedAt: Date.now(),
          active: false,
          phase: 'failed',
          progress: 0,
          error: msg,
        },
      }));
      onToast(wz.toastUpdateFailed(node.name, msg));
    }
  };

  return { nodeUpdates, triggerNodeUpdate };
}
