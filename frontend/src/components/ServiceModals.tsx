import React, { useEffect, useMemo, useState } from 'react';
import { api } from '../api';
import { useI18n } from '../i18n';
import type {
  AtomicCheckDef,
  DiscoveredCandidate,
  HostSummary,
  LogServiceStat,
  ProbeLayer,
  ServiceDef,
  ServiceRange,
  ServiceStatus,
} from '../types';
import { MacSelect, type MacSelectOption } from './MacSelect';

function createEmptyCheck(type: AtomicCheckDef['type'] = 'http'): AtomicCheckDef {
  switch (type) {
    case 'http':
      return { type: 'http', url: 'http://127.0.0.1:8080/health', label: 'HTTP Health', severity: 'critical' };
    case 'tcp':
      return { type: 'tcp', host: '127.0.0.1', port: 5432, label: 'TCP :5432', severity: 'critical' };
    case 'process':
      return { type: 'process', match: '', exact: false, label: 'Process', severity: 'critical' };
    case 'launchd':
      return { type: 'launchd', launchd_label: '', label: 'LaunchAgent', severity: 'critical' };
    case 'docker':
      return { type: 'docker', container: '', label: 'Docker', severity: 'critical' };
    case 'k8s_pod':
      return { type: 'k8s_pod', namespace: 'default', prefix: '', label: 'Pod', severity: 'critical' };
    case 'unix_socket':
      return { type: 'unix_socket', path: '~/.colima/default/docker.sock', http_path: '/_ping', label: 'Socket', severity: 'critical' };
  }
}

interface ServiceEditorModalProps {
  initial?: ServiceDef | null;
  hosts: HostSummary[];
  defaultHost?: string;
  range?: ServiceRange;
  onClose: () => void;
  onSaved: (services: ServiceStatus[], msg: string, savedHost?: string) => void;
}

const DOCKER_ZEROCFG_SNIPPET = `# Docker Compose labels (scanned every 30s on Hub & Sub-Nodes)
labels:
  monitor.enable: "true"
  monitor.name: "My App"
  monitor.port: "8080"
  monitor.health_path: "/health"
  monitor.log_service: "my-app"`;

const DROPIN_ZEROCFG_SNIPPET = `# Host YAML drop-in + log auto-forwarding (Hub & Sub-Nodes)
# 1) ~/.config/macmini-monitor/services.d/my-app.yaml
id: my-app
name: My App
group: host
log_service: my-app
checks:
  - type: http
    url: http://127.0.0.1:8080/health
# 2) Write or symlink logs -> ~/logs/my-app/*.log`;

export const ServiceEditorModal: React.FC<ServiceEditorModalProps> = ({
  initial,
  hosts,
  defaultHost,
  range = '24h',
  onClose,
  onSaved,
}) => {
  const { t, td } = useI18n();
  const sm = t.serviceModal;
  const sv = t.services;

  const isLocalHostName = (name?: string) =>
    !name || name === 'local' || Boolean(hosts.find((h) => h.name === name)?.isLocal);

  const resolvedDefaultHost =
    initial?.host && initial.host !== 'local'
      ? initial.host
      : defaultHost && !isLocalHostName(defaultHost)
        ? defaultHost
        : 'local';

  const isEdit = Boolean(initial && initial._source === 'dropin');
  const [name, setName] = useState(initial?.name || '');
  const [id, setId] = useState(initial?.id || '');
  const [group, setGroup] = useState<'host' | 'k8s' | 'monitor'>(initial?.group || 'host');
  const [host, setHost] = useState(resolvedDefaultHost);
  const [logService, setLogService] = useState(initial?.log_service || 'all');
  const [forceDirect, setForceDirect] = useState(Boolean(initial?.force_direct_telegram));
  const [checks, setChecks] = useState<AtomicCheckDef[]>(
    initial?.checks?.length ? initial.checks : [createEmptyCheck('http')],
  );
  const [logServices, setLogServices] = useState<LogServiceStat[]>([]);
  const [testing, setTesting] = useState(false);
  const [copiedZeroCfg, setCopiedZeroCfg] = useState<'docker' | 'dropin' | null>(null);
  const [testResult, setTestResult] = useState<{
    status: 'up' | 'warn' | 'down';
    latencyMs: number;
    summary: string;
    layers: ProbeLayer[];
  } | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');

  useEffect(() => {
    void api.getLogServices('24h').then((r) => setLogServices(r.services)).catch(() => {});
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [onClose]);

  const checkTypeOptions = useMemo<MacSelectOption[]>(
    () => [
      { value: 'http', label: sm.checkTypes.http },
      { value: 'tcp', label: sm.checkTypes.tcp },
      { value: 'process', label: sm.checkTypes.process },
      { value: 'launchd', label: sm.checkTypes.launchd },
      { value: 'docker', label: sm.checkTypes.docker },
      { value: 'k8s_pod', label: sm.checkTypes.k8s_pod },
      { value: 'unix_socket', label: sm.checkTypes.unix_socket },
    ],
    [sm],
  );

  const severityOptions = useMemo<MacSelectOption[]>(
    () => [
      { value: 'critical', label: sm.severityCritical, dotColor: 'var(--w-red-bar)' },
      { value: 'warn', label: sm.severityWarn, dotColor: 'var(--w-orange-bar)' },
    ],
    [sm],
  );

  const groupOptions = useMemo<MacSelectOption[]>(
    () => [
      { value: 'host', label: sm.groups.host },
      { value: 'k8s', label: sm.groups.k8s },
      { value: 'monitor', label: sm.groups.monitor },
    ],
    [sm],
  );

  const hostOptions: MacSelectOption[] = [
    { value: 'local', label: sm.hostLocal },
    ...hosts.map((h) => ({ value: h.name, label: h.name, meta: h.isLocal ? sm.hostLocalTag : h.host })),
  ];

  const logOptions: MacSelectOption[] = [
    { value: 'all', label: sm.logAll },
    ...logServices.map((s) => ({
      value: s.service,
      label: s.service,
      meta: s.count.toLocaleString(),
      group: s.source_type === 'k8s' ? t.logs.groupK8s : t.logs.groupHost,
    })),
  ];
  if (logService !== 'all' && !logOptions.some((o) => o.value === logService)) {
    logOptions.splice(1, 0, { value: logService, label: logService });
  }

  const buildPayload = (): ServiceDef => ({
    id: id.trim() || name.trim().toLowerCase().replace(/[^a-z0-9-_]+/g, '-'),
    name: name.trim(),
    group,
    host,
    type: 'composite',
    checks,
    log_service: logService,
    force_direct_telegram: forceDirect,
  });

  const updateCheck = (idx: number, patch: Partial<AtomicCheckDef>) => {
    setChecks((prev) => prev.map((c, i) => (i === idx ? { ...c, ...patch } : c)));
  };

  const changeCheckType = (idx: number, nextType: AtomicCheckDef['type']) => {
    setChecks((prev) =>
      prev.map((c, i) => (i === idx ? { ...createEmptyCheck(nextType), severity: c.severity || 'critical' } : c)),
    );
  };

  const resolveTargetHost = (): string | undefined => {
    if (!host || host === 'local' || isLocalHostName(host)) return undefined;
    return host;
  };

  const handleCopySnippet = async (kind: 'docker' | 'dropin', text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedZeroCfg(kind);
      setTimeout(() => setCopiedZeroCfg((cur) => (cur === kind ? null : cur)), 1800);
    } catch {
      // ignore clipboard errors inside modal
    }
  };

  const handleTest = async () => {
    setError('');
    setTesting(true);
    setTestResult(null);
    try {
      const res = await api.testService(buildPayload(), resolveTargetHost());
      setTestResult(res);
    } catch (e: any) {
      setError(e?.message || sm.errTestFailed);
    } finally {
      setTesting(false);
    }
  };

  const handleSave = async () => {
    setError('');
    if (!name.trim()) {
      setError(sm.errNameRequired);
      return;
    }
    if (!checks.length) {
      setError(sm.errCheckRequired);
      return;
    }
    setSaving(true);
    try {
      const targetHost = resolveTargetHost();
      const res = await api.saveService(buildPayload(), targetHost, range);
      onSaved(res.services, isEdit ? sm.toastUpdated(name.trim()) : sm.toastAdded(name.trim()), host);
      onClose();
    } catch (e: any) {
      setError(e?.message || sm.errSaveFailed);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal-sheet" role="dialog" aria-modal="true" aria-label={isEdit ? sm.editTitle : sm.addTitle}>
        <div className="modal-head">
          <div>
            <div className="modal-title">{isEdit ? sm.editTitle : sm.addTitle}</div>
            <div className="modal-sub">{sm.sub}</div>
          </div>
          <button type="button" className="modal-close" onClick={onClose} aria-label={sm.close}>
            ×
          </button>
        </div>

        <div className="modal-body">
          <div className="form-grid">
            <label className="field">
              <span>{sm.nameLabel}</span>
              <input
                className="inp"
                placeholder={sm.namePlaceholder}
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </label>
            <label className="field">
              <span>{sm.idLabel}</span>
              <input
                className="inp mono"
                placeholder={sm.idPlaceholder}
                value={id}
                disabled={isEdit}
                onChange={(e) => setId(e.target.value)}
              />
            </label>
            <div className="field">
              <span>{sm.groupLabel}</span>
              <MacSelect value={group} options={groupOptions} onChange={(v) => setGroup(v as any)} minWidth={140} />
            </div>
            <div className="field">
              <span>{sm.hostLabel}</span>
              <MacSelect value={host} options={hostOptions} onChange={setHost} minWidth={140} />
            </div>
            <div className="field">
              <span>{sm.logLabel}</span>
              <MacSelect
                value={logService}
                options={logOptions}
                onChange={setLogService}
                minWidth={140}
                menuMinWidth={250}
              />
            </div>
            <div className="field">
              <span>{sm.forceDirectLabel}</span>
              <div style={{ display: 'flex', alignItems: 'center', gap: 10, height: 31 }}>
                <button
                  type="button"
                  className={`sw ${forceDirect ? 'on' : ''}`}
                  onClick={() => setForceDirect((v) => !v)}
                  aria-label={sm.forceDirectLabel}
                />
                <span style={{ fontSize: 11.5, color: 'var(--w-text-2)' }}>
                  {forceDirect ? sm.forceDirectOn : sm.forceDirectOff}
                </span>
              </div>
            </div>
          </div>

          <div className="modal-sec-head">
            <span>{sm.checksSection(checks.length)}</span>
            <button
              type="button"
              className="btn link"
              onClick={() => setChecks((prev) => [...prev, createEmptyCheck('tcp')])}
            >
              {sm.addCheck}
            </button>
          </div>

          <div className="checks-stack">
            {checks.map((chk, idx) => (
              <div className="check-card" key={idx}>
                <div className="check-card-top">
                  <MacSelect
                    value={chk.type}
                    options={checkTypeOptions}
                    onChange={(v) => changeCheckType(idx, v as AtomicCheckDef['type'])}
                    minWidth={160}
                  />
                  <MacSelect
                    value={chk.severity || 'critical'}
                    options={severityOptions}
                    onChange={(v) => updateCheck(idx, { severity: v as 'critical' | 'warn' })}
                    minWidth={128}
                  />
                  <input
                    className="inp"
                    placeholder={sm.labelPlaceholder}
                    value={chk.label || ''}
                    onChange={(e) => updateCheck(idx, { label: e.target.value })}
                    style={{ flex: 1, minWidth: 110 }}
                  />
                  {checks.length > 1 && (
                    <button
                      type="button"
                      className="btn link"
                      style={{ color: 'var(--w-red)' }}
                      onClick={() => setChecks((prev) => prev.filter((_, i) => i !== idx))}
                    >
                      {sm.deleteCheck}
                    </button>
                  )}
                </div>

                {chk.type === 'http' && (
                  <div className="check-fields">
                    <input
                      className="inp mono"
                      placeholder="http://127.0.0.1:8080/health"
                      value={chk.url || ''}
                      onChange={(e) => updateCheck(idx, { url: e.target.value })}
                      style={{ flex: 1 }}
                    />
                    <div className="json-assert-row">
                      <span style={{ fontSize: 11, color: 'var(--w-text-3)' }}>{sm.jsonAssertLabel}</span>
                      <input
                        className="inp mono"
                        placeholder={sm.jsonPathPlaceholder}
                        value={chk.assert_json?.[0]?.path || ''}
                        onChange={(e) => {
                          const p = e.target.value;
                          const curEq = chk.assert_json?.[0]?.equals ?? '';
                          updateCheck(idx, {
                            assert_json: p.trim()
                              ? [{ path: p.trim(), ...(curEq !== '' ? { equals: curEq } : { exists: true }) }]
                              : undefined,
                          });
                        }}
                        style={{ width: 170 }}
                      />
                      <span style={{ fontSize: 11, color: 'var(--w-text-3)' }}>=</span>
                      <input
                        className="inp mono"
                        placeholder={sm.jsonValPlaceholder}
                        value={chk.assert_json?.[0]?.equals ?? ''}
                        onChange={(e) => {
                          const eq = e.target.value;
                          const curPath = chk.assert_json?.[0]?.path || '';
                          if (!curPath) return;
                          updateCheck(idx, {
                            assert_json: [{ path: curPath, ...(eq !== '' ? { equals: eq } : { exists: true }) }],
                          });
                        }}
                        style={{ width: 150 }}
                      />
                    </div>
                  </div>
                )}

                {chk.type === 'tcp' && (
                  <div className="check-fields inline">
                    <input
                      className="inp mono"
                      placeholder={sm.tcpHostPlaceholder}
                      value={chk.host || '127.0.0.1'}
                      onChange={(e) => updateCheck(idx, { host: e.target.value })}
                      style={{ flex: 1 }}
                    />
                    <input
                      className="inp mono"
                      type="number"
                      placeholder={sm.tcpPortPlaceholder}
                      value={chk.port || ''}
                      onChange={(e) => updateCheck(idx, { port: Number(e.target.value) })}
                      style={{ width: 110 }}
                    />
                  </div>
                )}

                {chk.type === 'process' && (
                  <div className="check-fields inline">
                    <input
                      className="inp mono"
                      placeholder={sm.procPlaceholder}
                      value={chk.match || ''}
                      onChange={(e) => updateCheck(idx, { match: e.target.value })}
                      style={{ flex: 1 }}
                    />
                  </div>
                )}

                {chk.type === 'launchd' && (
                  <div className="check-fields inline">
                    <input
                      className="inp mono"
                      placeholder={sm.launchdPlaceholder}
                      value={chk.launchd_label || ''}
                      onChange={(e) => updateCheck(idx, { launchd_label: e.target.value })}
                      style={{ flex: 1 }}
                    />
                  </div>
                )}

                {chk.type === 'docker' && (
                  <div className="check-fields inline">
                    <input
                      className="inp mono"
                      placeholder={sm.dockerPlaceholder}
                      value={chk.container || ''}
                      onChange={(e) => updateCheck(idx, { container: e.target.value })}
                      style={{ flex: 1 }}
                    />
                  </div>
                )}

                {chk.type === 'k8s_pod' && (
                  <div className="check-fields inline">
                    <input
                      className="inp mono"
                      placeholder={sm.k8sNsPlaceholder}
                      value={chk.namespace || 'default'}
                      onChange={(e) => updateCheck(idx, { namespace: e.target.value })}
                      style={{ width: 150 }}
                    />
                    <input
                      className="inp mono"
                      placeholder={sm.k8sPrefixPlaceholder}
                      value={chk.prefix || ''}
                      onChange={(e) => updateCheck(idx, { prefix: e.target.value })}
                      style={{ flex: 1 }}
                    />
                  </div>
                )}

                {chk.type === 'unix_socket' && (
                  <div className="check-fields inline">
                    <input
                      className="inp mono"
                      placeholder={sm.sockPathPlaceholder}
                      value={chk.path || ''}
                      onChange={(e) => updateCheck(idx, { path: e.target.value })}
                      style={{ flex: 1 }}
                    />
                    <input
                      className="inp mono"
                      placeholder={sm.sockHttpPlaceholder}
                      value={chk.http_path || ''}
                      onChange={(e) => updateCheck(idx, { http_path: e.target.value })}
                      style={{ width: 165 }}
                    />
                  </div>
                )}
              </div>
            ))}
          </div>

          {testResult && (
            <div className={`test-banner ${testResult.status}`}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 7, fontWeight: 600 }}>
                <span className={`sdot ${testResult.status}`} />
                <span>
                  {sm.probeResultPrefix}
                  {testResult.status === 'up' ? sv.statusUp : testResult.status === 'warn' ? sv.statusWarn : sv.statusDown} ·{' '}
                  {td(testResult.summary)}
                </span>
              </div>
              <div style={{ display: 'flex', flexWrap: 'wrap', gap: 5, marginTop: 6 }}>
                {testResult.layers.map((l, i) => (
                  <span key={i} className={`pill-tag ${l.state === 'ok' ? 'up' : l.state}`}>
                    {td(l.text)}
                  </span>
                ))}
              </div>
            </div>
          )}

          {error && <div style={{ color: 'var(--w-red)', fontSize: 12, marginTop: 8 }}>{error}</div>}

          <details className="svc-zerocfg">
            <summary>{sm.zeroCfgTitle}</summary>
            <div className="svc-zerocfg-body">
              <p className="svc-zerocfg-desc">{sm.zeroCfgDesc}</p>
              <div className="svc-zerocfg-block">
                <div className="svc-zerocfg-bar">
                  <span>Docker Labels</span>
                  <button
                    type="button"
                    className="btn link"
                    onClick={() => void handleCopySnippet('docker', DOCKER_ZEROCFG_SNIPPET)}
                  >
                    {copiedZeroCfg === 'docker' ? t.wizard.copied : t.wizard.copy}
                  </button>
                </div>
                <pre className="svc-zerocfg-pre mono">{DOCKER_ZEROCFG_SNIPPET}</pre>
              </div>
              <div className="svc-zerocfg-block">
                <div className="svc-zerocfg-bar">
                  <span>services.d &amp; ~/logs</span>
                  <button
                    type="button"
                    className="btn link"
                    onClick={() => void handleCopySnippet('dropin', DROPIN_ZEROCFG_SNIPPET)}
                  >
                    {copiedZeroCfg === 'dropin' ? t.wizard.copied : t.wizard.copy}
                  </button>
                </div>
                <pre className="svc-zerocfg-pre mono">{DROPIN_ZEROCFG_SNIPPET}</pre>
              </div>
            </div>
          </details>
        </div>

        <div className="modal-foot">
          <button type="button" className="btn" disabled={testing} onClick={() => void handleTest()}>
            {testing ? sm.testing : sm.testProbe}
          </button>
          <div style={{ display: 'flex', gap: 8 }}>
            <button type="button" className="btn" onClick={onClose}>
              {sm.cancel}
            </button>
            <button type="button" className="btn primary" disabled={saving} onClick={() => void handleSave()}>
              {saving ? sm.saving : sm.saveEnable}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
};

interface ServiceDiscoveryModalProps {
  hostName?: string;
  onClose: () => void;
  onQuickAdd: (draft: ServiceDef) => Promise<void>;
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

  const [loading, setLoading] = useState(true);
  const [candidates, setCandidates] = useState<DiscoveredCandidate[]>([]);
  const [filter, setFilter] = useState<'all' | 'port' | 'container' | 'launchagent'>('all');
  const [addingKey, setAddingKey] = useState<string | null>(null);

  const scan = async () => {
    setLoading(true);
    try {
      const res = await api.discoverServices(hostName);
      setCandidates(res.candidates);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void scan();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [onClose, hostName]);

  const visible = candidates.filter((c) => filter === 'all' || c.kind === filter);

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal-sheet wide" role="dialog" aria-modal="true" aria-label={dm.title}>
        <div className="modal-head">
          <div>
            <div className="modal-title">{dm.title}</div>
            <div className="modal-sub">{hostName ? `${hostName} · ${dm.sub}` : dm.sub}</div>
          </div>
          <button type="button" className="modal-close" onClick={onClose} aria-label={t.serviceModal.close}>
            ×
          </button>
        </div>

        <div className="modal-toolbar">
          <div className="seg sm">
            {(
              [
                ['all', dm.filterAll(candidates.length)],
                ['port', dm.filterPort(candidates.filter((c) => c.kind === 'port').length)],
                ['container', dm.filterContainer(candidates.filter((c) => c.kind === 'container').length)],
                ['launchagent', dm.filterLaunchAgent(candidates.filter((c) => c.kind === 'launchagent').length)],
              ] as const
            ).map(([k, lbl]) => (
              <button key={k} className={filter === k ? 'active' : ''} onClick={() => setFilter(k)}>
                {lbl}
              </button>
            ))}
          </div>
          <button type="button" className="btn" disabled={loading} onClick={() => void scan()}>
            {loading ? dm.scanning : dm.rescan}
          </button>
        </div>

        <div className="modal-body" style={{ paddingTop: 8 }}>
          {loading ? (
            <div style={{ padding: 36, textAlign: 'center', color: 'var(--w-text-3)' }}>{dm.scanningBody}</div>
          ) : visible.length === 0 ? (
            <div style={{ padding: 36, textAlign: 'center', color: 'var(--w-text-3)' }}>{dm.empty}</div>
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
                          await onQuickAdd(c.draft);
                          setCandidates((prev) =>
                            prev.map((x) => (x.key === c.key ? { ...x, alreadyMonitored: true } : x)),
                          );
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
      </div>
    </div>
  );
};
