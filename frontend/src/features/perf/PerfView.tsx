import React from 'react';
import { useI18n } from '../../shared/i18n';
import { copyToClipboard } from '../../shared/lib/clipboard';
import { formatBytesGb, formatRate } from '../../shared/lib/format';
import { countServiceStatuses } from '../../shared/lib/services';
import type { OverviewPayload, TimeRange } from '../../shared/types';
import { TimeRangeControl } from '../../shared/ui/TimeRangeControl';
import { AreaChart } from './AreaChart';

interface PerfViewProps {
  data: OverviewPayload;
  range: TimeRange;
  onRangeChange: (r: TimeRange) => void;
  onGoServices: () => void;
  endpointHost?: string;
  onToast?: (msg: string) => void;
}

export const PerfView: React.FC<PerfViewProps> = ({
  data,
  range,
  onRangeChange,
  onGoServices,
  endpointHost,
  onToast,
}) => {
  const { t, td } = useI18n();
  const p = t.perf;

  const fmtUptime = (sec: number): string => {
    if (!sec || sec <= 0) return '—';
    const d = Math.floor(sec / 86400);
    const h = Math.floor((sec % 86400) / 3600);
    const m = Math.floor((sec % 3600) / 60);
    if (d > 0) return p.uptimeDayHour(d, h);
    if (h > 0) return p.uptimeHourMin(h, m);
    return p.uptimeMin(m);
  };

  const hist = data.history;
  const tsSeries = hist.map((x) => x.ts);
  const cpuSeries = hist.map((x) => x.cpu);
  const memPressureSeries = hist.map((x) => x.memPressure ?? x.mem);
  const hasMemPressureHistory = hist.some((x) => x.memPressure != null);
  const memUsedSeries = hist.map((x) => x.mem);
  const gpuSeries = hist.map((x) => x.gpu);
  const sysPowerSeries = hist.map((x) => x.sysPower);
  const tempSeries = hist.map((x) => x.temp);
  const cpuTempSeries = hist.map((x) => x.cpuTemp);
  const gpuTempSeries = hist.map((x) => x.gpuTemp);
  const diskSeries = hist.map((x) => x.diskMb);
  const diskReadSeries = hist.map((x) => x.diskReadMb);
  const diskWriteSeries = hist.map((x) => x.diskWriteMb);
  const netInSeries = hist.map((x) => x.netInMb);
  const netOutSeries = hist.map((x) => x.netOutMb);

  const b = data.memory.breakdown;
  const totalRam = data.memory.totalGb || 64;
  const appPct = b ? Math.min(100, (b.appGb / totalRam) * 100) : data.memory.pct * 0.65;
  const wiredPct = b ? Math.min(100 - appPct, (b.wiredGb / totalRam) * 100) : data.memory.pct * 0.2;
  const compPct = b ? Math.min(100 - appPct - wiredPct, (b.compressedGb / totalRam) * 100) : data.memory.pct * 0.15;
  const cachePct = b ? Math.min(100 - appPct - wiredPct - compPct, (b.cachedGb / totalRam) * 100) : 0;

  const pressurePct = data.memory.pressurePct;
  const pressureLabel =
    pressurePct == null
      ? null
      : pressurePct >= 75
        ? p.pressureHigh
        : pressurePct >= 50
          ? p.pressureElevated
          : p.pressureNormal;
  const pressureColor =
    pressurePct == null
      ? undefined
      : pressurePct >= 75
        ? 'var(--w-red)'
        : pressurePct >= 50
          ? 'var(--w-orange)'
          : 'var(--w-green)';

  const fanRpm = data.thermal.fanRpm;
  const fanMaxRpm = data.thermal.fanMaxRpm;
  const fanPct =
    fanRpm != null && fanMaxRpm != null && fanMaxRpm > 0
      ? Math.round((fanRpm / fanMaxRpm) * 100)
      : null;

  const { up: svcUp, warn: svcWarn, down: svcDown, total: svcTotal } = countServiceStatuses(data.services);
  const avgUptime = svcTotal
    ? (data.services.reduce((a, s) => a + s.uptime24h, 0) / svcTotal).toFixed(2)
    : '100.00';

  const coreTiersSummary = (() => {
    const sCount = data.cpu.cores.filter((c) => c.tier === 'S').length;
    const pCount = data.cpu.cores.filter((c) => c.tier === 'P').length;
    if (sCount && pCount) return `${sCount} S-Core + ${pCount} P-Core`;
    return p.coresUnit(data.host.meta.coreCount || data.cpu.cores.length);
  })();

  return (
    <div>
      <div className="toolbar perf-toolbar">
        <div className="perf-title-block">
          <div className="page-title">{p.title}</div>
          <div className="page-sub tnum perf-meta-line">
            <span>
              {data.host.meta.chip} ({coreTiersSummary}) · {data.memory.totalGb} GB {p.unifiedMemory} · {data.host.meta.osVersion} ·{' '}
              {p.uptimePrefix} {fmtUptime(data.host.uptimeSec)}
            </span>
            {(data.host.meta.tailscaleIp || data.host.meta.lanIp || endpointHost) && (
              <button
                type="button"
                className="host-ip-chip mono"
                title={t.sidebar.entryTooltip}
                onClick={() => {
                  const ip = data.host.meta.tailscaleIp || data.host.meta.lanIp || endpointHost || '';
                  if (!ip) return;
                  void copyToClipboard(ip).then((ok) => {
                    if (ok) onToast?.(t.wizard.toastCopied);
                  });
                }}
              >
                <span className="sdot up" />
                <span>{data.host.meta.tailscaleIp || data.host.meta.lanIp || endpointHost}</span>
              </button>
            )}
          </div>
        </div>
        <div className="perf-controls">
          <span style={{ fontSize: 11.5, color: 'var(--w-text-2)', display: 'inline-flex', alignItems: 'center', gap: 5 }}>
            <span className="sdot up" />
            {p.live2s}
          </span>
          <TimeRangeControl value={range} onChange={onRangeChange} />
        </div>
      </div>

      {/* Row 1: CPU + Unified Memory */}
      <div className="bento-2">
        <div className="card">
          <div className="card-top">
            <div>
              <div className="card-kicker">{p.cpuKicker}</div>
              <div className="big-val tnum">
                {data.cpu.pct.toFixed(1)}
                <span>%</span>
              </div>
            </div>
            <div className="top-right-stat tnum">
              <div>
                {p.cpuUser} <strong>{data.cpu.breakdown.user.toFixed(1)}%</strong> · {p.cpuSystem}{' '}
                <strong>{data.cpu.breakdown.system.toFixed(1)}%</strong>
              </div>
              {data.cpu.sFreqMhz > 0 && (
                <div>
                  {p.sCore} <strong>{(data.cpu.sFreqMhz / 1000).toFixed(2)} GHz</strong> · {p.pCore}{' '}
                  <strong>{(data.cpu.pFreqMhz / 1000).toFixed(2)} GHz</strong>
                </div>
              )}
            </div>
          </div>
          <AreaChart
            id="cpu"
            label={p.cpuUsage}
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
            <div className="cores-mini" title={p.coresTitle}>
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
              <span className="kv-k">{p.loadAvg}</span>
              <span className="kv-v">
                {data.cpu.loadAvg.map((v) => Number(v || 0).toFixed(2)).join(' / ')}
              </span>
            </div>
            <div className="kv-item">
              <span className="kv-k">{p.cpuPower}</span>
              <span className="kv-v">{data.cpu.powerW.toFixed(2)} W</span>
            </div>
            <div className="kv-item">
              <span className="kv-k">{p.activeRatio}</span>
              <span className="kv-v">{data.cpu.activeRatioPct.toFixed(1)}%</span>
            </div>
            <div className="kv-item">
              <span className="kv-k">{p.idlePct}</span>
              <span className="kv-v">{data.cpu.breakdown.idle.toFixed(1)}%</span>
            </div>
          </div>
        </div>

        <div className="card">
          <div className="card-top">
            <div>
              <div className="card-kicker">{p.memKicker}</div>
              <div className="big-val tnum">
                {data.memory.usedGb.toFixed(1)}
                <span>/ {data.memory.totalGb.toFixed(0)} GB</span>
              </div>
            </div>
            <div className="top-right-stat tnum">
              <div>
                {p.memPressure}{' '}
                {pressurePct != null ? (
                  <strong style={{ color: pressureColor }}>
                    {pressurePct}% ({pressureLabel})
                  </strong>
                ) : (
                  <strong>—</strong>
                )}
              </div>
              <div>
                Swap <strong>{data.memory.swapUsedGb.toFixed(2)} / {data.memory.swapTotalGb.toFixed(2)} GB</strong>
              </div>
            </div>
          </div>

          <div className="seg-bar" title={p.memBarTitle}>
            <span style={{ width: `${appPct}%`, background: 'var(--w-blue)' }} />
            <span style={{ width: `${wiredPct}%`, background: 'var(--w-graphite)' }} />
            <span style={{ width: `${compPct}%`, background: 'var(--w-slate)', opacity: 0.65 }} />
            <span style={{ width: `${cachePct}%`, background: 'var(--w-track)' }} />
          </div>
          {b && (
            <div className="seg-legend tnum">
              <span className="leg"><i style={{ background: 'var(--w-blue)' }} />{p.memApp} {b.appGb.toFixed(1)} GB</span>
              <span className="leg"><i style={{ background: 'var(--w-graphite)' }} />{p.memWired} {b.wiredGb.toFixed(1)} GB</span>
              <span className="leg"><i style={{ background: 'var(--w-slate)', opacity: 0.65 }} />{p.memCompressed} {b.compressedGb.toFixed(1)} GB</span>
              <span className="leg"><i style={{ background: 'var(--w-text-3)', opacity: 0.35 }} />{p.memCached} {b.cachedGb.toFixed(1)} GB</span>
            </div>
          )}

          <AreaChart
            id="mem"
            label={hasMemPressureHistory ? p.memPressure : p.memUsedPct}
            values={hasMemPressureHistory ? memPressureSeries : memUsedSeries}
            timestamps={tsSeries}
            minVal={0}
            maxVal={80}
            unit="%"
            color={hasMemPressureHistory ? 'var(--w-green-bar)' : 'var(--w-blue)'}
            height={76}
            range={range}
            formatValue={hasMemPressureHistory ? (v) => `${Math.round(v)}%` : (v) => `${v.toFixed(1)}%`}
            extras={
              hasMemPressureHistory
                ? [
                    {
                      label: p.memUsedPct,
                      color: 'var(--w-blue)',
                      values: memUsedSeries,
                      format: (v) => `${v.toFixed(1)}%`,
                    },
                  ]
                : undefined
            }
          />
          <div className="kv-strip c3 tnum">
            <div className="kv-item">
              <span className="kv-k">{p.memUsedPct}</span>
              <span className="kv-v">{data.memory.pct.toFixed(1)}%</span>
            </div>
            <div className="kv-item">
              <span className="kv-k">{p.memAvail}</span>
              <span className="kv-v">{Math.max(0, data.memory.totalGb - data.memory.usedGb).toFixed(1)} GB</span>
            </div>
            <div className="kv-item">
              <span className="kv-k">{p.memPower}</span>
              <span className="kv-v">{data.memory.powerW.toFixed(2)} W</span>
            </div>
          </div>
        </div>
      </div>

      {/* Row 2: GPU & Power + Thermal & Sensors */}
      <div className="bento-2">
        <div className="card">
          <div className="card-top">
            <div>
              <div className="card-kicker">{p.gpuAndPower(data.gpu.name)}</div>
              <div className="big-val tnum">
                {data.gpu.pct.toFixed(1)}
                <span>% {data.gpu.freqMhz > 0 ? `· ${data.gpu.freqMhz} MHz` : ''}</span>
              </div>
            </div>
            <div className="top-right-stat tnum">
              <div>{p.sysPower} <strong>{data.power.sysW.toFixed(1)} W</strong></div>
              <div>{p.vramActive} <strong>{data.gpu.memUsedGb.toFixed(1)} / {data.gpu.memAllocGb.toFixed(1)} GB</strong></div>
            </div>
          </div>
          <AreaChart
            id="gpu"
            label={p.gpuLoad}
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
                label: p.sysPower,
                color: 'var(--w-slate)',
                values: sysPowerSeries,
                format: (v) => `${v.toFixed(1)} W`,
              },
            ]}
          />
          <div className="pwr-list tnum">
            <div className="pwr-row"><span>{p.socPower}</span><b>{data.power.chipW.toFixed(2)} W</b></div>
            <div className="pwr-row"><span>{p.dcInPower}</span><b>{data.power.dcInW.toFixed(2)} W</b></div>
            <div className="pwr-row"><span>{p.cpuPower}</span><b>{data.power.cpuW.toFixed(2)} W</b></div>
            <div className="pwr-row"><span>{p.gpuPower}</span><b>{data.power.gpuW.toFixed(2)} W</b></div>
            <div className="pwr-row"><span>{p.anePower}</span><b>{data.power.aneW.toFixed(2)} W</b></div>
            <div className="pwr-row"><span>{p.ramDcsPower}</span><b>{data.power.ramDcsW.toFixed(2)} W</b></div>
          </div>
        </div>

        <div className="card">
          <div className="card-top">
            <div>
              <div className="card-kicker">{p.thermalKicker(data.thermal.sensors.length)}</div>
              <div className="big-val tnum">
                {(data.thermal.gpuAvg || data.thermal.maxTemp).toFixed(1)}
                <span>°C GPU</span>
              </div>
            </div>
            <div className="top-right-stat tnum">
              <div>
                {p.cpuAvg} <strong>{data.thermal.cpuAvg.toFixed(1)}°C</strong> · {p.peak}{' '}
                <strong>{data.thermal.maxTemp.toFixed(1)}°C</strong>
              </div>
              <div>
                {p.fan} fan0{' '}
                {fanRpm != null ? (
                  <>
                    <strong>
                      {fanMaxRpm != null ? `${fanRpm} / ${fanMaxRpm} RPM` : `${fanRpm} RPM`}
                    </strong>
                    {fanPct != null ? ` (${fanPct}%)` : ''}
                  </>
                ) : (
                  <strong>—</strong>
                )}
              </div>
            </div>
          </div>
          <AreaChart
            id="temp"
            label={p.peakTemp}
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
                label: p.cpuAvgTemp,
                color: 'var(--w-red-bar)',
                values: cpuTempSeries,
                format: (v) => `${v.toFixed(1)}°C`,
              },
              {
                label: p.gpuAvgTemp,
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
            <div
              className="th-cell"
              title={
                fanRpm != null
                  ? fanMaxRpm != null
                    ? `fan0: ${fanRpm} / ${fanMaxRpm} RPM`
                    : `fan0: ${fanRpm} RPM`
                  : 'fan0: —'
              }
            >
              <span>Fan</span>
              <b>{fanRpm ?? '—'}</b>
            </div>
          </div>
        </div>
      </div>

      {/* Row 3: Disk I/O + Network Interfaces */}
      <div className="bento-2">
        <div className="card">
          <div className="card-top">
            <div>
              <div className="card-kicker">{p.diskKicker}</div>
              <div className="big-val tnum">
                {data.disk.usedGb.toFixed(1)}
                <span>/ {data.disk.totalGb.toFixed(1)} GB</span>
              </div>
            </div>
            <div className="top-right-stat tnum">
              <div>
                {p.read} <strong>{formatRate(data.disk.readMb)}</strong> · {p.write} <strong>{formatRate(data.disk.writeMb)}</strong>
              </div>
            </div>
          </div>
          <div className="seg-bar">
            <span style={{ width: `${Math.min(100, data.disk.pct)}%`, background: 'var(--w-blue)' }} />
          </div>
          <AreaChart
            id="disk"
            label={p.totalThroughput}
            values={diskSeries}
            timestamps={tsSeries}
            minVal={0}
            maxVal={18}
            unit="M"
            color="var(--w-slate)"
            height={76}
            range={range}
            formatValue={formatRate}
            extras={[
              {
                label: p.read,
                color: 'var(--w-blue)',
                values: diskReadSeries,
                format: formatRate,
              },
              {
                label: p.write,
                color: 'var(--w-orange-bar)',
                values: diskWriteSeries,
                format: formatRate,
              },
            ]}
          />
          <div className="kv-strip c3 tnum">
            <div className="kv-item"><span className="kv-k">{p.usedSpace}</span><span className="kv-v">{data.disk.pct.toFixed(1)}%</span></div>
            {typeof data.disk.totalReadTb === 'number' && data.disk.totalReadTb > 0 && (
              <div className="kv-item"><span className="kv-k">{p.totalRead}</span><span className="kv-v">{data.disk.totalReadTb.toFixed(2)} TB</span></div>
            )}
            {typeof data.disk.totalWriteTb === 'number' && data.disk.totalWriteTb > 0 && (
              <div className="kv-item"><span className="kv-k">{p.totalWrite}</span><span className="kv-v">{data.disk.totalWriteTb.toFixed(2)} TB</span></div>
            )}
          </div>
        </div>

        <div className="card">
          <div className="card-top">
            <div>
              <div className="card-kicker">{p.netKicker}</div>
              <div className="big-val tnum">
                {formatRate(data.network.inMb)}
                <span>{p.downlink}</span>
              </div>
            </div>
            <div className="top-right-stat tnum">
              <div>{p.uplink} <strong>{formatRate(data.network.outMb)}</strong></div>
              <div>Tailscale IP <strong>{data.host.meta.tailscaleIp || data.host.meta.lanIp}</strong></div>
            </div>
          </div>
          <AreaChart
            id="net"
            label={p.downlink}
            secondaryLabel={p.uplink}
            values={netInSeries}
            timestamps={tsSeries}
            secondary={netOutSeries}
            minVal={0}
            maxVal={10}
            unit="M"
            color="var(--w-blue)"
            height={76}
            range={range}
            formatValue={formatRate}
          />
          <div className="iface-list tnum">
            {data.network.interfaces.slice(0, 3).map((iface) => (
              <div className="iface-row" key={iface.name}>
                <strong style={{ color: 'var(--w-text)' }}>{iface.name}</strong>
                <span style={{ color: 'var(--w-text-2)' }}>
                  {iface.name === 'en0'
                    ? data.host.meta.lanIp
                    : iface.name.startsWith('utun')
                      ? p.ifaceTunnel
                      : iface.name.startsWith('bridge')
                        ? p.ifaceBridge
                        : p.ifaceLocal}
                </span>
                <span>↑{formatBytesGb(iface.txTotalGb)} · ↓{formatBytesGb(iface.rxTotalGb)}</span>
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
                {svcDown || svcWarn ? p.svcSummary(svcUp, svcWarn, svcDown) : p.svcAllUp(svcTotal)}
              </strong>
              <span className="tnum" style={{ fontSize: 12, color: 'var(--w-text-2)' }}>
                · {p.uptime24h(avgUptime)}
              </span>
            </div>
            <button className="btn link" onClick={onGoServices}>{p.viewAllServices}</button>
          </div>
          <div className="svc-pills">
            {data.services.map((s) => (
              <button
                key={s.id}
                className={`svc-mini ${s.status === 'up' ? '' : s.status}`}
                onClick={onGoServices}
                title={td(s.summary)}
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
