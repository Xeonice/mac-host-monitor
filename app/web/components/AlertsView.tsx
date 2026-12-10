import React, { useEffect, useState } from 'react';
import { api } from '../api';
import type { AlertsPayload } from '../types';

interface AlertsViewProps {
  onToast: (msg: string) => void;
}

export const AlertsView: React.FC<AlertsViewProps> = ({ onToast }) => {
  const [data, setData] = useState<AlertsPayload | null>(null);
  const [sending, setSending] = useState<string | null>(null);

  const load = async () => {
    const res = await api.getAlerts();
    setData(res);
  };

  useEffect(() => {
    void load();
  }, []);

  const toggleRule = async (id: string, curEnabled: number) => {
    await api.updateRule(id, { enabled: curEnabled === 0 });
    await load();
    onToast('告警规则已更新');
  };

  const triggerTest = async (mode: 'hermes' | 'direct') => {
    setSending(mode);
    try {
      const res = await api.sendTestAlert(mode);
      onToast(res.delivered ? `测试告警已送达（通道：${res.channel}）` : '发送失败，请检查日志');
      await load();
    } finally {
      setSending(null);
    }
  };

  if (!data) {
    return <div className="card" style={{ padding: 28, textAlign: 'center', color: 'var(--w-text-3)' }}>加载告警配置…</div>;
  }

  return (
    <div>
      <div className="toolbar">
        <div>
          <div className="page-title">告警中心</div>
          <div className="page-sub">主通道 Hermes AI 排障 + 独立 Telegram Bot 直发自动降级，无单点盲区</div>
        </div>
      </div>

      <div className="bento-2">
        <div className="card">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 8 }}>
            <div className="card-kicker">
              <span className={`sdot ${data.channels.hermes.healthy ? 'up' : 'warn'}`} />
              主通道 · Hermes Webhook AI 排障
            </div>
            <span className={`pill-tag ${data.channels.hermes.healthy ? 'up' : 'warn'}`}>
              {data.channels.hermes.healthy ? '在线' : '未就绪'}
            </span>
          </div>
          <div style={{ fontSize: 12, color: 'var(--w-text-2)', marginBottom: 12 }}>
            触发告警后 POST 至 <span className="mono">{data.channels.hermes.endpoint}</span>，Hermes 自动结合{' '}
            <span className="mono">macmon</span> 与 VictoriaLogs 分析根因后推送 Telegram；不可用时自动降级直发。
          </div>
          <button className="btn" disabled={sending !== null} onClick={() => void triggerTest('hermes')}>
            {sending === 'hermes' ? '发送中…' : '测试 Hermes 通道'}
          </button>
        </div>

        <div className="card">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 8 }}>
            <div className="card-kicker">
              <span className={`sdot ${data.channels.telegramDirect.configured ? 'up' : 'down'}`} />
              兜底通道 · Telegram Bot API 直发
            </div>
            <span className={`pill-tag ${data.channels.telegramDirect.configured ? 'up' : 'down'}`}>
              {data.channels.telegramDirect.configured ? `已就绪 (${data.channels.telegramDirect.chatId})` : '未配置'}
            </span>
          </div>
          <div style={{ fontSize: 12, color: 'var(--w-text-2)', marginBottom: 12 }}>
            当 Hermes 自身故障或 Telegram 长连接熔断时强制绕过 Hermes 直发 Telegram，另有独立 LaunchAgent 盯住本监控主进程。
          </div>
          <button className="btn" disabled={sending !== null} onClick={() => void triggerTest('direct')}>
            {sending === 'direct' ? '发送中…' : '测试直发兜底'}
          </button>
        </div>
      </div>

      <div className="bento-2">
        <div className="card inline-tbl-card">
          <div className="card-kicker" style={{ padding: '12px 14px 8px' }}>告警规则开关</div>
          <div className="tbl-head tbl-grid-rules">
            <div className="tbl-hcell">监控项</div>
            <div className="tbl-hcell">条件</div>
            <div className="tbl-hcell">策略</div>
            <div className="tbl-hcell right">启用</div>
          </div>
          <div className="tbl-body inline-body tnum">
            {data.rules.map((r) => (
              <div className="tbl-row tbl-grid-rules" key={r.id}>
                <div className="tbl-cell ellip">
                  <strong>{r.name}</strong>
                </div>
                <div className="tbl-cell" style={{ color: 'var(--w-text-2)' }}>
                  {r.kind === 'service' || r.kind === 'hermes'
                    ? `连续 ${r.threshold} 次`
                    : `> ${r.threshold}${r.kind === 'temperature' ? '°C' : '%'} · ${r.duration_mins}m`}
                </div>
                <div className="tbl-cell">
                  <span className={`pill-tag ${r.channel === 'telegram_direct' ? 'warn' : ''}`}>
                    {r.channel === 'telegram_direct' ? '强制直发' : 'Hermes + 降级'}
                  </span>
                </div>
                <div className="tbl-cell right">
                  <button
                    className={`sw ${r.enabled ? 'on' : ''}`}
                    onClick={() => void toggleRule(r.id, r.enabled)}
                    aria-label={r.name}
                  />
                </div>
              </div>
            ))}
          </div>
        </div>

        <div className="card inline-tbl-card">
          <div className="card-kicker" style={{ padding: '12px 14px 8px' }}>最近告警与测试记录</div>
          {data.events.length === 0 ? (
            <div style={{ padding: 24, textAlign: 'center', color: 'var(--w-text-3)', fontSize: 12 }}>
              暂无告警记录，当前全部运行平稳
            </div>
          ) : (
            <>
              <div className="tbl-head tbl-grid-events">
                <div className="tbl-hcell">时间</div>
                <div className="tbl-hcell">事件</div>
                <div className="tbl-hcell right">通道</div>
              </div>
              <div className="tbl-body inline-body tnum">
                {data.events.map((ev) => (
                  <div className="tbl-row tbl-grid-events" key={ev.id}>
                    <div className="tbl-cell" style={{ color: 'var(--w-text-3)', whiteSpace: 'nowrap' }}>
                      {new Date(ev.ts).toLocaleTimeString('zh-CN', { hour12: false })}
                    </div>
                    <div className="tbl-cell ellip" title={ev.title}>
                      <strong>{ev.title}</strong>
                    </div>
                    <div className="tbl-cell right">
                      <span
                        className={`pill-tag ${
                          ev.severity === 'alert' ? 'down' : ev.severity === 'warn' ? 'warn' : ev.severity === 'resolved' ? 'up' : ''
                        }`}
                      >
                        {ev.channel_used}
                      </span>
                    </div>
                  </div>
                ))}
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
};
