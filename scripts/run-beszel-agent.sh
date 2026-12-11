#!/usr/bin/env bash
set -euo pipefail

ENV_FILE="${BESZEL_AGENT_ENV:-$HOME/.config/macmini-monitor/beszel-agent.env}"
export DATA_DIR="${DATA_DIR:-$HOME/.local/share/macmini-monitor/beszel-agent}"
mkdir -p "$DATA_DIR"

if [[ -f "$ENV_FILE" ]]; then
  while IFS= read -r line || [[ -n "$line" ]]; do
    [[ -z "$line" || "$line" =~ ^[[:space:]]*# ]] && continue
    [[ "$line" != *"="* ]] && continue

    key="${line%%=*}"
    val="${line#*=}"

    key="${key#"${key%%[![:space:]]*}"}"
    key="${key%"${key##*[![:space:]]}"}"

    if [[ "$val" =~ ^\"(.*)\"$ ]]; then
      val="${BASH_REMATCH[1]}"
    elif [[ "$val" =~ ^\'(.*)\'$ ]]; then
      val="${BASH_REMATCH[1]}"
    fi

    if [[ -n "$key" && -n "$val" ]]; then
      export "$key=$val"
    fi
  done < "$ENV_FILE"
fi

export PATH="/opt/homebrew/bin:/usr/local/bin:${PATH:-/usr/bin:/bin:/usr/sbin:/sbin}"

AGENT_BIN=""
for p in /opt/homebrew/bin/beszel-agent /usr/local/bin/beszel-agent "$(command -v beszel-agent 2>/dev/null || true)"; do
  if [[ -n "$p" && -x "$p" ]]; then
    AGENT_BIN="$p"
    break
  fi
done

if [[ -z "$AGENT_BIN" ]]; then
  echo "未找到 beszel-agent，请先执行 brew install beszel-agent" >&2
  exit 1
fi

exec "$AGENT_BIN"
