import React, { useState } from 'react';
import { api, errorText } from '../../shared/api';
import { useI18n } from '../../shared/i18n';
import { formatLocalTime } from '../../shared/lib/format';
import { countServiceStatuses, getServiceStatusLabel } from '../../shared/lib/services';
import type { HostSummary, ServiceDef, ServiceGroup, ServiceStatus, TimeRange } from '../../shared/types';
import { SegmentedControl } from '../../shared/ui/SegmentedControl';
import { TimeRangeControl } from '../../shared/ui/TimeRangeControl';
import { ServiceDiscoveryModal } from './ServiceDiscoveryModal';
import { ServiceEditorModal } from './ServiceEditorModal';
import { UptimeStrip } from './UptimeStrip';

interface ServicesViewProps {
  services: ServiceStatus[];
  hosts: HostSummary[];
  hostName: string;
  range: TimeRange;
  onRangeChange: (r: TimeRange) => void;
  checkedAt: number;
  refreshing: boolean;
  onRefresh: () => void;
  onServicesUpdated: (items: ServiceStatus[]) => void;
  onJumpLogs: (service: string) => void;
  onToast: (msg: string) => void;
}

export const ServicesView: React.FC<ServicesViewProps> = ({
  services,
  hosts,
  hostName,
  range,
  onRangeChange,
  checkedAt,
  refreshing,
  onRefresh,
  onServicesUpdated,
  onJumpLogs,
  onToast,
}) => {
  const { t, td } = useI18n();
  const sv = t.services;
  const [groupFilter, setGroupFilter] = useState<'all' | ServiceGroup>('all');
  const [showEditor, setShowEditor] = useState(false);
  const [editingDef, setEditingDef] = useState<ServiceDef | null>(null);
  const [showDiscover, setShowDiscover] = useState(false);

  const { up, warn, down } = countServiceStatuses(services);
  const checkedStr = formatLocalTime(checkedAt, t.langTag);

  const groups: Array<{ key: ServiceGroup; title: string }> = [
    { key: 'host', title: sv.groups.host },
    { key: 'k8s', title: sv.groups.k8s },
    { key: 'monitor', title: sv.groups.monitor },
  ];

  const handleOpenEdit = async (svcId: string) => {
    try {
      const res = await api.getServiceDefinitions(hostName);
      const found = res.definitions.find((d) => d.id === svcId);
      if (found) {
        setEditingDef(found);
        setShowEditor(true);
      }
    } catch {
      onToast(sv.toastLoadDefFailed);
    }
  };

  const handleDelete = async (s: ServiceStatus) => {
    try {
      const res = await api.deleteService(s.id, hostName, range);
      onServicesUpdated(res.services);
      onToast(sv.toastRemoved(s.name));
    } catch (e) {
      onToast(errorText(e));
    }
  };

  return (
    <div>
      <div className="toolbar">
        <div>
          <div className="page-title">{sv.title}</div>
          <div className="page-sub tnum">
            {down || warn ? sv.mixedSummary(up, warn, down) : sv.allHealthy(services.length)} · {sv.lastChecked(checkedStr)}
          </div>
        </div>
        <div className="svc-actions">
          <button className="btn" onClick={() => setShowDiscover(true)}>
            {sv.scanLocal}
          </button>
          <button
            className="btn primary"
            onClick={() => {
              setEditingDef(null);
              setShowEditor(true);
            }}
          >
            {sv.addService}
          </button>
          <button className="btn" disabled={refreshing} onClick={onRefresh}>
            {refreshing ? sv.probing : sv.probeNow}
          </button>
        </div>
      </div>

      <div className="svc-filter-bar">
        <SegmentedControl
          className="svc-group-seg"
          value={groupFilter}
          options={[
            { value: 'all', label: sv.filterAll },
            { value: 'host', label: sv.filterHost },
            { value: 'k8s', label: sv.filterK8s },
            { value: 'monitor', label: sv.filterMonitor },
          ]}
          onChange={setGroupFilter}
        />

        <TimeRangeControl className="svc-range-seg" value={range} onChange={onRangeChange} />
      </div>

      {groups
        .filter((g) => groupFilter === 'all' || groupFilter === g.key)
        .map((g) => {
          const items = services.filter((s) => s.group === g.key);
          if (!items.length) return null;
          return (
            <div key={g.key}>
              <div className="svc-group-title">{g.title}</div>
              <div className="svc-grid">
                {items.map((s) => {
                  const stLabel = getServiceStatusLabel(s.status, sv);
                  const stColor =
                    s.status === 'up'
                      ? 'var(--w-text-2)'
                      : s.status === 'warn'
                        ? 'var(--w-orange)'
                        : 'var(--w-red)';
                  const displayUptime = s.uptimePct ?? s.uptime24h;
                  return (
                    <div key={s.id} className={`svc-card ${s.status === 'up' ? '' : s.status}`}>
                      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                        <strong style={{ display: 'flex', alignItems: 'center', gap: 7, fontSize: 13 }}>
                          <span className={`sdot ${s.status}`} />
                          {s.name}
                          {s.badge && (
                            <span style={{ fontSize: 11, fontWeight: 400, color: 'var(--w-text-3)' }}>
                              {s.badge}
                            </span>
                          )}
                          {s.source === 'discovered' && <span className="pill-tag">{sv.autoDiscovered}</span>}
                        </strong>
                        <span style={{ fontSize: 11.5, fontWeight: 500, color: stColor }}>{stLabel}</span>
                      </div>

                      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 5 }}>
                        {s.layers.map((l, idx) => (
                          <span key={idx} className={`pill-tag ${l.state === 'ok' ? '' : l.state}`}>
                            {td(l.text)}
                          </span>
                        ))}
                      </div>

                      <UptimeStrip
                        buckets={s.buckets}
                        fallbackStrip={s.strip}
                        range={range}
                        onInspectIncident={() => onJumpLogs(s.logService)}
                      />

                      <div
                        className="tnum"
                        style={{
                          display: 'flex',
                          justifyContent: 'space-between',
                          alignItems: 'center',
                          fontSize: 11,
                          color: 'var(--w-text-3)',
                        }}
                      >
                        <span>
                          {range} {displayUptime.toFixed(1)}% · {s.latencyMs > 0 ? `${s.latencyMs} ms` : td(s.summary)}
                        </span>
                        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 2 }}>
                          {s.editable && (
                            <>
                              <button className="btn link" onClick={() => void handleOpenEdit(s.id)}>
                                {sv.edit}
                              </button>
                              <button
                                className="btn link"
                                style={{ color: 'var(--w-text-3)' }}
                                onClick={() => void handleDelete(s)}
                              >
                                {sv.remove}
                              </button>
                            </>
                          )}
                          <button className="btn link" onClick={() => onJumpLogs(s.logService)}>
                            {sv.viewLogs}
                          </button>
                        </div>
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          );
        })}

      {showEditor && (
        <ServiceEditorModal
          initial={editingDef}
          hosts={hosts}
          defaultHost={hostName}
          range={range}
          onClose={() => {
            setShowEditor(false);
            setEditingDef(null);
          }}
          onSaved={(updated, msg, savedHost) => {
            const curIsLocal = hosts.find((h) => h.name === hostName)?.isLocal ?? false;
            if (!savedHost || !hostName || savedHost === hostName || (savedHost === 'local' && curIsLocal)) {
              onServicesUpdated(updated);
            }
            onToast(msg);
          }}
        />
      )}

      {showDiscover && (
        <ServiceDiscoveryModal
          hostName={hostName}
          onClose={() => setShowDiscover(false)}
          onQuickAdd={async (draft) => {
            const res = await api.saveService(draft, hostName, range);
            onServicesUpdated(res.services);
            onToast(sv.toastAdded(draft.name));
          }}
          onCustomize={(draft) => {
            setShowDiscover(false);
            setEditingDef(draft);
            setShowEditor(true);
          }}
        />
      )}
    </div>
  );
};
