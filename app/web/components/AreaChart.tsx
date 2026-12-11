import React, { useRef, useState } from 'react';
import { useI18n } from '../i18n';

export interface TooltipExtraRow {
  label: string;
  color?: string;
  values: Array<number | undefined>;
  format: (v: number) => string;
}

interface AreaChartProps {
  id: string;
  label: string;
  values: number[];
  timestamps?: number[];
  secondary?: number[];
  secondaryLabel?: string;
  minVal: number;
  maxVal: number;
  unit: string;
  color: string;
  secondaryColor?: string;
  height?: number;
  range: '1h' | '24h' | '7d' | '30d';
  formatValue?: (v: number) => string;
  extras?: TooltipExtraRow[];
}

function getRangeTicks(range: '1h' | '24h' | '7d' | '30d', nowLabel: string): [string, string, string] {
  if (range === '1h') return ['-60m', '-30m', nowLabel];
  if (range === '24h') return ['-24h', '-12h', nowLabel];
  if (range === '7d') return ['-7d', '-3d', nowLabel];
  return ['-30d', '-15d', nowLabel];
}

function pad2(n: number): string {
  return n < 10 ? `0${n}` : String(n);
}

function formatTooltipTime(ts: number | undefined, range: '1h' | '24h' | '7d' | '30d'): string {
  if (!ts || !Number.isFinite(ts)) return '';
  const d = new Date(ts);
  const mmdd = `${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
  const hhmm = `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
  const hhmmss = `${hhmm}:${pad2(d.getSeconds())}`;
  if (range === '1h') return `${mmdd} ${hhmmss}`;
  return `${mmdd} ${hhmm}`;
}

function formatAxisTick(ts: number, range: '1h' | '24h' | '7d' | '30d'): string {
  const d = new Date(ts);
  if (range === '7d' || range === '30d') {
    return `${pad2(d.getMonth() + 1)}/${pad2(d.getDate())}`;
  }
  return `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

function smoothPath(pts: Array<[number, number]>): string {
  if (!pts.length) return '';
  if (pts.length === 1) return `M ${pts[0][0]} ${pts[0][1]}`;
  let s = `M ${pts[0][0]} ${pts[0][1]}`;
  for (let i = 0; i < pts.length - 1; i++) {
    const cx = Number(((pts[i][0] + pts[i + 1][0]) / 2).toFixed(1));
    s += ` C ${cx} ${pts[i][1]}, ${cx} ${pts[i + 1][1]}, ${pts[i + 1][0]} ${pts[i + 1][1]}`;
  }
  return s;
}

export const AreaChart: React.FC<AreaChartProps> = ({
  id,
  label,
  values,
  timestamps,
  secondary,
  secondaryLabel,
  minVal,
  maxVal,
  unit,
  color,
  secondaryColor = 'var(--w-text-3)',
  height = 80,
  range,
  formatValue,
  extras,
}) => {
  const { t } = useI18n();
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);

  const W = 480;
  const H = height;
  const padL = 2;
  const padR = 36;
  const padT = 8;
  const padB = 16;
  const plotW = W - padL - padR;
  const plotH = H - padT - padB;

  const hasRealData = values.length >= 2;
  const safeVals = hasRealData ? values : values.length === 1 ? [values[0], values[0]] : [0, 0];
  const safeTs =
    timestamps && timestamps.length === safeVals.length
      ? timestamps
      : timestamps && timestamps.length === 1
        ? [timestamps[0], timestamps[0]]
        : undefined;
  const safeSec =
    secondary && secondary.length === safeVals.length
      ? secondary
      : secondary && secondary.length === 1
        ? [secondary[0], secondary[0]]
        : null;

  const dynamicMax = Math.max(maxVal, ...safeVals, ...(safeSec || []));
  const span = dynamicMax - minVal || 1;

  const toPts = (arr: number[]): Array<[number, number]> =>
    arr.map((v, i) => [
      Number((padL + (i / (arr.length - 1)) * plotW).toFixed(1)),
      Number((padT + (1 - Math.max(0, Math.min((v - minVal) / span, 1))) * plotH).toFixed(1)),
    ]);

  const pts = toPts(safeVals);
  const line = smoothPath(pts);
  const area = `${line} L ${pts[pts.length - 1][0]} ${padT + plotH} L ${pts[0][0]} ${padT + plotH} Z`;
  const secPts = safeSec ? toPts(safeSec) : null;
  const midVal = Math.round((minVal + dynamicMax) / 2);
  const maxLbl = Math.round(dynamicMax);
  const gradId = `grad_${id}`;

  const xTicks: [string, string, string] =
    safeTs && safeTs.length >= 2
      ? [
          formatAxisTick(safeTs[0], range),
          formatAxisTick(safeTs[Math.floor((safeTs.length - 1) / 2)], range),
          formatAxisTick(safeTs[safeTs.length - 1], range),
        ]
      : getRangeTicks(range, t.chart.now);

  const updateHoverFromClientX = (clientX: number) => {
    const svg = svgRef.current;
    if (!svg || safeVals.length < 2) return;
    const ctm = svg.getScreenCTM();
    if (!ctm) return;
    const pt = svg.createSVGPoint();
    pt.x = clientX;
    pt.y = 0;
    const local = pt.matrixTransform(ctm.inverse());
    const ratio = Math.max(0, Math.min(1, (local.x - padL) / plotW));
    const idx = Math.round(ratio * (safeVals.length - 1));
    setHoverIdx(idx);
  };

  const activeIdx = hoverIdx !== null ? Math.min(Math.max(0, hoverIdx), safeVals.length - 1) : null;
  const activePt = activeIdx !== null ? pts[activeIdx] : null;
  const activeSecPt = activeIdx !== null && secPts ? secPts[activeIdx] : null;

  // Compute exact tooltip position in wrapper coordinates from active SVG point
  let tipStyle: React.CSSProperties | undefined;
  if (activePt && svgRef.current && wrapRef.current) {
    const ctm = svgRef.current.getScreenCTM();
    const wrapRect = wrapRef.current.getBoundingClientRect();
    if (ctm && wrapRect.width > 0) {
      const px = activePt[0] * ctm.a + ctm.e - wrapRect.left;
      const flipLeft = px > wrapRect.width * 0.56;
      tipStyle = {
        left: `${Math.round(px)}px`,
        transform: flipLeft ? 'translate(calc(-100% - 10px), -100%)' : 'translate(10px, -100%)',
      };
    }
  }

  const fmtPrimary = (v: number) => (formatValue ? formatValue(v) : `${v.toFixed(1)}${unit}`);

  return (
    <div
      ref={wrapRef}
      className="chart-wrap"
      onMouseMove={(e) => updateHoverFromClientX(e.clientX)}
      onMouseLeave={() => setHoverIdx(null)}
      onTouchStart={(e) => {
        if (e.touches[0]) updateHoverFromClientX(e.touches[0].clientX);
      }}
      onTouchMove={(e) => {
        if (e.touches[0]) updateHoverFromClientX(e.touches[0].clientX);
      }}
      onTouchEnd={() => setHoverIdx(null)}
    >
      <svg ref={svgRef} viewBox={`0 0 ${W} ${H}`} width="100%" height={H} style={{ display: 'block' }}>
        <defs>
          <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor={color} stopOpacity="0.16" />
            <stop offset="100%" stopColor={color} stopOpacity="0.01" />
          </linearGradient>
        </defs>

        {[
          [0, maxLbl],
          [0.5, midVal],
          [1, minVal],
        ].map(([r, lbl]) => {
          const y = Number((padT + r * plotH).toFixed(1));
          return (
            <g key={String(r)}>
              <line x1={padL} y1={y} x2={padL + plotW} y2={y} stroke="var(--w-grid)" strokeWidth="1" />
              <text
                x={W - 2}
                y={y + 3}
                textAnchor="end"
                fill="var(--w-text-3)"
                fontSize="9"
                fontFamily="-apple-system, sans-serif"
              >
                {lbl}
                {unit}
              </text>
            </g>
          );
        })}

        <text x={padL} y={H - 2} textAnchor="start" fill="var(--w-text-3)" fontSize="9">
          {xTicks[0]}
        </text>
        <text x={padL + plotW / 2} y={H - 2} textAnchor="middle" fill="var(--w-text-3)" fontSize="9">
          {xTicks[1]}
        </text>
        <text x={padL + plotW} y={H - 2} textAnchor="end" fill="var(--w-text-3)" fontSize="9">
          {xTicks[2]}
        </text>

        <path d={area} fill={`url(#${gradId})`} />
        {secPts && (
          <path
            d={smoothPath(secPts)}
            fill="none"
            stroke={secondaryColor}
            strokeWidth="1.3"
            strokeDasharray="3 2.5"
            opacity="0.72"
          />
        )}
        <path d={line} fill="none" stroke={color} strokeWidth="1.8" strokeLinecap="round" />

        {activePt && (
          <g pointerEvents="none">
            <line
              x1={activePt[0]}
              y1={padT}
              x2={activePt[0]}
              y2={padT + plotH}
              stroke="var(--w-border-strong)"
              strokeWidth="1"
              strokeDasharray="2.5 2"
            />
            {activeSecPt && (
              <circle
                cx={activeSecPt[0]}
                cy={activeSecPt[1]}
                r="3.2"
                fill="var(--w-card)"
                stroke={secondaryColor}
                strokeWidth="1.8"
              />
            )}
            <circle
              cx={activePt[0]}
              cy={activePt[1]}
              r="3.8"
              fill="var(--w-card)"
              stroke={color}
              strokeWidth="2.1"
            />
          </g>
        )}
      </svg>

      {activeIdx !== null && (
        <div className="chart-tip tnum" style={tipStyle} role="tooltip">
          <div className="chart-tip-time">
            {formatTooltipTime(safeTs?.[activeIdx], range) || `采样点 #${activeIdx + 1}`}
          </div>
          <div className="chart-tip-row">
            <span className="chart-tip-k">
              <i className="chart-tip-dot" style={{ background: color }} />
              {label}
            </span>
            <strong className="chart-tip-v">{fmtPrimary(safeVals[activeIdx])}</strong>
          </div>
          {safeSec && secondaryLabel && (
            <div className="chart-tip-row">
              <span className="chart-tip-k">
                <i className="chart-tip-dot dashed" style={{ background: secondaryColor }} />
                {secondaryLabel}
              </span>
              <strong className="chart-tip-v">{fmtPrimary(safeSec[activeIdx])}</strong>
            </div>
          )}
          {extras?.map((row) => {
            const val = row.values[activeIdx];
            if (val === undefined || val === null || !Number.isFinite(val)) return null;
            return (
              <div className="chart-tip-row" key={row.label}>
                <span className="chart-tip-k">
                  <i className="chart-tip-dot" style={{ background: row.color || 'var(--w-text-3)' }} />
                  {row.label}
                </span>
                <strong className="chart-tip-v">{row.format(val)}</strong>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
};
