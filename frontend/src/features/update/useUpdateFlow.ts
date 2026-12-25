import { useEffect, useRef, useState } from 'react';
import { api, errorText } from '../../shared/api';
import { useI18n } from '../../shared/i18n';
import { getBundleVersion, isSameVersion, stripVersionPrefix } from '../../shared/lib/version';
import type {
  UpdateJobStatePayload,
  VersionPayload,
  VersionStreamPayload,
} from '../../shared/types';
import { isUpdateActivePhase } from './updateState';

interface UseUpdateFlowParams {
  onToast: (msg: string) => void;
}

export function useUpdateFlow({ onToast }: UseUpdateFlowParams) {
  const { t } = useI18n();
  const [versionInfo, setVersionInfo] = useState<VersionPayload | null>(null);
  const [updateJob, setUpdateJob] = useState<UpdateJobStatePayload | null>(null);
  const [showUpdateModal, setShowUpdateModal] = useState(false);
  const [updateFromMobilePrefs, setUpdateFromMobilePrefs] = useState(false);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [startingUpdate, setStartingUpdate] = useState(false);
  const [updateReconnecting, setUpdateReconnecting] = useState(false);
  const [updateReloading, setUpdateReloading] = useState(false);
  const [reloadingTag, setReloadingTag] = useState('');
  const [pendingReload, setPendingReload] = useState<{ tag: string; serverKey: string } | null>(null);
  const bootBuiltAtRef = useRef<string>('');
  const initialServerBuildRef = useRef<string>('');
  const reloadScheduledRef = useRef<boolean>(false);
  const reloadDueRef = useRef<boolean>(false);
  const pendingReloadRef = useRef<{ tag: string; serverKey: string } | null>(null);
  const lastVersionSyncAtRef = useRef<number>(0);

  // Show one-shot toast after an automated post-update page reload
  useEffect(() => {
    try {
      const upgradedTag = sessionStorage.getItem('mhm-just-updated');
      if (upgradedTag) {
        sessionStorage.removeItem('mhm-just-updated');
        onToast(t.update.toastUpgraded(upgradedTag));
      }
    } catch {
      // ignore storage errors
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const buildKeyOf = (
    boot: { version?: string; tag?: string; commit?: string; builtAt?: string } | null | undefined,
  ): string => {
    if (!boot || (!boot.version && !boot.tag)) return '';
    return `${boot.tag || boot.version || ''}|${boot.commit || ''}|${boot.builtAt || ''}`;
  };

  const applyHydratedJob = (job: UpdateJobStatePayload | null, updateAvailable: boolean) => {
    if (!job) {
      setUpdateJob(null);
      return;
    }
    const jobIsActive = isUpdateActivePhase(job.phase);
    const jobIsRecentError =
      (job.phase === 'rolled_back' || job.phase === 'failed') &&
      updateAvailable &&
      Date.now() - Date.parse(job.updatedAt || job.startedAt || '') < 10 * 60_000;
    setUpdateJob(jobIsActive || jobIsRecentError ? job : null);
  };

  const hasBlockingFormModal = (): boolean => Boolean(document.querySelector('.modal-backdrop'));

  const scheduleAutoReload = (tag: string, serverKey = '') => {
    if (reloadScheduledRef.current) return;
    if (serverKey) {
      try {
        if (sessionStorage.getItem('mhm-reloaded-build') === serverKey) return;
      } catch {
        // ignore storage errors
      }
    }
    if (hasBlockingFormModal()) {
      const next = { tag, serverKey };
      pendingReloadRef.current = next;
      setPendingReload(next);
      return;
    }
    reloadScheduledRef.current = true;
    reloadDueRef.current = true;
    pendingReloadRef.current = null;
    setPendingReload(null);
    setReloadingTag(tag);
    setUpdateReconnecting(false);
    setUpdateReloading(true);
    try {
      sessionStorage.setItem('mhm-just-updated', tag);
      if (serverKey) {
        sessionStorage.setItem('mhm-reloaded-build', serverKey);
      }
    } catch {
      // ignore
    }
    setTimeout(() => {
      window.location.reload();
    }, 900);
  };

  const handleServerBootMeta = (
    boot: { version?: string; tag?: string; commit?: string; builtAt?: string } | null | undefined,
  ) => {
    const key = buildKeyOf(boot);
    if (!key || !boot?.version) return;
    if (!initialServerBuildRef.current) {
      initialServerBuildRef.current = key;
      if (!bootBuiltAtRef.current && boot.builtAt) {
        bootBuiltAtRef.current = boot.builtAt;
      }
      const bundleVer = getBundleVersion();
      const serverVer = stripVersionPrefix(boot.version);
      const isDev = boot.commit === 'dev' || boot.commit === 'unknown';
      if (bundleVer && serverVer && !isDev && bundleVer !== serverVer) {
        scheduleAutoReload(boot.tag || `v${serverVer}`, key);
      }
      return;
    }
    if (initialServerBuildRef.current !== key) {
      scheduleAutoReload(boot.tag || `v${boot.version}`, key);
    }
  };

  // Deferred auto-reload watcher when user was editing a form modal during server upgrade
  useEffect(() => {
    if (!pendingReload) return;
    const timer = setInterval(() => {
      if (!hasBlockingFormModal() && pendingReloadRef.current) {
        const { tag, serverKey } = pendingReloadRef.current;
        scheduleAutoReload(tag, serverKey);
      }
    }, 1000);
    return () => clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingReload]);

  // Load current version + release status on mount, foreground return, and as SSE fallback
  useEffect(() => {
    let cancelled = false;
    const loadVersion = () => {
      void api
        .getVersion(false)
        .then((res) => {
          if (cancelled) return;
          lastVersionSyncAtRef.current = Date.now();
          handleServerBootMeta(res.current);
          setVersionInfo(res);
          applyHydratedJob(res.job, res.updateAvailable);
        })
        .catch(() => {
          // ignore transient error
        });
    };
    const onForegroundWake = () => {
      if (document.visibilityState !== 'visible') return;
      if (reloadDueRef.current) {
        window.location.reload();
        return;
      }
      if (Date.now() - lastVersionSyncAtRef.current > 30_000) {
        loadVersion();
      }
    };
    loadVersion();
    const timer = setInterval(() => {
      if (Date.now() - lastVersionSyncAtRef.current >= 90_000) {
        loadVersion();
      }
    }, 2 * 60_000);
    document.addEventListener('visibilitychange', onForegroundWake);
    window.addEventListener('focus', onForegroundWake);
    window.addEventListener('online', onForegroundWake);
    return () => {
      cancelled = true;
      clearInterval(timer);
      document.removeEventListener('visibilitychange', onForegroundWake);
      window.removeEventListener('focus', onForegroundWake);
      window.removeEventListener('online', onForegroundWake);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const isUpdateRunning = isUpdateActivePhase(updateJob?.phase) || updateReconnecting;

  // Poll live update progress & survive brief web restart before auto-reloading
  useEffect(() => {
    if (!isUpdateRunning || updateReloading) return;
    let cancelled = false;
    const expectedTag = updateJob?.targetTag || versionInfo?.latest?.tag || '';

    const poll = async () => {
      if (cancelled) return;
      try {
        const res = await api.getUpdateStatus();
        if (cancelled) return;
        const job = res.job;
        if (job) setUpdateJob(job);
        handleServerBootMeta(res.boot);

        const newBootDetected = Boolean(
          bootBuiltAtRef.current && res.boot.builtAt && res.boot.builtAt !== bootBuiltAtRef.current,
        );
        const targetMatchesBoot = Boolean(
          expectedTag &&
            res.boot.version &&
            isSameVersion(res.boot.version, expectedTag),
        );

        if (job?.phase === 'completed' || (updateReconnecting && (newBootDetected || targetMatchesBoot))) {
          setUpdateReconnecting(false);
          scheduleAutoReload(job?.targetTag || expectedTag || res.boot.tag, buildKeyOf(res.boot));
          return;
        }
        if (job?.phase === 'rolled_back' || job?.phase === 'failed') {
          setUpdateReconnecting(false);
          return;
        }
        if (updateReconnecting) {
          setUpdateReconnecting(false);
        }
      } catch {
        // Expected brief disconnect while local.monitor.web restarts
        if (!cancelled) {
          setUpdateReconnecting(true);
          try {
            const health = await api.getHealth();
            if (cancelled) return;
            handleServerBootMeta(health);
            const newBoot = Boolean(
              bootBuiltAtRef.current && health.builtAt && health.builtAt !== bootBuiltAtRef.current,
            );
            if (health.status === 'ok' && newBoot) {
              scheduleAutoReload(health.tag || expectedTag, buildKeyOf(health));
            }
          } catch {
            // still restarting
          }
        }
      }
    };

    const timer = setInterval(() => void poll(), 1000);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isUpdateRunning, updateReloading, updateJob?.targetTag]);

  const handleVersionStreamEvent = (parsed: VersionStreamPayload) => {
    handleServerBootMeta(parsed.boot);
    if (parsed.version) {
      lastVersionSyncAtRef.current = Date.now();
      setVersionInfo({ ...parsed.version, current: parsed.boot, job: parsed.job });
    }
    applyHydratedJob(parsed.job, Boolean(parsed.version?.updateAvailable));
  };

  const handleRecheckUpdate = async () => {
    setCheckingUpdate(true);
    try {
      const res = await api.getVersion(true);
      lastVersionSyncAtRef.current = Date.now();
      handleServerBootMeta(res.current);
      setVersionInfo(res);
      applyHydratedJob(res.job, res.updateAvailable);
      onToast(res.ok ? t.update.toastChecked : t.update.toastCheckFailed);
    } catch {
      onToast(t.update.toastCheckFailed);
    } finally {
      setCheckingUpdate(false);
    }
  };

  const handleStartUpdate = async (targetTag?: string) => {
    setStartingUpdate(true);
    reloadScheduledRef.current = false;
    reloadDueRef.current = false;
    pendingReloadRef.current = null;
    setPendingReload(null);
    try {
      const res = await api.startUpdate(targetTag);
      setUpdateJob(res.state);
      setUpdateReconnecting(false);
    } catch (err) {
      onToast(t.update.toastStartFailed(errorText(err)));
    } finally {
      setStartingUpdate(false);
    }
  };

  return {
    versionInfo,
    updateJob,
    showUpdateModal,
    setShowUpdateModal,
    updateFromMobilePrefs,
    setUpdateFromMobilePrefs,
    checkingUpdate,
    startingUpdate,
    updateReconnecting,
    updateReloading,
    reloadingTag,
    isUpdateRunning,
    handleVersionStreamEvent,
    handleRecheckUpdate,
    handleStartUpdate,
  };
}
