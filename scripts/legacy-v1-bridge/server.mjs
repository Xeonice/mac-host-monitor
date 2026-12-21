#!/usr/bin/env node
// Self-contained v1.x -> v2.x remote OTA migration bridge for Mac Host Monitor Hub.
// Serves /api/health immediately so v1.3.x updater health checks pass, then migrates to native Rust v2.x.

import { execFile } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);
const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

const REPO_SLUG = 'Xeonice/mac-host-monitor';
const WEB_LABEL = 'local.monitor.web';
const MIGRATE_LABEL = 'local.monitor.v2-migrate';

const HOST = process.env.HOST || '127.0.0.1';
const PORT = Number(process.env.PORT || 8095);
const NODE_GATEWAY_HOST = process.env.NODE_GATEWAY_HOST || '0.0.0.0';
const NODE_GATEWAY_PORT = Number(process.env.NODE_GATEWAY_PORT || 8096);
const CONFIG_DIR = process.env.MONITOR_CONFIG_DIR || path.join(os.homedir(), '.config/macmini-monitor');
const DATA_DIR = process.env.MONITOR_DATA_DIR || path.join(os.homedir(), '.local/share/macmini-monitor');
const LOG_DIR = process.env.MHM_LOG_DIR || path.join(os.homedir(), 'Library/Logs/macmini-monitor');
const LA_DIR = process.env.MHM_LAUNCH_AGENTS_DIR || path.join(os.homedir(), 'Library/LaunchAgents');
const APP_DIR = path.join(DATA_DIR, 'app');
const PREV_DIR = path.join(DATA_DIR, 'app.prev');
const NEXT_DIR = path.join(DATA_DIR, 'app.v2.next');
const BRIDGE_OLD_DIR = path.join(DATA_DIR, 'app.bridge.old');
const STATE_PATH = path.join(DATA_DIR, 'update-state.json');
const LOCK_PATH = path.join(DATA_DIR, 'update.lock');
const UPDATER_LOG = path.join(LOG_DIR, 'updater.log');
const SKIP_LAUNCHD = process.env.MHM_SKIP_LAUNCHD === '1' || process.env.MHM_SKIP_LAUNCHD === 'true';

function readBuildMeta() {
  try {
    const raw = JSON.parse(fs.readFileSync(path.join(__dirname, 'build-meta.json'), 'utf-8'));
    const version = String(raw.version || '2.0.1').replace(/^v/i, '');
    const tag = String(raw.tag || `v${version}`);
    return {
      version,
      tag: tag.startsWith('v') ? tag : `v${tag}`,
      commit: String(raw.commit || 'release'),
      builtAt: String(raw.builtAt || new Date().toISOString()),
      source: String(raw.source || 'release-dist'),
    };
  } catch {
    return {
      version: '2.0.1',
      tag: 'v2.0.1',
      commit: 'release',
      builtAt: new Date().toISOString(),
      source: 'release-dist',
    };
  }
}

const META = readBuildMeta();

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function xmlEscape(raw) {
  return String(raw)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&apos;');
}

function writeJsonAtomic(filePath, data) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  const tmp = `${filePath}.${process.pid}.${Date.now()}.tmp`;
  fs.writeFileSync(tmp, `${JSON.stringify(data, null, 2)}\n`, 'utf-8');
  fs.renameSync(tmp, filePath);
}

function appendUpdaterLog(payload) {
  try {
    fs.mkdirSync(LOG_DIR, { recursive: true });
    fs.appendFileSync(UPDATER_LOG, `${JSON.stringify(payload)}\n`, 'utf-8');
  } catch {
    // non-fatal
  }
}

function recordState(state) {
  try {
    writeJsonAtomic(STATE_PATH, state);
  } catch {
    // non-fatal
  }
  appendUpdaterLog(state);
}

function parseChecksumForFile(checksumText, fileName) {
  for (const line of String(checksumText || '').split(/\r?\n/)) {
    const m = /^\s*([a-fA-F0-9]{64})\s+\*?(.+?)\s*$/.exec(line);
    if (!m) continue;
    const cand = path.basename(m[2].trim());
    if (cand === fileName) return m[1].toLowerCase();
  }
  return null;
}

function sha256File(filePath) {
  const hash = crypto.createHash('sha256');
  hash.update(fs.readFileSync(filePath));
  return hash.digest('hex').toLowerCase();
}

function findSingleTopDir(extractDir) {
  const entries = fs
    .readdirSync(extractDir, { withFileTypes: true })
    .filter((d) => !d.name.startsWith('._') && d.name !== '.DS_Store');
  if (entries.length === 1 && entries[0].isDirectory()) {
    return path.join(extractDir, entries[0].name);
  }
  return extractDir;
}

function copyDirRecursive(src, dst) {
  fs.rmSync(dst, { recursive: true, force: true });
  fs.cpSync(src, dst, { recursive: true });
}

function resolveWrapperPath() {
  if (process.env.MHM_WRAPPER_PATH) return process.env.MHM_WRAPPER_PATH;
  const candidates = [
    '/opt/homebrew/bin/mhm',
    '/usr/local/bin/mhm',
    path.join(os.homedir(), '.local/bin/mhm'),
  ];
  const existing = candidates.find((p) => fs.existsSync(p));
  if (existing) return existing;
  try {
    fs.accessSync('/opt/homebrew/bin', fs.constants.W_OK);
    return '/opt/homebrew/bin/mhm';
  } catch {
    const localBin = path.join(os.homedir(), '.local/bin');
    fs.mkdirSync(localBin, { recursive: true });
    return path.join(localBin, 'mhm');
  }
}

function writeRustMhmWrapper() {
  const target = resolveWrapperPath();
  fs.mkdirSync(path.dirname(target), { recursive: true });
  const script = `#!/usr/bin/env bash\nexec "${path.join(APP_DIR, 'bin/mhm')}" "$@"\n`;
  fs.writeFileSync(target, script, { mode: 0o755 });
  fs.chmodSync(target, 0o755);
}

function writeLegacyMhmWrapper() {
  const target = resolveWrapperPath();
  fs.mkdirSync(path.dirname(target), { recursive: true });
  const script = `#!/usr/bin/env bash\nexec "${process.execPath}" --no-warnings=ExperimentalWarning "${path.join(APP_DIR, 'mhm.mjs')}" "$@"\n`;
  fs.writeFileSync(target, script, { mode: 0o755 });
  fs.chmodSync(target, 0o755);
}

function syncInstalledSkills(skillSrcDir) {
  if (SKIP_LAUNCHD) return;
  if (!fs.existsSync(path.join(skillSrcDir, 'SKILL.md'))) return;
  const home = os.homedir();
  const targets = [
    path.join(home, '.hermes/skills/devops/mac-host-monitor'),
    path.join(home, '.agents/skills/mac-host-monitor'),
    path.join(home, '.claude/skills/mac-host-monitor'),
  ];
  for (const dst of targets) {
    if (!fs.existsSync(dst)) continue;
    try {
      copyDirRecursive(skillSrcDir, dst);
    } catch {
      // non-fatal
    }
  }
}

function detectExplicitHostName() {
  if (process.env.LOCAL_HOST_NAME) return process.env.LOCAL_HOST_NAME;
  const envFile = path.join(CONFIG_DIR, 'monitor.env');
  if (!fs.existsSync(envFile)) return '';
  try {
    const m = /^LOCAL_HOST_NAME=(.+)$/m.exec(fs.readFileSync(envFile, 'utf-8'));
    return m ? m[1].trim().replace(/^['"]|['"]$/g, '') : '';
  } catch {
    return '';
  }
}

function writeRustWebPlist() {
  fs.mkdirSync(LA_DIR, { recursive: true });
  fs.mkdirSync(LOG_DIR, { recursive: true });
  const plistPath = path.join(LA_DIR, `${WEB_LABEL}.plist`);
  const explicitHost = detectExplicitHostName();
  const extraHostXml = explicitHost
    ? `    <key>LOCAL_HOST_NAME</key>\n    <string>${xmlEscape(explicitHost)}</string>\n`
    : '';
  const searchPath = process.env.PATH || '/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin';
  const beszelDb = process.env.BESZEL_DB_PATH || path.join(DATA_DIR, 'beszel/data.db');
  const servicesCfg = process.env.SERVICES_CONFIG || path.join(CONFIG_DIR, 'services.yaml');

  const plist = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${WEB_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>${xmlEscape(path.join(APP_DIR, 'bin/mhm'))}</string>
    <string>serve</string>
  </array>
  <key>WorkingDirectory</key>
  <string>${xmlEscape(APP_DIR)}</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>HOST</key>
    <string>${xmlEscape(HOST)}</string>
    <key>PORT</key>
    <string>${xmlEscape(String(PORT))}</string>
    <key>NODE_GATEWAY_HOST</key>
    <string>${xmlEscape(NODE_GATEWAY_HOST)}</string>
    <key>NODE_GATEWAY_PORT</key>
    <string>${xmlEscape(String(NODE_GATEWAY_PORT))}</string>
    <key>WEB_DIR</key>
    <string>${xmlEscape(path.join(APP_DIR, 'web'))}</string>
    <key>MONITOR_CONFIG_DIR</key>
    <string>${xmlEscape(CONFIG_DIR)}</string>
    <key>MONITOR_DATA_DIR</key>
    <string>${xmlEscape(DATA_DIR)}</string>
    <key>SERVICES_CONFIG</key>
    <string>${xmlEscape(servicesCfg)}</string>
    <key>BESZEL_DB_PATH</key>
    <string>${xmlEscape(beszelDb)}</string>
${extraHostXml}    <key>PATH</key>
    <string>${xmlEscape(searchPath)}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>${xmlEscape(path.join(LOG_DIR, 'web.log'))}</string>
  <key>StandardErrorPath</key>
  <string>${xmlEscape(path.join(LOG_DIR, 'web.log'))}</string>
</dict>
</plist>
`;
  fs.writeFileSync(plistPath, plist, 'utf-8');
  return plistPath;
}

async function downloadWithRetry(url, destPath, retries = 3) {
  let lastErr = null;
  for (let i = 1; i <= retries; i++) {
    try {
      const res = await fetch(url, {
        headers: { 'User-Agent': `mac-host-monitor-bridge/${META.version}` },
        redirect: 'follow',
        signal: AbortSignal.timeout(90_000),
      });
      if (!res.ok) throw new Error(`HTTP ${res.status} downloading ${url}`);
      const buf = Buffer.from(await res.arrayBuffer());
      fs.mkdirSync(path.dirname(destPath), { recursive: true });
      fs.writeFileSync(destPath, buf);
      return buf.length;
    } catch (err) {
      lastErr = err;
      if (i < retries) await sleep(4_000);
    }
  }
  throw lastErr || new Error(`Failed downloading ${url}`);
}

async function waitForUpdateLockRelease(maxWaitMs = 15_000) {
  await sleep(2_500);
  const deadline = Date.now() + maxWaitMs;
  while (Date.now() < deadline && fs.existsSync(LOCK_PATH)) {
    await sleep(500);
  }
}

async function spawnLaunchdReload(targetLabel, targetPlistPath) {
  if (SKIP_LAUNCHD) return;
  const uid = typeof process.getuid === 'function' ? process.getuid() : 501;
  const helperPlist = path.join(DATA_DIR, `${MIGRATE_LABEL}.plist`);
  const script = [
    'sleep 1',
    `/bin/launchctl bootout "gui/${uid}/${targetLabel}" >/dev/null 2>&1 || true`,
    `for i in $(seq 1 25); do /bin/launchctl print "gui/${uid}/${targetLabel}" >/dev/null 2>&1 || break; sleep 0.2; done`,
    `/bin/launchctl bootstrap "gui/${uid}" "${targetPlistPath}"`,
    `/bin/launchctl kickstart -k "gui/${uid}/${targetLabel}" >/dev/null 2>&1 || true`,
    `rm -f "${helperPlist}"`,
  ].join('\n');

  const plist = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${MIGRATE_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>/bin/bash</string>
    <string>-c</string>
    <string>${xmlEscape(script)}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <false/>
  <key>StandardOutPath</key>
  <string>${xmlEscape(UPDATER_LOG)}</string>
  <key>StandardErrorPath</key>
  <string>${xmlEscape(UPDATER_LOG)}</string>
</dict>
</plist>
`;
  fs.mkdirSync(DATA_DIR, { recursive: true });
  fs.writeFileSync(helperPlist, plist, 'utf-8');
  try {
    await execFileAsync('/bin/launchctl', ['bootout', `gui/${uid}/${MIGRATE_LABEL}`], { timeout: 5_000 });
  } catch {
    // ignore
  }
  await execFileAsync('/bin/launchctl', ['bootstrap', `gui/${uid}`, helperPlist], { timeout: 10_000 });
}

const statusHtml = (() => {
  try {
    return fs.readFileSync(path.join(__dirname, 'web/index.html'), 'utf-8');
  } catch {
    return '<html><head><meta http-equiv="refresh" content="3"></head><body>Migrating to v2.x…</body></html>';
  }
})();

const server = http.createServer((req, res) => {
  const urlPath = (req.url || '/').split('?')[0];
  if (urlPath === '/api/health') {
    res.writeHead(200, { 'Content-Type': 'application/json' });
    res.end(
      JSON.stringify({
        status: 'ok',
        version: META.version,
        tag: META.tag,
        builtAt: META.builtAt,
        migrating: true,
      }),
    );
    return;
  }
  res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
  res.end(statusHtml);
});

async function runMigration() {
  const jobId = `v2-hub-bridge-${Date.now()}`;
  const startedAt = new Date().toISOString();
  const baseState = {
    jobId,
    fromVersion: '1.x',
    targetVersion: META.version,
    targetTag: META.tag,
    releaseUrl: `https://github.com/${REPO_SLUG}/releases/tag/${META.tag}`,
    method: 'release-dist',
    startedAt,
    updatedAt: startedAt,
    logs: [`Hub bridge started for ${META.tag} (pid=${process.pid})`],
    pid: process.pid,
  };
  const stageRoot = path.join(DATA_DIR, '.staging', jobId);
  let swapped = false;

  const push = (patch, line) => {
    baseState.logs = line ? [...baseState.logs, line].slice(-30) : baseState.logs;
    Object.assign(baseState, patch, { updatedAt: new Date().toISOString() });
    recordState({ ...baseState });
  };

  try {
    push({ phase: 'downloading', progress: 15, message: 'Waiting for v1 updater cleanup…' });
    await waitForUpdateLockRelease();

    const arch = process.arch === 'arm64' ? 'arm64' : 'x86_64';
    const baseUrl = (
      process.env.MHM_RELEASE_BASE_URL ||
      `https://github.com/${REPO_SLUG}/releases/download/${META.tag}`
    ).replace(/\/+$/, '');
    const assetName = `mac-host-monitor-${META.tag}-darwin-${arch}.tar.gz`;
    const archivePath = path.join(stageRoot, assetName);
    const sumsPath = path.join(stageRoot, 'SHA256SUMS.txt');

    fs.mkdirSync(stageRoot, { recursive: true });
    push({ phase: 'downloading', progress: 30, message: `Downloading ${assetName}…` }, `GET ${assetName}`);
    const bytes = await downloadWithRetry(`${baseUrl}/${assetName}`, archivePath);
    push({ progress: 48 }, `Downloaded ${assetName} (${(bytes / 1024).toFixed(1)} KB)`);

    await downloadWithRetry(`${baseUrl}/SHA256SUMS.txt`, sumsPath);
    const expected = parseChecksumForFile(fs.readFileSync(sumsPath, 'utf-8'), assetName);
    if (!expected) {
      throw new Error(`SHA256 entry missing for ${assetName} in SHA256SUMS.txt`);
    }
    const actual = sha256File(archivePath);
    if (actual !== expected) {
      throw new Error(`SHA256 checksum mismatch for ${assetName} (expected ${expected.slice(0, 12)}, got ${actual.slice(0, 12)})`);
    }
    push({ progress: 60 }, `SHA256 verified (${actual.slice(0, 12)}…)`);

    push({ phase: 'preparing', progress: 70, message: `Extracting ${META.tag} native Rust bundle…` });
    const extractDir = path.join(stageRoot, 'extracted');
    fs.mkdirSync(extractDir, { recursive: true });
    await execFileAsync('/usr/bin/tar', ['-xzf', archivePath, '-C', extractDir], { timeout: 30_000 });
    const pkgRoot = findSingleTopDir(extractDir);
    const binSrc = path.join(pkgRoot, 'bin/mhm');
    const webSrc = path.join(pkgRoot, 'web');
    if (!fs.existsSync(binSrc) || !fs.existsSync(path.join(webSrc, 'index.html'))) {
      throw new Error('Release archive missing bin/mhm or web/index.html');
    }

    fs.rmSync(NEXT_DIR, { recursive: true, force: true });
    fs.mkdirSync(path.join(NEXT_DIR, 'bin'), { recursive: true });
    const stagedBin = path.join(NEXT_DIR, 'bin/mhm');
    fs.copyFileSync(binSrc, stagedBin);
    fs.chmodSync(stagedBin, 0o755);
    copyDirRecursive(webSrc, path.join(NEXT_DIR, 'web'));
    const skillsSrc = path.join(pkgRoot, 'skills/mac-host-monitor');
    if (fs.existsSync(path.join(skillsSrc, 'SKILL.md'))) {
      copyDirRecursive(skillsSrc, path.join(NEXT_DIR, 'skills/mac-host-monitor'));
    }
    const metaSrc = path.join(pkgRoot, 'build-meta.json');
    if (fs.existsSync(metaSrc)) {
      fs.copyFileSync(metaSrc, path.join(NEXT_DIR, 'build-meta.json'));
    } else {
      writeJsonAtomic(path.join(NEXT_DIR, 'build-meta.json'), META);
    }

    push({ progress: 80, message: 'Smoke-testing native Rust binary…' }, 'Running bin/mhm version --json');
    const smokeEnv = { ...process.env };
    delete smokeEnv.MONITOR_DATA_DIR;
    const smoke = await execFileAsync(stagedBin, ['version', '--json'], {
      env: smokeEnv,
      timeout: 5_000,
    });
    JSON.parse(String(smoke.stdout || '{}'));

    push({ phase: 'staging', progress: 88, message: `Swapping runtime to native Rust ${META.tag}…` });
    fs.rmSync(BRIDGE_OLD_DIR, { recursive: true, force: true });
    if (fs.existsSync(APP_DIR)) {
      fs.renameSync(APP_DIR, BRIDGE_OLD_DIR);
    }
    fs.renameSync(NEXT_DIR, APP_DIR);
    swapped = true;
    fs.rmSync(BRIDGE_OLD_DIR, { recursive: true, force: true });

    writeRustMhmWrapper();
    syncInstalledSkills(path.join(APP_DIR, 'skills/mac-host-monitor'));
    const webPlistPath = writeRustWebPlist();

    push(
      {
        phase: 'completed',
        progress: 100,
        completedAt: new Date().toISOString(),
        message: `Migrated Hub to native Rust ${META.tag}`,
      },
      `Migration completed; reloading ${WEB_LABEL}`,
    );

    if (!SKIP_LAUNCHD) {
      await spawnLaunchdReload(WEB_LABEL, webPlistPath);
      await sleep(10_000);
    }
  } catch (err) {
    const errMsg = err?.message || String(err);
    let recovered = false;
    if (!swapped && fs.existsSync(path.join(PREV_DIR, 'server.mjs'))) {
      try {
        fs.rmSync(BRIDGE_OLD_DIR, { recursive: true, force: true });
        if (fs.existsSync(APP_DIR)) {
          fs.renameSync(APP_DIR, BRIDGE_OLD_DIR);
        }
        fs.renameSync(PREV_DIR, APP_DIR);
        fs.rmSync(BRIDGE_OLD_DIR, { recursive: true, force: true });
        writeLegacyMhmWrapper();
        recovered = true;
      } catch (rbErr) {
        baseState.logs = [...baseState.logs, `Rollback warning: ${rbErr?.message || rbErr}`].slice(-30);
      }
    }

    push(
      {
        phase: recovered ? 'rolled_back' : 'failed',
        progress: 0,
        completedAt: new Date().toISOString(),
        error: errMsg,
        message: recovered
          ? `Migration failed (${errMsg}); restored previous v1.x Hub`
          : `Migration failed: ${errMsg}`,
      },
      `ERROR: ${errMsg}`,
    );

    if (recovered && !SKIP_LAUNCHD) {
      const webPlistPath = path.join(LA_DIR, `${WEB_LABEL}.plist`);
      if (fs.existsSync(webPlistPath)) {
        try {
          await spawnLaunchdReload(WEB_LABEL, webPlistPath);
          await sleep(10_000);
        } catch {
          // keepalive will restart
        }
      }
    }
  } finally {
    fs.rmSync(stageRoot, { recursive: true, force: true });
    fs.rmSync(NEXT_DIR, { recursive: true, force: true });
    server.close();
  }
}

server.listen(PORT, HOST, () => {
  void runMigration().finally(() => {
    process.exit(0);
  });
});
