import React, { useEffect, useState } from 'react';
import { api, errorText } from '../../shared/api';
import { useI18n } from '../../shared/i18n';
import { formatLocalTime } from '../../shared/lib/format';
import type { AlertsPayload } from '../../shared/types';

interface AlertsViewProps {
  onToast: (msg: string) => void;
}

export const AlertsView: React.FC<AlertsViewProps> = ({ onToast }) => {
  const { t, td } = useI18n();
  const av = t.alerts;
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
    try {
      await api.updateRule(id, { enabled: curEnabled === 0 });
      await load();
      onToast(av.toastRuleUpdated);
    } catch (err) {
      onToast(errorText(err));
    }
  };

  const triggerTest = async (mode: 'hermes' | 'direct') => {
    setSending(mode);
    try {
      const res = await api.sendTestAlert(mode);
      onToast(res.delivered ? av.toastDelivered(res.channel) : av.toastFailed);
      await load();
    } catch (err) {
      onToast(errorText(err));
    } finally {
      setSending(null);
    }
  };

  if (!data) {
    return <div className="card" style={{ padding: 28, textAlign: 'center', color: 'var(--w-text-3)' }}>{av.loading}</div>;
  }

  return (
    <div>
      <div className="toolbar">
        <div>
          <div className="page-title">{av.title}</div>
          <div className="page-sub">{av.sub}</div>
        </div>
      </div>

      <div className="bento-2">
        <div className="card">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 8 }}>
            <div className="card-kicker">
              <span className={`sdot ${data.channels.hermes.healthy ? 'up' : data.channels.hermes.configured ? 'warn' : 'off'}`} />
              {av.webhookKicker}
            </div>
            <span className={`pill-tag ${data.channels.hermes.healthy ? 'up' : data.channels.hermes.configured ? 'warn' : ''}`}>
              {data.channels.hermes.healthy ? av.statusOnline : data.channels.hermes.configured ? av.statusNotReady : av.statusDisabled}
            </span>
          </div>
          <div style={{ fontSize: 12, color: 'var(--w-text-2)', marginBottom: 12 }}>
            {av.webhookDescPrefix}
            <span className="mono">{data.channels.hermes.endpoint}</span>
            {av.webhookDescSuffix}
          </div>
          <button
            className="btn"
            disabled={sending !== null || !data.channels.hermes.configured}
            onClick={() => void triggerTest('hermes')}
          >
            {sending === 'hermes' ? av.sending : av.testWebhook}
          </button>
        </div>

        <div className="card">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 8 }}>
            <div className="card-kicker">
              <span className={`sdot ${data.channels.telegramDirect.configured ? 'up' : 'down'}`} />
              {av.telegramKicker}
            </div>
            <span className={`pill-tag ${data.channels.telegramDirect.configured ? 'up' : 'down'}`}>
              {data.channels.telegramDirect.configured
                ? av.telegramReady(data.channels.telegramDirect.chatId || '')
                : av.telegramUnconfigured}
            </span>
          </div>
          <div style={{ fontSize: 12, color: 'var(--w-text-2)', marginBottom: 12 }}>
            {av.telegramDescPrefix}
            <span className="mono">~/.config/macmini-monitor/alerts.env</span>
            {av.telegramDescSuffix}
          </div>
          <button
            className="btn"
            disabled={sending !== null || !data.channels.telegramDirect.configured}
            onClick={() => void triggerTest('direct')}
          >
            {sending === 'direct' ? av.sending : av.testTelegram}
          </button>
        </div>
      </div>

      <div className="bento-2">
        <div className="card inline-tbl-card">
          <div className="card-kicker" style={{ padding: '12px 14px 8px' }}>{av.rulesTitle}</div>
          <div className="tbl-head tbl-grid-rules">
            <div className="tbl-hcell">{av.colItem}</div>
            <div className="tbl-hcell">{av.colCondition}</div>
            <div className="tbl-hcell">{av.colStrategy}</div>
            <div className="tbl-hcell right">{av.colEnabled}</div>
          </div>
          <div className="tbl-body inline-body tnum">
            {data.rules.map((r) => (
              <div className="tbl-row tbl-grid-rules" key={r.id}>
                <div className="tbl-cell ellip">
                  <strong>{td(r.name)}</strong>
                </div>
                <div className="tbl-cell" style={{ color: 'var(--w-text-2)' }}>
                  {r.kind === 'service' || r.kind === 'hermes'
                    ? av.consecutiveFails(r.threshold)
                    : `> ${r.threshold}${r.kind === 'temperature' ? '°C' : '%'} · ${r.duration_mins}m`}
                </div>
                <div className="tbl-cell">
                  <span className={`pill-tag ${r.channel === 'telegram_direct' ? 'warn' : ''}`}>
                    {r.channel === 'telegram_direct' ? av.strategyDirect : av.strategyFallback}
                  </span>
                </div>
                <div className="tbl-cell right">
                  <button
                    className={`sw ${r.enabled ? 'on' : ''}`}
                    onClick={() => void toggleRule(r.id, r.enabled)}
                    aria-label={td(r.name)}
                  />
                </div>
              </div>
            ))}
          </div>
        </div>

        <div className="card inline-tbl-card">
          <div className="card-kicker" style={{ padding: '12px 14px 8px' }}>{av.eventsTitle}</div>
          {data.events.length === 0 ? (
            <div style={{ padding: 24, textAlign: 'center', color: 'var(--w-text-3)', fontSize: 12 }}>
              {av.eventsEmpty}
            </div>
          ) : (
            <>
              <div className="tbl-head tbl-grid-events">
                <div className="tbl-hcell">{av.colTime}</div>
                <div className="tbl-hcell">{av.colEvent}</div>
                <div className="tbl-hcell right">{av.colChannel}</div>
              </div>
              <div className="tbl-body inline-body tnum">
                {data.events.map((ev) => (
                  <div className="tbl-row tbl-grid-events" key={ev.id}>
                    <div className="tbl-cell" style={{ color: 'var(--w-text-3)', whiteSpace: 'nowrap' }}>
                      {formatLocalTime(ev.ts, t.langTag)}
                    </div>
                    <div className="tbl-cell ellip" title={td(ev.title)}>
                      <strong>{td(ev.title)}</strong>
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
