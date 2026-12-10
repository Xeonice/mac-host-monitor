#!/usr/bin/env bash
set -euo pipefail

ENV_FILE="${BESZEL_AGENT_ENV:-$HOME/.config/macmini-monitor/beszel-agent.env}"
export DATA_DIR="${DATA_DIR:-$HOME/.local/share/macmini-monitor/beszel-agent}"
mkdir -p "$DATA_DIR"

if [[ -f "$ENV_FILE" ]]; then
  while IFS= read -r line || [[ -n "$line" ]]; do
    # 跳过空行与注释
    [[ -z "$line" || "$line" =~ ^[[:space:]]*# ]] && continue
    [[ "$line" != *"="* ]] && continue

    key="${line%%=*}"
    val="${line#*=}"

    # 去除 key 两端空白
    key="${key#"${key%%[![:space:]]*}"}"
    key="${key%"${key##*[![:space:]]}"}"

    # 去除 val 可选的首尾双引号或单引号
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

# 兜底确保能找到 macmon
export PATH="${PATH:-/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin}"
exec /opt/homebrew/bin/beszel-agent
