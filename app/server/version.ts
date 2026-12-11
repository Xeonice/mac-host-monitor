import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { DATA_DIR } from './env.js';

export const APP_VERSION = '1.2.2';
export const REPO_OWNER = 'Xeonice';
export const REPO_NAME = 'mac-host-monitor';
export const REPO_SLUG = `${REPO_OWNER}/${REPO_NAME}`;
export const RELEASES_PAGE_URL = `https://github.com/${REPO_SLUG}/releases`;

export interface BuildMeta {
  version: string;
  tag: string;
  commit: string;
  builtAt: string;
  source: 'release-dist' | 'release-source' | 'local-build' | 'unknown';
}

const __dirname = path.dirname(fileURLToPath(import.meta.url));

export const SEMVER_TAG_RE = /^v(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?$/;

export function normalizeVersion(raw: string): string {
  return String(raw || '').trim().replace(/^v/i, '');
}

export function normalizeTag(raw: string): string {
  const clean = normalizeVersion(raw);
  return clean ? `v${clean}` : '';
}

export function isValidSemverTag(tag: string): boolean {
  return SEMVER_TAG_RE.test(tag.trim());
}

interface ParsedSemver {
  major: number;
  minor: number;
  patch: number;
  prerelease: string[];
}

function parseSemver(raw: string): ParsedSemver | null {
  const tag = normalizeTag(raw);
  const m = SEMVER_TAG_RE.exec(tag);
  if (!m) return null;
  return {
    major: Number(m[1]),
    minor: Number(m[2]),
    patch: Number(m[3]),
    prerelease: m[4] ? m[4].split('.') : [],
  };
}

/**
 * Returns > 0 if a > b, < 0 if a < b, 0 if equal.
 */
export function compareSemver(aRaw: string, bRaw: string): number {
  const a = parseSemver(aRaw);
  const b = parseSemver(bRaw);
  if (!a || !b) {
    return normalizeVersion(aRaw).localeCompare(normalizeVersion(bRaw), undefined, { numeric: true });
  }
  if (a.major !== b.major) return a.major - b.major;
  if (a.minor !== b.minor) return a.minor - b.minor;
  if (a.patch !== b.patch) return a.patch - b.patch;

  // Release without prerelease is higher than one with prerelease
  if (a.prerelease.length === 0 && b.prerelease.length > 0) return 1;
  if (a.prerelease.length > 0 && b.prerelease.length === 0) return -1;
  const len = Math.max(a.prerelease.length, b.prerelease.length);
  for (let i = 0; i < len; i++) {
    const pa = a.prerelease[i];
    const pb = b.prerelease[i];
    if (pa === undefined) return -1;
    if (pb === undefined) return 1;
    const na = /^\d+$/.test(pa) ? Number(pa) : null;
    const nb = /^\d+$/.test(pb) ? Number(pb) : null;
    if (na !== null && nb !== null) {
      if (na !== nb) return na - nb;
    } else if (na !== null) {
      return -1;
    } else if (nb !== null) {
      return 1;
    } else if (pa !== pb) {
      return pa < pb ? -1 : 1;
    }
  }
  return 0;
}

export function getRuntimeAppDir(): string {
  return path.join(DATA_DIR, 'app');
}

export function getBuildMeta(): BuildMeta {
  const candidates = process.env.MONITOR_DATA_DIR
    ? [path.join(getRuntimeAppDir(), 'build-meta.json'), path.join(__dirname, 'build-meta.json')]
    : [path.join(__dirname, 'build-meta.json'), path.join(getRuntimeAppDir(), 'build-meta.json')];
  for (const file of candidates) {
    try {
      if (!fs.existsSync(file)) continue;
      const parsed = JSON.parse(fs.readFileSync(file, 'utf-8')) as Partial<BuildMeta>;
      const version = normalizeVersion(parsed.version || APP_VERSION) || APP_VERSION;
      return {
        version,
        tag: normalizeTag(parsed.tag || version),
        commit: String(parsed.commit || 'unknown'),
        builtAt: String(parsed.builtAt || ''),
        source:
          parsed.source === 'release-dist' ||
          parsed.source === 'release-source' ||
          parsed.source === 'local-build'
            ? parsed.source
            : 'unknown',
      };
    } catch {
      // try next candidate
    }
  }
  return {
    version: APP_VERSION,
    tag: normalizeTag(APP_VERSION),
    commit: 'dev',
    builtAt: '',
    source: 'unknown',
  };
}
