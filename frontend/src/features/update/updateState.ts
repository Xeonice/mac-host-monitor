import type { UpdateJobStatePayload, UpdatePhase, VersionPayload } from '../../shared/types';

export interface UpdateStatusSummary {
  versionInfo: VersionPayload | null;
  job: UpdateJobStatePayload | null;
  reconnecting: boolean;
  isRunning: boolean;
}

export function isUpdateActivePhase(phase?: UpdatePhase | null): boolean {
  return (
    phase === 'queued' ||
    phase === 'downloading' ||
    phase === 'preparing' ||
    phase === 'staging' ||
    phase === 'restarting'
  );
}

export function getDisplayUpdateProgress(
  job: Pick<UpdateJobStatePayload, 'progress'> | null | undefined,
  reconnecting: boolean,
): number {
  return reconnecting ? Math.max(job?.progress ?? 88, 90) : job?.progress ?? 10;
}
