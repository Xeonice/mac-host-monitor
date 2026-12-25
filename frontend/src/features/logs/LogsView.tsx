import React, { useEffect, useMemo, useRef, useState } from 'react';
import { api, apiUrl } from '../../shared/api';
import { useAsyncResource } from '../../shared/hooks/useAsyncResource';
import { useEventSource } from '../../shared/hooks/useEventSource';
import { useI18n } from '../../shared/i18n';
import { formatLocalTime } from '../../shared/lib/format';
import { buildLogServiceOptions } from '../../shared/lib/services';
import type { HostSummary, LogEntry, LogHostStat, LogServiceStat } from '../../shared/types';
import { AsyncState, StaleNotice } from '../../shared/ui/AsyncState';
import { MacSelect, type MacSelectOption } from '../../shared/ui/MacSelect';
import { SearchIcon } from '../../shared/ui/icons';

interface LogsViewProps {
  initialService: string;
  selectedHost?: string;
  managedHosts?: HostSummary[];
}

interface LogsQueryResult {
  entries: LogEntry[];
  resolvedSince: string;
}

async function queryLogsWithAutoWiden(params: {
  host: string;
  service: string;
  level: string;
  q: string;
  since: string;
  allowAutoWiden: boolean;
}): Promise<LogsQueryResult> {
  const { host, service, level, q, since, allowAutoWiden } = params;
  const res = await api.queryLogs({ host, service, level, q, since, limit: 150 });
  if (
    res.entries.length === 0 &&
    allowAutoWiden &&
    since === '1h' &&
    host !== 'all' &&
    service === 'all' &&
    level === 'all' &&
    !q.trim()
  ) {
    for (const widerSince of ['24h', '7d'] as const) {
      const wider = await api.queryLogs({ host, service, level, q, since: widerSince, limit: 150 });
      if (wider.entries.length > 0) {
        return { entries: wider.entries, resolvedSince: widerSince };
      }
    }
  }
  return { entries: res.entries, resolvedSince: since };
}

const EMPTY_LOG_ENTRIES: LogEntry[] = [];
const EMPTY_LOG_HOSTS: LogHostStat[] = [];
const EMPTY_LOG_SERVICES: LogServiceStat[] = [];
const EMPTY_MANAGED_HOSTS: HostSummary[] = [];

export const LogsView: React.FC<LogsViewProps> = ({
  initialService,
  selectedHost = '',
  managedHosts = EMPTY_MANAGED_HOSTS,
}) => {
  const { t } = useI18n();
  const lv = t.logs;

  const [host, setHost] = useState(() => selectedHost || 'all');
  const [service, setService] = useState(initialService || 'all');
  const [level, setLevel] = useState('all');
  const [since, setSince] = useState('1h');
  const [q, setQ] = useState('');
  const [submittedQ, setSubmittedQ] = useState('');
  const [liveTail, setLiveTail] = useState(false);

  const prevSelectedHostRef = useRef(selectedHost);
  const userPickedSinceRef = useRef(false);

  const fmtLogTs = (ts: string): string => formatLocalTime(ts, t.langTag, ts.slice(11, 19));

  useEffect(() => {
    setService(initialService || 'all');
  }, [initialService]);

  useEffect(() => {
    if (selectedHost && selectedHost !== prevSelectedHostRef.current) {
      prevSelectedHostRef.current = selectedHost;
      setHost(selectedHost);
      setService('all');
      userPickedSinceRef.current = false;
    } else if (selectedHost) {
      prevSelectedHostRef.current = selectedHost;
    }
  }, [selectedHost]);

  const handleHostChange = (nextHost: string) => {
    setHost(nextHost);
    setService('all');
    userPickedSinceRef.current = false;
  };

  const handleSinceChange = (nextSince: string) => {
    userPickedSinceRef.current = true;
    setSince(nextSince);
  };

  const queryKey = `${host}|${service}|${level}|${since}|${submittedQ}`;

  const {
    data: logData,
    loading,
    refreshing,
    error,
    lastLoadedAt,
    reload: reloadLogs,
    setData: setLogData,
  } = useAsyncResource<LogsQueryResult>(
    () =>
      queryLogsWithAutoWiden({
        host,
        service,
        level,
        q: submittedQ,
        since,
        allowAutoWiden: !userPickedSinceRef.current,
      }),
    [host, service, level, since, submittedQ],
    { resetKey: queryKey },
  );

  const effectiveSince = logData?.resolvedSince ?? since;
  const entries = logData?.entries ?? EMPTY_LOG_ENTRIES;

  const { data: logHostsData } = useAsyncResource<LogHostStat[]>(
    () => api.getLogHosts(effectiveSince).then((r) => r.hosts),
    [effectiveSince],
  );
  const hosts = logHostsData ?? EMPTY_LOG_HOSTS;

  const { data: logServicesData } = useAsyncResource<LogServiceStat[]>(
    () => api.getLogServices(effectiveSince, host).then((r) => r.services),
    [effectiveSince, host],
    { resetKey: host },
  );
  const services = logServicesData ?? EMPTY_LOG_SERVICES;

  const tailUrl = liveTail
    ? apiUrl('/api/logs/tail', {
        host: host !== 'all' ? host : undefined,
        service: service !== 'all' ? service : undefined,
        level: level !== 'all' ? level : undefined,
        q: submittedQ.trim() || undefined,
      })
    : null;

  const { reconnecting: tailReconnecting } = useEventSource(tailUrl, {
    enabled: liveTail,
    events: {
      log: (raw) => {
        try {
          const entry = JSON.parse(raw) as LogEntry;
          setLogData((prev) => ({
            entries: [entry, ...(prev?.entries ?? [])].slice(0, 200),
            resolvedSince: prev?.resolvedSince ?? effectiveSince,
          }));
        } catch {
          // skip
        }
      },
    },
  });

  const mergedHosts = useMemo<LogHostStat[]>(() => {
    const out = [...hosts];
    const seen = new Set(out.map((h) => h.host.toLowerCase()));
    for (const mh of managedHosts) {
      if (mh.name && !seen.has(mh.name.toLowerCase())) {
        seen.add(mh.name.toLowerCase());
        out.push({ host: mh.name, count: 0 });
      }
    }
    if (host !== 'all' && !seen.has(host.toLowerCase())) {
      out.push({ host, count: 0 });
    }
    return out;
  }, [hosts, managedHosts, host]);

  const totalCount = services.reduce((s, x) => s + x.count, 0);

  const serviceOptions = useMemo<MacSelectOption[]>(
    () =>
      buildLogServiceOptions({
        services,
        selected: service,
        allOption: {
          value: 'all',
          label: lv.allServices(services.length),
          meta: totalCount ? totalCount.toLocaleString() : undefined,
        },
        groupHost: lv.groupHost,
        groupK8s: lv.groupK8s,
      }),
    [services, totalCount, service, lv],
  );

  const hostOptions = useMemo<MacSelectOption[]>(() => {
    return [
      { value: 'all', label: lv.allHosts(mergedHosts.length) },
      ...mergedHosts.map((h) => ({ value: h.host, label: h.host, meta: h.count.toLocaleString() })),
    ];
  }, [mergedHosts, lv]);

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

  const sinceLabel = sinceOptions.find((o) => o.value === effectiveSince)?.label || effectiveSince;
  const hasActiveFilter = service !== 'all' || level !== 'all' || Boolean(submittedQ.trim());

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (q !== submittedQ) {
      setSubmittedQ(q);
    } else {
      void reloadLogs();
    }
  };

  return (
    <div className="pane-page">
      <div className="toolbar">
        <div>
          <div className="page-title">{lv.title}</div>
          <div className="page-sub tnum">{lv.sub(totalCount.toLocaleString(), services.length, sinceLabel)}</div>
        </div>
        <div style={{ display: 'flex', gap: 8 }}>
          <button
            className="btn"
            style={
              liveTail
                ? {
                    borderColor: tailReconnecting ? 'var(--w-orange)' : 'var(--w-blue)',
                    color: tailReconnecting ? 'var(--w-orange)' : 'var(--w-blue)',
                  }
                : undefined
            }
            onClick={() => setLiveTail((v) => !v)}
          >
            <span className={`sdot ${liveTail ? (tailReconnecting ? 'warn' : 'up') : 'off'}`} />
            {liveTail ? (tailReconnecting ? lv.liveTailReconnecting : lv.liveTailOn) : lv.liveTailOff}
          </button>
          <a className="btn" href={apiUrl('/select/vmui/')} target="_blank" rel="noreferrer">
            {lv.openVmui}
          </a>
        </div>
      </div>

      <form className="log-bar" onSubmit={handleSubmit}>
        {mergedHosts.length > 1 && (
          <MacSelect
            ariaLabel={lv.ariaHost}
            value={host}
            options={hostOptions}
            onChange={handleHostChange}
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
          value={effectiveSince}
          options={sinceOptions}
          onChange={handleSinceChange}
          minWidth={118}
          menuMinWidth={146}
        />

        <div className="search-wrap grow">
          <SearchIcon className="search-ico" size={13} strokeWidth={2} aria-hidden="true" />
          <input
            className="inp search-inp"
            placeholder={lv.searchPlaceholder}
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
        </div>
        <button className="btn" type="submit" disabled={refreshing}>
          {refreshing ? lv.searching : lv.search}
        </button>
      </form>

      {error && logData !== null && entries.length > 0 && (
        <StaleNotice error={error} lastLoadedAt={lastLoadedAt} onRetry={() => void reloadLogs()} />
      )}

      <div className="log-list">
        {logData === null || entries.length === 0 ? (
          <AsyncState
            loading={loading}
            error={error}
            empty={!loading && !error}
            loadingText={lv.searching}
            emptyText={lv.empty}
            onRetry={() => void reloadLogs()}
          >
            {!loading &&
              !error &&
              (effectiveSince === '15m' ||
                effectiveSince === '1h' ||
                effectiveSince === '6h' ||
                effectiveSince === '24h' ||
                hasActiveFilter) && (
                <div style={{ display: 'flex', justifyContent: 'center', gap: 8, flexWrap: 'wrap' }}>
                  {(effectiveSince === '15m' || effectiveSince === '1h' || effectiveSince === '6h') && (
                    <button type="button" className="btn" onClick={() => handleSinceChange('24h')}>
                      {lv.expand24h}
                    </button>
                  )}
                  {effectiveSince === '24h' && (
                    <button type="button" className="btn" onClick={() => handleSinceChange('7d')}>
                      {lv.expand7d}
                    </button>
                  )}
                  {hasActiveFilter && (
                    <button
                      type="button"
                      className="btn"
                      onClick={() => {
                        setService('all');
                        setLevel('all');
                        setQ('');
                        setSubmittedQ('');
                      }}
                    >
                      {lv.resetFilters}
                    </button>
                  )}
                </div>
              )}
          </AsyncState>
        ) : (
          entries.map((r, i) => {
            const isErr = /error|fatal|crit|panic/i.test(r.level);
            const isWarn = /warn/i.test(r.level);
            const col = isErr ? 'var(--w-red)' : isWarn ? 'var(--w-orange)' : 'var(--w-text-2)';
            const showHostPrefix = host === 'all' && mergedHosts.length > 1 && Boolean(r.host);
            return (
              <div className="log-r" key={`${r.ts}_${i}`}>
                <span className="l-ts" style={{ color: 'var(--w-text-3)' }}>{fmtLogTs(r.ts)}</span>
                <span className="l-lvl" style={{ fontWeight: 600, color: col }}>{r.level.toUpperCase().slice(0, 5)}</span>
                <span
                  className="l-svc"
                  style={{ color: 'var(--w-text-2)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}
                  title={`${r.host ? `${r.host} · ` : ''}${r.source_type} / ${r.service}`}
                >
                  {showHostPrefix && <span style={{ color: 'var(--w-text-3)' }}>{r.host}/</span>}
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
