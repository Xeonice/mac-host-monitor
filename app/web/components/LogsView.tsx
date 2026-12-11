import React, { useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../api';
import type { LogEntry, LogHostStat, LogServiceStat } from '../types';
import { MacSelect, type MacSelectOption } from './MacSelect';

interface LogsViewProps {
  initialService: string;
}

function fmtLogTs(ts: string): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return ts.slice(11, 19);
  return d.toLocaleTimeString('zh-CN', { hour12: false });
}

export const LogsView: React.FC<LogsViewProps> = ({ initialService }) => {
  const [hosts, setHosts] = useState<LogHostStat[]>([]);
  const [host, setHost] = useState('all');
  const [services, setServices] = useState<LogServiceStat[]>([]);
  const [service, setService] = useState(initialService || 'all');
  const [level, setLevel] = useState('all');
  const [since, setSince] = useState('1h');
  const [q, setQ] = useState('');
  const [entries, setEntries] = useState<LogEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  const [liveTail, setLiveTail] = useState(false);
  const esRef = useRef<EventSource | null>(null);

  useEffect(() => {
    setService(initialService || 'all');
  }, [initialService]);

  useEffect(() => {
    void api.getLogServices('24h').then((r) => setServices(r.services)).catch(() => {});
    void api.getLogHosts('24h').then((r) => setHosts(r.hosts)).catch(() => {});
  }, []);

  const fetchLogs = async () => {
    setLoading(true);
    setError('');
    try {
      const res = await api.queryLogs({ host, service, level, q, since, limit: 150 });
      setEntries(res.entries);
    } catch (e: any) {
      setError(e?.message || '日志查询失败');
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void fetchLogs();
  }, [host, service, level, since]);

  useEffect(() => {
    if (esRef.current) {
      esRef.current.close();
      esRef.current = null;
    }
    if (!liveTail) return;
    const qs = new URLSearchParams();
    if (host !== 'all') qs.set('host', host);
    if (service !== 'all') qs.set('service', service);
    if (level !== 'all') qs.set('level', level);
    if (q.trim()) qs.set('q', q.trim());
    const es = new EventSource(`/api/logs/tail?${qs.toString()}`);
    es.addEventListener('log', (ev) => {
      try {
        const entry = JSON.parse((ev as MessageEvent).data) as LogEntry;
        setEntries((prev) => [entry, ...prev].slice(0, 200));
      } catch {
        // skip
      }
    });
    esRef.current = es;
    return () => {
      es.close();
      esRef.current = null;
    };
  }, [liveTail, host, service, level, q]);

  const totalCount = services.reduce((s, x) => s + x.count, 0);

  const serviceOptions = useMemo<MacSelectOption[]>(() => {
    const opts: MacSelectOption[] = [
      { value: 'all', label: `全部服务 (${services.length})`, meta: totalCount ? totalCount.toLocaleString() : undefined },
    ];
    const k8sSvcs = services.filter((s) => s.source_type === 'k8s');
    const hostSvcs = services.filter((s) => s.source_type !== 'k8s');
    for (const s of hostSvcs) {
      opts.push({
        value: s.service,
        label: s.service,
        meta: s.count.toLocaleString(),
        group: '宿主机服务',
      });
    }
    for (const s of k8sSvcs) {
      opts.push({
        value: s.service,
        label: s.service,
        meta: s.count.toLocaleString(),
        group: 'K8s / 容器',
      });
    }
    if (service !== 'all' && !opts.some((o) => o.value === service)) {
      opts.splice(1, 0, { value: service, label: service });
    }
    return opts;
  }, [services, totalCount, service]);

  const hostOptions = useMemo<MacSelectOption[]>(() => {
    return [
      { value: 'all', label: `全部主机 (${hosts.length})` },
      ...hosts.map((h) => ({ value: h.host, label: h.host, meta: h.count.toLocaleString() })),
    ];
  }, [hosts]);

  const levelOptions: MacSelectOption[] = [
    { value: 'all', label: '全部级别' },
    { value: 'error', label: 'ERROR / FATAL', dotColor: 'var(--w-red-bar)' },
    { value: 'warn', label: 'WARN', dotColor: 'var(--w-orange-bar)' },
    { value: 'info', label: 'INFO', dotColor: 'var(--w-text-3)' },
  ];

  const sinceOptions: MacSelectOption[] = [
    { value: '15m', label: '最近 15 分钟' },
    { value: '1h', label: '最近 1 小时' },
    { value: '6h', label: '最近 6 小时' },
    { value: '24h', label: '最近 24 小时' },
    { value: '7d', label: '最近 7 天' },
  ];

  return (
    <div className="pane-page">
      <div className="toolbar">
        <div>
          <div className="page-title">统一日志检索</div>
          <div className="page-sub tnum">
            直连本机 VictoriaLogs（24h 已采集 {totalCount.toLocaleString()} 条 · 覆盖 {services.length} 个服务 · 保留 14 天）
          </div>
        </div>
        <div style={{ display: 'flex', gap: 8 }}>
          <button
            className="btn"
            style={liveTail ? { borderColor: 'var(--w-blue)', color: 'var(--w-blue)' } : undefined}
            onClick={() => setLiveTail((v) => !v)}
          >
            <span className={`sdot ${liveTail ? 'up' : 'off'}`} />
            {liveTail ? 'Live Tail：开' : 'Live Tail：关'}
          </button>
          <a className="btn" href="/select/vmui/" target="_blank" rel="noreferrer">
            原版 vmui ↗
          </a>
        </div>
      </div>

      <form
        className="log-bar"
        onSubmit={(e) => {
          e.preventDefault();
          void fetchLogs();
        }}
      >
        {hosts.length > 1 && (
          <MacSelect
            ariaLabel="选择主机"
            value={host}
            options={hostOptions}
            onChange={setHost}
            minWidth={144}
            menuMinWidth={210}
          />
        )}

        <MacSelect
          ariaLabel="选择服务"
          value={service}
          options={serviceOptions}
          onChange={setService}
          minWidth={172}
          menuMinWidth={268}
        />

        <MacSelect
          ariaLabel="选择日志级别"
          value={level}
          options={levelOptions}
          onChange={setLevel}
          minWidth={120}
          menuMinWidth={164}
        />

        <MacSelect
          ariaLabel="选择时间范围"
          value={since}
          options={sinceOptions}
          onChange={setSince}
          minWidth={118}
          menuMinWidth={146}
        />

        <div className="search-wrap grow">
          <svg
            className="search-ico"
            width="13"
            height="13"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <circle cx="11" cy="11" r="7" />
            <path d="m20 20-3.5-3.5" />
          </svg>
          <input
            className="inp search-inp"
            placeholder="输入关键词或 LogsQL 表达式，回车检索…"
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
        </div>
        <button className="btn" type="submit" disabled={loading}>
          {loading ? '查询中…' : '检索'}
        </button>
      </form>

      {error && (
        <div className="card" style={{ marginBottom: 12, color: 'var(--w-red)' }}>
          {error}
        </div>
      )}

      <div className="log-list">
        {entries.length === 0 ? (
          <div style={{ padding: 28, textAlign: 'center', color: 'var(--w-text-3)' }}>
            {loading ? '检索中…' : '当前时间范围与条件下无匹配日志'}
          </div>
        ) : (
          entries.map((r, i) => {
            const isErr = /error|fatal|crit|panic/i.test(r.level);
            const isWarn = /warn/i.test(r.level);
            const col = isErr ? 'var(--w-red)' : isWarn ? 'var(--w-orange)' : 'var(--w-text-2)';
            return (
              <div className="log-r" key={`${r.ts}_${i}`}>
                <span style={{ color: 'var(--w-text-3)' }}>{fmtLogTs(r.ts)}</span>
                <span style={{ fontWeight: 600, color: col }}>{r.level.toUpperCase().slice(0, 5)}</span>
                <span
                  className="l-svc"
                  style={{ color: 'var(--w-text-2)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}
                  title={`${r.source_type} / ${r.service}`}
                >
                  {r.service}
                </span>
                <span style={{ wordBreak: 'break-word' }}>{r.msg}</span>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
};
