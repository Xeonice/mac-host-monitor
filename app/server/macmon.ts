import { spawn, execFile, ChildProcess } from 'node:child_process';
import { promisify } from 'node:util';
import os from 'node:os';
import { db } from './db.js';
import { getLocalHostName } from './beszel.js';
import { findExecutable, getDefaultSearchPath } from './env.js';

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
  lanIp: string;
  tailscaleIp: string;
}

class LocalCollector {
  private child: ChildProcess | null = null;
  private stopped = false;
  private lastPersistTs = 0;
  public latest: MacmonSample | null = null;
  public topProcesses: HostProcess[] = [];
  public memBreakdown: MemoryBreakdown = { appGb: 0, wiredGb: 0, compressedGb: 0, cachedGb: 0, freeGb: 0 };
  public meta: LocalMachineMeta = {
    hostname: os.hostname(),
    chip: 'Apple Silicon',
    osVersion: 'macOS',
    arch: os.arch(),
    coreCount: os.cpus().length,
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
    const now = Date.now();
    if (now - this.lastPersistTs < 10_000) return;
    this.lastPersistTs = now;
    try {
      const memPct = s.memory?.ram_total ? (s.memory.ram_usage / s.memory.ram_total) * 100 : 0;
      const cpuPct = (s.cpu_active_ratio ?? s.cpu_usage_pct ?? 0) * 100;
      const gpuPct = (s.gpu_scaled_ratio ?? 0) * 100;
      const fanRpm = s.fans?.[0]?.rpm ?? 0;
      const hostId = getLocalHostName();
      db.prepare(`
        INSERT INTO macmon_samples (
          ts, host_id, cpu_pct, mem_pct, mem_pressure, gpu_pct,
          cpu_temp, gpu_temp, fan_rpm, sys_power, chip_power,
          disk_read_mb, disk_write_mb, net_in_mb, net_out_mb
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
      `).run(
        now,
        hostId,
        Number(cpuPct.toFixed(2)),
        Number(memPct.toFixed(2)),
        Number(s.memory?.pressure_percent ?? 0),
        Number(gpuPct.toFixed(2)),
        Number((s.temp?.cpu_temp_avg ?? 0).toFixed(2)),
        Number((s.temp?.gpu_temp_avg ?? 0).toFixed(2)),
        fanRpm,
        Number((s.sys_power ?? 0).toFixed(2)),
        Number((s.chip_power ?? 0).toFixed(2)),
        Number(((s.disk_read ?? 0) / (1024 * 1024)).toFixed(3)),
        Number(((s.disk_write ?? 0) / (1024 * 1024)).toFixed(3)),
        Number(((s.net_in ?? 0) / (1024 * 1024)).toFixed(3)),
        Number(((s.net_out ?? 0) / (1024 * 1024)).toFixed(3)),
      );
    } catch {
      // ignore transient write error
    }
  }

  getMacmonHistory(range: '1h' | '24h' | '7d' | '30d') {
    const msMap = {
      '1h': 3600 * 1000,
      '24h': 24 * 3600 * 1000,
      '7d': 7 * 24 * 3600 * 1000,
      '30d': 30 * 24 * 3600 * 1000,
    };
    const since = Date.now() - msMap[range];
    const hostId = getLocalHostName();
    const rows = db
      .prepare('SELECT * FROM macmon_samples WHERE host_id = ? AND ts >= ? ORDER BY ts ASC')
      .all(hostId, since) as Array<any>;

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
        lanIp,
        tailscaleIp: tsIp,
      };
    } catch {
      // keep defaults
    }
  }

  private async refreshAux() {
    await Promise.all([this.refreshProcesses(), this.refreshVmStat()]);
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
