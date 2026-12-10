#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
UID_NUM="$(id -u)"

CONFIG_DIR="$HOME/.config/macmini-monitor"
DATA_ROOT="$HOME/.local/share/macmini-monitor"
APP_RUNTIME_DIR="$DATA_ROOT/app"
LOG_DIR="$HOME/Library/Logs/macmini-monitor"
LAUNCH_AGENTS_DIR="$HOME/Library/LaunchAgents"

# 底层组件默认仅绑定本机回环；对外统一经 macmini-monitor (:8095) + Tailscale Serve (443) 暴露
BESZEL_HTTP="${BESZEL_HTTP:-127.0.0.1:8090}"
VICTORIALOGS_HTTP="${VICTORIALOGS_HTTP:-127.0.0.1:9428}"
VICTORIALOGS_RETENTION="${VICTORIALOGS_RETENTION:-14d}"
VICTORIALOGS_MAX_DISK="${VICTORIALOGS_MAX_DISK:-10GiB}"
WEB_HOST="${WEB_HOST:-127.0.0.1}"
WEB_PORT="${WEB_PORT:-8095}"
NODE_BIN="${NODE_BIN:-/opt/homebrew/bin/node}"

LABELS=(
  "local.monitor.beszel-hub"
  "local.monitor.victorialogs"
  "local.monitor.beszel-agent"
  "local.monitor.vector"
  "local.monitor.web"
  "local.monitor.watchdog"
)
CLOUDFLARED_LABEL="local.monitor.cloudflared"

require_bins() {
  local missing=()
  for bin in /opt/homebrew/bin/beszel /opt/homebrew/bin/beszel-agent /opt/homebrew/bin/macmon /opt/homebrew/bin/victoria-logs /opt/homebrew/bin/vector "$NODE_BIN"; do
    if [[ ! -x "$bin" ]]; then
      missing+=("$bin")
    fi
  done
  if (( ${#missing[@]} > 0 )); then
    echo "缺少必要二进制文件：" >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
  fi
}

ensure_dirs() {
  mkdir -p \
    "$CONFIG_DIR" \
    "$DATA_ROOT/beszel" \
    "$DATA_ROOT/beszel-agent" \
    "$DATA_ROOT/victorialogs" \
    "$DATA_ROOT/vector" \
    "$APP_RUNTIME_DIR" \
    "$LOG_DIR" \
    "$LAUNCH_AGENTS_DIR" \
    "$HOME/logs"
}

write_plists() {
  cat > "$LAUNCH_AGENTS_DIR/local.monitor.beszel-hub.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.beszel-hub</string>
  <key>ProgramArguments</key>
  <array>
    <string>/opt/homebrew/bin/beszel</string>
    <string>serve</string>
    <string>--http=${BESZEL_HTTP}</string>
    <string>--dir=${DATA_ROOT}/beszel</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>${LOG_DIR}/beszel-hub.log</string>
  <key>StandardErrorPath</key>
  <string>${LOG_DIR}/beszel-hub.log</string>
</dict>
</plist>
EOF

  cat > "$LAUNCH_AGENTS_DIR/local.monitor.victorialogs.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.victorialogs</string>
  <key>ProgramArguments</key>
  <array>
    <string>/opt/homebrew/bin/victoria-logs</string>
    <string>-httpListenAddr=${VICTORIALOGS_HTTP}</string>
    <string>-storageDataPath=${DATA_ROOT}/victorialogs</string>
    <string>-retentionPeriod=${VICTORIALOGS_RETENTION}</string>
    <string>-retention.maxDiskSpaceUsageBytes=${VICTORIALOGS_MAX_DISK}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>${LOG_DIR}/victorialogs.log</string>
  <key>StandardErrorPath</key>
  <string>${LOG_DIR}/victorialogs.err.log</string>
</dict>
</plist>
EOF

  cat > "$LAUNCH_AGENTS_DIR/local.monitor.beszel-agent.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.beszel-agent</string>
  <key>ProgramArguments</key>
  <array>
    <string>${CONFIG_DIR}/run-beszel-agent.sh</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>${LOG_DIR}/beszel-agent.log</string>
  <key>StandardErrorPath</key>
  <string>${LOG_DIR}/beszel-agent.log</string>
</dict>
</plist>
EOF

  cat > "$LAUNCH_AGENTS_DIR/local.monitor.vector.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.vector</string>
  <key>ProgramArguments</key>
  <array>
    <string>/opt/homebrew/bin/vector</string>
    <string>--config-yaml</string>
    <string>${CONFIG_DIR}/vector.yaml</string>
    <string>--watch-config</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>${LOG_DIR}/vector.log</string>
  <key>StandardErrorPath</key>
  <string>${LOG_DIR}/vector.err.log</string>
</dict>
</plist>
EOF

  cat > "$LAUNCH_AGENTS_DIR/local.monitor.web.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.web</string>
  <key>ProgramArguments</key>
  <array>
    <string>${NODE_BIN}</string>
    <string>${APP_RUNTIME_DIR}/server.mjs</string>
  </array>
  <key>WorkingDirectory</key>
  <string>${APP_RUNTIME_DIR}</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>HOST</key>
    <string>${WEB_HOST}</string>
    <key>PORT</key>
    <string>${WEB_PORT}</string>
    <key>SERVICES_CONFIG</key>
    <string>${CONFIG_DIR}/services.yaml</string>
    <key>MONITOR_DATA_DIR</key>
    <string>${DATA_ROOT}</string>
    <key>BESZEL_DB_PATH</key>
    <string>${DATA_ROOT}/beszel/data.db</string>
    <key>PATH</key>
    <string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>${LOG_DIR}/web.log</string>
  <key>StandardErrorPath</key>
  <string>${LOG_DIR}/web.log</string>
</dict>
</plist>
EOF

  cat > "$LAUNCH_AGENTS_DIR/local.monitor.watchdog.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.watchdog</string>
  <key>ProgramArguments</key>
  <array>
    <string>${CONFIG_DIR}/watchdog-self.sh</string>
  </array>
  <key>StartInterval</key>
  <integer>120</integer>
  <key>RunAtLoad</key>
  <true/>
  <key>StandardOutPath</key>
  <string>${LOG_DIR}/watchdog.log</string>
  <key>StandardErrorPath</key>
  <string>${LOG_DIR}/watchdog.log</string>
</dict>
</plist>
EOF

  cat > "$LAUNCH_AGENTS_DIR/${CLOUDFLARED_LABEL}.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${CLOUDFLARED_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>${CONFIG_DIR}/run-cloudflared.sh</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>${LOG_DIR}/cloudflared.log</string>
  <key>StandardErrorPath</key>
  <string>${LOG_DIR}/cloudflared.log</string>
</dict>
</plist>
EOF
}

render_home_template() {
  local src="$1"
  local dst="$2"
  python3 - "$src" "$dst" "$HOME" <<'PY'
import sys
src, dst, home = sys.argv[1], sys.argv[2], sys.argv[3]
with open(src, "r", encoding="utf-8") as f:
    content = f.read()
content = content.replace("${HOME}", home)
with open(dst, "w", encoding="utf-8") as f:
    f.write(content)
PY
}

has_cloudflared_token() {
  [[ -f "$CONFIG_DIR/cloudflared.env" ]] && grep -qE '^TUNNEL_TOKEN=.+' "$CONFIG_DIR/cloudflared.env"
}

bootout_label() {
  local label="$1"
  launchctl bootout "gui/${UID_NUM}/${label}" >/dev/null 2>&1 || true
  for _ in $(seq 1 25); do
    if ! launchctl print "gui/${UID_NUM}/${label}" >/dev/null 2>&1; then
      break
    fi
    sleep 0.2
  done
}

bootstrap_label() {
  local label="$1"
  local plist="$LAUNCH_AGENTS_DIR/${label}.plist"
  bootout_label "$label"
  launchctl bootstrap "gui/${UID_NUM}" "$plist"
  launchctl kickstart -k "gui/${UID_NUM}/${label}" >/dev/null 2>&1 || true
}

sync_beszel_key() {
  local force="${1:-false}"
  local pub_file="$DATA_ROOT/beszel/id_ed25519.pub"
  local priv_file="$DATA_ROOT/beszel/id_ed25519"
  local env_file="$CONFIG_DIR/beszel-agent.env"

  local pub_key=""
  if [[ -f "$pub_file" ]]; then
    pub_key="$(tr -d '\r\n' < "$pub_file")"
  elif [[ -f "$priv_file" ]]; then
    pub_key="$(ssh-keygen -y -f "$priv_file" 2>/dev/null | tr -d '\r\n' || true)"
  fi
  [[ -z "$pub_key" ]] && return 1

  local current_key=""
  if [[ -f "$env_file" ]]; then
    current_key="$(grep -E '^KEY=' "$env_file" | head -n 1 | cut -d'=' -f2- || true)"
  fi

  if [[ "$force" == "true" || -z "$current_key" ]]; then
    python3 - "$env_file" "$pub_key" <<'PY'
import sys
path, key = sys.argv[1], sys.argv[2]
with open(path, "r", encoding="utf-8") as f:
    lines = f.readlines()
out, replaced = [], False
for line in lines:
    if line.startswith("KEY=") and not replaced:
        out.append(f'KEY="{key}"\n')
        replaced = True
    else:
        out.append(line)
if not replaced:
    out.insert(0, f'KEY="{key}"\n')
with open(path, "w", encoding="utf-8") as f:
    f.writelines(out)
PY
    chmod 600 "$env_file"
    echo "[OK] 已同步 Beszel Hub SSH 公钥"
    return 0
  fi
  return 0
}

build_and_stage_app() {
  echo ">>> 构建一体化监控前端与服务端..."
  (cd "$REPO_DIR/app" && pnpm run build)
  rm -rf "$APP_RUNTIME_DIR/web"
  cp "$REPO_DIR/app/dist/server.mjs" "$APP_RUNTIME_DIR/server.mjs"
  cp -R "$REPO_DIR/app/dist/web" "$APP_RUNTIME_DIR/web"
  echo "[OK] 已同步运行产物到 $APP_RUNTIME_DIR"
}

find_tailscale() {
  for p in "$(command -v tailscale 2>/dev/null || true)" /opt/homebrew/bin/tailscale /Applications/Tailscale.app/Contents/MacOS/Tailscale; do
    if [[ -n "$p" && -x "$p" ]]; then
      echo "$p"
      return 0
    fi
  done
  echo "未找到 Tailscale CLI" >&2
  return 1
}

cmd_tailscale_on() {
  local ts
  ts="$(find_tailscale)"
  # 收敛到唯一 443 入口，撤销之前独立的 8443 端口
  "$ts" serve --https=8443 off >/dev/null 2>&1 || true
  "$ts" serve --bg --https=443 --yes "http://127.0.0.1:${WEB_PORT}"
  "$ts" serve status
}

cmd_tailscale_off() {
  local ts
  ts="$(find_tailscale)"
  "$ts" serve --https=443 off >/dev/null 2>&1 || true
  "$ts" serve --https=8443 off >/dev/null 2>&1 || true
  "$ts" serve status || true
}

cmd_tunnel_on() {
  if [[ ! -x /opt/homebrew/bin/cloudflared ]]; then
    echo "未找到 /opt/homebrew/bin/cloudflared，请先执行 brew install cloudflared" >&2
    exit 1
  fi
  if ! has_cloudflared_token; then
    echo "缺少有效 $CONFIG_DIR/cloudflared.env（请填入 TUNNEL_TOKEN 并 chmod 600）" >&2
    exit 1
  fi
  ensure_dirs
  cp "$REPO_DIR/scripts/run-cloudflared.sh" "$CONFIG_DIR/run-cloudflared.sh"
  chmod 700 "$CONFIG_DIR/run-cloudflared.sh"
  write_plists
  bootstrap_label "$CLOUDFLARED_LABEL"
  sleep 2
  cmd_status
}

cmd_tunnel_off() {
  bootout_label "$CLOUDFLARED_LABEL"
  echo "已停止 Cloudflare Tunnel ($CLOUDFLARED_LABEL)。"
}

cmd_install() {
  require_bins
  ensure_dirs

  render_home_template "$REPO_DIR/config/vector.yaml" "$CONFIG_DIR/vector.yaml"
  echo ">>> 校验 Vector 配置..."
  /opt/homebrew/bin/vector validate --no-environment --config-yaml "$CONFIG_DIR/vector.yaml"

  build_and_stage_app

  cp "$REPO_DIR/config/services.yaml" "$CONFIG_DIR/services.yaml"
  cp "$REPO_DIR/scripts/run-beszel-agent.sh" "$CONFIG_DIR/run-beszel-agent.sh"
  cp "$REPO_DIR/scripts/watchdog-self.sh" "$CONFIG_DIR/watchdog-self.sh"
  cp "$REPO_DIR/scripts/run-cloudflared.sh" "$CONFIG_DIR/run-cloudflared.sh"
  chmod 700 "$CONFIG_DIR/run-beszel-agent.sh" "$CONFIG_DIR/watchdog-self.sh" "$CONFIG_DIR/run-cloudflared.sh"

  if [[ ! -f "$CONFIG_DIR/beszel-agent.env" ]]; then
    render_home_template "$REPO_DIR/config/beszel-agent.env.example" "$CONFIG_DIR/beszel-agent.env"
    chmod 600 "$CONFIG_DIR/beszel-agent.env"
  fi

  echo ">>> 生成 LaunchAgents..."
  write_plists

  echo ">>> 启动底层底座 (Beszel Hub + VictoriaLogs)..."
  bootstrap_label "local.monitor.beszel-hub"
  bootstrap_label "local.monitor.victorialogs"

  for _ in $(seq 1 20); do
    if [[ -f "$DATA_ROOT/beszel/id_ed25519" || -f "$DATA_ROOT/beszel/id_ed25519.pub" ]]; then
      sync_beszel_key "false" || true
      break
    fi
    sleep 0.5
  done

  echo ">>> 启动采集器、一体化监控台与自监控看门狗..."
  bootstrap_label "local.monitor.beszel-agent"
  bootstrap_label "local.monitor.vector"
  bootstrap_label "local.monitor.web"
  bootstrap_label "local.monitor.watchdog"

  if has_cloudflared_token && [[ -x /opt/homebrew/bin/cloudflared ]]; then
    echo ">>> 启动 Cloudflare Tunnel (Zero Trust 公网入口)..."
    bootstrap_label "$CLOUDFLARED_LABEL"
  elif find_tailscale >/dev/null 2>&1; then
    echo ">>> 同步 Tailscale 唯一 HTTPS 入口 (443 -> 127.0.0.1:${WEB_PORT})..."
    cmd_tailscale_on >/dev/null
  fi

  sleep 2
  cmd_status
}

cmd_start() {
  for label in "${LABELS[@]}"; do
    bootstrap_label "$label"
  done
  if has_cloudflared_token && [[ -x /opt/homebrew/bin/cloudflared ]]; then
    bootstrap_label "$CLOUDFLARED_LABEL"
  fi
  sleep 1
  cmd_status
}

cmd_stop() {
  for label in "${LABELS[@]}" "$CLOUDFLARED_LABEL"; do
    bootout_label "$label"
  done
  echo "已停止全部监控与日志服务。"
}

cmd_status() {
  echo "================ 服务运行状态 ================"
  for label in "${LABELS[@]}"; do
    local pid
    pid="$(launchctl list | awk -v l="$label" '$3 == l {print $1}')"
    if [[ -n "$pid" && "$pid" != "-" ]]; then
      printf "  [RUNNING] %-30s (PID: %s)\n" "$label" "$pid"
    elif [[ "$label" == "local.monitor.watchdog" ]] && launchctl print "gui/${UID_NUM}/${label}" >/dev/null 2>&1; then
      printf "  [ACTIVE]  %-30s (每 120s 定时巡检)\n" "$label"
    else
      printf "  [STOPPED] %-30s\n" "$label"
    fi
  done
  local cf_pid
  cf_pid="$(launchctl list | awk -v l="$CLOUDFLARED_LABEL" '$3 == l {print $1}')"
  if [[ -n "$cf_pid" && "$cf_pid" != "-" ]]; then
    printf "  [RUNNING] %-30s (PID: %s)\n" "$CLOUDFLARED_LABEL" "$cf_pid"
  elif has_cloudflared_token; then
    printf "  [STOPPED] %-30s\n" "$CLOUDFLARED_LABEL"
  fi

  echo "================ HTTP 健康检查 ================"
  if curl -fsS "http://127.0.0.1:${WEB_PORT}/api/health" >/dev/null 2>&1; then
    echo "  [OK] 一体化监控台   -> http://127.0.0.1:${WEB_PORT} (唯一主入口)"
  else
    echo "  [ERR] 一体化监控台未响应 (http://127.0.0.1:${WEB_PORT})"
  fi

  if curl -fsS http://127.0.0.1:8090/api/health >/dev/null 2>&1; then
    echo "  [OK] Beszel 底座    -> 127.0.0.1:8090 (多机硬件历史存储)"
  else
    echo "  [ERR] Beszel 底座未响应"
  fi

  if curl -fsS http://127.0.0.1:9428/health >/dev/null 2>&1; then
    echo "  [OK] VictoriaLogs   -> 127.0.0.1:9428 (同域 /select/vmui/)"
  else
    echo "  [ERR] VictoriaLogs 未响应"
  fi

  if curl -fsS http://127.0.0.1:8642/health/detailed >/dev/null 2>&1; then
    echo "  [OK] Hermes 健康探针 -> 127.0.0.1:8642/health/detailed"
  fi

  if curl -fsS http://127.0.0.1:8644/health >/dev/null 2>&1; then
    echo "  [OK] Hermes Webhook -> 127.0.0.1:8644/webhooks/beszel-alert"
  fi

  local ts_bin
  if ts_bin="$(find_tailscale 2>/dev/null)"; then
    local ts_serve
    ts_serve="$("$ts_bin" serve status 2>/dev/null || true)"
    if [[ -n "$ts_serve" && "$ts_serve" != "No serve config" ]]; then
      echo "================ Tailscale Serve ================"
      echo "$ts_serve" | sed 's/^/  /'
    fi
  fi
}

cmd_logs() {
  local svc="${1:-all}"
  case "$svc" in
    web)                  tail -n 60 -f "$LOG_DIR/web.log" ;;
    beszel-hub|hub)       tail -n 60 -f "$LOG_DIR/beszel-hub.log" ;;
    beszel-agent|agent)   tail -n 60 -f "$LOG_DIR/beszel-agent.log" ;;
    victorialogs|vl|logs) tail -n 60 -f "$LOG_DIR/victorialogs.log" "$LOG_DIR/victorialogs.err.log" ;;
    vector)               tail -n 60 -f "$LOG_DIR/vector.log" "$LOG_DIR/vector.err.log" ;;
    watchdog)             tail -n 60 -f "$LOG_DIR/watchdog.log" ;;
    cloudflared|tunnel)   tail -n 60 -f "$LOG_DIR/cloudflared.log" ;;
    all)                  tail -n 25 "$LOG_DIR"/*.log ;;
    *)
      echo "可选服务名：web | beszel-hub | beszel-agent | victorialogs | vector | watchdog | cloudflared | all" >&2
      exit 1
      ;;
  esac
}

cmd_uninstall() {
  cmd_stop
  for label in "${LABELS[@]}" "$CLOUDFLARED_LABEL"; do
    rm -f "$LAUNCH_AGENTS_DIR/${label}.plist"
  done
  echo "已卸载全部 LaunchAgents（历史数据 $DATA_ROOT 与配置 $CONFIG_DIR 已保留）。"
}

usage() {
  cat <<EOF
用法: ./scripts/manage.sh <command>

命令:
  install | apply   构建前后端、校验配置、部署全部 LaunchAgents 并同步入口
  start             启动全部服务
  stop              停止全部服务
  restart           重启全部服务
  status            查看服务 PID、HTTP 健康状态与入口状态
  sync-key          将 Beszel Hub 公钥同步到 beszel-agent.env 并重启 Agent
  tunnel-on         启动 Cloudflare Tunnel LaunchAgent（需先配置 ~/.config/macmini-monitor/cloudflared.env）
  tunnel-off        停止 Cloudflare Tunnel LaunchAgent
  tailscale-on      开启 Tailscale Serve HTTPS 入口 (443 -> 127.0.0.1:${WEB_PORT})
  tailscale-off     关闭 Tailscale Serve 代理
  logs [service]    查看运行日志（web | beszel-hub | beszel-agent | victorialogs | vector | watchdog | cloudflared | all）
  uninstall         卸载 LaunchAgents（保留历史数据）
EOF
}

case "${1:-}" in
  install|apply) cmd_install ;;
  start)         cmd_start ;;
  stop)          cmd_stop ;;
  restart)       cmd_stop; cmd_start ;;
  status)        cmd_status ;;
  sync-key)      sync_beszel_key "true" && bootstrap_label "local.monitor.beszel-agent" && sleep 1 && cmd_status ;;
  tunnel-on)     cmd_tunnel_on ;;
  tunnel-off)    cmd_tunnel_off ;;
  tailscale-on)  cmd_tailscale_on ;;
  tailscale-off) cmd_tailscale_off ;;
  logs)          cmd_logs "${2:-all}" ;;
  uninstall)     cmd_uninstall ;;
  *)             usage; exit 1 ;;
esac
