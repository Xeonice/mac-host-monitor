import React, { useEffect, useRef, useState } from 'react';
import { useI18n } from '../i18n';
import type { ServiceBucket, ServiceRange } from '../types';

interface UptimeStripProps {
  buckets?: ServiceBucket[];
  fallbackStrip: Array<'up' | 'warn' | 'down' | 'empty'>;
  range: ServiceRange;
  onInspectIncident?: () => void;
}

function pad2(n: number): string {
  return n < 10 ? `0${n}` : String(n);
}

function formatBucketRange(startTs: number, endTs: number, range: ServiceRange): string {
  const s = new Date(startTs);
  const e = new Date(endTs);
  const sMd = `${pad2(s.getMonth() + 1)}-${pad2(s.getDate())}`;
  const eMd = `${pad2(e.getMonth() + 1)}-${pad2(e.getDate())}`;
  const sHm = `${pad2(s.getHours())}:${pad2(s.getMinutes())}`;
  const eHm = `${pad2(e.getHours())}:${pad2(e.getMinutes())}`;
  if (range === '30d') {
    return `${s.getFullYear()}-${sMd}`;
  }
  if (range === '7d') {
    return sMd === eMd ? `${sMd} ${sHm} – ${eHm}` : `${sMd} ${sHm} – ${eMd} ${eHm}`;
  }
  if (sMd !== eMd && eHm !== '00:00') {
    return `${sMd} ${sHm} – ${eMd} ${eHm}`;
  }
  return `${sMd} ${sHm} – ${eHm}`;
}

function formatIncidentTime(ts: number): string {
  const d = new Date(ts);
  return `${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
}

export const UptimeStrip: React.FC<UptimeStripProps> = ({
  buckets,
  fallbackStrip,
  range,
  onInspectIncident,
}) => {
  const { t, td } = useI18n();
  const sv = t.services;
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const rowRef = useRef<HTMLDivElement | null>(null);
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [pinnedIdx, setPinnedIdx] = useState<number | null>(null);
  const touchMetaRef = useRef<{ startedSame: boolean; moved: boolean; lastAt: number }>({
    startedSame: false,
    moved: false,
    lastAt: 0,
  });

  const items: Array<{ status: 'up' | 'warn' | 'down' | 'empty'; bucket?: ServiceBucket }> =
    buckets && buckets.length > 0
      ? buckets.map((b) => ({ status: b.status, bucket: b }))
      : fallbackStrip.map((st) => ({ status: st }));

  const count = items.length || 1;
  const activeIdx = pinnedIdx !== null ? pinnedIdx : hoverIdx;
  const safeActiveIdx = activeIdx !== null ? Math.min(Math.max(0, activeIdx), items.length - 1) : null;
  const activeBucket = safeActiveIdx !== null ? items[safeActiveIdx]?.bucket : undefined;

  // Clear pinned selection when switching time range
  useEffect(() => {
    setPinnedIdx(null);
    setHoverIdx(null);
  }, [range]);

  // Dismiss pinned mobile tooltip on outside tap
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
    if (!el || items.length === 0) return null;
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0) return null;
    const ratio = Math.max(0, Math.min(0.9999, (clientX - rect.left) / rect.width));
    return Math.floor(ratio * items.length);
  };

  const ratioPct = safeActiveIdx !== null ? ((safeActiveIdx + 0.5) / count) * 100 : 50;

  const statusMeta = (st: ServiceBucket['status']) => {
    if (st === 'down') return { label: sv.statusDown, color: 'var(--w-red)', dot: 'down' };
    if (st === 'warn') return { label: sv.statusWarn, color: 'var(--w-orange)', dot: 'warn' };
    if (st === 'up') return { label: sv.statusUp, color: 'var(--w-green)', dot: 'up' };
    return { label: sv.statusEmpty, color: 'var(--w-text-3)', dot: 'off' };
  };

  return (
    <div ref={wrapRef} className="uptime-wrap">
      <div
        ref={rowRef}
        className={`uptime-row ${safeActiveIdx !== null ? 'has-active' : ''}`}
        style={{ gridTemplateColumns: `repeat(${count}, minmax(0, 1fr))` }}
        onMouseMove={(e) => {
          const idx = idxFromClientX(e.clientX);
          if (idx !== null) setHoverIdx(idx);
        }}
        onMouseLeave={() => setHoverIdx(null)}
        onTouchStart={(e) => {
          if (!e.touches[0]) return;
          const idx = idxFromClientX(e.touches[0].clientX);
          if (idx === null) return;
          touchMetaRef.current = {
            startedSame: pinnedIdx === idx,
            moved: false,
            lastAt: Date.now(),
          };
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
          const b = items[idx]?.bucket;
          if (b?.incident && onInspectIncident) {
            onInspectIncident();
          }
        }}
      >
        {items.map((item, idx) => (
          <span
            key={idx}
            className={`u-b ${item.status === 'up' ? '' : item.status} ${safeActiveIdx === idx ? 'active' : ''}`}
          />
        ))}
      </div>

      <div className="uptime-axis tnum" aria-hidden="true">
        <span>{sv.rangeStart[range]}</span>
        <span>{t.chart.now}</span>
      </div>

      {activeBucket && (
        <div
          className="uptime-tip tnum"
          role="tooltip"
          style={{
            left: `${ratioPct.toFixed(2)}%`,
            transform: `translateX(-${ratioPct.toFixed(2)}%)`,
          }}
        >
          <div className="uptime-tip-head">
            <span className="uptime-tip-time">
              {formatBucketRange(activeBucket.startTs, activeBucket.endTs, range)}
            </span>
            <span className="uptime-tip-st" style={{ color: statusMeta(activeBucket.status).color }}>
              <span className={`sdot ${statusMeta(activeBucket.status).dot}`} />
              {statusMeta(activeBucket.status).label}
            </span>
          </div>

          {activeBucket.total === 0 ? (
            <div className="uptime-tip-empty">{sv.tipNoData}</div>
          ) : (
            <>
              <div className="chart-tip-row">
                <span className="chart-tip-k">{sv.tipUptime}</span>
                <strong
                  className="chart-tip-v"
                  style={{
                    color:
                      activeBucket.status === 'down'
                        ? 'var(--w-red)'
                        : activeBucket.status === 'warn'
                          ? 'var(--w-orange)'
                          : 'var(--w-green)',
                  }}
                >
                  {activeBucket.uptimePct !== null ? `${activeBucket.uptimePct.toFixed(1)}%` : '—'}
                </strong>
              </div>

              <div className="chart-tip-row">
                <span className="chart-tip-k">{sv.tipProbes}</span>
                <strong className="chart-tip-v">
                  {activeBucket.warnCount === 0 && activeBucket.downCount === 0
                    ? sv.tipAllOk(activeBucket.total)
                    : sv.tipProbeBreakdown(
                        activeBucket.total,
                        activeBucket.upCount,
                        activeBucket.warnCount,
                        activeBucket.downCount,
                      )}
                </strong>
              </div>

              {(activeBucket.avgLatencyMs > 0 || activeBucket.maxLatencyMs > 0) && (
                <div className="chart-tip-row">
                  <span className="chart-tip-k">{sv.tipLatency}</span>
                  <strong className="chart-tip-v">
                    {sv.tipLatencyVal(activeBucket.avgLatencyMs, activeBucket.maxLatencyMs)}
                  </strong>
                </div>
              )}

              {activeBucket.incident && (
                <div className={`uptime-tip-inc ${activeBucket.incident.status}`}>
                  <div className="uptime-tip-inc-top">
                    <span>{sv.tipIncidentTitle}</span>
                    <span>{formatIncidentTime(activeBucket.incident.ts)}</span>
                  </div>
                  <div className="uptime-tip-inc-msg">{td(activeBucket.incident.summary)}</div>
                  {activeBucket.incident.failedLayers.length > 0 && (
                    <div className="uptime-tip-inc-tags">
                      {activeBucket.incident.failedLayers.slice(0, 3).map((fl, i) => (
                        <span key={i} className={`pill-tag ${activeBucket.incident!.status}`}>
                          {td(fl)}
                        </span>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
};
