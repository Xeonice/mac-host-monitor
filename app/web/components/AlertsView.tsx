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
          <div className="page-sub">Webhook 告警网关 + Telegram Bot API 独立直发兜底，无单点盲区</div>
        </div>
      </div>

      <div className="bento-2">
        <div className="card">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 8 }}>
            <div className="card-kicker">
              <span className={`sdot ${data.channels.hermes.healthy ? 'up' : data.channels.hermes.configured ? 'warn' : 'off'}`} />
              主通道 · Webhook 告警网关（可选）
            </div>
            <span className={`pill-tag ${data.channels.hermes.healthy ? 'up' : data.channels.hermes.configured ? 'warn' : ''}`}>
              {data.channels.hermes.healthy ? '在线' : data.channels.hermes.configured ? '未就绪' : '未启用'}
            </span>
          </div>
          <div style={{ fontSize: 12, color: 'var(--w-text-2)', marginBottom: 12 }}>
            目标地址：<span className="mono">{data.channels.hermes.endpoint}</span>。可对接 AI 排障网关（如 Hermes）或任意告警 Webhook；不可用或未配置时自动走 Telegram 直发。
          </div>
          <button
            className="btn"
            disabled={sending !== null || !data.channels.hermes.configured}
            onClick={() => void triggerTest('hermes')}
          >
            {sending === 'hermes' ? '发送中…' : '测试 Webhook 通道'}
          </button>
        </div>

        <div className="card">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 8 }}>
            <div className="card-kicker">
              <span className={`sdot ${data.channels.telegramDirect.configured ? 'up' : 'down'}`} />
              直发通道 · Telegram Bot API
            </div>
            <span className={`pill-tag ${data.channels.telegramDirect.configured ? 'up' : 'down'}`}>
              {data.channels.telegramDirect.configured ? `已就绪 (${data.channels.telegramDirect.chatId})` : '未配置'}
            </span>
          </div>
          <div style={{ fontSize: 12, color: 'var(--w-text-2)', marginBottom: 12 }}>
            在 <span className="mono">~/.config/macmini-monitor/alerts.env</span> 配置 Bot Token 与 Chat ID 即可独立生效；另有独立看门狗每 2 分钟巡检监控主进程。
          </div>
          <button
            className="btn"
            disabled={sending !== null || !data.channels.telegramDirect.configured}
            onClick={() => void triggerTest('direct')}
          >
            {sending === 'direct' ? '发送中…' : '测试 Telegram 直发'}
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
                    {r.channel === 'telegram_direct' ? '强制直发' : 'Webhook + 降级'}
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
