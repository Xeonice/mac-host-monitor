import React, { useEffect, useState } from 'react';
import { api } from '../api';
import type {
  AtomicCheckDef,
  DiscoveredCandidate,
  HostSummary,
  LogServiceStat,
  ProbeLayer,
  ServiceDef,
  ServiceStatus,
} from '../types';
import { MacSelect, type MacSelectOption } from './MacSelect';

const CHECK_TYPE_OPTIONS: MacSelectOption[] = [
  { value: 'http', label: 'HTTP / JSON 接口' },
  { value: 'tcp', label: 'TCP 端口连通' },
  { value: 'process', label: '进程存活 (pgrep)' },
  { value: 'launchd', label: 'macOS LaunchAgent' },
  { value: 'docker', label: 'Docker 容器' },
  { value: 'k8s_pod', label: 'Kubernetes Pod' },
  { value: 'unix_socket', label: 'Unix Socket' },
];

const SEVERITY_OPTIONS: MacSelectOption[] = [
  { value: 'critical', label: '异常 (故障)', dotColor: 'var(--w-red-bar)' },
  { value: 'warn', label: '异常 (降级)', dotColor: 'var(--w-orange-bar)' },
];

const GROUP_OPTIONS: MacSelectOption[] = [
  { value: 'host', label: '宿主机核心服务' },
  { value: 'k8s', label: '容器 / Kubernetes' },
  { value: 'monitor', label: '监控与日志底座' },
];

function createEmptyCheck(type: AtomicCheckDef['type'] = 'http'): AtomicCheckDef {
  switch (type) {
    case 'http':
      return { type: 'http', url: 'http://127.0.0.1:8080/health', label: 'HTTP 健康', severity: 'critical' };
    case 'tcp':
      return { type: 'tcp', host: '127.0.0.1', port: 5432, label: 'TCP :5432', severity: 'critical' };
    case 'process':
      return { type: 'process', match: '', exact: false, label: '进程存活', severity: 'critical' };
    case 'launchd':
      return { type: 'launchd', launchd_label: '', label: 'LaunchAgent', severity: 'critical' };
    case 'docker':
      return { type: 'docker', container: '', label: 'Docker 容器', severity: 'critical' };
    case 'k8s_pod':
      return { type: 'k8s_pod', namespace: 'default', prefix: '', label: 'Pod', severity: 'critical' };
    case 'unix_socket':
      return { type: 'unix_socket', path: '~/.colima/default/docker.sock', http_path: '/_ping', label: 'Socket', severity: 'critical' };
  }
}

interface ServiceEditorModalProps {
  initial?: ServiceDef | null;
  hosts: HostSummary[];
  onClose: () => void;
  onSaved: (services: ServiceStatus[], msg: string) => void;
}

export const ServiceEditorModal: React.FC<ServiceEditorModalProps> = ({
  initial,
  hosts,
  onClose,
  onSaved,
}) => {
  const isEdit = Boolean(initial && initial._source === 'dropin');
  const [name, setName] = useState(initial?.name || '');
  const [id, setId] = useState(initial?.id || '');
  const [group, setGroup] = useState<'host' | 'k8s' | 'monitor'>(initial?.group || 'host');
  const [host, setHost] = useState(initial?.host || 'local');
  const [logService, setLogService] = useState(initial?.log_service || 'all');
  const [forceDirect, setForceDirect] = useState(Boolean(initial?.force_direct_telegram));
  const [checks, setChecks] = useState<AtomicCheckDef[]>(
    initial?.checks?.length ? initial.checks : [createEmptyCheck('http')],
  );
  const [logServices, setLogServices] = useState<LogServiceStat[]>([]);
  const [testing, setTesting] = useState(false);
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

  const hostOptions: MacSelectOption[] = [
    { value: 'local', label: '本机 (local · 自动绑定)' },
    ...hosts.map((h) => ({ value: h.name, label: h.name, meta: h.isLocal ? '本机' : h.host })),
  ];

  const logOptions: MacSelectOption[] = [
    { value: 'all', label: '不限 / 全部日志' },
    ...logServices.map((s) => ({
      value: s.service,
      label: s.service,
      meta: s.count.toLocaleString(),
      group: s.source_type === 'k8s' ? 'K8s / 容器' : '宿主机服务',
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

  const handleTest = async () => {
    setError('');
    setTesting(true);
    setTestResult(null);
    try {
      const res = await api.testService(buildPayload());
      setTestResult(res);
    } catch (e: any) {
      setError(e?.message || '测试探测失败');
    } finally {
      setTesting(false);
    }
  };

  const handleSave = async () => {
    setError('');
    if (!name.trim()) {
      setError('请填写服务名称');
      return;
    }
    if (!checks.length) {
      setError('请至少保留一项探测检查');
      return;
    }
    setSaving(true);
    try {
      const res = await api.saveService(buildPayload());
      onSaved(res.services, isEdit ? `已更新服务：${name.trim()}` : `已纳管服务：${name.trim()}`);
      onClose();
    } catch (e: any) {
      setError(e?.message || '保存失败');
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal-sheet" role="dialog" aria-modal="true" aria-label={isEdit ? '编辑监控服务' : '添加监控服务'}>
        <div className="modal-head">
          <div>
            <div className="modal-title">{isEdit ? '编辑监控服务' : '添加监控服务'}</div>
            <div className="modal-sub">将保存为独立声明文件 ~/.config/macmini-monitor/services.d/ui-*.yaml，30 秒热生效</div>
          </div>
          <button type="button" className="modal-close" onClick={onClose} aria-label="关闭">
            ×
          </button>
        </div>

        <div className="modal-body">
          <div className="form-grid">
            <label className="field">
              <span>服务名称</span>
              <input
                className="inp"
                placeholder="例如：Redis 缓存 / My API"
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </label>
            <label className="field">
              <span>服务标识 ID（可选）</span>
              <input
                className="inp mono"
                placeholder="自动生成，如 my-api"
                value={id}
                disabled={isEdit}
                onChange={(e) => setId(e.target.value)}
              />
            </label>
            <div className="field">
              <span>服务分组</span>
              <MacSelect value={group} options={GROUP_OPTIONS} onChange={(v) => setGroup(v as any)} minWidth={140} />
            </div>
            <div className="field">
              <span>归属主机</span>
              <MacSelect value={host} options={hostOptions} onChange={setHost} minWidth={140} />
            </div>
            <div className="field">
              <span>关联日志服务（查日志 & 告警附带报错）</span>
              <MacSelect
                value={logService}
                options={logOptions}
                onChange={setLogService}
                minWidth={140}
                menuMinWidth={250}
              />
            </div>
            <div className="field">
              <span>强制 Telegram 直发告警</span>
              <div style={{ display: 'flex', alignItems: 'center', gap: 10, height: 31 }}>
                <button
                  type="button"
                  className={`sw ${forceDirect ? 'on' : ''}`}
                  onClick={() => setForceDirect((v) => !v)}
                  aria-label="强制 Telegram 直发"
                />
                <span style={{ fontSize: 11.5, color: 'var(--w-text-2)' }}>
                  {forceDirect ? '绕过 Webhook 直接发 Telegram' : '遵循默认通道策略（Webhook + 降级）'}
                </span>
              </div>
            </div>
          </div>

          <div className="modal-sec-head">
            <span>组合探测检查（{checks.length} 项）</span>
            <button
              type="button"
              className="btn link"
              onClick={() => setChecks((prev) => [...prev, createEmptyCheck('tcp')])}
            >
              + 添加检查项
            </button>
          </div>

          <div className="checks-stack">
            {checks.map((chk, idx) => (
              <div className="check-card" key={idx}>
                <div className="check-card-top">
                  <MacSelect
                    value={chk.type}
                    options={CHECK_TYPE_OPTIONS}
                    onChange={(v) => changeCheckType(idx, v as AtomicCheckDef['type'])}
                    minWidth={160}
                  />
                  <MacSelect
                    value={chk.severity || 'critical'}
                    options={SEVERITY_OPTIONS}
                    onChange={(v) => updateCheck(idx, { severity: v as 'critical' | 'warn' })}
                    minWidth={128}
                  />
                  <input
                    className="inp"
                    placeholder="展示标签（可选）"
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
                      删除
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
                      <span style={{ fontSize: 11, color: 'var(--w-text-3)' }}>JSON 断言（可选）：</span>
                      <input
                        className="inp mono"
                        placeholder="路径如 gateway_state"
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
                        placeholder="期望值（留空仅判存在）"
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
                      placeholder="主机（默认 127.0.0.1）"
                      value={chk.host || '127.0.0.1'}
                      onChange={(e) => updateCheck(idx, { host: e.target.value })}
                      style={{ flex: 1 }}
                    />
                    <input
                      className="inp mono"
                      type="number"
                      placeholder="端口"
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
                      placeholder="进程名或命令行关键字（pgrep 匹配）"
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
                      placeholder="LaunchAgent Label，如 ai.hermes.gateway"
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
                      placeholder="Docker 容器名或关键字"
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
                      placeholder="Namespace（默认 default）"
                      value={chk.namespace || 'default'}
                      onChange={(e) => updateCheck(idx, { namespace: e.target.value })}
                      style={{ width: 150 }}
                    />
                    <input
                      className="inp mono"
                      placeholder="Pod 名称前缀，如 agent-platform-hub"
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
                      placeholder="Socket 路径，如 ~/.colima/default/docker.sock"
                      value={chk.path || ''}
                      onChange={(e) => updateCheck(idx, { path: e.target.value })}
                      style={{ flex: 1 }}
                    />
                    <input
                      className="inp mono"
                      placeholder="HTTP 路径（可选如 /_ping）"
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
                  探测结果：{testResult.status === 'up' ? '正常' : testResult.status === 'warn' ? '降级' : '异常'} ·{' '}
                  {testResult.summary}
                </span>
              </div>
              <div style={{ display: 'flex', flexWrap: 'wrap', gap: 5, marginTop: 6 }}>
                {testResult.layers.map((l, i) => (
                  <span key={i} className={`pill-tag ${l.state === 'ok' ? 'up' : l.state}`}>
                    {l.text}
                  </span>
                ))}
              </div>
            </div>
          )}

          {error && <div style={{ color: 'var(--w-red)', fontSize: 12, marginTop: 8 }}>{error}</div>}
        </div>

        <div className="modal-foot">
          <button type="button" className="btn" disabled={testing} onClick={() => void handleTest()}>
            {testing ? '测试中…' : '测试探测'}
          </button>
          <div style={{ display: 'flex', gap: 8 }}>
            <button type="button" className="btn" onClick={onClose}>
              取消
            </button>
            <button type="button" className="btn primary" disabled={saving} onClick={() => void handleSave()}>
              {saving ? '保存中…' : '保存并启用'}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
};

interface ServiceDiscoveryModalProps {
  onClose: () => void;
  onQuickAdd: (draft: ServiceDef) => Promise<void>;
  onCustomize: (draft: ServiceDef) => void;
}

export const ServiceDiscoveryModal: React.FC<ServiceDiscoveryModalProps> = ({
  onClose,
  onQuickAdd,
  onCustomize,
}) => {
  const [loading, setLoading] = useState(true);
  const [candidates, setCandidates] = useState<DiscoveredCandidate[]>([]);
  const [filter, setFilter] = useState<'all' | 'port' | 'container' | 'launchagent'>('all');
  const [addingKey, setAddingKey] = useState<string | null>(null);

  const scan = async () => {
    setLoading(true);
    try {
      const res = await api.discoverServices();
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
  }, [onClose]);

  const visible = candidates.filter((c) => filter === 'all' || c.kind === filter);

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal-sheet wide" role="dialog" aria-modal="true" aria-label="扫描本机服务">
        <div className="modal-head">
          <div>
            <div className="modal-title">扫描本机可监控服务</div>
            <div className="modal-sub">自动发现本机监听端口、Docker / K8s 容器与用户 LaunchAgents，一键生成探针</div>
          </div>
          <button type="button" className="modal-close" onClick={onClose} aria-label="关闭">
            ×
          </button>
        </div>

        <div className="modal-toolbar">
          <div className="seg sm">
            {(
              [
                ['all', `全部 (${candidates.length})`],
                ['port', `监听端口 (${candidates.filter((c) => c.kind === 'port').length})`],
                ['container', `容器与 K8s (${candidates.filter((c) => c.kind === 'container').length})`],
                ['launchagent', `LaunchAgents (${candidates.filter((c) => c.kind === 'launchagent').length})`],
              ] as const
            ).map(([k, lbl]) => (
              <button key={k} className={filter === k ? 'active' : ''} onClick={() => setFilter(k)}>
                {lbl}
              </button>
            ))}
          </div>
          <button type="button" className="btn" disabled={loading} onClick={() => void scan()}>
            {loading ? '扫描中…' : '重新扫描'}
          </button>
        </div>

        <div className="modal-body" style={{ paddingTop: 8 }}>
          {loading ? (
            <div style={{ padding: 36, textAlign: 'center', color: 'var(--w-text-3)' }}>正在扫描本机端口、容器与 LaunchAgents…</div>
          ) : visible.length === 0 ? (
            <div style={{ padding: 36, textAlign: 'center', color: 'var(--w-text-3)' }}>当前分类下未发现候选项</div>
          ) : (
            <div className="discover-list">
              {visible.map((c) => (
                <div className="discover-row" key={c.key}>
                  <div style={{ minWidth: 0 }}>
                    <div style={{ display: 'flex', alignItems: 'center', gap: 7 }}>
                      <strong style={{ fontSize: 13 }}>{c.title}</strong>
                      <span className="pill-tag">
                        {c.kind === 'port' ? '端口' : c.kind === 'container' ? '容器' : 'LaunchAgent'}
                      </span>
                      {c.alreadyMonitored && <span className="pill-tag up">疑似已纳管</span>}
                    </div>
                    <div className="mono" style={{ fontSize: 11, color: 'var(--w-text-2)', marginTop: 2 }}>
                      {c.subtitle}
                    </div>
                  </div>
                  <div style={{ display: 'flex', gap: 6, flexShrink: 0 }}>
                    <button type="button" className="btn" onClick={() => onCustomize(c.draft)}>
                      自定义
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
                      {addingKey === c.key ? '添加中…' : '+ 纳管'}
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
