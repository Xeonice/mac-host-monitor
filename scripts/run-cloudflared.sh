#!/usr/bin/env bash
set -euo pipefail

ENV_FILE="${HOME}/.config/macmini-monitor/cloudflared.env"
if [[ ! -f "$ENV_FILE" ]]; then
  echo "缺少 $ENV_FILE，请先配置 TUNNEL_TOKEN" >&2
  exit 1
fi

set -a
# shellcheck disable=SC1090
source "$ENV_FILE"
set +a

if [[ -z "${TUNNEL_TOKEN:-}" ]]; then
  echo "$ENV_FILE 中 TUNNEL_TOKEN 为空" >&2
  exit 1
fi

exec /opt/homebrew/bin/cloudflared tunnel --no-autoupdate run --token "$TUNNEL_TOKEN"
