import React, { useEffect, useState } from 'react';
import { api } from '../api';
import type { NodeOnboardingInfo } from '../types';

interface NodeWizardModalProps {
  onClose: () => void;
  onToast: (msg: string) => void;
}

type GuideTab = 'linux' | 'macos' | 'labels' | 'dropin';

export const NodeWizardModal: React.FC<NodeWizardModalProps> = ({ onClose, onToast }) => {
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
      onToast('已复制到剪贴板');
      setTimeout(() => setCopiedKey((c) => (c === key ? '' : c)), 1800);
    } catch {
      onToast('复制失败，请手动选中复制');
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

  const remoteVector = `# 远端节点轻量日志推送配置 (vector.yaml)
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

  const macInstall = `# 在另一台 Mac 上仅部署采集 Agent（硬件遥测 + 日志推送）
brew install beszel-agent macmon vectordotdev/brew/vector

# 启动 beszel-agent（填入下方监控中心公钥，随后在本机 Beszel 127.0.0.1:8090 添加该 Mac 的 IP:45876）
KEY="${pubKey}" LISTEN="0.0.0.0:45876" GPU_COLLECTOR=macmon beszel-agent`;

  const dockerLabels = `# 1) Docker Compose — 添加 monitor.enable=true 即可零配置自动发现并探活
services:
  my-api:
    image: my-org/my-api:latest
    labels:
      monitor.enable: "true"
      monitor.name: "My API"
      monitor.group: "host"                 # host | k8s | monitor
      monitor.http: "http://127.0.0.1:8080/health"
      monitor.tcp: "127.0.0.1:8080"         # 可选：补充端口检查
      monitor.log_service: "my-api"

# 2) Kubernetes Pod Annotation — 同样零配置自动纳管
metadata:
  annotations:
    monitor.enable: "true"
    monitor.name: "Order Service"
    monitor.http: "http://127.0.0.1:3100/healthz"
    monitor.log_service: "default/order-service"`;

  const dropinSample = `# 1) 服务探活 Drop-in：放到 ~/.config/macmini-monitor/services.d/my-app.yaml（30s 热加载）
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

# 2) 宿主机日志零配置约定：把日志写进（或软链进）~/logs/<服务名>/*.log
mkdir -p ~/logs/my-app
ln -sf /path/to/my-app.log ~/logs/my-app/app.log
# Vector 自动识别目录名 -> service="my-app"，无需修改任何配置！`;

  const renderCode = (key: string, title: string, code: string) => (
    <div className="code-box" key={key}>
      <div className="code-box-head">
        <span>{title}</span>
        <button type="button" className="btn link" onClick={() => void copy(key, code)}>
          {copiedKey === key ? '已复制 ✓' : '复制'}
        </button>
      </div>
      <pre className="mono">{code}</pre>
    </div>
  );

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal-sheet wide" role="dialog" aria-modal="true" aria-label="接入新主机与应用">
        <div className="modal-head">
          <div>
            <div className="modal-title">接入新主机与零配置应用</div>
            <div className="modal-sub tnum">
              当前中心节点：{info?.localHostName || '…'} · 推荐回连地址：{hubIp}
            </div>
          </div>
          <button type="button" className="modal-close" onClick={onClose} aria-label="关闭">
            ×
          </button>
        </div>

        <div className="modal-toolbar">
          <div className="seg sm">
            {(
              [
                ['linux', 'Linux / NAS 节点'],
                ['macos', '其他 Mac 节点'],
                ['labels', '容器自动发现标签'],
                ['dropin', '宿主机 Drop-in 与日志'],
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
              <div className="guide-tip">
                1. 在目标 Linux / 群晖 NAS 上部署下方 <code>beszel-agent</code> 容器；2. 在本机 Beszel（
                <code>127.0.0.1:8090</code>）点击 <b>Add System</b> 填入目标机 IP 与端口 <code>45876</code>
                ，左侧「已纳管主机」会自动出现新节点。
              </div>
              {renderCode('linux-agent', 'docker-compose.yml（硬件与容器采集 Agent）', linuxCompose)}
              {renderCode('linux-vector', '可选：跨机日志推送到本机 VictoriaLogs（vector.yaml）', remoteVector)}
            </>
          )}

          {tab === 'macos' && (
            <>
              <div className="guide-tip">
                若只需把另一台 Mac 纳管进当前监控台，仅安装轻量 Agent 即可；若要在另一台 Mac 独立部署整套面板，直接克隆仓库执行{' '}
                <code>./scripts/manage.sh install</code>。
              </div>
              {renderCode('mac-agent', '在目标 Mac 上启动 beszel-agent', macInstall)}
              {renderCode('mac-vector', '可选：将目标 Mac 日志汇总到当前监控中心', remoteVector)}
            </>
          )}

          {tab === 'labels' && (
            <>
              <div className="guide-tip">
                本监控台每 30 秒自动扫描 Docker 容器标签与 Kubernetes Pod 注解：凡声明{' '}
                <code>monitor.enable=true</code> 的容器/Pod 会自动出现在「服务状态」并开始探活，销毁自动下线。
              </div>
              {renderCode('auto-labels', 'Docker Compose Labels / Kubernetes Pod Annotations', dockerLabels)}
            </>
          )}

          {tab === 'dropin' && (
            <>
              <div className="guide-tip">
                每个宿主机应用可独立放置一份探活文件到 <code>{info?.servicesDDir || '~/.config/macmini-monitor/services.d'}</code>
                ，并把日志软链至 <code>~/logs/&lt;服务名&gt;/*.log</code>，彻底与主配置解耦。
              </div>
              {renderCode('dropin-yaml', 'services.d Drop-in 声明 + 日志目录约定', dropinSample)}
            </>
          )}
        </div>
      </div>
    </div>
  );
};
