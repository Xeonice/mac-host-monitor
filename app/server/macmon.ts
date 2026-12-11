import { spawn, execFile, ChildProcess } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import { promisify } from 'node:util';
import os from 'node:os';
import { db, getMacmonHourlyHistory, recordMacmonSample } from './db.js';
import { getLocalHostName } from './beszel.js';
import { detectDockerSocket, findExecutable, getDefaultSearchPath, isNodeMode } from './env.js';

const execFileAsync = promisify(execFile);

export interface MacmonSample {
  timestamp: string;
  uptime: number;
  cpu_usage_pct: number;
  cpu_active_ratio: number;
  pcpu_freq_mhz: number;
  ecpu_freq_mhz: number;
  cpu_tiers?: Array<{
    label: string;
    freq_mhz: number;
    active_ratio: number;
    cores: Array<{ core_id: number; freq_mhz: number; active_ratio: number; scaled_ratio: number }>;
  }>;
  gpu_freq_mhz: number;
  gpu_active_ratio: number;
  gpu_scaled_ratio: number;
  gpu_mem_alloc: number;
  gpu_mem_in_use: number;
  cpu_power: number;
  gpu_power: number;
  ane_power: number;
  ram_power: number;
  dcs_power: number;
  chip_power: number;
  sys_power: number;
  dc_in_power: number;
  all_power: number;
  temp: { cpu_temp_avg: number; gpu_temp_avg: number };
  fans: Array<{ name: string; rpm: number; max_rpm: number }>;
  memory: {
    ram_total: number;
    ram_usage: number;
    swap_total: number;
    swap_usage: number;
    pressure_level: number;
    pressure_percent: number;
  };
  disk_read: number;
  disk_write: number;
  net_in: number;
  net_out: number;
}

export interface HostProcess {
  pid: number;
  cpu: number;
  memPct: number;
  rssMb: number;
  name: string;
  args: string;
}

export interface MemoryBreakdown {
  appGb: number;
  wiredGb: number;
  compressedGb: number;
  cachedGb: number;
  freeGb: number;
}

export interface LocalMachineMeta {
  hostname: string;
  chip: string;
  osVersion: string;
  arch: string;
  coreCount: number;
  memoryGb: number;
  lanIp: string;
  tailscaleIp: string;
}

export interface NativeDiskStats {
  totalGb: number;
  usedGb: number;
  pct: number;
}

export interface NativeNetInterface {
  name: string;
  txRateMb: number;
  rxRateMb: number;
  txTotalGb: number;
  rxTotalGb: number;
}

export interface NativeContainerRow {
  id: string;
  name: string;
  image: string;
  status: string;
  health: number;
  cpu: number;
  memory: number;
  net: number;
  updated: string;
}

function getDockerContainersViaSocket(sockPath: string, timeoutMs = 2500): Promise<any[] | null> {
  return new Promise((resolve) => {
    const req = http.request(
      { socketPath: sockPath, path: '/containers/json', method: 'GET', timeout: timeoutMs },
      (res) => {
        let raw = '';
        res.setEncoding('utf-8');
        res.on('data', (c) => (raw += c));
        res.on('end', () => {
          try {
            const parsed = JSON.parse(raw);
            resolve(Array.isArray(parsed) ? parsed : null);
          } catch {
            resolve(null);
          }
        });
      },
    );
    req.on('timeout', () => {
      req.destroy();
      resolve(null);
    });
    req.on('error', () => resolve(null));
    req.end();
  });
}

function parseMemUsageToMb(raw: string): number {
  const first = String(raw || '').split('/')[0]?.trim() || '';
  const m = first.match(/^([\d.]+)\s*([KMGTP]?i?B)$/i);
  if (!m) return 0;
  const val = Number(m[1]);
  const unit = m[2].toUpperCase();
  if (unit.startsWith('G')) return Number((val * 1024).toFixed(1));
  if (unit.startsWith('K')) return Number((val / 1024).toFixed(1));
  if (unit.startsWith('T')) return Number((val * 1024 * 1024).toFixed(1));
  if (unit === 'B') return Number((val / (1024 * 1024)).toFixed(2));
  return Number(val.toFixed(1));
}

class LocalCollector {
  private child: ChildProcess | null = null;
  private stopped = false;
  private lastPersistTs = 0;
  private prevNetCounters = new Map<string, { rx: number; tx: number; ts: number }>();
  public latest: MacmonSample | null = null;
  public topProcesses: HostProcess[] = [];
  public memBreakdown: MemoryBreakdown = { appGb: 0, wiredGb: 0, compressedGb: 0, cachedGb: 0, freeGb: 0 };
  public diskStats: NativeDiskStats = { totalGb: 0, usedGb: 0, pct: 0 };
  public netInterfaces: NativeNetInterface[] = [];
  public containers: NativeContainerRow[] = [];
  public cpuBreakdownFallback: { pct: number; user: number; system: number; idle: number } | null = null;
  public meta: LocalMachineMeta = {
    hostname: os.hostname(),
    chip: 'Apple Silicon',
    osVersion: 'macOS',
    arch: os.arch(),
    coreCount: os.cpus().length,
    memoryGb: Number((os.totalmem() / 1024 ** 3).toFixed(1)),
    lanIp: '127.0.0.1',
    tailscaleIp: '',
  };

  private listeners = new Set<(sample: MacmonSample) => void>();
  private auxTimer: NodeJS.Timeout | null = null;

  start() {
    this.stopped = false;
    void this.refreshMeta();
    void this.refreshAux();
    this.spawnMacmon();
    this.auxTimer = setInterval(() => {
      void this.refreshAux();
    }, 10_000);
  }

  stop() {
    this.stopped = true;
    if (this.auxTimer) clearInterval(this.auxTimer);
    if (this.child) {
      this.child.kill('SIGTERM');
      this.child = null;
    }
  }

  subscribe(fn: (sample: MacmonSample) => void): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  private spawnMacmon() {
    if (this.stopped) return;
    const bin = findExecutable([
      process.env.MACMON_BIN || '',
      '/opt/homebrew/bin/macmon',
      '/usr/local/bin/macmon',
    ]);
    if (!bin) {
      // Intel Macs or hosts without macmon gracefully fall back to Beszel + vm_stat + ps
      return;
    }
    const child = spawn(bin, ['pipe', '-i', '2000'], {
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env, PATH: getDefaultSearchPath() },
    });
    this.child = child;
    let buf = '';

    child.stdout.on('data', (chunk: Buffer) => {
      buf += chunk.toString('utf-8');
      const lines = buf.split('\n');
      buf = lines.pop() ?? '';
      for (const line of lines) {
        const trimmed = line.trim();
        if (!trimmed) continue;
        try {
          const parsed = JSON.parse(trimmed) as MacmonSample;
          this.latest = parsed;
          this.maybePersist(parsed);
          for (const fn of this.listeners) fn(parsed);
        } catch {
          // ignore partial line
        }
      }
    });

    child.on('exit', () => {
      this.child = null;
      if (!this.stopped) {
        setTimeout(() => this.spawnMacmon(), 3000);
      }
    });
  }

  private maybePersist(s: MacmonSample) {
    if (isNodeMode()) return; // Sub-node reports telemetry upstream to Hub; Hub handles long-term storage
    const now = Date.now();
    if (now - this.lastPersistTs < 10_000) return;
    this.lastPersistTs = now;
    try {
      const memPct = s.memory?.ram_total ? (s.memory.ram_usage / s.memory.ram_total) * 100 : 0;
      const cpuPct = (s.cpu_active_ratio ?? s.cpu_usage_pct ?? 0) * 100;
      const gpuPct = (s.gpu_scaled_ratio ?? 0) * 100;
      const fanRpm = s.fans?.[0]?.rpm ?? 0;
      recordMacmonSample({
        ts: now,
        hostId: getLocalHostName(),
        cpuPct,
        memPct,
        memPressure: s.memory?.pressure_percent ?? 0,
        gpuPct,
        cpuTemp: s.temp?.cpu_temp_avg ?? 0,
        gpuTemp: s.temp?.gpu_temp_avg ?? 0,
        fanRpm,
        sysPower: s.sys_power ?? 0,
        chipPower: s.chip_power ?? 0,
        diskReadMb: (s.disk_read ?? 0) / (1024 * 1024),
        diskWriteMb: (s.disk_write ?? 0) / (1024 * 1024),
        netInMb: (s.net_in ?? 0) / (1024 * 1024),
        netOutMb: (s.net_out ?? 0) / (1024 * 1024),
      });
    } catch {
      // ignore transient write error
    }
  }

  private maybePersistFallback() {
    if (isNodeMode() || this.latest) return;
    const now = Date.now();
    if (now - this.lastPersistTs < 15_000) return;
    this.lastPersistTs = now;
    try {
      const totalGb = os.totalmem() / 1024 ** 3;
      const usedGb = this.memBreakdown.appGb + this.memBreakdown.wiredGb + this.memBreakdown.compressedGb;
      const memPct = totalGb > 0 ? Math.min(100, (usedGb / totalGb) * 100) : 0;
      const netIn = this.netInterfaces.reduce((sum, i) => sum + i.rxRateMb, 0);
      const netOut = this.netInterfaces.reduce((sum, i) => sum + i.txRateMb, 0);
      recordMacmonSample({
        ts: now,
        hostId: getLocalHostName(),
        cpuPct: this.cpuBreakdownFallback?.pct ?? 0,
        memPct,
        memPressure: Math.round(memPct * 0.55),
        gpuPct: 0,
        cpuTemp: 0,
        gpuTemp: 0,
        fanRpm: 0,
        sysPower: 0,
        chipPower: 0,
        diskReadMb: 0,
        diskWriteMb: 0,
        netInMb: netIn,
        netOutMb: netOut,
      });
    } catch {
      // ignore
    }
  }

  getMacmonHistory(range: '1h' | '24h' | '7d' | '30d', hostId?: string) {
    const msMap = {
      '1h': 3600 * 1000,
      '24h': 24 * 3600 * 1000,
      '7d': 7 * 24 * 3600 * 1000,
      '30d': 30 * 24 * 3600 * 1000,
    };
    const since = Date.now() - msMap[range];
    const targetHost = hostId || getLocalHostName();

    let rows: Array<any> = [];
    if (range !== '1h') {
      rows = getMacmonHourlyHistory(targetHost, since);
    }
    if (rows.length < 4) {
      rows = db
        .prepare('SELECT * FROM macmon_samples WHERE host_id = ? AND ts >= ? ORDER BY ts ASC')
        .all(targetHost, since) as Array<any>;
    }

    if (rows.length <= 72) return rows;
    const step = Math.ceil(rows.length / 72);
    const out: any[] = [];
    for (let i = 0; i < rows.length; i += step) out.push(rows[i]);
    if (out[out.length - 1] !== rows[rows.length - 1]) out.push(rows[rows.length - 1]);
    return out;
  }

  private async refreshMeta() {
    try {
      const tsBin = findExecutable([
        '/opt/homebrew/bin/tailscale',
        '/usr/local/bin/tailscale',
        '/Applications/Tailscale.app/Contents/MacOS/Tailscale',
      ]);
      const getLanIp = async () => {
        try {
          const { stdout } = await execFileAsync('route', ['-n', 'get', 'default']);
          const iface = stdout.match(/interface:\s+(\S+)/)?.[1];
          if (iface) {
            const ip = (await execFileAsync('ipconfig', ['getifaddr', iface])).stdout.trim();
            if (ip) return ip;
          }
        } catch {
          // fallback below
        }
        for (const iface of ['en0', 'en1']) {
          try {
            const ip = (await execFileAsync('ipconfig', ['getifaddr', iface])).stdout.trim();
            if (ip) return ip;
          } catch {
            // continue
          }
        }
        return '127.0.0.1';
      };

      const [chip, osVer, lanIp, tsIp] = await Promise.all([
        execFileAsync('sysctl', ['-n', 'machdep.cpu.brand_string']).then((r) => r.stdout.trim()).catch(() => 'Mac'),
        execFileAsync('sw_vers', ['-productVersion']).then((r) => `macOS ${r.stdout.trim()}`).catch(() => 'macOS'),
        getLanIp(),
        tsBin
          ? execFileAsync(tsBin, ['ip', '-4'], {
              env: { ...process.env, TAILSCALE_BE_CLI: '1', TERM: 'xterm-256color' },
              timeout: 4000,
            })
              .then((r) => r.stdout.trim())
              .catch(() => '')
          : Promise.resolve(''),
      ]);
      this.meta = {
        hostname: os.hostname(),
        chip,
        osVersion: osVer,
        arch: os.arch(),
        coreCount: os.cpus().length,
        memoryGb: Number((os.totalmem() / 1024 ** 3).toFixed(1)),
        lanIp,
        tailscaleIp: tsIp,
      };
    } catch {
      // keep defaults
    }
  }

  private async refreshAux() {
    await Promise.all([
      this.refreshProcesses(),
      this.refreshVmStat(),
      this.refreshDisk(),
      this.refreshNetInterfaces(),
      this.refreshContainers(),
      this.refreshCpuFallback(),
    ]);
    this.maybePersistFallback();
  }

  private async refreshDisk() {
    try {
      const stat = fs.statfsSync('/');
      const bsize = Number(stat.bsize || 4096);
      const blocks = Number(stat.blocks || 0);
      const bavail = Number(stat.bavail || 0);
      const totalBytes = blocks * bsize;
      const usedBytes = Math.max(0, (blocks - bavail) * bsize);
      if (totalBytes > 0) {
        const totalGb = Number((totalBytes / 1024 ** 3).toFixed(1));
        const usedGb = Number((usedBytes / 1024 ** 3).toFixed(1));
        const pct = Number(((usedBytes / totalBytes) * 100).toFixed(1));
        this.diskStats = { totalGb, usedGb, pct };
        return;
      }
    } catch {
      // fallback df below
    }
    try {
      const { stdout } = await execFileAsync('df', ['-k', '/'], { timeout: 2500 });
      const lines = stdout.trim().split('\n');
      const cols = lines[lines.length - 1]?.trim().split(/\s+/) || [];
      const totalKb = Number(cols[1] || 0);
      const usedKb = Number(cols[2] || 0);
      if (totalKb > 0) {
        this.diskStats = {
          totalGb: Number((totalKb / (1024 * 1024)).toFixed(1)),
          usedGb: Number((usedKb / (1024 * 1024)).toFixed(1)),
          pct: Number(((usedKb / totalKb) * 100).toFixed(1)),
        };
      }
    } catch {
      // ignore
    }
  }

  private async refreshNetInterfaces() {
    try {
      const { stdout } = await execFileAsync('netstat', ['-ibn'], { timeout: 3000 });
      const now = Date.now();
      const byIface = new Map<string, { rx: number; tx: number }>();
      for (const line of stdout.split('\n').slice(1)) {
        const cols = line.trim().split(/\s+/);
        if (cols.length < 10) continue;
        const name = cols[0];
        if (!/^(en|utun|bridge|eth)\d+/.test(name)) continue;
        if (!cols.some((c) => c.startsWith('<Link#'))) continue;
        // Columns on macOS `netstat -ibn` `<Link#>` row: Name Mtu Network Address Ipkts Ierrs Ibytes Opkts Oerrs Obytes
        const linkIdx = cols.findIndex((c) => c.startsWith('<Link#'));
        if (linkIdx === -1) continue;
        // Offset may have MAC address or blank; count from end or find numeric columns after linkIdx
        const nums = cols
          .slice(linkIdx + 1)
          .filter((v) => /^\d+$/.test(v))
          .map(Number);
        // With Ierrs/Oerrs/Coll: [Mtu? no, Name Mtu Network(link) Address Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll]
        // Standard 6 numeric fields: Ipkts, Ierrs, Ibytes, Opkts, Oerrs, Obytes (+ optional Coll)
        if (nums.length < 6) continue;
        const ibytes = nums[2];
        const obytes = nums[5];
        if (!Number.isFinite(ibytes) || !Number.isFinite(obytes)) continue;
        const prev = byIface.get(name);
        if (!prev || ibytes + obytes > prev.rx + prev.tx) {
          byIface.set(name, { rx: ibytes, tx: obytes });
        }
      }

      const list: NativeNetInterface[] = [];
      for (const [name, cur] of byIface.entries()) {
        const prev = this.prevNetCounters.get(name);
        let rxRateMb = 0;
        let txRateMb = 0;
        if (prev && now > prev.ts) {
          const dtSec = (now - prev.ts) / 1000;
          if (cur.rx >= prev.rx) rxRateMb = Number((((cur.rx - prev.rx) / (1024 * 1024)) / dtSec).toFixed(2));
          if (cur.tx >= prev.tx) txRateMb = Number((((cur.tx - prev.tx) / (1024 * 1024)) / dtSec).toFixed(2));
        }
        this.prevNetCounters.set(name, { rx: cur.rx, tx: cur.tx, ts: now });
        const rxTotalGb = Number((cur.rx / 1024 ** 3).toFixed(2));
        const txTotalGb = Number((cur.tx / 1024 ** 3).toFixed(2));
        if (rxTotalGb > 0.01 || txTotalGb > 0.01 || rxRateMb > 0 || txRateMb > 0) {
          list.push({ name, txRateMb, rxRateMb, txTotalGb, rxTotalGb });
        }
      }
      list.sort((a, b) => b.txTotalGb + b.rxTotalGb - (a.txTotalGb + a.rxTotalGb));
      this.netInterfaces = list.slice(0, 6);
    } catch {
      // ignore
    }
  }

  private async refreshContainers() {
    const sock = detectDockerSocket();
    if (!sock) {
      this.containers = [];
      return;
    }
    const list = await getDockerContainersViaSocket(sock, 2500);
    if (!list) {
      this.containers = [];
      return;
    }

    const statsById = new Map<string, { cpu: number; memMb: number }>();
    const dockerBin = findExecutable(['/opt/homebrew/bin/docker', '/usr/local/bin/docker', '/usr/bin/docker']);
    if (dockerBin && list.length > 0) {
      try {
        const { stdout } = await execFileAsync(
          dockerBin,
          ['stats', '--no-stream', '--format', '{{.ID}}\t{{.CPUPerc}}\t{{.MemUsage}}'],
          { timeout: 3500, env: { ...process.env, PATH: getDefaultSearchPath() } },
        );
        for (const line of stdout.split('\n')) {
          const [cid, cpuRaw, memRaw] = line.split('\t');
          if (!cid) continue;
          const cpu = Number(String(cpuRaw || '0').replace('%', '')) || 0;
          const memMb = parseMemUsageToMb(memRaw || '');
          statsById.set(cid.trim().slice(0, 12), { cpu, memMb });
        }
      } catch {
        // stats optional; container state still available via socket
      }
    }

    const nowIso = new Date().toISOString();
    const rows: NativeContainerRow[] = [];
    for (const c of list) {
      const rawName = String(c.Names?.[0] || '').replace(/^\//, '');
      if (!rawName || rawName.startsWith('k8s_POD_')) continue;
      const shortId = String(c.Id || '').slice(0, 12);
      const st = statsById.get(shortId);
      const stateStr = String(c.State || '').toLowerCase();
      rows.push({
        id: shortId || rawName,
        name: rawName,
        image: String(c.Image || ''),
        status: String(c.Status || c.State || 'running'),
        health: stateStr === 'running' ? 1 : 0,
        cpu: Number((st?.cpu ?? 0).toFixed(2)),
        memory: Number((st?.memMb ?? 0).toFixed(1)),
        net: 0,
        updated: nowIso,
      });
    }
    rows.sort((a, b) => b.cpu - a.cpu || b.memory - a.memory);
    this.containers = rows;
  }

  private async refreshCpuFallback() {
    if (this.latest) {
      this.cpuBreakdownFallback = null;
      return;
    }
    try {
      const { stdout } = await execFileAsync('top', ['-l', '1', '-n', '0'], { timeout: 3500 });
      const m = stdout.match(/CPU usage:\s+([\d.]+)%\s+user,\s+([\d.]+)%\s+sys,\s+([\d.]+)%\s+idle/i);
      if (m) {
        const user = Number(m[1]);
        const system = Number(m[2]);
        const idle = Number(m[3]);
        this.cpuBreakdownFallback = {
          pct: Number((user + system).toFixed(1)),
          user: Number(user.toFixed(1)),
          system: Number(system.toFixed(1)),
          idle: Number(idle.toFixed(1)),
        };
      }
    } catch {
      // ignore
    }
  }

  private async refreshProcesses() {
    try {
      const { stdout } = await execFileAsync('ps', ['-axo', 'pid=,pcpu=,pmem=,rss=,args=', '-r'], {
        maxBuffer: 16 * 1024 * 1024,
        timeout: 4000,
      });
      const lines = stdout.trim().split('\n');
      const all: HostProcess[] = [];
      for (const line of lines) {
        const m = line.trim().match(/^(\d+)\s+([\d.]+)\s+([\d.]+)\s+(\d+)\s+(.*)$/);
        if (!m) continue;
        const pid = Number(m[1]);
        const cpu = Number(m[2]);
        const memPct = Number(m[3]);
        const rssMb = Number((Number(m[4]) / 1024).toFixed(1));
        const args = (m[5] || '').trim();
        if (rssMb < 10 && cpu < 0.2) continue;

        let name = args;
        const macOsBin = args.match(/\/Contents\/MacOS\/([^/\n]+?)(?:\s+--|\s+-\S|\s+\/|$)/);
        if (macOsBin?.[1]) {
          name = macOsBin[1].trim();
        } else {
          const firstTok = args.split(/\s+/)[0] || args;
          name = firstTok.split('/').pop() || firstTok;
        }
        all.push({ pid, cpu, memPct, rssMb, name: name.slice(0, 48), args: args.slice(0, 140) });
      }
      // Keep union of Top 40 by CPU and Top 40 by Memory so sorting by either metric is accurate
      const topCpu = [...all].sort((a, b) => b.cpu - a.cpu || b.rssMb - a.rssMb).slice(0, 40);
      const topMem = [...all].sort((a, b) => b.rssMb - a.rssMb || b.cpu - a.cpu).slice(0, 40);
      const seen = new Set<number>();
      const merged: HostProcess[] = [];
      for (const p of [...topCpu, ...topMem]) {
        if (!seen.has(p.pid)) {
          seen.add(p.pid);
          merged.push(p);
        }
      }
      this.topProcesses = merged;
    } catch {
      // ignore
    }
  }

  private async refreshVmStat() {
    try {
      const { stdout } = await execFileAsync('vm_stat');
      const pageSizeMatch = stdout.match(/page size of (\d+) bytes/);
      const pageSize = pageSizeMatch ? Number(pageSizeMatch[1]) : 16384;
      const grab = (key: string) => {
        const m = stdout.match(new RegExp(`${key}:\\s+(\\d+)\\.`));
        return m ? Number(m[1]) * pageSize : 0;
      };
      const gb = (b: number) => Number((b / 1024 ** 3).toFixed(2));
      const wired = grab('Pages wired down');
      const compressed = grab('Pages occupied by compressor');
      const anonymous = grab('Anonymous pages');
      const purgeable = grab('Pages purgeable');
      const fileBacked = grab('File-backed pages');
      const free = grab('Pages free') + grab('Pages speculative');
      const appBytes = Math.max(0, anonymous - purgeable);
      this.memBreakdown = {
        appGb: gb(appBytes),
        wiredGb: gb(wired),
        compressedGb: gb(compressed),
        cachedGb: gb(fileBacked + purgeable),
        freeGb: gb(free),
      };
    } catch {
      // ignore
    }
  }
}

export const localCollector = new LocalCollector();
