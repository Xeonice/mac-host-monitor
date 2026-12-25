import React, { useState } from 'react';
import { api } from '../../shared/api';
import { useAsyncResource } from '../../shared/hooks/useAsyncResource';
import { useI18n } from '../../shared/i18n';
import type { DiscoveredCandidate, ServiceDef } from '../../shared/types';
import { AsyncState, StaleNotice } from '../../shared/ui/AsyncState';
import { Modal } from '../../shared/ui/Modal';
import { SegmentedControl } from '../../shared/ui/SegmentedControl';

const EMPTY_CANDIDATES: DiscoveredCandidate[] = [];

interface ServiceDiscoveryModalProps {
  hostName?: string;
  onClose: () => void;
  onQuickAdd: (draft: ServiceDef) => Promise<boolean>;
  onCustomize: (draft: ServiceDef) => void;
}

export const ServiceDiscoveryModal: React.FC<ServiceDiscoveryModalProps> = ({
  hostName,
  onClose,
  onQuickAdd,
  onCustomize,
}) => {
  const { t, td } = useI18n();
  const dm = t.discoverModal;

  const {
    data,
    loading,
    refreshing,
    error,
    lastLoadedAt,
    reload,
    setData,
  } = useAsyncResource<DiscoveredCandidate[]>(
    () => api.discoverServices(hostName).then((res) => res.candidates),
    [hostName],
    { resetKey: hostName || '' },
  );

  const candidates = data ?? EMPTY_CANDIDATES;
  const [filter, setFilter] = useState<'all' | 'port' | 'container' | 'launchagent'>('all');
  const [addingKey, setAddingKey] = useState<string | null>(null);

  const visible = candidates.filter((c) => filter === 'all' || c.kind === filter);

  return (
    <Modal
      title={dm.title}
      subtitle={hostName ? `${hostName} · ${dm.sub}` : dm.sub}
      closeLabel={t.serviceModal.close}
      wide
      onClose={onClose}
    >
      <div className="modal-toolbar">
        <SegmentedControl
          value={filter}
          options={[
            { value: 'all', label: dm.filterAll(candidates.length) },
            { value: 'port', label: dm.filterPort(candidates.filter((c) => c.kind === 'port').length) },
            { value: 'container', label: dm.filterContainer(candidates.filter((c) => c.kind === 'container').length) },
            {
              value: 'launchagent',
              label: dm.filterLaunchAgent(candidates.filter((c) => c.kind === 'launchagent').length),
            },
          ]}
          onChange={setFilter}
        />
        <button type="button" className="btn" disabled={refreshing} onClick={() => void reload()}>
          {refreshing ? dm.scanning : dm.rescan}
        </button>
      </div>

      <div className="modal-body" style={{ paddingTop: 8 }}>
        {data !== null && error && (
          <StaleNotice error={error} lastLoadedAt={lastLoadedAt} onRetry={() => void reload()} />
        )}
        {data === null ? (
          <AsyncState
            loading={loading}
            error={error}
            loadingText={dm.scanningBody}
            onRetry={() => void reload()}
          />
        ) : visible.length === 0 ? (
          <AsyncState empty emptyText={dm.empty} />
        ) : (
          <div className="discover-list">
            {visible.map((c) => (
              <div className="discover-row" key={c.key}>
                <div style={{ minWidth: 0 }}>
                  <div style={{ display: 'flex', alignItems: 'center', gap: 7 }}>
                    <strong style={{ fontSize: 13 }}>{c.title}</strong>
                    <span className="pill-tag">
                      {c.kind === 'port' ? dm.kindPort : c.kind === 'container' ? dm.kindContainer : 'LaunchAgent'}
                    </span>
                    {c.alreadyMonitored && <span className="pill-tag up">{dm.alreadyMonitored}</span>}
                  </div>
                  <div className="mono" style={{ fontSize: 11, color: 'var(--w-text-2)', marginTop: 2 }}>
                    {td(c.subtitle)}
                  </div>
                </div>
                <div style={{ display: 'flex', gap: 6, flexShrink: 0 }}>
                  <button type="button" className="btn" onClick={() => onCustomize(c.draft)}>
                    {dm.customize}
                  </button>
                  <button
                    type="button"
                    className="btn primary"
                    disabled={addingKey === c.key}
                    onClick={async () => {
                      setAddingKey(c.key);
                      try {
                        const ok = await onQuickAdd(c.draft);
                        if (ok) {
                          setData((prev) =>
                            (prev ?? []).map((x) => (x.key === c.key ? { ...x, alreadyMonitored: true } : x)),
                          );
                        }
                      } finally {
                        setAddingKey(null);
                      }
                    }}
                  >
                    {addingKey === c.key ? dm.adding : dm.quickAdd}
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </Modal>
  );
};
