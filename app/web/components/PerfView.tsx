import React from 'react';
import type { OverviewPayload } from '../types';
import { AreaChart } from './AreaChart';

interface PerfViewProps {
  data: OverviewPayload;
  range: '1h' | '24h' | '7d' | '30d';
  onRangeChange: (r: '1h' | '24h' | '7d' | '30d') => void;
  onGoServices: () => void;
}

function fmtUptime(sec: number): string {
  if (!sec || sec <= 0) return '—';
  const d = Math.floor(sec / 86400);
  const h = Math.floor((sec % 86400) / 3600);
  const m = Math.floor((sec % 3600) / 60);
  if (d > 0) return `${d} 天 ${h} 小时`;
  if (h > 0) return `${h} 小时 ${m} 分钟`;
  return `${m} 分钟`;
}

function fmtRate(mb: number): string {
  if (mb >= 1) return `${mb.toFixed(2)} MB/s`;
  return `${Math.round(mb * 1024)} KB/s`;
}

function fmtBytesGb(gb: number): string {
  if (gb >= 1024) return `${(gb / 1024).toFixed(2)} TB`;
  if (gb >= 1) return `${gb.toFixed(1)} GB`;
  return `${Math.round(gb * 1024)} MB`;
}

export const PerfView: React.FC<PerfViewProps> = ({ data, range, onRangeChange, onGoServices }) => {
  const hist = data.history;
  const tsSeries = hist.map((p) => p.ts);
  const cpuSeries = hist.map((p) => p.cpu);
  const memPressureSeries = hist.map((p) => p.memPressure ?? p.mem);
  const memUsedSeries = hist.map((p) => p.mem);
  const gpuSeries = hist.map((p) => p.gpu);
  const sysPowerSeries = hist.map((p) => p.sysPower);
  const tempSeries = hist.map((p) => p.temp);
  const cpuTempSeries = hist.map((p) => p.cpuTemp);
  const gpuTempSeries = hist.map((p) => p.gpuTemp);
  const diskSeries = hist.map((p) => p.diskMb);
  const diskReadSeries = hist.map((p) => p.diskReadMb);
  const diskWriteSeries = hist.map((p) => p.diskWriteMb);
  const netInSeries = hist.map((p) => p.netInMb);
  const netOutSeries = hist.map((p) => p.netOutMb);

  const b = data.memory.breakdown;
  const totalRam = data.memory.totalGb || 64;
  const appPct = b ? Math.min(100, (b.appGb / totalRam) * 100) : data.memory.pct * 0.65;
  const wiredPct = b ? Math.min(100 - appPct, (b.wiredGb / totalRam) * 100) : data.memory.pct * 0.2;
  const compPct = b ? Math.min(100 - appPct - wiredPct, (b.compressedGb / totalRam) * 100) : data.memory.pct * 0.15;
  const cachePct = b ? Math.min(100 - appPct - wiredPct - compPct, (b.cachedGb / totalRam) * 100) : 0;

  const pressureLabel =
    data.memory.pressurePct >= 75 ? '高压' : data.memory.pressurePct >= 50 ? '偏高' : '正常';
  const pressureColor =
    data.memory.pressurePct >= 75
      ? 'var(--w-red)'
      : data.memory.pressurePct >= 50
        ? 'var(--w-orange)'
        : 'var(--w-green)';

  const fanPct = data.thermal.fanMaxRpm > 0 ? Math.round((data.thermal.fanRpm / data.thermal.fanMaxRpm) * 100) : 0;

  const svcUp = data.services.filter((s) => s.status === 'up').length;
  const svcWarn = data.services.filter((s) => s.status === 'warn').length;
  const svcDown = data.services.filter((s) => s.status === 'down').length;
  const svcTotal = data.services.length;
  const avgUptime = svcTotal
    ? (data.services.reduce((a, s) => a + s.uptime24h, 0) / svcTotal).toFixed(2)
    : '100.00';

  const coreTiersSummary = (() => {
    const sCount = data.cpu.cores.filter((c) => c.tier === 'S').length;
    const pCount = data.cpu.cores.filter((c) => c.tier === 'P').length;
    if (sCount && pCount) return `${sCount} S-Core + ${pCount} P-Core`;
    return `${data.host.meta.coreCount || data.cpu.cores.length} 核`;
  })();

  return (
    <div>
      <div className="toolbar">
        <div>
          <div className="page-title">性能概览</div>
          <div className="page-sub tnum">
            {data.host.meta.chip}（{coreTiersSummary}）· {data.memory.totalGb} GB 统一内存 · {data.host.meta.osVersion} · 运行{' '}
            {fmtUptime(data.host.uptimeSec)}
          </div>
        </div>
        <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
          <span style={{ fontSize: 11.5, color: 'var(--w-text-2)', display: 'inline-flex', alignItems: 'center', gap: 5 }}>
            <span className="sdot up" />
            实时 2s
          </span>
          <div className="seg sm">
            {(
              [
                ['1h', '1 小时'],
                ['24h', '24 小时'],
                ['7d', '7 天'],
                ['30d', '30 天'],
              ] as const
            ).map(([k, lbl]) => (
              <button key={k} className={range === k ? 'active' : ''} onClick={() => onRangeChange(k)}>
                {lbl}
              </button>
            ))}
          </div>
        </div>
      </div>

      {/* Row 1: CPU + Unified Memory */}
      <div className="bento-2">
        <div className="card">
          <div className="card-top">
            <div>
              <div className="card-kicker">处理器 · CPU</div>
              <div className="big-val tnum">
                {data.cpu.pct.toFixed(1)}
                <span>%</span>
              </div>
            </div>
            <div className="top-right-stat tnum">
              <div>
                用户 <strong>{data.cpu.breakdown.user.toFixed(1)}%</strong> · 系统{' '}
                <strong>{data.cpu.breakdown.system.toFixed(1)}%</strong>
              </div>
              {data.cpu.sFreqMhz > 0 && (
                <div>
                  S 核 <strong>{(data.cpu.sFreqMhz / 1000).toFixed(2)} GHz</strong> · P 核{' '}
                  <strong>{(data.cpu.pFreqMhz / 1000).toFixed(2)} GHz</strong>
                </div>
              )}
            </div>
          </div>
          <AreaChart
            id="cpu"
            label="CPU 使用率"
            values={cpuSeries}
            timestamps={tsSeries}
            minVal={0}
            maxVal={80}
            unit="%"
            color="var(--w-blue)"
            height={82}
            range={range}
            formatValue={(v) => `${v.toFixed(1)}%`}
          />
          {data.cpu.cores.length > 0 && (
            <div className="cores-mini" title="逐核实时负载：灰色 P-Core，蓝色 S-Core">
              {data.cpu.cores.map((c) => (
                <div className="c-bar" key={c.label} title={`${c.label}: ${c.pct}%`}>
                  <div
                    className="c-fill"
                    style={{
                      height: `${Math.max(4, c.pct)}%`,
                      background: c.tier === 'S' ? 'var(--w-blue)' : 'var(--w-text-3)',
                      opacity: c.tier === 'S' ? 0.88 : 0.44,
                    }}
                  />
                </div>
              ))}
            </div>
          )}
          <div className="kv-strip tnum">
            <div className="kv-item">
              <span className="kv-k">平均负载</span>
              <span className="kv-v">
                {data.cpu.loadAvg.map((v) => Number(v || 0).toFixed(2)).join(' / ')}
              </span>
            </div>
            <div className="kv-item">
              <span className="kv-k">CPU 功耗</span>
              <span className="kv-v">{data.cpu.powerW.toFixed(2)} W</span>
            </div>
            <div className="kv-item">
              <span className="kv-k">活跃比率</span>
              <span className="kv-v">{data.cpu.activeRatioPct.toFixed(1)}%</span>
            </div>
            <div className="kv-item">
              <span className="kv-k">空闲率</span>
              <span className="kv-v">{data.cpu.breakdown.idle.toFixed(1)}%</span>
            </div>
          </div>
        </div>

        <div className="card">
          <div className="card-top">
            <div>
              <div className="card-kicker">统一内存 · Memory</div>
              <div className="big-val tnum">
                {data.memory.usedGb.toFixed(1)}
                <span>/ {data.memory.totalGb.toFixed(0)} GB</span>
              </div>
            </div>
            <div className="top-right-stat tnum">
              <div>
                内存压力{' '}
                <strong style={{ color: pressureColor }}>
                  {data.memory.pressurePct}%（{pressureLabel}）
                </strong>
              </div>
              <div>
                Swap <strong>{data.memory.swapUsedGb.toFixed(2)} / {data.memory.swapTotalGb.toFixed(2)} GB</strong>
              </div>
            </div>
          </div>

          <div className="seg-bar" title="应用 / 联动 / 压缩 / 文件缓存">
            <span style={{ width: `${appPct}%`, background: 'var(--w-blue)' }} />
            <span style={{ width: `${wiredPct}%`, background: 'var(--w-graphite)' }} />
            <span style={{ width: `${compPct}%`, background: 'var(--w-slate)', opacity: 0.65 }} />
            <span style={{ width: `${cachePct}%`, background: 'var(--w-track)' }} />
          </div>
          {b && (
            <div className="seg-legend tnum">
              <span className="leg"><i style={{ background: 'var(--w-blue)' }} />应用 {b.appGb.toFixed(1)} GB</span>
              <span className="leg"><i style={{ background: 'var(--w-graphite)' }} />联动 {b.wiredGb.toFixed(1)} GB</span>
              <span className="leg"><i style={{ background: 'var(--w-slate)', opacity: 0.65 }} />压缩 {b.compressedGb.toFixed(1)} GB</span>
              <span className="leg"><i style={{ background: 'var(--w-text-3)', opacity: 0.35 }} />缓存 {b.cachedGb.toFixed(1)} GB</span>
            </div>
          )}

          <AreaChart
            id="mem"
            label="内存压力"
            values={memPressureSeries}
            timestamps={tsSeries}
            minVal={0}
            maxVal={80}
            unit="%"
            color="var(--w-green-bar)"
            height={76}
            range={range}
            formatValue={(v) => `${Math.round(v)}%`}
            extras={[
              {
                label: '已用占比',
                color: 'var(--w-blue)',
                values: memUsedSeries,
                format: (v) => `${v.toFixed(1)}%`,
              },
            ]}
          />
          <div className="kv-strip c3 tnum">
            <div className="kv-item">
              <span className="kv-k">已用占比</span>
              <span className="kv-v">{data.memory.pct.toFixed(1)}%</span>
            </div>
            <div className="kv-item">
              <span className="kv-k">可用内存</span>
              <span className="kv-v">{Math.max(0, data.memory.totalGb - data.memory.usedGb).toFixed(1)} GB</span>
            </div>
            <div className="kv-item">
              <span className="kv-k">内存功耗</span>
              <span className="kv-v">{data.memory.powerW.toFixed(2)} W</span>
            </div>
          </div>
        </div>
      </div>

      {/* Row 2: GPU & Power + Thermal & 19 Sensors */}
      <div className="bento-2">
        <div className="card">
          <div className="card-top">
            <div>
              <div className="card-kicker">{data.gpu.name} 与整机功耗</div>
              <div className="big-val tnum">
                {data.gpu.pct.toFixed(1)}
                <span>% {data.gpu.freqMhz > 0 ? `· ${data.gpu.freqMhz} MHz` : ''}</span>
              </div>
            </div>
            <div className="top-right-stat tnum">
              <div>整机功耗 <strong>{data.power.sysW.toFixed(1)} W</strong></div>
              <div>显存活跃 <strong>{data.gpu.memUsedGb.toFixed(1)} / {data.gpu.memAllocGb.toFixed(1)} GB</strong></div>
            </div>
          </div>
          <AreaChart
            id="gpu"
            label="GPU 负载"
            values={gpuSeries}
            timestamps={tsSeries}
            minVal={0}
            maxVal={80}
            unit="%"
            color="var(--w-graphite)"
            height={80}
            range={range}
            formatValue={(v) => `${v.toFixed(1)}%`}
            extras={[
              {
                label: '整机功耗',
                color: 'var(--w-slate)',
                values: sysPowerSeries,
                format: (v) => `${v.toFixed(1)} W`,
              },
            ]}
          />
          <div className="pwr-list tnum">
            <div className="pwr-row"><span>芯片总功耗 (SoC)</span><b>{data.power.chipW.toFixed(2)} W</b></div>
            <div className="pwr-row"><span>电源输入 (DC-In)</span><b>{data.power.dcInW.toFixed(2)} W</b></div>
            <div className="pwr-row"><span>CPU 功耗</span><b>{data.power.cpuW.toFixed(2)} W</b></div>
            <div className="pwr-row"><span>GPU 功耗</span><b>{data.power.gpuW.toFixed(2)} W</b></div>
            <div className="pwr-row"><span>神经网络引擎 (ANE)</span><b>{data.power.aneW.toFixed(2)} W</b></div>
            <div className="pwr-row"><span>DCS / RAM 功耗</span><b>{data.power.ramDcsW.toFixed(2)} W</b></div>
          </div>
        </div>

        <div className="card">
          <div className="card-top">
            <div>
              <div className="card-kicker">温度与散热 · {data.thermal.sensors.length} 路传感器</div>
              <div className="big-val tnum">
                {(data.thermal.gpuAvg || data.thermal.maxTemp).toFixed(1)}
                <span>°C GPU</span>
              </div>
            </div>
            <div className="top-right-stat tnum">
              <div>
                CPU 平均 <strong>{data.thermal.cpuAvg.toFixed(1)}°C</strong> · 峰值{' '}
                <strong>{data.thermal.maxTemp.toFixed(1)}°C</strong>
              </div>
              <div>
                风扇 fan0 <strong>{data.thermal.fanRpm} / {data.thermal.fanMaxRpm} RPM</strong> ({fanPct}%)
              </div>
            </div>
          </div>
          <AreaChart
            id="temp"
            label="峰值温度"
            values={tempSeries}
            timestamps={tsSeries}
            minVal={45}
            maxVal={95}
            unit="°"
            color="var(--w-orange-bar)"
            height={80}
            range={range}
            formatValue={(v) => `${v.toFixed(1)}°C`}
            extras={[
              {
                label: 'CPU 均温',
                color: 'var(--w-red-bar)',
                values: cpuTempSeries,
                format: (v) => `${v.toFixed(1)}°C`,
              },
              {
                label: 'GPU 均温',
                color: 'var(--w-slate)',
                values: gpuTempSeries,
                format: (v) => `${v.toFixed(1)}°C`,
              },
            ]}
          />
          <div className="thermal-grid tnum">
            {data.thermal.sensors.slice(0, 19).map((s) => (
              <div key={s.rawName} className={`th-cell ${s.temp >= 78 ? 'hot' : ''}`} title={`${s.rawName}: ${s.temp}°C`}>
                <span>{s.name}</span>
                <b>{Math.round(s.temp)}°</b>
              </div>
            ))}
            <div className="th-cell" title={`fan0: ${data.thermal.fanRpm} / ${data.thermal.fanMaxRpm} RPM`}>
              <span>Fan</span>
              <b>{data.thermal.fanRpm}</b>
            </div>
          </div>
        </div>
      </div>

      {/* Row 3: Disk I/O + Network Interfaces */}
      <div className="bento-2">
        <div className="card">
          <div className="card-top">
            <div>
              <div className="card-kicker">存储与磁盘 I/O · disk0 (NVMe)</div>
              <div className="big-val tnum">
                {data.disk.usedGb.toFixed(1)}
                <span>/ {data.disk.totalGb.toFixed(1)} GB</span>
              </div>
            </div>
            <div className="top-right-stat tnum">
              <div>
                读取 <strong>{fmtRate(data.disk.readMb)}</strong> · 写入 <strong>{fmtRate(data.disk.writeMb)}</strong>
              </div>
              {data.disk.nandTemp > 0 && (
                <div>NAND 温度 <strong>{data.disk.nandTemp.toFixed(1)}°C</strong></div>
              )}
            </div>
          </div>
          <div className="seg-bar">
            <span style={{ width: `${Math.min(100, data.disk.pct)}%`, background: 'var(--w-blue)' }} />
          </div>
          <AreaChart
            id="disk"
            label="总吞吐"
            values={diskSeries}
            timestamps={tsSeries}
            minVal={0}
            maxVal={18}
            unit="M"
            color="var(--w-slate)"
            height={76}
            range={range}
            formatValue={fmtRate}
            extras={[
              {
                label: '读取',
                color: 'var(--w-blue)',
                values: diskReadSeries,
                format: fmtRate,
              },
              {
                label: '写入',
                color: 'var(--w-orange-bar)',
                values: diskWriteSeries,
                format: fmtRate,
              },
            ]}
          />
          <div className="kv-strip c3 tnum">
            <div className="kv-item"><span className="kv-k">已用空间</span><span className="kv-v">{data.disk.pct.toFixed(1)}%</span></div>
            <div className="kv-item"><span className="kv-k">累计读取</span><span className="kv-v">{data.disk.totalReadTb.toFixed(2)} TB</span></div>
            <div className="kv-item"><span className="kv-k">累计写入</span><span className="kv-v">{data.disk.totalWriteTb.toFixed(2)} TB</span></div>
          </div>
        </div>

        <div className="card">
          <div className="card-top">
            <div>
              <div className="card-kicker">网络吞吐与接口</div>
              <div className="big-val tnum">
                {fmtRate(data.network.inMb)}
                <span>下行</span>
              </div>
            </div>
            <div className="top-right-stat tnum">
              <div>上行 <strong>{fmtRate(data.network.outMb)}</strong></div>
              <div>Tailscale IP <strong>{data.host.meta.tailscaleIp || data.host.meta.lanIp}</strong></div>
            </div>
          </div>
          <AreaChart
            id="net"
            label="下行"
            secondaryLabel="上行"
            values={netInSeries}
            timestamps={tsSeries}
            secondary={netOutSeries}
            minVal={0}
            maxVal={10}
            unit="M"
            color="var(--w-blue)"
            height={76}
            range={range}
            formatValue={fmtRate}
          />
          <div className="iface-list tnum">
            {data.network.interfaces.slice(0, 3).map((iface) => (
              <div className="iface-row" key={iface.name}>
                <strong style={{ color: 'var(--w-text)' }}>{iface.name}</strong>
                <span style={{ color: 'var(--w-text-2)' }}>
                  {iface.name === 'en0'
                    ? data.host.meta.lanIp
                    : iface.name.startsWith('utun')
                      ? 'Tailscale / 隧道'
                      : iface.name.startsWith('bridge')
                        ? 'Colima 网桥'
                        : '本地接口'}
                </span>
                <span>↑{fmtBytesGb(iface.txTotalGb)} · ↓{fmtBytesGb(iface.rxTotalGb)}</span>
              </div>
            ))}
          </div>
        </div>
      </div>

      {/* Row 4: Services quick strip */}
      {svcTotal > 0 && (
        <div className="card">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
              <span className={`sdot ${svcDown ? 'down' : svcWarn ? 'warn' : 'up'}`} />
              <strong style={{ fontSize: 13 }}>
                {svcDown || svcWarn
                  ? `${svcUp} 项正常 · ${svcWarn} 项降级 · ${svcDown} 项故障`
                  : `${svcTotal} 项核心服务全部运行正常`}
              </strong>
              <span className="tnum" style={{ fontSize: 12, color: 'var(--w-text-2)' }}>
                · 24h 可用率 {avgUptime}%
              </span>
            </div>
            <button className="btn link" onClick={onGoServices}>查看全部服务详情 →</button>
          </div>
          <div className="svc-pills">
            {data.services.map((s) => (
              <button
                key={s.id}
                className={`svc-mini ${s.status === 'up' ? '' : s.status}`}
                onClick={onGoServices}
                title={s.summary}
              >
                <span className={`sdot ${s.status}`} />
                {s.name}
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
};
