import type { Locale } from './messages';

/** Translate well-known built-in backend phrases/rule names when viewing in EN or JA. */
export function translateDynamic(text: string, locale: Locale): string {
  if (!text || locale === 'zh') return text;
  const exactMap: Record<string, { en: string; ja: string }> = {
    'CPU 持续高负载': { en: 'Sustained High CPU Load', ja: 'CPU 高負荷継続' },
    '统一内存高占用': { en: 'High Unified Memory Usage', ja: 'ユニファイドメモリ高使用率' },
    '内存压力过高': { en: 'High Memory Pressure', ja: 'メモリ圧迫度上昇' },
    '芯片 / GPU 高温': { en: 'High SoC / GPU Temp', ja: 'チップ / GPU 高温' },
    'SoC / GPU 温度过高': { en: 'High SoC / GPU Temp', ja: 'SoC / GPU 高温' },
    '磁盘空间不足': { en: 'Low Disk Space', ja: 'ディスク空き容量低下' },
    '系统盘空间告警': { en: 'Disk Usage High', ja: 'ディスク容量逼迫' },
    '核心业务服务中断': { en: 'Core Service Down', ja: '主要サービス障害' },
    'Hermes Telegram 通道健康': { en: 'Hermes Telegram Channel Health', ja: 'Hermes Telegram 経路正常性' },
    'Hermes 网关失联 (强制直发)': { en: 'Gateway Disconnected (Direct)', ja: 'ゲートウェイ断絶（直送信）' },
    '采集与日志底座正常': { en: 'Telemetry & log stack healthy', ja: '監視・ログ基盤正常' },
    '监控底座组件异常': { en: 'Monitoring stack degraded', ja: '監視基盤コンポーネント異常' },
    '全部 Pod Ready': { en: 'All Pods Ready', ja: '全 Pod Ready' },
    'Tailnet 组网模式': { en: 'Tailnet Mesh Mode', ja: 'Tailnet メッシュ接続' },
    'CF Tunnel 在线': { en: 'CF Tunnel Online', ja: 'CF Tunnel オンライン' },
    'CF Tunnel 离线': { en: 'CF Tunnel Offline', ja: 'CF Tunnel オフライン' },
    'Vector 运行中': { en: 'Vector Running', ja: 'Vector 稼働中' },
    'Vector 离线': { en: 'Vector Offline', ja: 'Vector 停止中' },
    'TCP 不可达': { en: 'TCP Unreachable', ja: 'TCP 到達不可' },
    'HTTP 探测失败': { en: 'HTTP Probe Failed', ja: 'HTTP 検証失敗' },
    'Pod 未就绪': { en: 'Pod Not Ready', ja: 'Pod 未準備' },
    '存在未就绪 Pod': { en: 'Unready Pod Detected', ja: '未準備の Pod あり' },
    '正常': { en: 'Healthy', ja: '正常' },
    '子节点离线告警': { en: 'Sub-Node Offline Alert', ja: '子ノードオフライン警告' },
    'Node Agent 运行中': { en: 'Node Agent Running', ja: 'Node Agent 稼働中' },
    'Node Agent 离线': { en: 'Node Agent Offline', ja: 'Node Agent オフライン' },
    'Hub 网关在线': { en: 'Hub Gateway Online', ja: 'Hub ゲートウェイ接続済み' },
    'Hub 网关不可达': { en: 'Hub Gateway Unreachable', ja: 'Hub ゲートウェイ到達不可' },
    'Vector 转发中': { en: 'Vector Forwarding', ja: 'Vector 転送中' },
    'Vector 停止': { en: 'Vector Stopped', ja: 'Vector 停止中' },
    'Vector 未安装': { en: 'Vector Not Installed', ja: 'Vector 未導入' },
    '节点网关离线': { en: 'Node Gateway Offline', ja: 'ノードゲートウェイ停止' },
    '子节点采集与转发正常': { en: 'Sub-node telemetry & log forwarding healthy', ja: '子ノード監視・ログ転送正常' },
    '子节点运行中（未启用日志转发）': { en: 'Sub-node running (log forwarding disabled)', ja: '子ノード稼働中（ログ転送無効）' },
    '子节点底座组件异常': { en: 'Sub-node stack degraded', ja: '子ノード基盤コンポーネント異常' },
  };
  if (exactMap[text]) return exactMap[text][locale];

  let out = text;
  if (locale === 'en') {
    out = out
      .replace(/^核心服务存活\s*\((\d+)\s*项\)$/, 'Core Services Alive ($1)')
      .replace(/^核心服务存活$/, 'Core Services Alive')
      .replace(/^已恢复[：:]\s*/, 'Recovered: ')
      .replace(/^节点已恢复上线[：:]\s*/, 'Node Back Online: ')
      .replace(/^子节点离线[：:]\s*/, 'Sub-Node Offline: ')
      .replace(/^服务异常[：:]\s*/, 'Service Down: ')
      .replace(/^服务降级[：:]\s*/, 'Service Degraded: ')
      .replace(/(\d+)\s*模型就绪/g, '$1 models ready')
      .replace(/^正常\s*\((\d+\s*ms)\)$/, 'Healthy ($1)')
      .replace(/^TCP 连通\s*\((\d+\s*ms)\)$/, 'TCP OK ($1)')
      .replace(/^节点网关 :(\d+)$/, 'Node Gateway :$1')
      .replace(/进程\s+(.+?)\s*\(PID\s+(\d+)\)\s*·\s*监听\s+(.+)/, 'Process $1 (PID $2) · Listen $3')
      .replace(/LaunchAgent · 运行中 \(PID (\d+)\)/, 'LaunchAgent · Running (PID $1)')
      .replace(/LaunchAgent · 已安装（当前未常驻）/, 'LaunchAgent · Installed (idle)');
  } else if (locale === 'ja') {
    out = out
      .replace(/^核心服务存活\s*\((\d+)\s*项\)$/, '主要サービス生存 ($1 件)')
      .replace(/^核心服务存活$/, '主要サービス生存')
      .replace(/^已恢复[：:]\s*/, '復旧：')
      .replace(/^节点已恢复上线[：:]\s*/, 'ノード復旧：')
      .replace(/^子节点离线[：:]\s*/, '子ノードオフライン：')
      .replace(/^服务异常[：:]\s*/, 'サービス障害：')
      .replace(/^服务降级[：:]\s*/, 'サービス劣化：')
      .replace(/(\d+)\s*模型就绪/g, '$1 モデル待機中')
      .replace(/^TCP 连通\s*\((\d+\s*ms)\)$/, 'TCP 疎通 ($1)')
      .replace(/^节点网关 :(\d+)$/, 'ノード GW :$1')
      .replace(/进程\s+(.+?)\s*\(PID\s+(\d+)\)\s*·\s*监听\s+(.+)/, 'プロセス $1 (PID $2) · 待受 $3')
      .replace(/LaunchAgent · 运行中 \(PID (\d+)\)/, 'LaunchAgent · 稼働中 (PID $1)')
      .replace(/LaunchAgent · 已安装（当前未常驻）/, 'LaunchAgent · 導入済み（非常駐）');
  }
  return out;
}
