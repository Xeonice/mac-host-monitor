import React, { useEffect, useState } from 'react';
import { api } from '../api';
import { useI18n } from '../i18n';
import type { NodeOnboardingInfo } from '../types';

interface NodeWizardModalProps {
  onClose: () => void;
  onToast: (msg: string) => void;
}

type GuideTab = 'linux' | 'macos' | 'labels' | 'dropin';

export const NodeWizardModal: React.FC<NodeWizardModalProps> = ({ onClose, onToast }) => {
  const { t } = useI18n();
  const wz = t.wizard;

  const [tab, setTab] = useState<GuideTab>('linux');
  const [info, setInfo] = useState<NodeOnboardingInfo | null>(null);
  const [copiedKey, setCopiedKey] = useState('');

  useEffect(() => {
    void api.getNodeOnboarding().then(setInfo).catch(() => {});
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [onClose]);

  const copy = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      onToast(wz.toastCopied);
      setTimeout(() => setCopiedKey((c) => (c === key ? '' : c)), 1800);
    } catch {
      onToast(wz.toastCopyFailed);
    }
  };

  const pubKey = info?.beszelPublicKey || '<YOUR_BESZEL_PUBLIC_KEY>';
  const hubIp = info?.hubIp || '<HUB_TAILSCALE_OR_LAN_IP>';
  const vlUri =
    info?.victorialogsEndpoint ||
    `http://${hubIp}:9428/insert/jsonline?_stream_fields=host,source_type,service&_msg_field=message&_time_field=timestamp`;

  const linuxCompose = `services:
  beszel-agent:
    image: henrygd/beszel-agent:latest
    container_name: beszel-agent
    restart: unless-stopped
    network_mode: host
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock:ro
    environment:
      LISTEN: 45876
      KEY: "${pubKey}"`;

  const remoteVector = `# Remote node lightweight log forwarder (vector.yaml)
sources:
  docker_logs:
    type: docker_logs
    auto_partial_merge: true

transforms:
  tag:
    type: remap
    inputs: [docker_logs]
    source: |
      .host = get_hostname!()
      .source_type = "docker"
      .service = replace(string!(.container_name), r'^/', "")
      .level = "info"

sinks:
  victorialogs:
    type: http
    inputs: [tag]
    uri: "${vlUri}"
    compression: gzip
    encoding: { codec: json }
    framing: { method: newline_delimited }`;

  const macInstall = `# Install lightweight agent on another Mac (hardware telemetry + log forwarding)
brew install beszel-agent macmon vectordotdev/brew/vector

# Start beszel-agent, then add <MAC_IP>:45876 in Beszel Hub (127.0.0.1:8090)
KEY="${pubKey}" LISTEN="0.0.0.0:45876" GPU_COLLECTOR=macmon beszel-agent`;

  const dockerLabels = `# 1) Docker Compose — add monitor.enable=true for zero-config auto-discovery
services:
  my-api:
    image: my-org/my-api:latest
    labels:
      monitor.enable: "true"
      monitor.name: "My API"
      monitor.group: "host"                 # host | k8s | monitor
      monitor.http: "http://127.0.0.1:8080/health"
      monitor.tcp: "127.0.0.1:8080"         # optional extra TCP probe
      monitor.log_service: "my-api"

# 2) Kubernetes Pod Annotation — same zero-config auto-discovery
metadata:
  annotations:
    monitor.enable: "true"
    monitor.name: "Order Service"
    monitor.http: "http://127.0.0.1:3100/healthz"
    monitor.log_service: "default/order-service"`;

  const dropinSample = `# 1) Service Drop-in: ~/.config/macmini-monitor/services.d/my-app.yaml (30s hot-reload)
id: my-app
name: My App
host: local
group: host
log_service: my-app
checks:
  - type: http
    url: http://127.0.0.1:8080/health
    severity: critical
    assert_json:
      - { path: status, equals: ok }
  - type: tcp
    host: 127.0.0.1
    port: 5432
    label: "Postgres :5432"
    severity: warn

# 2) Host log convention: write or symlink into ~/logs/<service-name>/*.log
mkdir -p ~/logs/my-app
ln -sf /path/to/my-app.log ~/logs/my-app/app.log`;

  const renderCode = (key: string, title: string, code: string) => (
    <div className="code-box" key={key}>
      <div className="code-box-head">
        <span>{title}</span>
        <button type="button" className="btn link" onClick={() => void copy(key, code)}>
          {copiedKey === key ? wz.copied : wz.copy}
        </button>
      </div>
      <pre className="mono">{code}</pre>
    </div>
  );

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal-sheet wide" role="dialog" aria-modal="true" aria-label={wz.title}>
        <div className="modal-head">
          <div>
            <div className="modal-title">{wz.title}</div>
            <div className="modal-sub tnum">{wz.sub(info?.localHostName || '…', hubIp)}</div>
          </div>
          <button type="button" className="modal-close" onClick={onClose} aria-label={t.serviceModal.close}>
            ×
          </button>
        </div>

        <div className="modal-toolbar">
          <div className="seg sm">
            {(
              [
                ['linux', wz.tabLinux],
                ['macos', wz.tabMac],
                ['labels', wz.tabLabels],
                ['dropin', wz.tabDropin],
              ] as const
            ).map(([k, lbl]) => (
              <button key={k} className={tab === k ? 'active' : ''} onClick={() => setTab(k)}>
                {lbl}
              </button>
            ))}
          </div>
        </div>

        <div className="modal-body" style={{ paddingTop: 10 }}>
          {tab === 'linux' && (
            <>
              <div className="guide-tip">{wz.linuxTip}</div>
              {renderCode('linux-agent', wz.linuxAgentTitle, linuxCompose)}
              {renderCode('linux-vector', wz.linuxVectorTitle, remoteVector)}
            </>
          )}

          {tab === 'macos' && (
            <>
              <div className="guide-tip">{wz.macTip}</div>
              {renderCode('mac-agent', wz.macAgentTitle, macInstall)}
              {renderCode('mac-vector', wz.macVectorTitle, remoteVector)}
            </>
          )}

          {tab === 'labels' && (
            <>
              <div className="guide-tip">{wz.labelsTip}</div>
              {renderCode('auto-labels', wz.labelsCodeTitle, dockerLabels)}
            </>
          )}

          {tab === 'dropin' && (
            <>
              <div className="guide-tip">
                {wz.dropinTip(info?.servicesDDir || '~/.config/macmini-monitor/services.d')}
              </div>
              {renderCode('dropin-yaml', wz.dropinCodeTitle, dropinSample)}
            </>
          )}
        </div>
      </div>
    </div>
  );
};
