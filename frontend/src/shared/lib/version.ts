export function stripVersionPrefix(raw?: string | null): string {
  if (!raw) return '';
  return String(raw).trim().replace(/^v/i, '');
}

export function normalizeVersionTag(raw?: string | null): string {
  const clean = stripVersionPrefix(raw);
  return clean ? `v${clean}` : '';
}

export function isSameVersion(a?: string | null, b?: string | null): boolean {
  const ca = stripVersionPrefix(a);
  const cb = stripVersionPrefix(b);
  return Boolean(ca && cb && ca === cb);
}

export function parseSemverTuple(raw?: string | null): [number, number, number] | null {
  const cleaned = stripVersionPrefix(raw);
  if (!cleaned) return null;
  const m = cleaned.match(/^(\d+)\.(\d+)\.(\d+)/);
  if (!m) return null;
  return [Number(m[1]), Number(m[2]), Number(m[3])];
}

export function isVersionOlder(current?: string | null, latest?: string | null): boolean {
  const c = parseSemverTuple(current);
  const l = parseSemverTuple(latest);
  if (!c || !l) return false;
  for (let i = 0; i < 3; i++) {
    if (l[i] > c[i]) return true;
    if (l[i] < c[i]) return false;
  }
  return false;
}

export function getBundleVersion(): string {
  return typeof __APP_VERSION__ === 'string' ? stripVersionPrefix(__APP_VERSION__) : '';
}

export function getFallbackAppVersionTag(): string {
  return normalizeVersionTag(typeof __APP_VERSION__ === 'string' ? __APP_VERSION__ : '');
}
