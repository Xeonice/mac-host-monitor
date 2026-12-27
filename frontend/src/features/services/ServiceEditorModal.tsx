import React, { useEffect, useMemo, useState } from 'react';
import { api, errorText } from '../../shared/api';
import { useI18n } from '../../shared/i18n';
import { getHostAddress, isMacHost } from '../../shared/lib/host';
import { buildLogServiceOptions, getServiceStatusLabel } from '../../shared/lib/services';
import type {
  AtomicCheckDef,
  HostSummary,
  LogServiceStat,
  ProbeLayer,
  ServiceDef,
  ServiceGroup,
  ServiceStatus,
  TimeRange,
} from '../../shared/types';
import { MacSelect, type MacSelectOption } from '../../shared/ui/MacSelect';
import { Modal } from '../../shared/ui/Modal';
import { useCopyFeedback } from '../../shared/ui/useCopyFeedback';

function createEmptyCheck(
  type: AtomicCheckDef['type'] = 'http',
  defaultAddr = '127.0.0.1',
): AtomicCheckDef {
  switch (type) {
    case 'http':
      return { type: 'http', url: `http://${defaultAddr}:8080/health`, label: 'HTTP Health', severity: 'critical' };
    case 'tcp':
      return { type: 'tcp', host: defaultAddr, port: 5432, label: 'TCP :5432', severity: 'critical' };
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
  range?: TimeRange;
  intervalSeconds?: number | null;
  onClose: () => void;
  onSaved: (services: ServiceStatus[], msg: string, savedHost?: string) => void;
}

const DOCKER_ZEROCFG_SNIPPET = `# Docker Compose labels (auto-scanned on Hub & Sub-Nodes)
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
  intervalSeconds,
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

  const getDefaultAddrForHost = (hostKey: string): string => {
    const obj = hosts.find((h) => h.name === hostKey);
    if (!isMacHost(obj) && obj) {
      return getHostAddress(obj) || obj.host || '127.0.0.1';
    }
    return '127.0.0.1';
  };

  const isEdit = Boolean(initial && initial._source === 'dropin');
  const [name, setName] = useState(initial?.name || '');
  const [id, setId] = useState(initial?.id || '');
  const [group, setGroup] = useState<ServiceGroup>(initial?.group || 'host');
  const [host, setHost] = useState(resolvedDefaultHost);
  const [logService, setLogService] = useState(initial?.log_service || 'all');
  const [forceDirect, setForceDirect] = useState(Boolean(initial?.force_direct_telegram));
  const [checks, setChecks] = useState<AtomicCheckDef[]>(
    initial?.checks?.length
      ? initial.checks
      : [createEmptyCheck('http', getDefaultAddrForHost(resolvedDefaultHost))],
  );

  const selectedHostObj = hosts.find((h) => h.name === host);
  const isTargetBeszel = !isMacHost(selectedHostObj);
  const defaultCheckAddr = getDefaultAddrForHost(host);

  const handleHostChange = (nextHost: string) => {
    const prevAddr = getDefaultAddrForHost(host);
    const nextAddr = getDefaultAddrForHost(nextHost);
    setHost(nextHost);
    if (!isEdit && prevAddr !== nextAddr) {
      setChecks((prev) =>
        prev.map((c) => {
          if (c.type === 'http' && c.url === `http://${prevAddr}:8080/health`) {
            return { ...c, url: `http://${nextAddr}:8080/health` };
          }
          if (c.type === 'tcp' && (!c.host || c.host === prevAddr)) {
            return { ...c, host: nextAddr };
          }
          return c;
        }),
      );
    }
  };
  const [logServices, setLogServices] = useState<LogServiceStat[]>([]);
  const [testing, setTesting] = useState(false);
  const { copiedKey: copiedZeroCfg, copy: copyZeroCfg } = useCopyFeedback<'docker' | 'dropin'>();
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
  }, []);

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

  const logOptions = useMemo<MacSelectOption[]>(
    () =>
      buildLogServiceOptions({
        services: logServices,
        selected: logService,
        allOption: { value: 'all', label: sm.logAll },
        groupHost: t.logs.groupHost,
        groupK8s: t.logs.groupK8s,
      }),
    [logServices, logService, sm.logAll, t.logs.groupHost, t.logs.groupK8s],
  );

  const buildPayload = (): ServiceDef => ({
    id: id.trim(),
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
      prev.map((c, i) =>
        i === idx ? { ...createEmptyCheck(nextType, defaultCheckAddr), severity: c.severity || 'critical' } : c,
      ),
    );
  };

  const resolveTargetHost = (): string | undefined => {
    if (!host || host === 'local' || isLocalHostName(host)) return undefined;
    return host;
  };

  const handleTest = async () => {
    setError('');
    setTesting(true);
    setTestResult(null);
    try {
      const res = await api.testService(buildPayload(), resolveTargetHost());
      setTestResult(res);
    } catch (e) {
      setError(errorText(e));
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
    } catch (e) {
      setError(errorText(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      title={isEdit ? sm.editTitle : sm.addTitle}
      subtitle={sm.sub(intervalSeconds)}
      closeLabel={sm.close}
      onClose={onClose}
    >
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
            <MacSelect value={host} options={hostOptions} onChange={handleHostChange} minWidth={140} />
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

        {isTargetBeszel && (
          <div className="guide-tip" style={{ marginTop: 12, marginBottom: 0 }}>
            {sm.beszelProbeHint}
          </div>
        )}

        <div className="modal-sec-head">
          <span>{sm.checksSection(checks.length)}</span>
          <button
            type="button"
            className="btn link"
            onClick={() => setChecks((prev) => [...prev, createEmptyCheck('tcp', defaultCheckAddr)])}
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
                    placeholder={`http://${defaultCheckAddr}:8080/health`}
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
                    value={chk.host ?? '127.0.0.1'}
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
                {getServiceStatusLabel(testResult.status, sv)} ·{' '}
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
            <p className="svc-zerocfg-desc">{sm.zeroCfgDesc(intervalSeconds)}</p>
            <div className="svc-zerocfg-block">
              <div className="svc-zerocfg-bar">
                <span>Docker Labels</span>
                <button
                  type="button"
                  className="btn link"
                  onClick={() => void copyZeroCfg(DOCKER_ZEROCFG_SNIPPET, 'docker')}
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
                  onClick={() => void copyZeroCfg(DROPIN_ZEROCFG_SNIPPET, 'dropin')}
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
    </Modal>
  );
};
