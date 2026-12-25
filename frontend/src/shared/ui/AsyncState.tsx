import React from 'react';
import { useI18n } from '../i18n';
import { formatMonthDayTime, formatShortTime } from '../lib/format';

interface AsyncStateProps {
  loading?: boolean;
  error?: string;
  empty?: boolean;
  loadingText?: string;
  emptyText?: string;
  onRetry?: () => void;
  card?: boolean;
  compact?: boolean;
  children?: React.ReactNode;
}

export const AsyncState: React.FC<AsyncStateProps> = ({
  loading,
  error,
  empty,
  loadingText,
  emptyText,
  onRetry,
  card = false,
  compact = false,
  children,
}) => {
  const { t } = useI18n();
  const cls = [
    card ? 'card' : '',
    'async-state',
    compact ? 'compact' : '',
    error ? 'is-error' : '',
  ]
    .filter(Boolean)
    .join(' ');

  if (loading) {
    return <div className={cls}>{loadingText || t.common.loading}</div>;
  }

  if (error) {
    return (
      <div className={cls} role="alert">
        <div className="async-state-err">{t.common.loadFailed(error)}</div>
        {onRetry && (
          <button type="button" className={compact ? 'btn link' : 'btn'} onClick={onRetry}>
            {t.common.retry}
          </button>
        )}
      </div>
    );
  }

  if (empty) {
    return (
      <div className={cls}>
        <div>{emptyText}</div>
        {children}
      </div>
    );
  }

  return null;
};

interface StaleNoticeProps {
  error: string;
  lastLoadedAt: number;
  onRetry?: () => void;
  compact?: boolean;
}

export const StaleNotice: React.FC<StaleNoticeProps> = ({
  error,
  lastLoadedAt,
  onRetry,
  compact = false,
}) => {
  const { t } = useI18n();
  if (!error) return null;
  const timeStr = formatShortTime(lastLoadedAt ? new Date(lastLoadedAt).toISOString() : undefined, t.langTag);

  return (
    <div className={`stale-notice test-banner warn${compact ? ' compact' : ''}`} role="status">
      <span className="stale-notice-msg">
        <span className="sdot warn" />
        <span>{t.common.staleNotice(timeStr, error)}</span>
      </span>
      {onRetry && (
        <button type="button" className="btn link" onClick={onRetry}>
          {t.common.retry}
        </button>
      )}
    </div>
  );
};

interface OfflineHostNoticeProps {
  lastSeenAt?: number | null;
}

export const OfflineHostNotice: React.FC<OfflineHostNoticeProps> = ({ lastSeenAt }) => {
  const { t } = useI18n();
  const lastSeenStr = formatMonthDayTime(lastSeenAt);

  return (
    <div className="stale-notice test-banner warn" role="status">
      <span className="stale-notice-msg">
        <span className="sdot off" />
        <span>{t.common.offlineHostNotice(lastSeenStr)}</span>
      </span>
    </div>
  );
};
