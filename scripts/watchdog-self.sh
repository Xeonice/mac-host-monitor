#!/usr/bin/env bash
# 独立自监控看门狗：每 2 分钟检查一体化监控主进程 /api/health
# 仅告警不自动干预业务服务；优先读取 alerts.env 直发 Telegram Bot API

set -euo pipefail

CONFIG_DIR="${MONITOR_CONFIG_DIR:-${HOME}/.config/macmini-monitor}"
DATA_DIR="${MONITOR_DATA_DIR:-${HOME}/.local/share/macmini-monitor}"
STATE_FILE="${DATA_DIR}/self-watchdog.state"
ENDPOINT_FILE="${DATA_DIR}/.web-endpoint"
ALERTS_ENV="${CONFIG_DIR}/alerts.env"
HERMES_ENV="${HOME}/.hermes/.env"

# 健康检查地址优先级：
# 1. 显式 MONITOR_HEALTH_URL
# 2. 运行中 mhm serve 写入的 .web-endpoint（第一行）
# 3. plist 传入的 MONITOR_WEB_URL
# 4. 默认 http://127.0.0.1:8095
HEALTH_URL="${MONITOR_HEALTH_URL:-}"
if [[ -z "$HEALTH_URL" ]]; then
  RUNTIME_BASE=""
  if [[ -f "$ENDPOINT_FILE" ]]; then
    RUNTIME_BASE="$(head -n 1 "$ENDPOINT_FILE" 2>/dev/null | tr -d '\r' || true)"
  fi
  if [[ "$RUNTIME_BASE" == http://* || "$RUNTIME_BASE" == https://* ]]; then
    HEALTH_URL="${RUNTIME_BASE%/}/api/health"
  elif [[ -n "${MONITOR_WEB_URL:-}" ]]; then
    HEALTH_URL="${MONITOR_WEB_URL%/}/api/health"
  else
    HEALTH_URL="http://127.0.0.1:8095/api/health"
  fi
fi

DISPLAY_ADDR="${HEALTH_URL#http://}"
DISPLAY_ADDR="${DISPLAY_ADDR#https://}"
DISPLAY_ADDR="${DISPLAY_ADDR%/api/health}"

HOST_LABEL="${LOCAL_HOST_NAME:-}"
if [[ -z "$HOST_LABEL" ]]; then
  HOST_LABEL="$(scutil --get LocalHostName 2>/dev/null || hostname -s 2>/dev/null || echo 'Mac')"
fi
mkdir -p "$(dirname "$STATE_FILE")"

send_telegram() {
  local text="$1"
  python3 - "$ALERTS_ENV" "$HERMES_ENV" "$text" <<'PY'
import json, os, sys, urllib.request

alerts_env, hermes_env, text = sys.argv[1], sys.argv[2], sys.argv[3]

def parse_env_value(val):
    if len(val) >= 2 and val[0] in ('"', "'"):
        q = val[0]
        close_idx = val.find(q, 1)
        if close_idx != -1:
            rest = val[close_idx + 1:].lstrip()
            if not rest or rest.startswith("#"):
                return val[1:close_idx]
        if val.endswith(q):
            return val[1:-1]
    return val

def load_env(path):
    out = {}
    if not os.path.isfile(path):
        return out
    with open(path, "r", encoding="utf-8") as f:
        for line in f:
            t = line.strip()
            if not t or t.startswith("#") or "=" not in t:
                continue
            k, v = t.split("=", 1)
            key = k.strip()
            if key:
                out[key] = parse_env_value(v.strip())
    return out

env = load_env(hermes_env)
env.update({k: v for k, v in load_env(alerts_env).items() if v})

token = env.get("TELEGRAM_BOT_TOKEN")
chat_id = env.get("TELEGRAM_CHAT_ID") or env.get("TELEGRAM_HOME_CHANNEL")
if not token or not chat_id:
    sys.exit(0)

payload = json.dumps({"chat_id": chat_id, "text": text, "disable_web_page_preview": True}).encode("utf-8")
req = urllib.request.Request(
    f"https://api.telegram.org/bot{token}/sendMessage",
    data=payload,
    headers={"Content-Type": "application/json"},
    method="POST",
)
try:
    with urllib.request.urlopen(req, timeout=8) as r:
        r.read()
except Exception:
    pass
PY
}

prev_state="up"
fail_count=0
if [[ -f "$STATE_FILE" ]]; then
  read -r prev_state fail_count < "$STATE_FILE" || true
fi

if curl -fsS --max-time 3 "$HEALTH_URL" >/dev/null 2>&1; then
  if [[ "$prev_state" == "down" ]]; then
    send_telegram "【${HOST_LABEL} 自监控】一体化监控主进程 (${DISPLAY_ADDR}) 已恢复正常。"
  fi
  echo "up 0" > "$STATE_FILE"
else
  fail_count=$((fail_count + 1))
  if (( fail_count >= 2 )) && [[ "$prev_state" != "down" ]]; then
    send_telegram "【${HOST_LABEL} 自监控告警】一体化监控主进程 (${DISPLAY_ADDR}) 连续 ${fail_count} 次健康检查无响应，请排查 ~/Library/Logs/macmini-monitor/web.log。"
    echo "down $fail_count" > "$STATE_FILE"
  else
    echo "$prev_state $fail_count" > "$STATE_FILE"
  fi
fi
