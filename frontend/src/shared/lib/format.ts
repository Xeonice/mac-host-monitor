export function pad2(n: number): string {
  return n < 10 ? `0${n}` : String(n);
}

export function formatMonthDay(d: Date, sep = '-'): string {
  return `${pad2(d.getMonth() + 1)}${sep}${pad2(d.getDate())}`;
}

export function formatHourMin(d: Date): string {
  return `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

export function formatHourMinSec(d: Date): string {
  return `${formatHourMin(d)}:${pad2(d.getSeconds())}`;
}

export function formatMonthDayTime(ts: number | null | undefined): string | null {
  if (ts == null || !Number.isFinite(ts) || ts <= 0) return null;
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return null;
  return `${formatMonthDay(d)} ${formatHourMin(d)}`;
}

export function formatLocalTime(
  value: number | string | null | undefined,
  langTag: string,
  fallback = '—',
): string {
  if (!value) return fallback;
  const d = new Date(value);
  if (Number.isNaN(d.getTime())) return fallback;
  return d.toLocaleTimeString(langTag, { hour12: false });
}

export function formatShortTime(iso: string | undefined, langTag: string): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '—';
  return d.toLocaleTimeString(langTag, { hour: '2-digit', minute: '2-digit' });
}

export function formatShortDate(iso: string | undefined, langTag: string): string {
  if (!iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  return d.toLocaleDateString(langTag, { month: 'short', day: 'numeric' });
}

export function formatCountdown(msRemaining: number): string {
  const totalSec = Math.max(0, Math.floor(msRemaining / 1000));
  const min = Math.floor(totalSec / 60);
  const sec = totalSec % 60;
  return `${pad2(min)}:${pad2(sec)}`;
}

export const EM_DASH = '—';

export function formatMetric(
  value: number | null | undefined,
  decimals = 1,
  unit = '',
): string {
  if (value == null || !Number.isFinite(value)) return EM_DASH;
  const num = decimals === 0 ? String(Math.round(value)) : value.toFixed(decimals);
  return unit ? `${num}${unit}` : num;
}

export function formatMetricPair(
  a: number | null | undefined,
  b: number | null | undefined,
  decimals: number,
  unit: string,
): string {
  if (a == null || b == null || !Number.isFinite(a) || !Number.isFinite(b)) return EM_DASH;
  return `${a.toFixed(decimals)} / ${b.toFixed(decimals)}${unit}`;
}

export function formatRate(mb: number | null | undefined): string {
  if (mb == null || !Number.isFinite(mb)) return EM_DASH;
  if (mb >= 1) return `${mb.toFixed(2)} MB/s`;
  return `${Math.round(mb * 1024)} KB/s`;
}

export function formatBytesGb(gb: number): string {
  if (gb >= 1024) return `${(gb / 1024).toFixed(2)} TB`;
  if (gb >= 1) return `${gb.toFixed(1)} GB`;
  return `${Math.round(gb * 1024)} MB`;
}

export function formatMemMb(mb: number | null | undefined): string {
  if (mb == null || !Number.isFinite(mb)) return EM_DASH;
  if (mb >= 1024) return `${(mb / 1024).toFixed(2)} GB`;
  return `${Math.round(mb)} MB`;
}
