#!/usr/bin/env bash
# 独立自监控看门狗：每 2 分钟检查一体化监控主进程 127.0.0.1:8095/api/health
# 仅告警不自动干预业务服务；优先读取 ~/.config/macmini-monitor/alerts.env 直发 Telegram Bot API

set -euo pipefail

HEALTH_URL="${MONITOR_HEALTH_URL:-http://127.0.0.1:8095/api/health}"
STATE_FILE="${HOME}/.local/share/macmini-monitor/self-watchdog.state"
ALERTS_ENV="${HOME}/.config/macmini-monitor/alerts.env"
MONITOR_ENV="${MONITOR_CONFIG_DIR:-${HOME}/.config/macmini-monitor}/monitor.env"
HERMES_ENV="${HOME}/.hermes/.env"
CONFIGURED_HOST=""
if [[ -f "$MONITOR_ENV" ]]; then
  CONFIGURED_HOST="$(grep -E '^LOCAL_HOST_NAME=' "$MONITOR_ENV" | head -n 1 | cut -d'=' -f2- | tr -d '"' | tr -d "'" | xargs || true)"
fi
HOST_LABEL="${LOCAL_HOST_NAME:-$CONFIGURED_HOST}"
if [[ -z "$HOST_LABEL" ]]; then
  HOST_LABEL="$(scutil --get LocalHostName 2>/dev/null || hostname -s 2>/dev/null || echo 'Mac')"
fi
mkdir -p "$(dirname "$STATE_FILE")"

send_telegram() {
  local text="$1"
  python3 - "$ALERTS_ENV" "$HERMES_ENV" "$text" <<'PY'
import json, os, sys, urllib.request

alerts_env, hermes_env, text = sys.argv[1], sys.argv[2], sys.argv[3]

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
            out[k.strip()] = v.strip().strip("'\"")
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
    send_telegram "【${HOST_LABEL} 自监控】一体化监控主进程 (127.0.0.1:8095) 已恢复正常。"
  fi
  echo "up 0" > "$STATE_FILE"
else
  fail_count=$((fail_count + 1))
  if (( fail_count >= 2 )) && [[ "$prev_state" != "down" ]]; then
    send_telegram "【${HOST_LABEL} 自监控告警】一体化监控主进程 (127.0.0.1:8095) 连续 ${fail_count} 次健康检查无响应，请排查 ~/Library/Logs/macmini-monitor/web.log。"
    echo "down $fail_count" > "$STATE_FILE"
  else
    echo "$prev_state $fail_count" > "$STATE_FILE"
  fi
fi
