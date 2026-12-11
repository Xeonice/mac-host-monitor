import crypto from 'node:crypto';
import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { CONFIG_DIR, DATA_DIR, findExecutable, getDefaultSearchPath, isNodeMode } from './env.js';
import {
  APP_VERSION,
  RELEASES_PAGE_URL,
  REPO_SLUG,
  compareSemver,
  getBuildMeta,
  getRuntimeAppDir,
  isValidSemverTag,
  normalizeTag,
  normalizeVersion,
  type BuildMeta,
} from './version.js';

const execFileAsync = promisify(execFile);
const __dirname = path.dirname(fileURLToPath(import.meta.url));

const DEFAULT_RELEASE_CHECK_INTERVAL_MS = 2 * 60 * 1000;
const RELEASE_CACHE_TTL_MS = (() => {
  const raw = Number(process.env.MONITOR_RELEASE_CHECK_INTERVAL_MS || DEFAULT_RELEASE_CHECK_INTERVAL_MS);
  if (!Number.isFinite(raw)) return DEFAULT_RELEASE_CHECK_INTERVAL_MS;
  return Math.max(30_000, Math.min(3_600_000, Math.round(raw)));
})();
const UPDATER_LABEL = 'local.monitor.updater';
const WEB_LABEL = 'local.monitor.web';
const NODE_LABEL = 'local.monitor.node';
const WEB_PORT = Number(process.env.PORT || 8095);

export type UpdatePhase =
  | 'idle'
  | 'queued'
  | 'downloading'
  | 'preparing'
  | 'staging'
  | 'restarting'
  | 'completed'
  | 'rolled_back'
  | 'failed';

export interface ReleaseInfo {
  tag: string;
  version: string;
  name: string;
  publishedAt: string;
  htmlUrl: string;
  body: string;
  notes: string[];
  distAssetUrl: string | null;
  distAssetName: string | null;
  checksumAssetUrl: string | null;
  sourceTarballUrl: string;
}

export interface UpdateCheckResult {
  ok: boolean;
  checkedAt: string;
  cached: boolean;
  repo: string;
  releasesUrl: string;
  current: BuildMeta;
  latest: ReleaseInfo | null;
  updateAvailable: boolean;
  error?: string;
}

export interface UpdateJobState {
  jobId: string;
  phase: UpdatePhase;
  progress: number;
  fromVersion: string;
  targetVersion: string;
  targetTag: string;
  releaseUrl: string;
  method: 'release-dist' | 'release-source' | '';
  startedAt: string;
  updatedAt: string;
  completedAt?: string;
  newBuiltAt?: string;
  message: string;
  error?: string;
  logs: string[];
  pid?: number;
}

interface ReleaseCacheFile {
  checkedAt: number;
  etag?: string;
  release: ReleaseInfo | null;
}

interface FetchLatestOutcome {
  status: number;
  notModified: boolean;
  etag: string;
  release: ReleaseInfo | null;
}

export interface VersionStreamSnapshot {
  boot: BuildMeta;
  version: UpdateCheckResult | null;
  job: UpdateJobState | null;
}

let inFlightFetch: Promise<FetchLatestOutcome> | null = null;
let rateLimitResetMs = 0;

interface UpdateLockFile {
  pid: number;
  jobId: string;
  startedAt: string;
}

function getStateFilePath(): string {
  return path.join(DATA_DIR, 'update-state.json');
}

function getLockFilePath(): string {
  return path.join(DATA_DIR, 'update.lock');
}

function getReleaseCachePath(): string {
  return path.join(DATA_DIR, 'release-cache.json');
}

function getUpdaterPlistPath(): string {
  return path.join(DATA_DIR, `${UPDATER_LABEL}.plist`);
}

function isPidAlive(pid: number | undefined): boolean {
  if (!pid || !Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

export function isUpdateActivePhase(phase: UpdatePhase): boolean {
  return (
    phase === 'queued' ||
    phase === 'downloading' ||
    phase === 'preparing' ||
    phase === 'staging' ||
    phase === 'restarting'
  );
}

function writeJsonAtomic(filePath: string, data: unknown): void {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  const tmp = `${filePath}.${process.pid}.${Date.now()}.tmp`;
  fs.writeFileSync(tmp, `${JSON.stringify(data, null, 2)}\n`, 'utf-8');
  fs.renameSync(tmp, filePath);
}

export function readUpdateJobState(): UpdateJobState | null {
  const fp = getStateFilePath();
  if (!fs.existsSync(fp)) return null;
  try {
    const state = JSON.parse(fs.readFileSync(fp, 'utf-8')) as UpdateJobState;
    if (!state || typeof state.phase !== 'string') return null;

    // Auto-heal stale active job if updater process exited unexpectedly
    if (isUpdateActivePhase(state.phase)) {
      const updatedMs = Date.parse(state.updatedAt || state.startedAt || '');
      const ageMs = Number.isFinite(updatedMs) ? Date.now() - updatedMs : 0;
      const pidDead = state.pid ? !isPidAlive(state.pid) : ageMs > 90_000;
      if ((state.phase !== 'queued' && pidDead) || ageMs > 10 * 60_000) {
        const healed: UpdateJobState = {
          ...state,
          phase: 'failed',
          updatedAt: new Date().toISOString(),
          message: 'Updater process exited unexpectedly before completion',
          error: state.error || 'Updater process terminated unexpectedly',
        };
        try {
          writeJsonAtomic(fp, healed);
        } catch {
          // ignore
        }
        return healed;
      }
    }
    return state;
  } catch {
    return null;
  }
}

function acquireUpdateLock(jobId: string): boolean {
  const lockPath = getLockFilePath();
  fs.mkdirSync(path.dirname(lockPath), { recursive: true });
  if (fs.existsSync(lockPath)) {
    try {
      const existing = JSON.parse(fs.readFileSync(lockPath, 'utf-8')) as UpdateLockFile;
      if (existing.pid && existing.pid !== process.pid && isPidAlive(existing.pid)) {
        return false;
      }
    } catch {
      // corrupt lock -> reclaim
    }
  }
  const payload: UpdateLockFile = {
    pid: process.pid,
    jobId,
    startedAt: new Date().toISOString(),
  };
  writeJsonAtomic(lockPath, payload);
  return true;
}

function releaseUpdateLock(jobId: string): void {
  const lockPath = getLockFilePath();
  if (!fs.existsSync(lockPath)) return;
  try {
    const existing = JSON.parse(fs.readFileSync(lockPath, 'utf-8')) as UpdateLockFile;
    if (!existing.jobId || existing.jobId === jobId || existing.pid === process.pid) {
      fs.unlinkSync(lockPath);
    }
  } catch {
    try {
      fs.unlinkSync(lockPath);
    } catch {
      // ignore
    }
  }
}

function extractReleaseNotes(body: string): string[] {
  const lines = String(body || '')
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean);

  const bullets: string[] = [];
  for (const line of lines) {
    if (/^#{1,6}\s/.test(line)) continue;
    if (/^full changelog:/i.test(line)) continue;
    const cleaned = line
      .replace(/^[-*•]\s+/, '')
      .replace(/^\d+\.\s+/, '')
      .replace(/\*\*([^*]+)\*\*/g, '$1')
      .replace(/`([^`]+)`/g, '$1')
      .replace(/\s+by\s+@[\w-]+\s+in\s+https?:\/\/\S+$/i, '')
      .trim();
    if (!cleaned || cleaned.length < 3) continue;
    bullets.push(cleaned.slice(0, 220));
    if (bullets.length >= 10) break;
  }
  return bullets;
}

function parseGitHubRelease(raw: any): ReleaseInfo | null {
  if (!raw || typeof raw.tag_name !== 'string') return null;
  const tag = raw.tag_name.trim();
  if (!isValidSemverTag(tag)) return null;
  const version = normalizeVersion(tag);
  const assets: Array<{ name?: string; browser_download_url?: string }> = Array.isArray(raw.assets)
    ? raw.assets
    : [];

  const expectedDist = `mac-host-monitor-${tag}-dist.tar.gz`;
  const distAsset =
    assets.find((a) => a.name === expectedDist) ||
    assets.find((a) => typeof a.name === 'string' && a.name.endsWith('-dist.tar.gz'));
  const checksumAsset = assets.find(
    (a) => typeof a.name === 'string' && /^sha256sums(\.txt)?$/i.test(a.name),
  );

  const body = String(raw.body || '').trim();
  return {
    tag,
    version,
    name: String(raw.name || `Mac Host Monitor ${tag}`),
    publishedAt: String(raw.published_at || raw.created_at || ''),
    htmlUrl: String(raw.html_url || `${RELEASES_PAGE_URL}/tag/${tag}`),
    body,
    notes: extractReleaseNotes(body),
    distAssetUrl: distAsset?.browser_download_url || null,
    distAssetName: distAsset?.name || null,
    checksumAssetUrl: checksumAsset?.browser_download_url || null,
    sourceTarballUrl: `https://github.com/${REPO_SLUG}/archive/refs/tags/${encodeURIComponent(tag)}.tar.gz`,
  };
}

function githubHeaders(): Record<string, string> {
  const headers: Record<string, string> = {
    Accept: 'application/vnd.github+json',
    'User-Agent': `mac-host-monitor/${APP_VERSION}`,
  };
  const token = (process.env.GITHUB_TOKEN || process.env.GH_TOKEN || '').trim();
  if (token) {
    headers.Authorization = `Bearer ${token}`;
  }
  return headers;
}

async function fetchReleaseByPath(
  apiPath: string,
  opts?: { etag?: string },
): Promise<FetchLatestOutcome> {
  const url = `https://api.github.com/repos/${REPO_SLUG}/${apiPath}`;
  const headers = githubHeaders();
  if (opts?.etag) {
    headers['If-None-Match'] = opts.etag;
  }
  const res = await fetch(url, {
    headers,
    signal: AbortSignal.timeout(10_000),
  });
  const responseEtag = res.headers.get('etag') || opts?.etag || '';
  if (res.status === 304) {
    return { status: 304, notModified: true, etag: responseEtag, release: null };
  }
  if ((res.status === 403 || res.status === 429) && res.headers.get('x-ratelimit-remaining') === '0') {
    const resetSec = Number(res.headers.get('x-ratelimit-reset') || 0);
    rateLimitResetMs = resetSec > 0 ? resetSec * 1000 + 2_000 : Date.now() + 5 * 60_000;
  }
  if (res.status === 404) {
    return { status: 404, notModified: false, etag: responseEtag, release: null };
  }
  if (!res.ok) {
    throw new Error(`GitHub API HTTP ${res.status}`);
  }
  const json = await res.json();
  return { status: res.status, notModified: false, etag: responseEtag, release: parseGitHubRelease(json) };
}

function readReleaseCache(): ReleaseCacheFile | null {
  const fp = getReleaseCachePath();
  if (!fs.existsSync(fp)) return null;
  try {
    const parsed = JSON.parse(fs.readFileSync(fp, 'utf-8')) as ReleaseCacheFile;
    if (typeof parsed.checkedAt !== 'number') return null;
    return parsed;
  } catch {
    return null;
  }
}

export async function checkForUpdates(opts: {
  force?: boolean;
  currentOverride?: BuildMeta;
} = {}): Promise<UpdateCheckResult> {
  const current = opts.currentOverride || getBuildMeta();
  const cached = readReleaseCache();
  const now = Date.now();

  const buildResult = (
    ok: boolean,
    checkedAtMs: number,
    cachedFlag: boolean,
    latest: ReleaseInfo | null,
    error?: string,
  ): UpdateCheckResult => {
    const updateAvailable = Boolean(latest && compareSemver(latest.version, current.version) > 0);
    return {
      ok,
      checkedAt: new Date(checkedAtMs).toISOString(),
      cached: cachedFlag,
      repo: REPO_SLUG,
      releasesUrl: RELEASES_PAGE_URL,
      current,
      latest,
      updateAvailable,
      ...(error ? { error } : {}),
    };
  };

  if (!opts.force && cached && now - cached.checkedAt < RELEASE_CACHE_TTL_MS) {
    return buildResult(true, cached.checkedAt, true, cached.release);
  }

  if (!opts.force && rateLimitResetMs > now && cached) {
    return buildResult(true, cached.checkedAt, true, cached.release);
  }

  try {
    const conditionalEtag = cached?.release ? cached.etag : undefined;
    if (!inFlightFetch) {
      inFlightFetch = fetchReleaseByPath('releases/latest', { etag: conditionalEtag }).finally(() => {
        inFlightFetch = null;
      });
    }
    const outcome = await inFlightFetch;
    const latest = outcome.notModified ? (cached?.release ?? null) : outcome.release;
    const nextEtag = outcome.etag || (outcome.notModified ? cached?.etag : undefined) || undefined;
    const checkedMs = Date.now();
    try {
      writeJsonAtomic(getReleaseCachePath(), {
        checkedAt: checkedMs,
        ...(nextEtag ? { etag: nextEtag } : {}),
        release: latest,
      } satisfies ReleaseCacheFile);
    } catch {
      // non-fatal cache write error
    }
    return buildResult(true, checkedMs, false, latest);
  } catch (err: any) {
    const fallbackLatest = cached?.release ?? null;
    return buildResult(
      false,
      cached ? cached.checkedAt : now,
      Boolean(cached),
      fallbackLatest,
      err?.message || 'Failed to query GitHub Releases',
    );
  }
}

class ReleaseWatcher {
  private bootMeta: BuildMeta | null = null;
  private latestCheck: UpdateCheckResult | null = null;
  private bootTimer: NodeJS.Timeout | null = null;
  private pollTimer: NodeJS.Timeout | null = null;
  private listeners = new Set<() => void>();
  private lastReleaseSig = '';

  start(bootMeta: BuildMeta): void {
    this.stop();
    this.bootMeta = bootMeta;

    const cached = readReleaseCache();
    if (cached) {
      const latest = cached.release;
      const updateAvailable = Boolean(latest && compareSemver(latest.version, bootMeta.version) > 0);
      this.latestCheck = {
        ok: true,
        checkedAt: new Date(cached.checkedAt).toISOString(),
        cached: true,
        repo: REPO_SLUG,
        releasesUrl: RELEASES_PAGE_URL,
        current: bootMeta,
        latest,
        updateAvailable,
      };
      this.lastReleaseSig = this.releaseSignature(this.latestCheck);
    }

    if (process.env.DISABLE_RELEASE_WATCHER === '1') {
      return;
    }

    this.bootTimer = setTimeout(() => {
      this.bootTimer = null;
      void this.refresh(false);
    }, 3_000);
    this.pollTimer = setInterval(() => {
      void this.refresh(false);
    }, RELEASE_CACHE_TTL_MS);
  }

  stop(): void {
    if (this.bootTimer) {
      clearTimeout(this.bootTimer);
      this.bootTimer = null;
    }
    if (this.pollTimer) {
      clearInterval(this.pollTimer);
      this.pollTimer = null;
    }
  }

  async refresh(force = false): Promise<UpdateCheckResult> {
    const boot = this.bootMeta || getBuildMeta();
    const res = await checkForUpdates({ force, currentOverride: boot });
    this.recordCheck(res);
    return res;
  }

  recordCheck(res: UpdateCheckResult): void {
    const boot = this.bootMeta || res.current;
    const normalized: UpdateCheckResult = {
      ...res,
      current: boot,
      updateAvailable: Boolean(res.latest && compareSemver(res.latest.version, boot.version) > 0),
    };
    this.latestCheck = normalized;
    const nextSig = this.releaseSignature(normalized);
    if (nextSig !== this.lastReleaseSig) {
      this.lastReleaseSig = nextSig;
      this.notify();
    }
  }

  notify(): void {
    for (const fn of Array.from(this.listeners)) {
      try {
        fn();
      } catch {
        // ignore listener failure
      }
    }
  }

  getSnapshot(bootMeta: BuildMeta): VersionStreamSnapshot {
    const base = this.latestCheck;
    return {
      boot: bootMeta,
      version: base
        ? {
            ...base,
            current: bootMeta,
            updateAvailable: Boolean(base.latest && compareSemver(base.latest.version, bootMeta.version) > 0),
          }
        : null,
      job: readUpdateJobState(),
    };
  }

  subscribe(fn: () => void): () => void {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  }

  private releaseSignature(res: UpdateCheckResult): string {
    return `${res.ok}|${res.latest?.tag || ''}|${res.latest?.publishedAt || ''}|${res.latest?.body?.length || 0}|${res.checkedAt}`;
  }
}

export const releaseWatcher = new ReleaseWatcher();

async function downloadFile(url: string, destPath: string): Promise<number> {
  const res = await fetch(url, {
    headers: { 'User-Agent': `mac-host-monitor/${APP_VERSION}` },
    redirect: 'follow',
    signal: AbortSignal.timeout(90_000),
  });
  if (!res.ok) {
    throw new Error(`Download failed (HTTP ${res.status}): ${url}`);
  }
  const buf = Buffer.from(await res.arrayBuffer());
  fs.mkdirSync(path.dirname(destPath), { recursive: true });
  fs.writeFileSync(destPath, buf);
  return buf.length;
}

function sha256File(filePath: string): string {
  const hash = crypto.createHash('sha256');
  hash.update(fs.readFileSync(filePath));
  return hash.digest('hex').toLowerCase();
}

function parseChecksumForFile(checksumText: string, fileName: string): string | null {
  for (const line of checksumText.split(/\r?\n/)) {
    const m = /^\s*([a-fA-F0-9]{64})\s+\*?(.+?)\s*$/.exec(line);
    if (!m) continue;
    const candidateName = path.basename(m[2].trim());
    if (candidateName === fileName) {
      return m[1].toLowerCase();
    }
  }
  return null;
}

function findSingleTopDir(extractDir: string): string {
  const entries = fs
    .readdirSync(extractDir, { withFileTypes: true })
    .filter((d) => !d.name.startsWith('._') && d.name !== '.DS_Store');
  if (entries.length === 1 && entries[0].isDirectory()) {
    return path.join(extractDir, entries[0].name);
  }
  return extractDir;
}

function copyDirRecursive(src: string, dst: string): void {
  fs.rmSync(dst, { recursive: true, force: true });
  fs.cpSync(src, dst, { recursive: true });
}

function resolveStableNodeExec(): string {
  const stableCandidates = ['/opt/homebrew/bin/node', '/usr/local/bin/node'];
  for (const p of stableCandidates) {
    try {
      fs.accessSync(p, fs.constants.X_OK);
      if (fs.realpathSync(p) === fs.realpathSync(process.execPath)) {
        return p;
      }
    } catch {
      // keep checking
    }
  }
  return process.execPath;
}

function refreshMhmWrapper(runtimeDir: string): string | null {
  const candidates = ['/opt/homebrew/bin/mhm', '/usr/local/bin/mhm', path.join(os.homedir(), '.local/bin/mhm')];
  let targetPath = candidates.find((p) => fs.existsSync(p));
  if (!targetPath) {
    const brewDir = fs.existsSync('/opt/homebrew/bin') ? '/opt/homebrew/bin' : '/usr/local/bin';
    try {
      fs.accessSync(brewDir, fs.constants.W_OK);
      targetPath = path.join(brewDir, 'mhm');
    } catch {
      const localBin = path.join(os.homedir(), '.local/bin');
      fs.mkdirSync(localBin, { recursive: true });
      targetPath = path.join(localBin, 'mhm');
    }
  }
  const nodeBin = resolveStableNodeExec();
  const script = `#!/usr/bin/env bash\nexec "${nodeBin}" --no-warnings=ExperimentalWarning "${path.join(runtimeDir, 'mhm.mjs')}" "$@"\n`;
  try {
    fs.writeFileSync(targetPath, script, { mode: 0o755 });
    return targetPath;
  } catch {
    return null;
  }
}

function syncInstalledSkills(skillSrcDir: string): string[] {
  if (!fs.existsSync(path.join(skillSrcDir, 'SKILL.md'))) return [];
  const home = os.homedir();
  const installedTargets = [
    path.join(home, '.hermes/skills/devops/mac-host-monitor'),
    path.join(home, '.agents/skills/mac-host-monitor'),
    path.join(home, '.claude/skills/mac-host-monitor'),
  ];
  const updated: string[] = [];
  for (const dst of installedTargets) {
    if (!fs.existsSync(dst)) continue;
    try {
      copyDirRecursive(skillSrcDir, dst);
      updated.push(dst);
    } catch {
      // non-fatal skill sync error
    }
  }
  return updated;
}

function findPnpmBin(): string | null {
  const home = os.homedir();
  const envPath = getDefaultSearchPath();
  const pathCandidates = envPath.split(':').map((d) => path.join(d, 'pnpm'));
  return findExecutable([
    ...pathCandidates,
    '/opt/homebrew/bin/pnpm',
    '/usr/local/bin/pnpm',
    path.join(home, 'Library/pnpm/pnpm'),
    path.join(home, '.local/share/pnpm/pnpm'),
    path.join(home, '.volta/bin/pnpm'),
  ]);
}

async function kickstartRuntimeService(nodeMode: boolean): Promise<void> {
  const uid = typeof process.getuid === 'function' ? process.getuid() : 501;
  const label = nodeMode ? NODE_LABEL : WEB_LABEL;
  await execFileAsync('launchctl', ['kickstart', '-k', `gui/${uid}/${label}`], {
    timeout: 15_000,
  });
}

async function waitForNodeAgentHealthy(timeoutMs = 12_000): Promise<{ ok: boolean; pid?: number; error?: string }> {
  const uid = typeof process.getuid === 'function' ? process.getuid() : 501;
  const deadline = Date.now() + timeoutMs;
  let lastErr = 'Node agent PID not ready';
  while (Date.now() < deadline) {
    try {
      const { stdout } = await execFileAsync('launchctl', ['print', `gui/${uid}/${NODE_LABEL}`], {
        timeout: 3000,
      });
      const pidMatch = stdout.match(/\bpid\s*=\s*(\d+)/);
      if (pidMatch) {
        const pid = Number(pidMatch[1]);
        await new Promise((r) => setTimeout(r, 1200));
        if (isPidAlive(pid)) {
          return { ok: true, pid };
        }
        lastErr = `Process ${pid} exited immediately`;
      }
    } catch (err: any) {
      lastErr = err?.message || 'launchctl print failed';
    }
    await new Promise((r) => setTimeout(r, 500));
  }
  return { ok: false, error: lastErr };
}

async function waitForHealth(opts: {
  expectedVersion?: string;
  expectedBuiltAt?: string;
  timeoutMs?: number;
}): Promise<{ ok: boolean; body?: any; error?: string }> {
  const deadline = Date.now() + (opts.timeoutMs ?? 15_000);
  let lastErr = 'No response';
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`http://127.0.0.1:${WEB_PORT}/api/health`, {
        signal: AbortSignal.timeout(2500),
      });
      if (res.ok) {
        const body = (await res.json()) as any;
        if (body?.status === 'ok') {
          const builtOk = !opts.expectedBuiltAt || body.builtAt === opts.expectedBuiltAt;
          const verOk =
            !opts.expectedVersion ||
            normalizeVersion(body.version || '') === normalizeVersion(opts.expectedVersion);
          if (builtOk && verOk) {
            return { ok: true, body };
          }
          lastErr = `Waiting for new build (got version=${body.version || '?'}, builtAt=${body.builtAt || '?'})`;
        }
      } else {
        lastErr = `HTTP ${res.status}`;
      }
    } catch (err: any) {
      lastErr = err?.message || 'Connection refused';
    }
    await new Promise((r) => setTimeout(r, 500));
  }
  return { ok: false, error: lastErr };
}

export interface RunAtomicUpdateOptions {
  targetVersion?: string;
  jobId?: string;
  force?: boolean;
  /** Local dist tarball override (CLI testing only — never exposed via HTTP). */
  localDistTarball?: string;
  /** Skip launchctl kickstart & HTTP wait (isolated sandbox tests only). */
  skipRestart?: boolean;
  onProgress?: (state: UpdateJobState) => void;
}

export async function runAtomicUpdate(opts: RunAtomicUpdateOptions = {}): Promise<UpdateJobState> {
  const current = getBuildMeta();
  const jobId = opts.jobId || `upd-${Date.now()}`;
  const nowIso = () => new Date().toISOString();

  if (!acquireUpdateLock(jobId)) {
    const active = readUpdateJobState();
    throw new Error(
      active && isUpdateActivePhase(active.phase)
        ? `Another update (${active.targetTag || active.jobId}) is already in progress`
        : 'Another update process is already running',
    );
  }

  let state: UpdateJobState = {
    jobId,
    phase: 'downloading',
    progress: 8,
    fromVersion: current.version,
    targetVersion: opts.targetVersion ? normalizeVersion(opts.targetVersion) : '',
    targetTag: opts.targetVersion ? normalizeTag(opts.targetVersion) : '',
    releaseUrl: RELEASES_PAGE_URL,
    method: '',
    startedAt: nowIso(),
    updatedAt: nowIso(),
    message: 'Resolving GitHub Release metadata…',
    logs: [],
    pid: process.pid,
  };

  const pushProgress = (patch: Partial<UpdateJobState>, logLine?: string) => {
    const nextLogs = logLine ? [...state.logs, logLine].slice(-30) : state.logs;
    state = {
      ...state,
      ...patch,
      updatedAt: nowIso(),
      logs: nextLogs,
      pid: process.pid,
    };
    writeJsonAtomic(getStateFilePath(), state);
    opts.onProgress?.(state);
  };

  const stageRoot = path.join(DATA_DIR, '.staging', jobId);
  const runtimeAppDir = getRuntimeAppDir();
  const appNextDir = path.join(DATA_DIR, 'app.next');
  const appPrevDir = path.join(DATA_DIR, 'app.prev');
  const appPrevOldDir = path.join(DATA_DIR, 'app.prev.old');
  let swapped = false;

  try {
    pushProgress({ phase: 'downloading', progress: 10 }, 'Checking target GitHub Release…');

    let release: ReleaseInfo | null = null;
    if (opts.localDistTarball) {
      const targetTag = normalizeTag(opts.targetVersion || current.version);
      if (!isValidSemverTag(targetTag)) {
        throw new Error(`Invalid SemVer tag: ${opts.targetVersion}`);
      }
      release = {
        tag: targetTag,
        version: normalizeVersion(targetTag),
        name: `Local Package ${targetTag}`,
        publishedAt: nowIso(),
        htmlUrl: `${RELEASES_PAGE_URL}/tag/${targetTag}`,
        body: '',
        notes: [],
        distAssetUrl: opts.localDistTarball,
        distAssetName: path.basename(opts.localDistTarball),
        checksumAssetUrl: null,
        sourceTarballUrl: '',
      };
    } else if (opts.targetVersion) {
      const targetTag = normalizeTag(opts.targetVersion);
      if (!isValidSemverTag(targetTag)) {
        throw new Error(`Invalid SemVer release tag: "${opts.targetVersion}" (expected e.g. v1.2.0)`);
      }
      const res = await fetchReleaseByPath(`releases/tags/${encodeURIComponent(targetTag)}`);
      if (!res.release) {
        throw new Error(`GitHub Release ${targetTag} not found in ${REPO_SLUG}`);
      }
      release = res.release;
    } else {
      const check = await checkForUpdates({ force: true });
      if (!check.ok && !check.latest) {
        throw new Error(check.error || 'Failed to check GitHub Releases');
      }
      if (!check.latest) {
        throw new Error(`No official GitHub Releases published yet for ${REPO_SLUG}`);
      }
      release = check.latest;
    }

    const targetVersion = release.version;
    const targetTag = release.tag;
    pushProgress(
      {
        targetVersion,
        targetTag,
        releaseUrl: release.htmlUrl,
      },
      `Resolved release ${targetTag} (current: v${current.version})`,
    );

    if (!opts.force && !opts.localDistTarball && compareSemver(targetVersion, current.version) <= 0) {
      pushProgress(
        {
          phase: 'completed',
          progress: 100,
          completedAt: nowIso(),
          newBuiltAt: current.builtAt,
          message: `Already up to date (v${current.version})`,
        },
        `Already running v${current.version} (latest is ${targetTag})`,
      );
      return state;
    }

    fs.mkdirSync(stageRoot, { recursive: true });
    const extractDir = path.join(stageRoot, 'extracted');
    fs.mkdirSync(extractDir, { recursive: true });
    fs.rmSync(appNextDir, { recursive: true, force: true });
    fs.mkdirSync(appNextDir, { recursive: true });

    let stagedBuiltAt = nowIso();
    let skillSrcDir = '';

    // ===== STEP 1 & 2: Download & Prepare =====
    if (release.distAssetUrl) {
      const distName = release.distAssetName || `mac-host-monitor-${targetTag}-dist.tar.gz`;
      const archivePath = path.join(stageRoot, distName);
      pushProgress(
        {
          phase: 'downloading',
          progress: 20,
          method: 'release-dist',
          message: `Downloading ${distName}…`,
        },
        `GET ${distName}`,
      );

      if (opts.localDistTarball) {
        fs.copyFileSync(opts.localDistTarball, archivePath);
      } else {
        const bytes = await downloadFile(release.distAssetUrl, archivePath);
        pushProgress(
          { progress: 30 },
          `Downloaded ${distName} (${(bytes / 1024).toFixed(1)} KB)`,
        );

        if (release.checksumAssetUrl) {
          const sumPath = path.join(stageRoot, 'SHA256SUMS.txt');
          await downloadFile(release.checksumAssetUrl, sumPath);
          const expected = parseChecksumForFile(fs.readFileSync(sumPath, 'utf-8'), distName);
          if (expected) {
            const actual = sha256File(archivePath);
            if (actual !== expected) {
              throw new Error(`SHA256 checksum mismatch for ${distName} (expected ${expected.slice(0, 12)}, got ${actual.slice(0, 12)})`);
            }
            pushProgress({ progress: 36 }, `SHA256 verified (${actual.slice(0, 12)}…)`);
          }
        }
      }

      pushProgress(
        {
          phase: 'preparing',
          progress: 48,
          message: `Extracting prebuilt bundle ${targetTag}…`,
        },
        `tar -xzf ${distName}`,
      );
      await execFileAsync('/usr/bin/tar', ['-xzf', archivePath, '-C', extractDir], { timeout: 30_000 });
      const pkgRoot = findSingleTopDir(extractDir);

      const serverSrc = path.join(pkgRoot, 'server.mjs');
      const cliSrc = path.join(pkgRoot, 'mhm.mjs');
      const webSrc = path.join(pkgRoot, 'web');
      if (
        !fs.existsSync(serverSrc) ||
        !fs.existsSync(cliSrc) ||
        !fs.existsSync(path.join(webSrc, 'index.html'))
      ) {
        throw new Error('Release dist archive is missing server.mjs, mhm.mjs, or web/index.html');
      }

      fs.copyFileSync(serverSrc, path.join(appNextDir, 'server.mjs'));
      fs.copyFileSync(cliSrc, path.join(appNextDir, 'mhm.mjs'));
      copyDirRecursive(webSrc, path.join(appNextDir, 'web'));

      const metaSrc = path.join(pkgRoot, 'build-meta.json');
      let meta: BuildMeta = {
        version: targetVersion,
        tag: targetTag,
        commit: 'release',
        builtAt: stagedBuiltAt,
        source: 'release-dist',
      };
      if (fs.existsSync(metaSrc)) {
        try {
          const parsed = JSON.parse(fs.readFileSync(metaSrc, 'utf-8')) as Partial<BuildMeta>;
          meta = {
            version: normalizeVersion(parsed.version || targetVersion) || targetVersion,
            tag: normalizeTag(parsed.tag || targetTag),
            commit: String(parsed.commit || 'release'),
            builtAt: String(parsed.builtAt || stagedBuiltAt),
            source: 'release-dist',
          };
        } catch {
          // keep synthesized meta
        }
      }
      stagedBuiltAt = meta.builtAt;
      writeJsonAtomic(path.join(appNextDir, 'build-meta.json'), meta);
      skillSrcDir = path.join(pkgRoot, 'skills/mac-host-monitor');
    } else {
      // Fallback: GitHub Release source archive build in isolated staging dir
      const archivePath = path.join(stageRoot, `${targetTag}-source.tar.gz`);
      pushProgress(
        {
          phase: 'downloading',
          progress: 18,
          method: 'release-source',
          message: `Downloading release source ${targetTag}…`,
        },
        `GET ${release.sourceTarballUrl}`,
      );
      const bytes = await downloadFile(release.sourceTarballUrl, archivePath);
      pushProgress({ progress: 28 }, `Downloaded source archive (${(bytes / 1024).toFixed(1)} KB)`);

      pushProgress(
        {
          phase: 'preparing',
          progress: 38,
          message: 'Installing dependencies & building web + server + CLI…',
        },
        'Extracting source archive and running pnpm install + build',
      );
      await execFileAsync('/usr/bin/tar', ['-xzf', archivePath, '-C', extractDir], { timeout: 45_000 });
      const srcRoot = findSingleTopDir(extractDir);
      const srcAppDir = path.join(srcRoot, 'app');
      if (!fs.existsSync(path.join(srcAppDir, 'package.json'))) {
        throw new Error('Release source archive does not contain app/package.json');
      }

      const pnpmBin = findPnpmBin();
      if (!pnpmBin) {
        throw new Error('pnpm not found in PATH or Homebrew (required when building from source)');
      }
      const buildEnv = {
        ...process.env,
        COREPACK_ENABLE_STRICT: '0',
        npm_config_manage_package_manager_versions: 'false',
        PATH: `${path.dirname(process.execPath)}:${path.dirname(pnpmBin)}:${getDefaultSearchPath()}`,
      };

      try {
        await execFileAsync(pnpmBin, ['install', '--frozen-lockfile'], {
          cwd: srcAppDir,
          env: buildEnv,
          timeout: 180_000,
          maxBuffer: 10 * 1024 * 1024,
        });
      } catch {
        await execFileAsync(pnpmBin, ['install'], {
          cwd: srcAppDir,
          env: buildEnv,
          timeout: 180_000,
          maxBuffer: 10 * 1024 * 1024,
        });
      }
      pushProgress({ progress: 54 }, 'Dependencies installed; building bundles…');

      await execFileAsync(pnpmBin, ['run', 'build'], {
        cwd: srcAppDir,
        env: buildEnv,
        timeout: 180_000,
        maxBuffer: 10 * 1024 * 1024,
      });

      fs.copyFileSync(path.join(srcAppDir, 'dist/server.mjs'), path.join(appNextDir, 'server.mjs'));
      fs.copyFileSync(path.join(srcAppDir, 'dist/mhm.mjs'), path.join(appNextDir, 'mhm.mjs'));
      copyDirRecursive(path.join(srcAppDir, 'dist/web'), path.join(appNextDir, 'web'));

      const meta: BuildMeta = {
        version: targetVersion,
        tag: targetTag,
        commit: 'release',
        builtAt: stagedBuiltAt,
        source: 'release-source',
      };
      writeJsonAtomic(path.join(appNextDir, 'build-meta.json'), meta);
      skillSrcDir = path.join(srcRoot, 'skills/mac-host-monitor');
    }

    // Syntax check staged ESM entrypoints before touching live runtime
    pushProgress({ progress: 62 }, 'Verifying staged bundles with node --check…');
    await execFileAsync(process.execPath, ['--check', path.join(appNextDir, 'server.mjs')], {
      timeout: 10_000,
    });
    await execFileAsync(process.execPath, ['--check', path.join(appNextDir, 'mhm.mjs')], {
      timeout: 10_000,
    });

    // ===== STEP 3: Atomic Swap & Skill Sync =====
    pushProgress(
      {
        phase: 'staging',
        progress: 74,
        message: `Swapping runtime to ${targetTag}…`,
      },
      `backup app -> app.prev && swap app.next -> app (${targetTag})`,
    );

    fs.rmSync(appPrevOldDir, { recursive: true, force: true });
    if (fs.existsSync(appPrevDir)) {
      fs.renameSync(appPrevDir, appPrevOldDir);
    }
    if (fs.existsSync(runtimeAppDir)) {
      fs.renameSync(runtimeAppDir, appPrevDir);
    }
    fs.renameSync(appNextDir, runtimeAppDir);
    swapped = true;
    fs.rmSync(appPrevOldDir, { recursive: true, force: true });

    const wrapperPath = opts.skipRestart ? null : refreshMhmWrapper(runtimeAppDir);
    const syncedSkills = !opts.skipRestart && skillSrcDir ? syncInstalledSkills(skillSrcDir) : [];
    if (wrapperPath) {
      pushProgress({ progress: 80 }, `Refreshed CLI wrapper: ${wrapperPath}`);
    }
    if (syncedSkills.length > 0) {
      pushProgress({ progress: 82 }, `Synced local skill (${syncedSkills.length} path(s))`);
    }

    // ===== STEP 4: Smooth Restart & Health Verification =====
    const nodeMode = isNodeMode();
    if (!opts.skipRestart) {
      const targetLabel = nodeMode ? NODE_LABEL : WEB_LABEL;
      pushProgress(
        {
          phase: 'restarting',
          progress: 88,
          message: nodeMode
            ? `Restarting ${targetLabel} and verifying node-agent PID…`
            : `Restarting ${targetLabel} and verifying /api/health…`,
        },
        nodeMode
          ? `launchctl kickstart -k ${targetLabel} · verifying PID…`
          : `launchctl kickstart -k ${targetLabel} · waiting /api/health…`,
      );
      await kickstartRuntimeService(nodeMode);

      if (nodeMode) {
        const na = await waitForNodeAgentHealthy(12_000);
        if (!na.ok) {
          throw new Error(`Post-update node-agent health check failed: ${na.error || 'timeout'}`);
        }
        pushProgress({ progress: 96 }, `${NODE_LABEL} active (PID ${na.pid}, v${targetVersion})`);
      } else {
        const health = await waitForHealth({
          expectedVersion: targetVersion,
          expectedBuiltAt: stagedBuiltAt,
          timeoutMs: 15_000,
        });

        if (!health.ok) {
          throw new Error(`Post-update health check failed: ${health.error || 'timeout'}`);
        }
        pushProgress(
          { progress: 96 },
          `GET /api/health -> 200 OK (v${health.body?.version || targetVersion})`,
        );
      }
    }

    // Update release cache so checkForUpdates reflects current state immediately
    try {
      const existingCache = readReleaseCache();
      if (existingCache) {
        writeJsonAtomic(getReleaseCachePath(), {
          checkedAt: Date.now(),
          ...(existingCache.etag ? { etag: existingCache.etag } : {}),
          release: existingCache.release || release,
        } satisfies ReleaseCacheFile);
      }
    } catch {
      // ignore
    }

    pushProgress(
      {
        phase: 'completed',
        progress: 100,
        completedAt: nowIso(),
        newBuiltAt: stagedBuiltAt,
        message: `Successfully updated to ${targetTag}`,
      },
      `Update completed: v${current.version} -> ${targetTag}`,
    );
    return state;
  } catch (err: any) {
    const errMsg = err?.message || String(err);
    let recovered = false;

    if (swapped && fs.existsSync(appPrevDir)) {
      try {
        const failedDir = path.join(DATA_DIR, `.failed-${jobId}`);
        fs.rmSync(failedDir, { recursive: true, force: true });
        if (fs.existsSync(runtimeAppDir)) {
          fs.renameSync(runtimeAppDir, failedDir);
        }
        fs.renameSync(appPrevDir, runtimeAppDir);
        fs.rmSync(failedDir, { recursive: true, force: true });
        refreshMhmWrapper(runtimeAppDir);
        if (!opts.skipRestart) {
          const nodeMode = isNodeMode();
          await kickstartRuntimeService(nodeMode);
          if (nodeMode) {
            await waitForNodeAgentHealthy(10_000);
          } else {
            await waitForHealth({ timeoutMs: 12_000 });
          }
        }
        recovered = true;
      } catch (rbErr: any) {
        pushProgress({}, `Automatic recovery warning: ${rbErr?.message || rbErr}`);
      }
    }

    pushProgress(
      {
        phase: recovered ? 'rolled_back' : 'failed',
        progress: 0,
        completedAt: nowIso(),
        message: recovered
          ? `Update failed; automatically restored v${current.version}`
          : `Update failed: ${errMsg}`,
        error: errMsg,
      },
      recovered
        ? `ERROR: ${errMsg} · automatically restored previous runtime (v${current.version})`
        : `ERROR: ${errMsg}`,
    );
    return state;
  } finally {
    fs.rmSync(stageRoot, { recursive: true, force: true });
    fs.rmSync(appNextDir, { recursive: true, force: true });
    releaseUpdateLock(jobId);
  }
}

function xmlEscape(raw: string): string {
  return raw
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&apos;');
}

function resolveMhmScriptPath(): string {
  const candidates = [
    path.join(getRuntimeAppDir(), 'mhm.mjs'),
    path.join(__dirname, 'mhm.mjs'),
    path.resolve(__dirname, '../dist/mhm.mjs'),
  ];
  for (const p of candidates) {
    if (fs.existsSync(p)) return p;
  }
  throw new Error('Could not locate mhm.mjs runtime entrypoint');
}

/**
 * Launches the atomic updater in an isolated sibling macOS LaunchAgent (`local.monitor.updater`)
 * so restarting `local.monitor.web` never kills the updater mid-flight.
 */
export async function startBackgroundWebUpdate(opts: {
  version?: string;
} = {}): Promise<{ started: boolean; alreadyRunning?: boolean; state: UpdateJobState }> {
  const existing = readUpdateJobState();
  if (existing && isUpdateActivePhase(existing.phase)) {
    return { started: false, alreadyRunning: true, state: existing };
  }

  const current = getBuildMeta();
  let targetTag = '';
  let releaseUrl = RELEASES_PAGE_URL;

  if (opts.version) {
    targetTag = normalizeTag(opts.version);
    if (!isValidSemverTag(targetTag)) {
      throw new Error(`Invalid SemVer release tag: "${opts.version}"`);
    }
    if (compareSemver(normalizeVersion(targetTag), current.version) <= 0) {
      throw new Error(`Target version ${targetTag} is not newer than current v${current.version}`);
    }
    releaseUrl = `${RELEASES_PAGE_URL}/tag/${targetTag}`;
  } else {
    const check = await checkForUpdates({ force: true });
    if (!check.latest) {
      throw new Error(check.error || 'No official GitHub Releases found');
    }
    if (!check.updateAvailable) {
      throw new Error(`Already running latest version v${current.version}`);
    }
    targetTag = check.latest.tag;
    releaseUrl = check.latest.htmlUrl;
  }

  const jobId = `upd-${Date.now()}`;
  const now = new Date().toISOString();
  const initialState: UpdateJobState = {
    jobId,
    phase: 'queued',
    progress: 5,
    fromVersion: current.version,
    targetVersion: normalizeVersion(targetTag),
    targetTag,
    releaseUrl,
    method: '',
    startedAt: now,
    updatedAt: now,
    message: `Starting update to ${targetTag}…`,
    logs: [`Queued isolated updater job ${jobId} for ${targetTag}`],
  };
  writeJsonAtomic(getStateFilePath(), initialState);

  const mhmScript = resolveMhmScriptPath();
  const logDir = path.join(os.homedir(), 'Library/Logs/macmini-monitor');
  fs.mkdirSync(logDir, { recursive: true });
  const updaterLog = path.join(logDir, 'updater.log');
  const fullPath = `${path.dirname(process.execPath)}:${getDefaultSearchPath()}:${path.join(os.homedir(), 'Library/pnpm')}`;

  const nodeBin = resolveStableNodeExec();
  const plistContent = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${UPDATER_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>${xmlEscape(nodeBin)}</string>
    <string>--no-warnings=ExperimentalWarning</string>
    <string>${xmlEscape(mhmScript)}</string>
    <string>update</string>
    <string>--run-job</string>
    <string>--version</string>
    <string>${xmlEscape(targetTag)}</string>
    <string>--job-id</string>
    <string>${xmlEscape(jobId)}</string>
  </array>
  <key>WorkingDirectory</key>
  <string>${xmlEscape(DATA_DIR)}</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>MONITOR_CONFIG_DIR</key>
    <string>${xmlEscape(CONFIG_DIR)}</string>
    <key>MONITOR_DATA_DIR</key>
    <string>${xmlEscape(DATA_DIR)}</string>
    <key>PORT</key>
    <string>${WEB_PORT}</string>
    <key>PATH</key>
    <string>${xmlEscape(fullPath)}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <false/>
  <key>StandardOutPath</key>
  <string>${xmlEscape(updaterLog)}</string>
  <key>StandardErrorPath</key>
  <string>${xmlEscape(updaterLog)}</string>
</dict>
</plist>
`;

  const plistPath = getUpdaterPlistPath();
  fs.mkdirSync(path.dirname(plistPath), { recursive: true });
  fs.writeFileSync(plistPath, plistContent, 'utf-8');

  const uid = typeof process.getuid === 'function' ? process.getuid() : 501;
  // Unload previous one-shot updater job if still registered
  try {
    await execFileAsync('launchctl', ['bootout', `gui/${uid}/${UPDATER_LABEL}`], { timeout: 5000 });
  } catch {
    // ignore if not loaded
  }
  for (let i = 0; i < 20; i++) {
    try {
      await execFileAsync('launchctl', ['print', `gui/${uid}/${UPDATER_LABEL}`], { timeout: 2000 });
      await new Promise((r) => setTimeout(r, 100));
    } catch {
      break;
    }
  }

  try {
    await execFileAsync('launchctl', ['bootstrap', `gui/${uid}`, plistPath], { timeout: 10_000 });
  } catch (err: any) {
    const failedState: UpdateJobState = {
      ...initialState,
      phase: 'failed',
      progress: 0,
      updatedAt: new Date().toISOString(),
      completedAt: new Date().toISOString(),
      message: 'Failed to launch isolated updater service',
      error: err?.message || String(err),
      logs: [...initialState.logs, `launchctl bootstrap failed: ${err?.message || err}`],
    };
    writeJsonAtomic(getStateFilePath(), failedState);
    throw err;
  }
  return { started: true, state: initialState };
}
