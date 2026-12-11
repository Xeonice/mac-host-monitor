'use client';

import React, { useEffect, useMemo, useRef, useState } from 'react';
import { COPY, type Locale } from '../lib/i18n';
import { MacSelect } from './MacSelect';

type TabKey = 'perf' | 'services' | 'containers' | 'logs' | 'alerts';
type RangeKey = '1h' | '24h' | '7d' | '30d';
type SortDir = 'asc' | 'desc';
type ContainerSortKey = 'name' | 'cat' | 'status' | 'cpu' | 'mem';
type ProcessSortKey = 'pid' | 'name' | 'cpu' | 'rssMb';

interface SortRule<K extends string> {
  key: K;
  dir: SortDir;
}

interface HostMonitorPreviewProps {
  locale: Locale;
  onLocaleChange: (l: Locale) => void;
  dark: boolean;
  onDarkChange: (d: boolean) => void;
  onJumpBuilder: () => void;
  frameRef: React.RefObject<HTMLDivElement | null>;
}

const HOSTS = [
  {
    name: 'mac-mini-hub',
    chip: 'Apple M5 Pro',
    cores: '6 S-Core + 12 P-Core',
    ram: 64,
    os: 'macOS 26.2',
    uptime: { zh: '19 天 4 小时', en: '19d 4h', ja: '19 日 4 時間' },
    cpu: 22.6,
    memUsed: 49.8,
    pressure: 42,
    swap: '4.10 / 8.00 GB',
    gpu: 14.2,
    sysW: 25.4,
    temp: 61.8,
    fan: 1000,
  },
  {
    name: 'mac-studio-node',
    chip: 'Apple M4 Max',
    cores: '12 P-Core + 4 E-Core',
    ram: 128,
    os: 'macOS 26.2',
    uptime: { zh: '42 天 11 小时', en: '42d 11h', ja: '42 日 11 時間' },
    cpu: 36.4,
    memUsed: 74.2,
    pressure: 31,
    swap: '0.80 / 8.00 GB',
    gpu: 28.5,
    sysW: 41.2,
    temp: 54.6,
    fan: 1320,
  },
];

const INITIAL_SERVICES = [
  {
    id: 'hermes-gateway',
    name: 'hermes-gateway',
    group: 'host' as const,
    uptime: 99.98,
    ms: 12,
    logSvc: 'hermes-gateway',
    layers: ['Launchd running', 'HTTP 200', 'JSON status=ok'],
  },
  {
    id: 'cloudflared',
    name: 'cloudflared-tunnel',
    group: 'host' as const,
    uptime: 100.0,
    ms: 9,
    logSvc: 'cloudflared',
    layers: ['Launchd running', 'QUIC edge x4'],
  },
  {
    id: 'sandbox-mgr',
    name: 'agents-sandbox-manager',
    group: 'k8s' as const,
    uptime: 99.95,
    ms: 18,
    logSvc: 'sandbox-system/manager',
    layers: ['K8s Pod 2/2 Ready', 'Auto-discovered'],
  },
  {
    id: 'sandbox-gw',
    name: 'sandbox-gateway',
    group: 'k8s' as const,
    uptime: 100.0,
    ms: 7,
    logSvc: 'sandbox-system/gateway',
    layers: ['K8s Pod 1/1 Ready', 'TCP 8080 OK'],
  },
  {
    id: 'monitor-stack',
    name: 'Monitor & Log Stack',
    group: 'monitor' as const,
    uptime: 100.0,
    ms: 4,
    logSvc: 'node-agent',
    layers: ['Node Gateway :8096', 'VictoriaLogs :9428', 'Vector active', 'CF Tunnel online'],
  },
];

const CONTAINERS = [
  { name: 'hermes-mcp-proxy', cat: 'Docker', status: 'Up 14 days', cpu: 3.12, mem: 228, svc: 'hermes-gateway' },
  { name: 'agents-sandbox-manager (ctrl)', cat: 'K8s · sandbox-system', status: 'Up 33 hours', cpu: 2.15, mem: 264, svc: 'sandbox-system/manager' },
  { name: 'agent-platform-prometheus (prom)', cat: 'K8s · default', status: 'Up 2 hours', cpu: 1.48, mem: 312, svc: 'sandbox-system/manager' },
  { name: 'sandbox-gateway (gateway)', cat: 'K8s · sandbox-system', status: 'Up 33 hours', cpu: 0.86, mem: 142, svc: 'sandbox-system/gateway' },
  { name: 'agent-platform-postgres (pg)', cat: 'K8s · default', status: 'Up 33 hours', cpu: 0.65, mem: 418, svc: 'sandbox-system/manager' },
  { name: 'agent-platform-grafana (grafana)', cat: 'K8s · default', status: 'Up 2 hours', cpu: 0.42, mem: 118, svc: 'sandbox-system/gateway' },
  { name: 'coredns-54bf7cdff9 (coredns)', cat: 'K8s · kube-system', status: 'Up 33 hours', cpu: 0.18, mem: 46, svc: 'victorialogs' },
];

const PROCESSES = [
  { pid: 1421, name: 'orbstack-vm', cpu: 11.4, rssMb: 2840, memPct: 4.4, args: '/Applications/OrbStack.app/Contents/MacOS/orbstack-helper' },
  { pid: 892, name: 'victorialogs', cpu: 2.1, rssMb: 214, memPct: 0.3, args: '/opt/homebrew/bin/victoria-logs -retentionPeriod=14d' },
  { pid: 904, name: 'vector', cpu: 1.6, rssMb: 128, memPct: 0.2, args: '/opt/homebrew/bin/vector --watch-config --config-dir vector.d' },
  { pid: 1108, name: 'cloudflared', cpu: 0.8, rssMb: 64, memPct: 0.1, args: 'cloudflared tunnel --no-autoupdate run mac-host-monitor' },
  { pid: 761, name: 'macmon', cpu: 0.5, rssMb: 24, memPct: 0.0, args: 'macmon pipe --interval 2000' },
];

const INITIAL_LOGS = [
  { ts: '16:59:18', lvl: 'INFO', svc: 'hermes-gateway', msg: 'GET /health 200 ok latency=11ms upstream_mcp=4' },
  { ts: '16:59:14', lvl: 'INFO', svc: 'victorialogs', msg: 'flushed 248 log lines (retention=14d, ratio=4.3x)' },
  { ts: '16:59:09', lvl: 'WARN', svc: 'sandbox-system/manager', msg: 'warm sandbox pool below threshold (ready=2/3), scaling' },
  { ts: '16:58:55', lvl: 'INFO', svc: 'cloudflared', msg: 'quic edge connection healthy rtt=16ms access_jwt=rs256' },
  { ts: '16:58:42', lvl: 'ERROR', svc: 'sandbox-system/manager', msg: 'error getting mmds token: dial tcp 169.254.169.254:80: connection refused' },
  { ts: '16:58:31', lvl: 'INFO', svc: 'node-agent', msg: 'telemetry pushed host=mac-studio-node cpu=36.4% rpc=connected' },
  { ts: '16:58:19', lvl: 'INFO', svc: 'sandbox-system/gateway', msg: '10.42.0.1 "GET /healthz HTTP/1.1" 200 kube-probe/1.35' },
];

const CORE_BARS = [44, 39, 34, 28, 25, 21, 31, 27, 24, 22, 19, 18, 16, 15, 14, 13, 12, 11];

interface PreviewBucket {
  timeLabel: string;
  status: 'up' | 'warn' | 'down';
  total: number;
  upCount: number;
  warnCount: number;
  downCount: number;
  uptimePct: number;
  avgMs: number;
  maxMs: number;
  incident?: {
    ts: string;
    status: 'warn' | 'down';
    summary: string;
    failedLayers: string[];
  };
}

function pad2(n: number): string {
  return n < 10 ? `0${n}` : String(n);
}

function formatSlotLabel(range: RangeKey, idx: number, count: number): string {
  // Deterministic anchor: 2026-12-11 17:00
  const baseDay = 11;
  const baseMonth = 12;
  const stepBack = count - 1 - idx;
  if (range === '1h') {
    const endMinTotal = 17 * 60 - stepBack * 2;
    const startMinTotal = endMinTotal - 2;
    const sh = Math.floor((startMinTotal + 1440) / 60) % 24;
    const sm = (startMinTotal + 1440) % 60;
    const eh = Math.floor((endMinTotal + 1440) / 60) % 24;
    const em = (endMinTotal + 1440) % 60;
    return `${pad2(baseMonth)}-${pad2(baseDay)} ${pad2(sh)}:${pad2(sm)} – ${pad2(eh)}:${pad2(em)}`;
  }
  if (range === '24h') {
    const endMinTotal = 17 * 60 - stepBack * 30;
    const startMinTotal = endMinTotal - 30;
    const dayShift = startMinTotal < 0 ? -1 : 0;
    const sh = Math.floor((startMinTotal + 1440) / 60) % 24;
    const sm = (startMinTotal + 1440) % 60;
    const eh = Math.floor((endMinTotal + 1440) / 60) % 24;
    const em = (endMinTotal + 1440) % 60;
    return `${pad2(baseMonth)}-${pad2(baseDay + dayShift)} ${pad2(sh)}:${pad2(sm)} – ${pad2(eh)}:${pad2(em)}`;
  }
  if (range === '7d') {
    const endHourTotal = 16 - stepBack * 4;
    const startHourTotal = endHourTotal - 4;
    const dayOffset = Math.floor(startHourTotal / 24);
    const d = baseDay + dayOffset;
    const sh = ((startHourTotal % 24) + 24) % 24;
    const eh = ((endHourTotal % 24) + 24) % 24;
    return `${pad2(baseMonth)}-${pad2(d)} ${pad2(sh)}:00 – ${pad2(eh)}:00`;
  }
  // 30d: daily buckets ending Dec 11
  const d = new Date(Date.UTC(2026, 11, 11 - stepBack));
  return `${d.getUTCFullYear()}-${pad2(d.getUTCMonth() + 1)}-${pad2(d.getUTCDate())}`;
}

function buildPreviewBuckets(
  svcId: string,
  baseMs: number,
  range: RangeKey,
  incHermes: string,
  incSandbox: string,
): { buckets: PreviewBucket[]; uptimePct: number } {
  const spec: Record<RangeKey, { count: number; probesPerBucket: number }> = {
    '1h': { count: 30, probesPerBucket: 4 },
    '24h': { count: 48, probesPerBucket: 60 },
    '7d': { count: 42, probesPerBucket: 480 },
    '30d': { count: 30, probesPerBucket: 2880 },
  };
  const { count, probesPerBucket } = spec[range];
  const hermesWarnIdx = range === '1h' ? 19 : range === '24h' ? 32 : range === '7d' ? 35 : 27;
  const sandboxDownIdx = range === '1h' ? -1 : range === '24h' ? 14 : range === '7d' ? 24 : 22;

  let totalAll = 0;
  let upAll = 0;

  const buckets: PreviewBucket[] = Array.from({ length: count }, (_, idx) => {
    const jitter = ((idx * 7 + baseMs) % 5) - 2;
    const avgMs = Math.max(2, baseMs + jitter);
    let maxMs = avgMs + 3 + (idx % 4);
    let warnCount = 0;
    let downCount = 0;
    let incident: PreviewBucket['incident'];

    if (svcId === 'hermes-gateway' && idx === hermesWarnIdx) {
      warnCount = range === '1h' ? 1 : 2;
      maxMs = 184;
      const incTs = range === '1h' ? '16:39:12' : range === '24h' ? '09:14:30' : '14:11:30';
      incident = {
        ts: incTs,
        status: 'warn',
        summary: incHermes,
        failedLayers: ['HTTP 504 Timeout'],
      };
    } else if (svcId === 'sandbox-mgr' && idx === sandboxDownIdx) {
      downCount = 1;
      maxMs = 148;
      const incTs = range === '24h' ? '00:18:12' : '09:42:12';
      incident = {
        ts: incTs,
        status: 'down',
        summary: incSandbox,
        failedLayers: ['K8s Pod 1/2 Ready'],
      };
    }

    const upCount = Math.max(0, probesPerBucket - warnCount - downCount);
    totalAll += probesPerBucket;
    upAll += upCount;
    const status: PreviewBucket['status'] = downCount > 0 ? 'down' : warnCount > 0 ? 'warn' : 'up';
    return {
      timeLabel: formatSlotLabel(range, idx, count),
      status,
      total: probesPerBucket,
      upCount,
      warnCount,
      downCount,
      uptimePct: Number(((upCount / probesPerBucket) * 100).toFixed(2)),
      avgMs,
      maxMs,
      ...(incident ? { incident } : {}),
    };
  });

  const uptimePct = totalAll > 0 ? Number(((upAll / totalAll) * 100).toFixed(2)) : 100;
  return { buckets, uptimePct };
}

const PreviewUptimeStrip: React.FC<{
  buckets: PreviewBucket[];
  range: RangeKey;
  copy: (typeof COPY)['zh']['app']['services'];
  onInspectIncident: () => void;
}> = ({ buckets, range, copy, onInspectIncident }) => {
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const rowRef = useRef<HTMLDivElement | null>(null);
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [pinnedIdx, setPinnedIdx] = useState<number | null>(null);
  const touchMetaRef = useRef<{ startedSame: boolean; moved: boolean; lastAt: number }>({
    startedSame: false,
    moved: false,
    lastAt: 0,
  });

  useEffect(() => {
    setPinnedIdx(null);
    setHoverIdx(null);
  }, [range]);

  useEffect(() => {
    if (pinnedIdx === null) return;
    const onOutside = (e: PointerEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setPinnedIdx(null);
      }
    };
    document.addEventListener('pointerdown', onOutside);
    return () => document.removeEventListener('pointerdown', onOutside);
  }, [pinnedIdx]);

  const idxFromClientX = (clientX: number): number | null => {
    const el = rowRef.current;
    if (!el || buckets.length === 0) return null;
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0) return null;
    const ratio = Math.max(0, Math.min(0.9999, (clientX - rect.left) / rect.width));
    return Math.floor(ratio * buckets.length);
  };

  const activeIdx = pinnedIdx !== null ? pinnedIdx : hoverIdx;
  const safeIdx = activeIdx !== null ? Math.min(Math.max(0, activeIdx), buckets.length - 1) : null;
  const active = safeIdx !== null ? buckets[safeIdx] : null;
  const ratioPct = safeIdx !== null ? ((safeIdx + 0.5) / buckets.length) * 100 : 50;

  const stMeta = (st: PreviewBucket['status']) => {
    if (st === 'down') return { label: copy.statusDown, color: 'var(--w-red)', dot: 'down' };
    if (st === 'warn') return { label: copy.statusWarn, color: 'var(--w-orange)', dot: 'warn' };
    return { label: copy.statusUp, color: 'var(--w-green)', dot: 'up' };
  };

  return (
    <div ref={wrapRef} className="uptime-wrap">
      <div
        ref={rowRef}
        className={`uptime-row ${safeIdx !== null ? 'has-active' : ''}`}
        style={{ gridTemplateColumns: `repeat(${buckets.length}, minmax(0, 1fr))` }}
        onMouseMove={(e) => {
          const idx = idxFromClientX(e.clientX);
          if (idx !== null) setHoverIdx(idx);
        }}
        onMouseLeave={() => setHoverIdx(null)}
        onTouchStart={(e) => {
          if (!e.touches[0]) return;
          const idx = idxFromClientX(e.touches[0].clientX);
          if (idx === null) return;
          touchMetaRef.current = { startedSame: pinnedIdx === idx, moved: false, lastAt: Date.now() };
          setPinnedIdx(idx);
        }}
        onTouchMove={(e) => {
          if (!e.touches[0]) return;
          const idx = idxFromClientX(e.touches[0].clientX);
          if (idx === null) return;
          touchMetaRef.current.moved = true;
          touchMetaRef.current.lastAt = Date.now();
          setPinnedIdx(idx);
        }}
        onTouchEnd={() => {
          touchMetaRef.current.lastAt = Date.now();
          if (touchMetaRef.current.startedSame && !touchMetaRef.current.moved) {
            setPinnedIdx(null);
          }
        }}
        onClick={(e) => {
          if (Date.now() - touchMetaRef.current.lastAt < 500) return;
          const idx = idxFromClientX(e.clientX);
          if (idx === null) return;
          if (buckets[idx]?.incident) onInspectIncident();
        }}
      >
        {buckets.map((b, idx) => (
          <span
            key={idx}
            className={`u-b ${b.status === 'up' ? '' : b.status} ${safeIdx === idx ? 'active' : ''}`}
          />
        ))}
      </div>

      <div className="uptime-axis tnum" aria-hidden="true">
        <span>-{range}</span>
        <span>{copy.now}</span>
      </div>

      {active && (
        <div
          className="uptime-tip tnum"
          role="tooltip"
          style={{
            left: `${ratioPct.toFixed(2)}%`,
            transform: `translateX(-${ratioPct.toFixed(2)}%)`,
          }}
        >
          <div className="uptime-tip-head">
            <span className="uptime-tip-time">{active.timeLabel}</span>
            <span className="uptime-tip-st" style={{ color: stMeta(active.status).color }}>
              <span className={`sdot ${stMeta(active.status).dot}`} />
              {stMeta(active.status).label}
            </span>
          </div>
          <div className="uptime-tip-row">
            <span className="uptime-tip-k">{copy.tipUptime}</span>
            <strong
              className="uptime-tip-v"
              style={{
                color:
                  active.status === 'down'
                    ? 'var(--w-red)'
                    : active.status === 'warn'
                      ? 'var(--w-orange)'
                      : 'var(--w-green)',
              }}
            >
              {active.uptimePct.toFixed(1)}%
            </strong>
          </div>
          <div className="uptime-tip-row">
            <span className="uptime-tip-k">{copy.tipProbes}</span>
            <strong className="uptime-tip-v">
              {active.warnCount === 0 && active.downCount === 0
                ? copy.tipAllOk(active.total)
                : copy.tipProbeBreakdown(active.total, active.upCount, active.warnCount, active.downCount)}
            </strong>
          </div>
          <div className="uptime-tip-row">
            <span className="uptime-tip-k">{copy.tipLatency}</span>
            <strong className="uptime-tip-v">{copy.tipLatencyVal(active.avgMs, active.maxMs)}</strong>
          </div>
          {active.incident && (
            <div className={`uptime-tip-inc ${active.incident.status}`}>
              <div className="uptime-tip-inc-top">
                <span>{copy.tipIncidentTitle}</span>
                <span>{active.incident.ts}</span>
              </div>
              <div className="uptime-tip-inc-msg">{active.incident.summary}</div>
              <div className="uptime-tip-inc-tags">
                {active.incident.failedLayers.map((fl) => (
                  <span key={fl} className={`pill-tag ${active.incident!.status}`}>
                    {fl}
                  </span>
                ))}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
};

const HoverAreaChart: React.FC<{
  id: string;
  values: number[];
  times: string[];
  maxVal: number;
  color: string;
  format: (v: number) => string;
}> = ({ id, values, times, maxVal, color, format }) => {
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const W = 320;
  const H = 74;
  const px = 2;
  const py = 6;
  const pts = useMemo(
    () =>
      values.map((v, i) => ({
        v,
        t: times[i] || '',
        x: px + (i / Math.max(1, values.length - 1)) * (W - px * 2),
        y: H - py - (Math.min(maxVal, v) / maxVal) * (H - py * 2),
      })),
    [values, times, maxVal],
  );
  const lineD = pts.map((p, i) => `${i === 0 ? 'M' : 'L'}${p.x.toFixed(1)},${p.y.toFixed(1)}`).join(' ');
  const areaD = `${lineD} L${pts[pts.length - 1].x},${H} L${pts[0].x},${H} Z`;
  const active = hoverIdx !== null ? pts[hoverIdx] : pts[pts.length - 1];

  return (
    <div
      className="w-chart"
      onPointerMove={(e) => {
        const r = e.currentTarget.getBoundingClientRect();
        const idx = Math.round(Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * (pts.length - 1));
        setHoverIdx(idx);
      }}
      onPointerLeave={() => setHoverIdx(null)}
    >
      <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none">
        <defs>
          <linearGradient id={`g-${id}`} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor={color} stopOpacity="0.22" />
            <stop offset="100%" stopColor={color} stopOpacity="0.01" />
          </linearGradient>
        </defs>
        <line x1="0" y1={H * 0.35} x2={W} y2={H * 0.35} stroke="var(--w-border)" strokeDasharray="2 3" />
        <path d={areaD} fill={`url(#g-${id})`} />
        <path d={lineD} fill="none" stroke={color} strokeWidth="1.8" />
        {hoverIdx !== null && (
          <>
            <line
              x1={active.x}
              y1="0"
              x2={active.x}
              y2={H}
              stroke="var(--w-text-3)"
              strokeWidth="1"
              strokeDasharray="2 2"
            />
            <circle cx={active.x} cy={active.y} r="3.4" fill={color} stroke="var(--w-card)" strokeWidth="1.6" />
          </>
        )}
      </svg>
      <div className={`w-chart-tip ${hoverIdx !== null ? 'show' : ''}`}>
        {active.t} · {format(active.v)}
      </div>
    </div>
  );
};

export const HostMonitorPreview: React.FC<HostMonitorPreviewProps> = ({
  locale,
  onLocaleChange,
  dark,
  onDarkChange,
  onJumpBuilder,
  frameRef,
}) => {
  const c = COPY[locale].app;
  const [hostIdx, setHostIdx] = useState(0);
  const [tab, setTab] = useState<TabKey>('perf');
  const [range, setRange] = useState<RangeKey>('1h');

  const [services, setServices] = useState(INITIAL_SERVICES);
  const [checkedTs, setCheckedTs] = useState('16:59:30');
  const [svcGroup, setSvcGroup] = useState<'all' | 'host' | 'k8s' | 'monitor'>('all');
  const [svcRange, setSvcRange] = useState<RangeKey>('24h');

  const [ctTab, setCtTab] = useState<'containers' | 'processes'>('containers');
  const [ctSearch, setCtSearch] = useState('');
  const [cSorts, setCSorts] = useState<SortRule<ContainerSortKey>[]>([{ key: 'cpu', dir: 'desc' }]);
  const [pSorts, setPSorts] = useState<SortRule<ProcessSortKey>[]>([{ key: 'cpu', dir: 'desc' }]);

  const [logSvc, setLogSvc] = useState('all');
  const [logLvl, setLogLvl] = useState('all');
  const [logSince, setLogSince] = useState('1h');
  const [logQ, setLogQ] = useState('');
  const [liveTail, setLiveTail] = useState(true);
  const [logs, setLogs] = useState(INITIAL_LOGS);

  const [ruleEnabled, setRuleEnabled] = useState<Record<string, boolean>>({
    r1: true,
    r2: true,
    r3: true,
    r4: true,
    r5: true,
  });
  const [extraEvents, setExtraEvents] = useState<Array<{ ts: string; title: string; ch: string; sev: 'up' | 'down' }>>([]);

  const [showNodeModal, setShowNodeModal] = useState(false);
  const [nodeTab, setNodeTab] = useState<'pair' | 'nodes'>('pair');
  const [nodeCmdMode, setNodeCmdMode] = useState<'fresh' | 'join'>('fresh');
  const [nodeUpdated, setNodeUpdated] = useState(false);
  const [showHostSheet, setShowHostSheet] = useState(false);
  const [toast, setToast] = useState('');
  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const mainRef = useRef<HTMLElement | null>(null);

  const showToast = (msg: string) => {
    setToast(msg);
    if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
    toastTimerRef.current = setTimeout(() => setToast(''), 2200);
  };

  useEffect(() => {
    mainRef.current?.scrollTo({ top: 0 });
  }, [tab]);

  // Simulate gentle Live Tail log ticks when user is viewing Logs with Live Tail on
  useEffect(() => {
    if (tab !== 'logs' || !liveTail) return;
    const sample = [
      { lvl: 'INFO', svc: 'hermes-gateway', msg: 'GET /health 200 ok latency=10ms upstream_mcp=4' },
      { lvl: 'INFO', svc: 'beszel', msg: 'telemetry stream frame pushed host=mac-mini-hub cpu=22.4%' },
      { lvl: 'INFO', svc: 'victorialogs', msg: 'flushed 192 log lines (retention=14d, ratio=4.4x)' },
    ];
    let idx = 0;
    const timer = setInterval(() => {
      const next = sample[idx % sample.length];
      idx += 1;
      const ts = new Date().toTimeString().slice(0, 8);
      setLogs((prev) => [{ ts, ...next }, ...prev].slice(0, 24));
    }, 4500);
    return () => clearInterval(timer);
  }, [tab, liveTail]);

  const h = HOSTS[hostIdx];
  const mult = range === '1h' ? 1 : range === '24h' ? 1.08 : range === '7d' ? 0.94 : 1.02;
  const times =
    range === '1h'
      ? ['16:05', '16:12', '16:19', '16:26', '16:33', '16:40', '16:47', '16:54', '17:00']
      : ['04:00', '06:00', '08:00', '10:00', '12:00', '14:00', '15:00', '16:00', '17:00'];

  const jumpToLogs = (svc: string) => {
    setLogSvc(svc || 'all');
    setLogLvl('all');
    setTab('logs');
  };

  const containerCols: Array<{ key: ContainerSortKey; lbl: string; def: SortDir }> = [
    { key: 'name', lbl: c.containers.colContainer, def: 'asc' },
    { key: 'cat', lbl: c.containers.colCategory, def: 'asc' },
    { key: 'status', lbl: c.containers.colStatus, def: 'asc' },
    { key: 'cpu', lbl: c.containers.colCpu, def: 'desc' },
    { key: 'mem', lbl: c.containers.colMemory, def: 'desc' },
  ];

  const processCols: Array<{ key: ProcessSortKey; lbl: string; def: SortDir }> = [
    { key: 'pid', lbl: c.containers.colPid, def: 'asc' },
    { key: 'name', lbl: c.containers.colProc, def: 'asc' },
    { key: 'cpu', lbl: c.containers.colCpu, def: 'desc' },
    { key: 'rssMb', lbl: c.containers.colMemory, def: 'desc' },
  ];

  function toggleSort<K extends string>(
    setter: React.Dispatch<React.SetStateAction<SortRule<K>[]>>,
    cols: Array<{ key: K; def: SortDir }>,
    key: K,
    multi: boolean,
  ) {
    const def = cols.find((col) => col.key === key)?.def || 'desc';
    setter((cur) => {
      const idx = cur.findIndex((r) => r.key === key);
      if (idx >= 0) {
        if (cur[idx].dir === def) {
          return cur.map((r, i) => (i === idx ? { key, dir: def === 'desc' ? 'asc' : 'desc' } : r));
        }
        return cur.filter((_, i) => i !== idx);
      }
      return multi ? [...cur, { key, dir: def }] : [{ key, dir: def }];
    });
  }

  const sortedContainers = useMemo(() => {
    const q = ctSearch.trim().toLowerCase();
    const list = CONTAINERS.filter((r) => !q || r.name.toLowerCase().includes(q) || r.cat.toLowerCase().includes(q));
    if (!cSorts.length) return list;
    return [...list].sort((a, b) => {
      for (const s of cSorts) {
        const av = a[s.key];
        const bv = b[s.key];
        if (av !== bv) return (av > bv ? 1 : -1) * (s.dir === 'asc' ? 1 : -1);
      }
      return 0;
    });
  }, [ctSearch, cSorts]);

  const sortedProcesses = useMemo(() => {
    const q = ctSearch.trim().toLowerCase();
    const list = PROCESSES.filter((p) => !q || p.name.toLowerCase().includes(q) || p.args.toLowerCase().includes(q));
    if (!pSorts.length) return list;
    return [...list].sort((a, b) => {
      for (const s of pSorts) {
        const av = a[s.key];
        const bv = b[s.key];
        if (av !== bv) return (av > bv ? 1 : -1) * (s.dir === 'asc' ? 1 : -1);
      }
      return 0;
    });
  }, [ctSearch, pSorts]);

  const filteredLogs = useMemo(() => {
    const q = logQ.trim().toLowerCase();
    return logs.filter(
      (l) =>
        (logSvc === 'all' || l.svc === logSvc) &&
        (logLvl === 'all' || l.lvl.toLowerCase() === logLvl) &&
        (!q || l.msg.toLowerCase().includes(q) || l.svc.toLowerCase().includes(q)),
    );
  }, [logs, logSvc, logLvl, logQ]);

  const allAlertEvents = [...extraEvents, ...c.alerts.events];

  return (
    <div ref={frameRef} className="app-frame">
      <div className="app-layout">
        {/* Compact Mobile Top Bar inside Preview (hidden on desktop > 880px) */}
        <header className="pm-topbar">
          <button type="button" className="pm-host-btn" onClick={() => setShowHostSheet(true)}>
            <span className="sdot up" />
            <span className="ellip">{h.name}</span>
            <span className="pm-host-cpu tnum">{Math.round(h.cpu)}%</span>
            <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
              <path d="M3 4.5 6 7.5l3-3" />
            </svg>
          </button>
          <button type="button" className="pm-add-btn" onClick={() => setShowNodeModal(true)}>
            {c.addNode}
          </button>
        </header>

        <aside className="sidebar">
          <div>
            <div className="sb-brand">
              <div className="sb-brand-icon" aria-hidden="true">
                <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                  <rect x="2" y="7" width="20" height="10" rx="3" />
                  <circle cx="17.5" cy="12" r="1" fill="currentColor" stroke="none" />
                </svg>
              </div>
              <span className="sb-brand-name">Host Monitor</span>
            </div>

            <div className="sb-section sb-sec-row">
              <span>{c.managedHosts}</span>
              <button type="button" className="sb-add-btn" onClick={() => setShowNodeModal(true)}>
                {c.addNode}
              </button>
            </div>
            {HOSTS.map((item, i) => (
              <button
                key={item.name}
                type="button"
                className={`host-item ${hostIdx === i ? 'active' : ''}`}
                onClick={() => setHostIdx(i)}
              >
                <div>
                  <span className="host-name-row">
                    <span className="sdot up" />
                    {item.name}
                  </span>
                  <span className="host-sub">
                    {item.chip} · {item.ram} GB
                  </span>
                </div>
                <span className="tnum host-pct">{Math.round(item.cpu)}%</span>
              </button>
            ))}

            <div className="sb-section">{c.views}</div>
            <button type="button" className={`nav-item ${tab === 'perf' ? 'active' : ''}`} onClick={() => setTab('perf')}>
              <span className="nav-left">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
                  <path d="M3 12h4l3-7 4 14 3-7h4" />
                </svg>
                {c.navPerf}
              </span>
            </button>

            <button type="button" className={`nav-item ${tab === 'services' ? 'active' : ''}`} onClick={() => setTab('services')}>
              <span className="nav-left">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
                  <circle cx="12" cy="12" r="9" />
                  <path d="m9 12 2 2 4-4" />
                </svg>
                {c.navServices}
              </span>
              <span className="nav-badge tnum">11/11</span>
            </button>

            <button type="button" className={`nav-item ${tab === 'containers' ? 'active' : ''}`} onClick={() => setTab('containers')}>
              <span className="nav-left">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
                  <rect x="3" y="4" width="18" height="7" rx="2" />
                  <rect x="3" y="13" width="18" height="7" rx="2" />
                </svg>
                {c.navContainers}
              </span>
            </button>

            <button type="button" className={`nav-item ${tab === 'logs' ? 'active' : ''}`} onClick={() => setTab('logs')}>
              <span className="nav-left">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
                  <path d="M4 6h16M4 12h12M4 18h8" />
                </svg>
                {c.navLogs}
              </span>
            </button>

            <button type="button" className={`nav-item ${tab === 'alerts' ? 'active' : ''}`} onClick={() => setTab('alerts')}>
              <span className="nav-left">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
                  <path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9" />
                  <path d="M13.73 21a2 2 0 0 1-3.46 0" />
                </svg>
                {c.navAlerts}
              </span>
            </button>
          </div>

          <div className="sb-footer">
            <div className="w-seg full" role="group" aria-label="Dashboard Language">
              {([['zh', '中文'], ['en', 'EN'], ['ja', '日本語']] as Array<[Locale, string]>).map(([k, lbl]) => (
                <button key={k} type="button" className={locale === k ? 'active' : ''} onClick={() => onLocaleChange(k)}>
                  {lbl}
                </button>
              ))}
            </div>
            <div className="w-seg full" role="group" aria-label="Dashboard Theme">
              <button type="button" className={!dark ? 'active' : ''} onClick={() => onDarkChange(false)}>
                {c.light}
              </button>
              <button type="button" className={dark ? 'active' : ''} onClick={() => onDarkChange(true)}>
                {c.dark}
              </button>
            </div>
            <div className="ts-line">
              <span className="sdot up" />
              <span>monitor.example.com</span>
            </div>
          </div>
        </aside>

        <main ref={mainRef} className={`w-main ${tab === 'containers' || tab === 'logs' ? 'locked' : ''}`}>
          {tab === 'perf' && (
            <div>
              <div className="w-toolbar perf-toolbar">
                <div className="perf-title-block">
                  <div className="w-page-title">{c.perf.title}</div>
                  <div className="w-page-sub tnum">
                    {h.chip} ({h.cores}) · {h.ram} GB {c.perf.unifiedMem} · {h.os} · {c.perf.uptimePrefix} {h.uptime[locale]}
                  </div>
                </div>
                <div className="w-toolbar-right perf-controls">
                  <span className="w-live-lbl">
                    <span className="sdot up" />
                    {c.perf.live2s}
                  </span>
                  <div className="w-seg">
                    {(['1h', '24h', '7d', '30d'] as RangeKey[]).map((k) => (
                      <button key={k} type="button" className={range === k ? 'active' : ''} onClick={() => setRange(k)}>
                        {c.perf.ranges[k]}
                      </button>
                    ))}
                  </div>
                </div>
              </div>

              <div className="w-bento-2">
                <div className="w-card">
                  <div className="w-card-top">
                    <div>
                      <div className="w-kicker">{c.perf.cpuKicker}</div>
                      <div className="w-big-val tnum">
                        {h.cpu.toFixed(1)}
                        <span>%</span>
                      </div>
                    </div>
                    <div className="w-right-stat tnum">
                      <div>
                        {c.perf.user} <strong>16.4%</strong> · {c.perf.sys} <strong>6.2%</strong>
                      </div>
                      <div>
                        S-Core <strong>4.22 GHz</strong> · P-Core <strong>3.84 GHz</strong>
                      </div>
                    </div>
                  </div>
                  <HoverAreaChart
                    id="cpu"
                    values={[18, 24, 31, 26, 21, 34, 27, 23, h.cpu].map((x) => +(x * mult).toFixed(1))}
                    times={times}
                    maxVal={80}
                    color="var(--w-blue)"
                    format={(v) => `CPU ${v}%`}
                  />
                  <div className="cores-mini" title={c.perf.coresTitle}>
                    {CORE_BARS.map((v, i) => (
                      <div key={i} className="c-bar" title={`${i < 6 ? `S${i}` : `P${i - 6}`}: ${v}%`}>
                        <div
                          className="c-fill"
                          style={{
                            height: `${v}%`,
                            background: i < 6 ? 'var(--w-blue)' : 'var(--w-text-3)',
                            opacity: i < 6 ? 0.88 : 0.44,
                          }}
                        />
                      </div>
                    ))}
                  </div>
                  <div className="kv-strip tnum">
                    <div>
                      <span className="kv-k">{c.perf.loadAvg}</span>
                      <span className="kv-v">2.41 / 2.18 / 1.94</span>
                    </div>
                    <div>
                      <span className="kv-k">{c.perf.cpuPower}</span>
                      <span className="kv-v">6.82 W</span>
                    </div>
                    <div>
                      <span className="kv-k">{c.perf.activeRatio}</span>
                      <span className="kv-v">{h.cpu.toFixed(1)}%</span>
                    </div>
                    <div>
                      <span className="kv-k">{c.perf.idle}</span>
                      <span className="kv-v">{(100 - h.cpu).toFixed(1)}%</span>
                    </div>
                  </div>
                </div>

                <div className="w-card">
                  <div className="w-card-top">
                    <div>
                      <div className="w-kicker">{c.perf.memKicker}</div>
                      <div className="w-big-val tnum">
                        {h.memUsed.toFixed(1)}
                        <span>/ {h.ram} GB</span>
                      </div>
                    </div>
                    <div className="w-right-stat tnum">
                      <div>
                        {c.perf.pressure}{' '}
                        <strong style={{ color: 'var(--w-green)' }}>
                          {h.pressure}% ({c.perf.pressureNormal})
                        </strong>
                      </div>
                      <div>
                        Swap <strong>{h.swap}</strong>
                      </div>
                    </div>
                  </div>
                  <div className="seg-bar">
                    <span style={{ width: '48%', background: 'var(--w-blue)' }} />
                    <span style={{ width: '16%', background: 'var(--w-graphite)' }} />
                    <span style={{ width: '14%', background: 'var(--w-slate)', opacity: 0.65 }} />
                    <span style={{ width: '11%', background: 'var(--w-track)' }} />
                  </div>
                  <div className="seg-legend tnum">
                    <span>
                      <i style={{ background: 'var(--w-blue)' }} />
                      {c.perf.app} 30.8 GB
                    </span>
                    <span>
                      <i style={{ background: 'var(--w-graphite)' }} />
                      {c.perf.wired} 10.2 GB
                    </span>
                    <span>
                      <i style={{ background: 'var(--w-slate)', opacity: 0.65 }} />
                      {c.perf.compressed} 8.8 GB
                    </span>
                    <span>
                      <i style={{ background: 'var(--w-text-3)', opacity: 0.35 }} />
                      {c.perf.cached} 7.1 GB
                    </span>
                  </div>
                  <HoverAreaChart
                    id="mem"
                    values={[39, 40, 42, 41, 40, 45, 43, 42, h.pressure].map((x) => Math.round(x * mult))}
                    times={times}
                    maxVal={80}
                    color="var(--w-green-bar)"
                    format={(v) => `${c.perf.pressure} ${v}%`}
                  />
                  <div className="kv-strip c3 tnum">
                    <div>
                      <span className="kv-k">{c.perf.usedPct}</span>
                      <span className="kv-v">{((h.memUsed / h.ram) * 100).toFixed(1)}%</span>
                    </div>
                    <div>
                      <span className="kv-k">{c.perf.avail}</span>
                      <span className="kv-v">{(h.ram - h.memUsed).toFixed(1)} GB</span>
                    </div>
                    <div>
                      <span className="kv-k">{c.perf.memPower}</span>
                      <span className="kv-v">1.94 W</span>
                    </div>
                  </div>
                </div>
              </div>

              <div className="w-bento-2">
                <div className="w-card">
                  <div className="w-card-top">
                    <div>
                      <div className="w-kicker">{c.perf.gpuKicker(h.chip)}</div>
                      <div className="w-big-val tnum">
                        {h.gpu.toFixed(1)}
                        <span>% · 1296 MHz</span>
                      </div>
                    </div>
                    <div className="w-right-stat tnum">
                      <div>
                        {c.perf.sysPower} <strong>{h.sysW.toFixed(1)} W</strong>
                      </div>
                      <div>
                        {c.perf.vram} <strong>4.8 / 12.0 GB</strong>
                      </div>
                    </div>
                  </div>
                  <HoverAreaChart
                    id="gpu"
                    values={[10, 14, 22, 17, 12, 26, 18, 15, h.gpu]}
                    times={times}
                    maxVal={80}
                    color="var(--w-graphite)"
                    format={(v) => `GPU ${v}%`}
                  />
                  <div className="pwr-list tnum">
                    <div className="pwr-row">
                      <span>{c.perf.socPower}</span>
                      <b>13.40 W</b>
                    </div>
                    <div className="pwr-row">
                      <span>{c.perf.dcIn}</span>
                      <b>{h.sysW.toFixed(2)} W</b>
                    </div>
                    <div className="pwr-row">
                      <span>{c.perf.cpuPower}</span>
                      <b>6.82 W</b>
                    </div>
                    <div className="pwr-row">
                      <span>{c.perf.gpuPower}</span>
                      <b>4.21 W</b>
                    </div>
                    <div className="pwr-row">
                      <span>{c.perf.anePower}</span>
                      <b>0.42 W</b>
                    </div>
                    <div className="pwr-row">
                      <span>{c.perf.ramDcs}</span>
                      <b>1.94 W</b>
                    </div>
                  </div>
                </div>

                <div className="w-card">
                  <div className="w-card-top">
                    <div>
                      <div className="w-kicker">{c.perf.thermalKicker}</div>
                      <div className="w-big-val tnum">
                        {h.temp.toFixed(1)}
                        <span>°C GPU</span>
                      </div>
                    </div>
                    <div className="w-right-stat tnum">
                      <div>
                        {c.perf.cpuAvg} <strong>63.4°C</strong> · {c.perf.peak} <strong>71.2°C</strong>
                      </div>
                      <div>
                        {c.perf.fan} fan0 <strong>{h.fan} / 4900 RPM</strong>
                      </div>
                    </div>
                  </div>
                  <HoverAreaChart
                    id="tmp"
                    values={[57, 59, 63, 61, 59, 66, 63, 62, h.temp]}
                    times={times}
                    maxVal={95}
                    color="var(--w-orange-bar)"
                    format={(v) => `${v}°C`}
                  />
                  <div className="thermal-grid tnum">
                    {(
                      [
                        ['SoC', '63°'],
                        ['P-Die', '66°'],
                        ['S-Die', '71°'],
                        ['GPU', '62°'],
                        ['ANE', '54°'],
                        ['NAND', '44°'],
                        ['PMU', '51°'],
                        ['PSU', '48°'],
                        ['Air', '34°'],
                        ['Fan', String(h.fan)],
                      ] as const
                    ).map(([k, v]) => (
                      <div key={k} className="th-cell">
                        <span>{k}</span>
                        <b>{v}</b>
                      </div>
                    ))}
                  </div>
                </div>
              </div>

              <div className="w-card">
                <div className="svc-strip-top">
                  <div className="svc-strip-title">
                    <span className="sdot up" />
                    <strong>{c.perf.svcAllUp}</strong>
                    <span className="tnum svc-strip-sub">· {c.perf.uptime24h}</span>
                  </div>
                  <button type="button" className="w-btn link" onClick={() => setTab('services')}>
                    {c.perf.viewAllSvcs}
                  </button>
                </div>
                <div className="svc-pills">
                  {services.map((s) => (
                    <button key={s.id} type="button" className="svc-mini" onClick={() => setTab('services')}>
                      <span className="sdot up" />
                      {s.name}
                    </button>
                  ))}
                </div>
              </div>
            </div>
          )}

          {tab === 'services' && (
            <div>
              <div className="w-toolbar">
                <div>
                  <div className="w-page-title">{c.services.title}</div>
                  <div className="w-page-sub tnum">{c.services.sub(checkedTs)}</div>
                </div>
                <div className="w-toolbar-right svc-actions">
                  <button type="button" className="w-btn" onClick={() => showToast(c.services.toastScanned)}>
                    {c.services.scan}
                  </button>
                  <button type="button" className="w-btn primary" onClick={onJumpBuilder}>
                    {c.services.add}
                  </button>
                  <button
                    type="button"
                    className="w-btn"
                    onClick={() => {
                      setServices((prev) =>
                        prev.map((s) => ({ ...s, ms: Math.max(2, s.ms + Math.round((Math.random() - 0.5) * 4)) })),
                      );
                      setCheckedTs(new Date().toTimeString().slice(0, 8));
                      showToast(c.services.toastProbed);
                    }}
                  >
                    {c.services.probeNow}
                  </button>
                </div>
              </div>

              <div className="svc-filter-bar">
                <div className="w-seg svc-group-seg">
                  {(
                    [
                      ['all', c.services.all],
                      ['host', c.services.host],
                      ['k8s', c.services.k8s],
                      ['monitor', c.services.monitor],
                    ] as const
                  ).map(([k, lbl]) => (
                    <button key={k} type="button" className={svcGroup === k ? 'active' : ''} onClick={() => setSvcGroup(k)}>
                      {lbl}
                    </button>
                  ))}
                </div>
                <div className="w-seg svc-range-seg">
                  {(['1h', '24h', '7d', '30d'] as RangeKey[]).map((k) => (
                    <button key={k} type="button" className={svcRange === k ? 'active' : ''} onClick={() => setSvcRange(k)}>
                      {c.perf.ranges[k]}
                    </button>
                  ))}
                </div>
              </div>

              {(['host', 'k8s', 'monitor'] as const)
                .filter((g) => svcGroup === 'all' || svcGroup === g)
                .map((g) => (
                  <div key={g}>
                    <div className="svc-group-title">{c.services.groups[g]}</div>
                    <div className="svc-grid">
                      {services
                        .filter((s) => s.group === g)
                        .map((s) => {
                          const effectiveLayers =
                            s.id === 'monitor-stack' && hostIdx === 1
                              ? ['Node Agent running', 'Hub Gateway online', 'Vector forwarding']
                              : s.layers;
                          const { buckets, uptimePct } = buildPreviewBuckets(
                            s.id,
                            s.ms,
                            svcRange,
                            c.services.sampleIncHermes,
                            c.services.sampleIncSandbox,
                          );
                          return (
                            <div key={s.id} className="svc-card">
                              <div className="svc-card-top">
                                <strong className="svc-card-name">
                                  <span className="sdot up" />
                                  {s.name}
                                </strong>
                                <span className="svc-card-st">{c.services.statusUp}</span>
                              </div>
                              <div className="svc-layers">
                                {effectiveLayers.map((l) => (
                                  <span key={l} className="pill-tag">
                                    {l}
                                  </span>
                                ))}
                              </div>
                              <PreviewUptimeStrip
                                buckets={buckets}
                                range={svcRange}
                                copy={c.services}
                                onInspectIncident={() => jumpToLogs(s.logSvc)}
                              />
                              <div className="svc-card-foot tnum">
                                <span>
                                  {svcRange} {uptimePct.toFixed(2)}% · {s.ms} ms
                                </span>
                                <button type="button" className="w-btn link" onClick={() => jumpToLogs(s.logSvc)}>
                                  {c.services.viewLogs}
                                </button>
                              </div>
                            </div>
                          );
                        })}
                    </div>
                  </div>
                ))}
            </div>
          )}

          {tab === 'containers' && (
            <div className="w-pane-page">
              <div className="w-toolbar">
                <div>
                  <div className="w-page-title">{c.containers.title}</div>
                  <div className="w-page-sub tnum">{c.containers.sub}</div>
                </div>
                <div className="w-toolbar-right">
                  <div className="w-seg">
                    <button type="button" className={ctTab === 'containers' ? 'active' : ''} onClick={() => setCtTab('containers')}>
                      {c.containers.tabC}
                    </button>
                    <button type="button" className={ctTab === 'processes' ? 'active' : ''} onClick={() => setCtTab('processes')}>
                      {c.containers.tabP}
                    </button>
                  </div>
                  <input
                    className="w-inp"
                    style={{ width: 152 }}
                    placeholder={c.containers.search}
                    value={ctSearch}
                    onChange={(e) => setCtSearch(e.target.value)}
                  />
                </div>
              </div>

              <div className="w-card table-card">
                <div className="sort-bar">
                  <div className="sort-bar-left">
                    <span className="sort-bar-lbl">{c.containers.sortLabel}</span>
                    {(ctTab === 'containers' ? cSorts : pSorts).length === 0 && (
                      <span className="sort-bar-lbl">{c.containers.unsorted}</span>
                    )}
                    {ctTab === 'containers'
                      ? cSorts.map((r, i) => {
                          const lbl = containerCols.find((col) => col.key === r.key)?.lbl || r.key;
                          return (
                            <span key={r.key} className="sort-pill">
                              <button
                                type="button"
                                onClick={() =>
                                  setCSorts((cur) =>
                                    cur.map((x) => (x.key === r.key ? { ...x, dir: x.dir === 'desc' ? 'asc' : 'desc' } : x)),
                                  )
                                }
                              >
                                {cSorts.length > 1 && <span className="sort-badge">{i + 1}</span>}
                                {lbl} {r.dir === 'desc' ? '↓' : '↑'}
                              </button>
                              <button type="button" onClick={() => setCSorts((cur) => cur.filter((x) => x.key !== r.key))}>
                                ×
                              </button>
                            </span>
                          );
                        })
                      : pSorts.map((r, i) => {
                          const lbl = processCols.find((col) => col.key === r.key)?.lbl || r.key;
                          return (
                            <span key={r.key} className="sort-pill">
                              <button
                                type="button"
                                onClick={() =>
                                  setPSorts((cur) =>
                                    cur.map((x) => (x.key === r.key ? { ...x, dir: x.dir === 'desc' ? 'asc' : 'desc' } : x)),
                                  )
                                }
                              >
                                {pSorts.length > 1 && <span className="sort-badge">{i + 1}</span>}
                                {lbl} {r.dir === 'desc' ? '↓' : '↑'}
                              </button>
                              <button type="button" onClick={() => setPSorts((cur) => cur.filter((x) => x.key !== r.key))}>
                                ×
                              </button>
                            </span>
                          );
                        })}

                    {(() => {
                      const activeCols = ctTab === 'containers' ? containerCols : processCols;
                      const activeSorts = ctTab === 'containers' ? cSorts : pSorts;
                      const avail = activeCols.filter((col) => !activeSorts.some((r) => r.key === col.key));
                      if (!avail.length) return null;
                      return (
                        <MacSelect
                          ariaLabel={c.containers.addSort}
                          value="__add"
                          options={[
                            { value: '__add', label: c.containers.addSort },
                            ...avail.map((col) => ({
                              value: col.key,
                              label: col.lbl,
                              meta: col.def === 'desc' ? c.containers.desc : c.containers.asc,
                            })),
                          ]}
                          onChange={(k) => {
                            if (k === '__add') return;
                            if (ctTab === 'containers') {
                              const def = containerCols.find((col) => col.key === k)?.def || 'desc';
                              setCSorts((cur) => [...cur, { key: k as ContainerSortKey, dir: def }]);
                            } else {
                              const def = processCols.find((col) => col.key === k)?.def || 'desc';
                              setPSorts((cur) => [...cur, { key: k as ProcessSortKey, dir: def }]);
                            }
                          }}
                        />
                      );
                    })()}

                    {(ctTab === 'containers' ? cSorts : pSorts).length > 0 && (
                      <button
                        type="button"
                        className="w-btn link"
                        style={{ fontSize: 11 }}
                        onClick={() => (ctTab === 'containers' ? setCSorts([]) : setPSorts([]))}
                      >
                        {c.containers.clear}
                      </button>
                    )}
                  </div>
                  <span className="sort-bar-hint">{c.containers.hint}</span>
                </div>

                {ctTab === 'containers' ? (
                  <>
                    <div className="tbl-head tbl-grid-c">
                      {containerCols.map((col) => {
                        const idx = cSorts.findIndex((r) => r.key === col.key);
                        const rule = idx >= 0 ? cSorts[idx] : null;
                        return (
                          <div key={col.key} className={`tbl-hcell ${rule ? 'active' : ''}`}>
                            <button
                              type="button"
                              className="th-sort-btn"
                              onClick={(e) => toggleSort(setCSorts, containerCols, col.key, e.shiftKey || e.metaKey || e.ctrlKey)}
                            >
                              <span>{col.lbl}</span>
                              {cSorts.length > 1 && idx >= 0 && <span className="sort-badge tnum">{idx + 1}</span>}
                              <span>{rule ? (rule.dir === 'desc' ? '↓' : '↑') : '↕'}</span>
                            </button>
                          </div>
                        );
                      })}
                      <div className="tbl-hcell right">{c.containers.colLogs}</div>
                    </div>
                    <div className="tbl-body tnum">
                      {sortedContainers.map((row) => (
                        <div key={row.name} className="tbl-row tbl-grid-c">
                          <div className="tbl-cell ellip c-name" title={row.name}>
                            <strong>{row.name}</strong>
                          </div>
                          <div className="tbl-cell c-cat">
                            <span className="pill-tag">{row.cat}</span>
                          </div>
                          <div className="tbl-cell c-status">
                            <span className="tbl-status">
                              <span className="sdot up" />
                              {row.status}
                            </span>
                          </div>
                          <div className="tbl-cell c-cpu">{row.cpu.toFixed(2)}%</div>
                          <div className="tbl-cell c-mem">{row.mem} MB</div>
                          <div className="tbl-cell right c-log">
                            <button type="button" className="w-btn link flush-r" onClick={() => jumpToLogs(row.svc)}>
                              {c.containers.view}
                            </button>
                          </div>
                        </div>
                      ))}
                    </div>
                  </>
                ) : (
                  <>
                    <div className="tbl-head tbl-grid-p">
                      {processCols.map((col) => {
                        const idx = pSorts.findIndex((r) => r.key === col.key);
                        const rule = idx >= 0 ? pSorts[idx] : null;
                        return (
                          <div key={col.key} className={`tbl-hcell ${rule ? 'active' : ''}`}>
                            <button
                              type="button"
                              className="th-sort-btn"
                              onClick={(e) => toggleSort(setPSorts, processCols, col.key, e.shiftKey || e.metaKey || e.ctrlKey)}
                            >
                              <span>{col.lbl}</span>
                              {pSorts.length > 1 && idx >= 0 && <span className="sort-badge tnum">{idx + 1}</span>}
                              <span>{rule ? (rule.dir === 'desc' ? '↓' : '↑') : '↕'}</span>
                            </button>
                          </div>
                        );
                      })}
                      <div className="tbl-hcell">{c.containers.colCmd}</div>
                    </div>
                    <div className="tbl-body tnum">
                      {sortedProcesses.map((p) => (
                        <div key={p.pid} className="tbl-row tbl-grid-p">
                          <div className="tbl-cell mono p-pid" style={{ color: 'var(--w-text-3)' }}>
                            {p.pid}
                          </div>
                          <div className="tbl-cell ellip p-name">
                            <strong>{p.name}</strong>
                          </div>
                          <div className="tbl-cell p-cpu">{p.cpu.toFixed(1)}%</div>
                          <div className="tbl-cell p-mem">
                            {p.rssMb} MB ({p.memPct}%)
                          </div>
                          <div className="tbl-cell mono ellip p-cmd" style={{ color: 'var(--w-text-2)', fontSize: 10.5 }} title={p.args}>
                            {p.args}
                          </div>
                        </div>
                      ))}
                    </div>
                  </>
                )}
              </div>
            </div>
          )}

          {tab === 'logs' && (
            <div className="w-pane-page">
              <div className="w-toolbar">
                <div>
                  <div className="w-page-title">{c.logs.title}</div>
                  <div className="w-page-sub tnum">{c.logs.sub}</div>
                </div>
                <div className="w-toolbar-right">
                  <button
                    type="button"
                    className={`w-btn ${liveTail ? 'live-on' : ''}`}
                    onClick={() => setLiveTail((v) => !v)}
                  >
                    <span className={`sdot ${liveTail ? 'up' : 'off'}`} />
                    {liveTail ? c.logs.liveOn : c.logs.liveOff}
                  </button>
                  <button type="button" className="w-btn" onClick={() => showToast(c.logs.toastVmui)}>
                    {c.logs.vmui}
                  </button>
                </div>
              </div>

              <div className="log-bar">
                <MacSelect
                  ariaLabel="Service filter"
                  value={logSvc}
                  options={[
                    { value: 'all', label: c.logs.allSvcs, meta: '33,041' },
                    { value: 'hermes-gateway', label: 'hermes-gateway', meta: '4,210' },
                    { value: 'sandbox-system/manager', label: 'sandbox-system/manager', meta: '12,840' },
                    { value: 'sandbox-system/gateway', label: 'sandbox-system/gateway', meta: '6,190' },
                    { value: 'victorialogs', label: 'victorialogs', meta: '3,412' },
                    { value: 'cloudflared', label: 'cloudflared', meta: '1,820' },
                    { value: 'beszel', label: 'beszel', meta: '4,569' },
                  ]}
                  onChange={setLogSvc}
                />
                <MacSelect
                  ariaLabel="Level filter"
                  value={logLvl}
                  options={[
                    { value: 'all', label: c.logs.allLvls },
                    { value: 'error', label: 'ERROR / FATAL' },
                    { value: 'warn', label: 'WARN' },
                    { value: 'info', label: 'INFO' },
                  ]}
                  onChange={setLogLvl}
                />
                <MacSelect
                  ariaLabel="Time window"
                  value={logSince}
                  options={[
                    { value: '15m', label: c.logs.since15m },
                    { value: '1h', label: c.logs.since1h },
                    { value: '6h', label: c.logs.since6h },
                    { value: '24h', label: c.logs.since24h },
                  ]}
                  onChange={setLogSince}
                />
                <input
                  className="w-inp log-q-inp"
                  placeholder={c.logs.searchPh}
                  value={logQ}
                  onChange={(e) => setLogQ(e.target.value)}
                />
                <button type="button" className="w-btn" onClick={() => showToast(`${filteredLogs.length} / ${logs.length}`)}>
                  {c.logs.searchBtn}
                </button>
              </div>

              <div className="log-list">
                {filteredLogs.length === 0 ? (
                  <div className="log-empty">{c.logs.empty}</div>
                ) : (
                  filteredLogs.map((r, idx) => (
                    <div key={`${r.ts}_${idx}`} className="log-r">
                      <span className="l-ts" style={{ color: 'var(--w-text-3)' }}>{r.ts}</span>
                      <span
                        className="l-lvl"
                        style={{
                          fontWeight: 600,
                          color: r.lvl === 'ERROR' ? 'var(--w-red)' : r.lvl === 'WARN' ? 'var(--w-orange)' : 'var(--w-text-2)',
                        }}
                      >
                        {r.lvl}
                      </span>
                      <span className="ellip l-svc" style={{ color: 'var(--w-text-2)' }}>
                        {r.svc}
                      </span>
                      <span className="l-msg" style={{ wordBreak: 'break-word' }}>{r.msg}</span>
                    </div>
                  ))
                )}
              </div>
            </div>
          )}

          {tab === 'alerts' && (
            <div>
              <div className="w-toolbar">
                <div>
                  <div className="w-page-title">{c.alerts.title}</div>
                  <div className="w-page-sub">{c.alerts.sub}</div>
                </div>
              </div>

              <div className="w-bento-2">
                <div className="w-card">
                  <div className="alert-ch-top">
                    <div className="w-kicker">
                      <span className="sdot up" />
                      {c.alerts.whTitle}
                    </div>
                    <span className="pill-tag up">{c.alerts.online}</span>
                  </div>
                  <div className="alert-ch-desc">
                    {c.alerts.whDesc1}
                    <span className="mono">http://127.0.0.1:8787/alert</span>
                    {c.alerts.whDesc2}
                  </div>
                  <button
                    type="button"
                    className="w-btn"
                    onClick={() => {
                      const ts = new Date().toTimeString().slice(0, 8);
                      setExtraEvents((prev) => [{ ts, title: c.alerts.testEventTitle('Agent Webhook'), ch: 'webhook', sev: 'up' }, ...prev]);
                      showToast(c.alerts.toastSent('Agent Webhook'));
                    }}
                  >
                    {c.alerts.testWh}
                  </button>
                </div>

                <div className="w-card">
                  <div className="alert-ch-top">
                    <div className="w-kicker">
                      <span className="sdot up" />
                      {c.alerts.tgTitle}
                    </div>
                    <span className="pill-tag up">{c.alerts.tgReady}</span>
                  </div>
                  <div className="alert-ch-desc">
                    {c.alerts.tgDesc1}
                    <span className="mono">~/.config/macmini-monitor/alerts.env</span>
                    {c.alerts.tgDesc2}
                  </div>
                  <button
                    type="button"
                    className="w-btn"
                    onClick={() => {
                      const ts = new Date().toTimeString().slice(0, 8);
                      setExtraEvents((prev) => [{ ts, title: c.alerts.testEventTitle('Telegram'), ch: 'telegram', sev: 'up' }, ...prev]);
                      showToast(c.alerts.toastSent('Telegram'));
                    }}
                  >
                    {c.alerts.testTg}
                  </button>
                </div>
              </div>

              <div className="w-bento-2">
                <div className="w-card table-inline-card">
                  <div className="w-kicker table-inline-title">{c.alerts.rulesTitle}</div>
                  <div className="tbl-head tbl-grid-rules">
                    <div className="tbl-hcell">{c.alerts.colItem}</div>
                    <div className="tbl-hcell">{c.alerts.colCond}</div>
                    <div className="tbl-hcell">{c.alerts.colStrat}</div>
                    <div className="tbl-hcell right">{c.alerts.colOn}</div>
                  </div>
                  <div className="tbl-body tnum">
                    {c.alerts.rules.map((r) => (
                      <div key={r.id} className="tbl-row tbl-grid-rules">
                        <div className="tbl-cell ellip" title={r.name}>
                          <strong>{r.name}</strong>
                        </div>
                        <div className="tbl-cell" style={{ color: 'var(--w-text-2)' }}>
                          {r.cond}
                        </div>
                        <div className="tbl-cell">
                          <span className={`pill-tag ${r.direct ? 'warn' : ''}`}>
                            {r.direct ? c.alerts.stratDirect : c.alerts.stratFallback}
                          </span>
                        </div>
                        <div className="tbl-cell right">
                          <button
                            type="button"
                            className={`sw ${ruleEnabled[r.id] ? 'on' : ''}`}
                            aria-label={r.name}
                            onClick={() => {
                              setRuleEnabled((prev) => ({ ...prev, [r.id]: !prev[r.id] }));
                              showToast(c.alerts.toastRule);
                            }}
                          />
                        </div>
                      </div>
                    ))}
                  </div>
                </div>

                <div className="w-card table-inline-card">
                  <div className="w-kicker table-inline-title">{c.alerts.eventsTitle}</div>
                  <div className="tbl-head tbl-grid-events">
                    <div className="tbl-hcell">{c.alerts.colTime}</div>
                    <div className="tbl-hcell">{c.alerts.colEvent}</div>
                    <div className="tbl-hcell right">{c.alerts.colCh}</div>
                  </div>
                  <div className="tbl-body tnum">
                    {allAlertEvents.map((ev, i) => (
                      <div key={`${ev.ts}_${i}`} className="tbl-row tbl-grid-events">
                        <div className="tbl-cell mono" style={{ color: 'var(--w-text-3)' }}>
                          {ev.ts}
                        </div>
                        <div className="tbl-cell ellip" title={ev.title}>
                          <strong>{ev.title}</strong>
                        </div>
                        <div className="tbl-cell right">
                          <span className={`pill-tag ${ev.sev}`}>{ev.ch}</span>
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              </div>
            </div>
          )}
        </main>

        {/* Compact Mobile Bottom Tab Bar inside Preview (hidden on desktop > 880px) */}
        <nav className="pm-tabbar" aria-label={c.views}>
          <button type="button" className={`pm-tab ${tab === 'perf' ? 'active' : ''}`} onClick={() => setTab('perf')}>
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round"><path d="M3 12h4l3-7 4 14 3-7h4" /></svg>
            <span>{c.perfShort}</span>
          </button>
          <button type="button" className={`pm-tab ${tab === 'services' ? 'active' : ''}`} onClick={() => setTab('services')}>
            <span className="pm-tab-dot" />
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round"><circle cx="12" cy="12" r="9" /><path d="m9 12 2 2 4-4" /></svg>
            <span>{c.servicesShort}</span>
          </button>
          <button type="button" className={`pm-tab ${tab === 'containers' ? 'active' : ''}`} onClick={() => setTab('containers')}>
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round"><rect x="3" y="4" width="18" height="7" rx="2" /><rect x="3" y="13" width="18" height="7" rx="2" /></svg>
            <span>{c.containersShort}</span>
          </button>
          <button type="button" className={`pm-tab ${tab === 'logs' ? 'active' : ''}`} onClick={() => setTab('logs')}>
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round"><path d="M4 6h16M4 12h12M4 18h8" /></svg>
            <span>{c.logsShort}</span>
          </button>
          <button type="button" className={`pm-tab ${tab === 'alerts' ? 'active' : ''}`} onClick={() => setTab('alerts')}>
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round"><path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9" /><path d="M13.73 21a2 2 0 0 1-3.46 0" /></svg>
            <span>{c.alertsShort}</span>
          </button>
        </nav>
      </div>

      {showHostSheet && (
        <div
          className="w-modal-bg open"
          style={{ alignItems: 'flex-end', padding: 0 }}
          onClick={(e) => {
            if (e.target === e.currentTarget) setShowHostSheet(false);
          }}
        >
          <div className="pm-sheet">
            <div className="pm-sheet-handle" />
            <div className="w-modal-top">
              <strong>{c.switchHost}</strong>
              <button
                type="button"
                className="w-btn link"
                onClick={() => {
                  setShowHostSheet(false);
                  setShowNodeModal(true);
                }}
              >
                {c.addNode}
              </button>
            </div>
            {HOSTS.map((item, i) => (
              <button
                key={item.name}
                type="button"
                className={`pm-sheet-row ${hostIdx === i ? 'active' : ''}`}
                onClick={() => {
                  setHostIdx(i);
                  setShowHostSheet(false);
                }}
              >
                <div>
                  <div className="host-name-row">
                    <span className="sdot up" />
                    {item.name}
                  </div>
                  <div className="host-sub">
                    {item.chip} · {item.ram} GB
                  </div>
                </div>
                <span className="tnum host-pct">{Math.round(item.cpu)}%</span>
              </button>
            ))}
          </div>
        </div>
      )}

      {showNodeModal && (
        <div
          className="w-modal-bg open"
          onClick={(e) => {
            if (e.target === e.currentTarget) setShowNodeModal(false);
          }}
        >
          <div className="pnm-sheet" role="dialog" aria-modal="true" aria-label={c.nodeModalTitle}>
            <div className="pnm-head">
              <div className="pnm-seg" role="tablist">
                <button
                  type="button"
                  role="tab"
                  aria-selected={nodeTab === 'pair'}
                  className={nodeTab === 'pair' ? 'active' : ''}
                  onClick={() => setNodeTab('pair')}
                >
                  {c.nodeTabPair}
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={nodeTab === 'nodes'}
                  className={nodeTab === 'nodes' ? 'active' : ''}
                  onClick={() => setNodeTab('nodes')}
                >
                  {c.nodeTabNodes(HOSTS.length)}
                </button>
              </div>
              <button
                type="button"
                className="pnm-close"
                aria-label={c.nodeModalClose}
                onClick={() => setShowNodeModal(false)}
              >
                ×
              </button>
            </div>

            {nodeTab === 'pair' ? (
              <div className="pnm-body">
                <div className="pnm-well">
                  <div className="pnm-well-top">
                    <span>{c.nodeCodeLabel}</span>
                    <span className="tnum">14:58</span>
                  </div>
                  <button
                    type="button"
                    className="pnm-code-hero"
                    onClick={() => {
                      navigator.clipboard?.writeText('MHM-7492-3018').catch(() => {});
                      showToast('MHM-7492-3018');
                    }}
                  >
                    <span className="pnm-code-val tnum">MHM-7492-3018</span>
                    <span className="pnm-code-hint">{c.nodeCodeHint}</span>
                  </button>
                  <div className="pnm-waiting">
                    <span className="pnm-pulse" />
                    <span>{c.nodeWaiting}</span>
                  </div>
                </div>

                <div className="pnm-cmd-card">
                  <div className="pnm-cmd-top">
                    <div className="pnm-mini-seg">
                      <button
                        type="button"
                        className={nodeCmdMode === 'fresh' ? 'active' : ''}
                        onClick={() => setNodeCmdMode('fresh')}
                      >
                        {c.nodeCmdFresh}
                      </button>
                      <button
                        type="button"
                        className={nodeCmdMode === 'join' ? 'active' : ''}
                        onClick={() => setNodeCmdMode('join')}
                      >
                        {c.nodeCmdJoin}
                      </button>
                    </div>
                    <span className="pnm-ep tnum">100.64.0.10:8096</span>
                  </div>
                  <div className="pnm-cmd-line">
                    {nodeCmdMode === 'fresh'
                      ? 'curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash -s -- --node --hub http://100.64.0.10:8096 --token MHM-7492-3018'
                      : 'mhm join --hub http://100.64.0.10:8096 --token MHM-7492-3018'}
                  </div>
                </div>

                <button
                  type="button"
                  className="pnm-cta"
                  onClick={() => {
                    const cmd =
                      nodeCmdMode === 'fresh'
                        ? 'curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash -s -- --node --hub http://100.64.0.10:8096 --token MHM-7492-3018'
                        : 'mhm join --hub http://100.64.0.10:8096 --token MHM-7492-3018';
                    navigator.clipboard?.writeText(cmd).catch(() => {});
                    setShowNodeModal(false);
                    showToast(c.nodeModalCopied);
                  }}
                >
                  {c.nodeModalCopy}
                </button>
                <div className="pnm-foot">{c.nodeOutboundHint}</div>
              </div>
            ) : (
              <div className="pnm-body">
                <div className="pnm-group">
                  {HOSTS.map((item, idx) => (
                    <div key={item.name} className="pnm-node-row">
                      <button
                        type="button"
                        className="pnm-node-main"
                        onClick={() => {
                          setHostIdx(idx);
                          setShowNodeModal(false);
                        }}
                      >
                        <span className="sdot up" />
                        <div className="pnm-node-txt">
                          <div className="pnm-node-title">
                            <span>{item.name}</span>
                            {idx === 0 && <span className="pnm-hub-pill">{c.nodeHubBadge}</span>}
                          </div>
                          <div className="pnm-node-sub tnum">
                            {item.chip} · {item.ram} GB · {idx === 0 || nodeUpdated ? 'v1.3.1' : 'v1.3.0'}
                          </div>
                        </div>
                      </button>
                      {idx === 0 ? (
                        <span className="pnm-hub-tag">{c.nodeCurrentHub}</span>
                      ) : !nodeUpdated ? (
                        <button
                          type="button"
                          className="pnm-upd-pill"
                          onClick={() => {
                            setNodeUpdated(true);
                            showToast(c.nodeUpdatedToast(item.name));
                          }}
                        >
                          {c.nodeUpdateBtn}
                        </button>
                      ) : (
                        <span className="pnm-hub-tag">v1.3.1</span>
                      )}
                    </div>
                  ))}
                </div>
              </div>
            )}
          </div>
        </div>
      )}

      <div className={`w-toast ${toast ? 'show' : ''}`}>{toast}</div>
    </div>
  );
};
