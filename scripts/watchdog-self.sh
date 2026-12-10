#!/usr/bin/env bash
# 独立自监控看门狗：每 2 分钟检查一体化监控主进程 127.0.0.1:8095/api/health
# 仅告警不自动干预业务服务；绕过 Hermes 直接调用 Telegram Bot API，彻底消除单点盲区

set -euo pipefail

HEALTH_URL="${MONITOR_HEALTH_URL:-http://127.0.0.1:8095/api/health}"
STATE_FILE="${HOME}/.local/share/macmini-monitor/self-watchdog.state"
HERMES_ENV="${HOME}/.hermes/.env"
mkdir -p "$(dirname "$STATE_FILE")"

send_telegram() {
  local text="$1"
  [[ ! -f "$HERMES_ENV" ]] && return 0
  python3 - "$HERMES_ENV" "$text" <<'PY'
import json, sys, urllib.request
env_path, text = sys.argv[1], sys.argv[2]
env = {}
with open(env_path, "r", encoding="utf-8") as f:
    for line in f:
        t = line.strip()
        if not t or t.startswith("#") or "=" not in t:
            continue
        k, v = t.split("=", 1)
        env[k.strip()] = v.strip().strip("'\"")
token = env.get("TELEGRAM_BOT_TOKEN")
chat_id = env.get("TELEGRAM_HOME_CHANNEL")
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
    send_telegram "【Mac mini 自监控】一体化监控主进程 (127.0.0.1:8095) 已恢复正常。"
  fi
  echo "up 0" > "$STATE_FILE"
else
  fail_count=$((fail_count + 1))
  if (( fail_count >= 2 )) && [[ "$prev_state" != "down" ]]; then
    send_telegram "【Mac mini 自监控告警】一体化监控主进程 (127.0.0.1:8095) 连续 ${fail_count} 次健康检查无响应，请排查 ~/Library/Logs/macmini-monitor/web.log。"
    echo "down $fail_count" > "$STATE_FILE"
  else
    echo "$prev_state $fail_count" > "$STATE_FILE"
  fi
fi
