import React, { useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../api';
import { useI18n } from '../i18n';
import type { LogEntry, LogHostStat, LogServiceStat } from '../types';
import { MacSelect, type MacSelectOption } from './MacSelect';

interface LogsViewProps {
  initialService: string;
}

export const LogsView: React.FC<LogsViewProps> = ({ initialService }) => {
  const { t } = useI18n();
  const lv = t.logs;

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

  const fmtLogTs = (ts: string): string => {
    const d = new Date(ts);
    if (Number.isNaN(d.getTime())) return ts.slice(11, 19);
    return d.toLocaleTimeString(t.langTag, { hour12: false });
  };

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
      setError(e?.message || lv.queryFailed);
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
      { value: 'all', label: lv.allServices(services.length), meta: totalCount ? totalCount.toLocaleString() : undefined },
    ];
    const k8sSvcs = services.filter((s) => s.source_type === 'k8s');
    const hostSvcs = services.filter((s) => s.source_type !== 'k8s');
    for (const s of hostSvcs) {
      opts.push({
        value: s.service,
        label: s.service,
        meta: s.count.toLocaleString(),
        group: lv.groupHost,
      });
    }
    for (const s of k8sSvcs) {
      opts.push({
        value: s.service,
        label: s.service,
        meta: s.count.toLocaleString(),
        group: lv.groupK8s,
      });
    }
    if (service !== 'all' && !opts.some((o) => o.value === service)) {
      opts.splice(1, 0, { value: service, label: service });
    }
    return opts;
  }, [services, totalCount, service, lv]);

  const hostOptions = useMemo<MacSelectOption[]>(() => {
    return [
      { value: 'all', label: lv.allHosts(hosts.length) },
      ...hosts.map((h) => ({ value: h.host, label: h.host, meta: h.count.toLocaleString() })),
    ];
  }, [hosts, lv]);

  const levelOptions = useMemo<MacSelectOption[]>(
    () => [
      { value: 'all', label: lv.allLevels },
      { value: 'error', label: 'ERROR / FATAL', dotColor: 'var(--w-red-bar)' },
      { value: 'warn', label: 'WARN', dotColor: 'var(--w-orange-bar)' },
      { value: 'info', label: 'INFO', dotColor: 'var(--w-text-3)' },
    ],
    [lv],
  );

  const sinceOptions = useMemo<MacSelectOption[]>(
    () => [
      { value: '15m', label: lv.since15m },
      { value: '1h', label: lv.since1h },
      { value: '6h', label: lv.since6h },
      { value: '24h', label: lv.since24h },
      { value: '7d', label: lv.since7d },
    ],
    [lv],
  );

  return (
    <div className="pane-page">
      <div className="toolbar">
        <div>
          <div className="page-title">{lv.title}</div>
          <div className="page-sub tnum">{lv.sub(totalCount.toLocaleString(), services.length)}</div>
        </div>
        <div style={{ display: 'flex', gap: 8 }}>
          <button
            className="btn"
            style={liveTail ? { borderColor: 'var(--w-blue)', color: 'var(--w-blue)' } : undefined}
            onClick={() => setLiveTail((v) => !v)}
          >
            <span className={`sdot ${liveTail ? 'up' : 'off'}`} />
            {liveTail ? lv.liveTailOn : lv.liveTailOff}
          </button>
          <a className="btn" href="/select/vmui/" target="_blank" rel="noreferrer">
            {lv.openVmui}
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
            ariaLabel={lv.ariaHost}
            value={host}
            options={hostOptions}
            onChange={setHost}
            minWidth={144}
            menuMinWidth={210}
          />
        )}

        <MacSelect
          ariaLabel={lv.ariaService}
          value={service}
          options={serviceOptions}
          onChange={setService}
          minWidth={172}
          menuMinWidth={268}
        />

        <MacSelect
          ariaLabel={lv.ariaLevel}
          value={level}
          options={levelOptions}
          onChange={setLevel}
          minWidth={120}
          menuMinWidth={164}
        />

        <MacSelect
          ariaLabel={lv.ariaSince}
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
            placeholder={lv.searchPlaceholder}
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
        </div>
        <button className="btn" type="submit" disabled={loading}>
          {loading ? lv.searching : lv.search}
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
            {loading ? lv.searching : lv.empty}
          </div>
        ) : (
          entries.map((r, i) => {
            const isErr = /error|fatal|crit|panic/i.test(r.level);
            const isWarn = /warn/i.test(r.level);
            const col = isErr ? 'var(--w-red)' : isWarn ? 'var(--w-orange)' : 'var(--w-text-2)';
            return (
              <div className="log-r" key={`${r.ts}_${i}`}>
                <span className="l-ts" style={{ color: 'var(--w-text-3)' }}>{fmtLogTs(r.ts)}</span>
                <span className="l-lvl" style={{ fontWeight: 600, color: col }}>{r.level.toUpperCase().slice(0, 5)}</span>
                <span
                  className="l-svc"
                  style={{ color: 'var(--w-text-2)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}
                  title={`${r.source_type} / ${r.service}`}
                >
                  {r.service}
                </span>
                <span className="l-msg" style={{ wordBreak: 'break-word' }}>{r.msg}</span>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
};
