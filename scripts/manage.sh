#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
UID_NUM="$(id -u)"

CONFIG_DIR="${MONITOR_CONFIG_DIR:-$HOME/.config/macmini-monitor}"
DATA_ROOT="${MONITOR_DATA_DIR:-$HOME/.local/share/macmini-monitor}"
APP_RUNTIME_DIR="$DATA_ROOT/app"
LOG_DIR="$HOME/Library/Logs/macmini-monitor"
LAUNCH_AGENTS_DIR="$HOME/Library/LaunchAgents"

# 底层组件默认仅绑定本机回环；对外统一经监控主进程 (:8095) + Cloudflare Tunnel / Tailscale 暴露
BESZEL_HTTP="${BESZEL_HTTP:-127.0.0.1:8090}"
VICTORIALOGS_HTTP="${VICTORIALOGS_HTTP:-127.0.0.1:9428}"
VICTORIALOGS_RETENTION="${VICTORIALOGS_RETENTION:-14d}"
VICTORIALOGS_MAX_DISK="${VICTORIALOGS_MAX_DISK:-10GiB}"
WEB_HOST="${WEB_HOST:-127.0.0.1}"
WEB_PORT="${WEB_PORT:-8095}"
NODE_GATEWAY_HOST="${NODE_GATEWAY_HOST:-0.0.0.0}"
NODE_GATEWAY_PORT="${NODE_GATEWAY_PORT:-8096}"

CORE_LABELS=(
  "local.monitor.victorialogs"
  "local.monitor.vector"
  "local.monitor.web"
  "local.monitor.watchdog"
)
BESZEL_LABELS=(
  "local.monitor.beszel-hub"
  "local.monitor.beszel-agent"
)
LABELS=(
  "local.monitor.beszel-hub"
  "local.monitor.victorialogs"
  "local.monitor.beszel-agent"
  "local.monitor.vector"
  "local.monitor.web"
  "local.monitor.watchdog"
)
NODE_AGENT_LABEL="local.monitor.node"
CLOUDFLARED_LABEL="local.monitor.cloudflared"

# ==================== 跨架构 Mac 动态二进制与环境探测 ====================

BREW_PREFIX="$(brew --prefix 2>/dev/null || ([ -d /opt/homebrew ] && echo /opt/homebrew || echo /usr/local))"
SEARCH_PATH="${BREW_PREFIX}/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
export PATH="$HOME/.cargo/bin:${SEARCH_PATH}:$PATH"

resolve_bin() {
  local name="$1"
  local override="${2:-}"
  if [[ -n "$override" && -x "$override" ]]; then
    echo "$override"
    return 0
  fi
  for p in "${BREW_PREFIX}/bin/${name}" "/opt/homebrew/bin/${name}" "/usr/local/bin/${name}" "$(command -v "$name" 2>/dev/null || true)"; do
    if [[ -n "$p" && -x "$p" ]]; then
      echo "$p"
      return 0
    fi
  done
  return 1
}

detect_local_host_name() {
  local configured=""
  if [[ -f "$CONFIG_DIR/monitor.env" ]]; then
    configured="$(grep -E '^LOCAL_HOST_NAME=' "$CONFIG_DIR/monitor.env" | head -n 1 | cut -d'=' -f2- | tr -d '"' | tr -d "'" | xargs || true)"
  fi
  if [[ -n "${LOCAL_HOST_NAME:-}" ]]; then
    echo "$LOCAL_HOST_NAME"
  elif [[ -n "$configured" ]]; then
    echo "$configured"
  else
    scutil --get LocalHostName 2>/dev/null || hostname -s 2>/dev/null || echo "local-mac"
  fi
}

detect_docker_socket() {
  for s in \
    "$HOME/.colima/default/docker.sock" \
    "$HOME/.orbstack/run/docker.sock" \
    "$HOME/.docker/run/docker.sock" \
    "/var/run/docker.sock"; do
    if [[ -S "$s" ]]; then
      echo "$s"
      return 0
    fi
  done
  return 1
}

BESZEL_BIN="$(resolve_bin beszel || true)"
BESZEL_AGENT_BIN="$(resolve_bin beszel-agent || true)"
VICTORIALOGS_BIN="$(resolve_bin victoria-logs || true)"
VECTOR_BIN="$(resolve_bin vector || true)"
MACMON_BIN="$(resolve_bin macmon || true)"
CLOUDFLARED_BIN="$(resolve_bin cloudflared || true)"

has_beszel() {
  [[ -n "$BESZEL_BIN" && -n "$BESZEL_AGENT_BIN" ]]
}

require_bins() {
  local missing=()
  [[ -z "$VICTORIALOGS_BIN" ]] && missing+=("victoria-logs (brew install victorialogs)")
  [[ -z "$VECTOR_BIN" ]] && missing+=("vector (brew install vectordotdev/brew/vector)")

  if (( ${#missing[@]} > 0 )); then
    echo "缺少必要依赖（请先通过 Homebrew 安装）：" >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
  fi

  if [[ "$(uname -m)" == "arm64" && -z "$MACMON_BIN" ]]; then
    echo "[WARN] 未检测到 macmon（Apple Silicon 建议执行 brew install macmon 以采集 GPU/功耗/风扇/温度；当前将降级运行）"
  fi
}

require_node_bins() {
  if [[ -z "$VECTOR_BIN" ]]; then
    echo "[WARN] 未检测到 vector（建议 brew install vectordotdev/brew/vector 以启用向 Hub 转发日志）"
  fi
  if [[ "$(uname -m)" == "arm64" && -z "$MACMON_BIN" ]]; then
    echo "[WARN] 未检测到 macmon（Apple Silicon 建议执行 brew install macmon；当前将降级运行）"
  fi
}

ensure_dirs() {
  mkdir -p \
    "$CONFIG_DIR" \
    "$CONFIG_DIR/services.d" \
    "$CONFIG_DIR/vector.d" \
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
  local explicit_host=""
  if [[ -f "$CONFIG_DIR/monitor.env" ]]; then
    explicit_host="$(grep -E '^LOCAL_HOST_NAME=' "$CONFIG_DIR/monitor.env" | head -n 1 | cut -d'=' -f2- | tr -d '"' | tr -d "'" | xargs || true)"
  fi
  explicit_host="${LOCAL_HOST_NAME:-$explicit_host}"

  if has_beszel; then
    cat > "$LAUNCH_AGENTS_DIR/local.monitor.beszel-hub.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.beszel-hub</string>
  <key>ProgramArguments</key>
  <array>
    <string>${BESZEL_BIN}</string>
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
  fi

  cat > "$LAUNCH_AGENTS_DIR/local.monitor.victorialogs.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.victorialogs</string>
  <key>ProgramArguments</key>
  <array>
    <string>${VICTORIALOGS_BIN}</string>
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

  if has_beszel; then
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
  fi

  cat > "$LAUNCH_AGENTS_DIR/local.monitor.vector.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.vector</string>
  <key>ProgramArguments</key>
  <array>
    <string>${VECTOR_BIN}</string>
    <string>--config-yaml</string>
    <string>${CONFIG_DIR}/vector.yaml</string>
    <string>--config-dir</string>
    <string>${CONFIG_DIR}/vector.d</string>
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

  local extra_host_xml=""
  if [[ -n "$explicit_host" ]]; then
    extra_host_xml="    <key>LOCAL_HOST_NAME</key>
    <string>${explicit_host}</string>"
  fi

  cat > "$LAUNCH_AGENTS_DIR/local.monitor.web.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>local.monitor.web</string>
  <key>ProgramArguments</key>
  <array>
    <string>${APP_RUNTIME_DIR}/bin/mhm</string>
    <string>serve</string>
  </array>
  <key>WorkingDirectory</key>
  <string>${APP_RUNTIME_DIR}</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>HOST</key>
    <string>${WEB_HOST}</string>
    <key>PORT</key>
    <string>${WEB_PORT}</string>
    <key>NODE_GATEWAY_HOST</key>
    <string>${NODE_GATEWAY_HOST}</string>
    <key>NODE_GATEWAY_PORT</key>
    <string>${NODE_GATEWAY_PORT}</string>
    <key>WEB_DIR</key>
    <string>${APP_RUNTIME_DIR}/web</string>
    <key>MONITOR_CONFIG_DIR</key>
    <string>${CONFIG_DIR}</string>
    <key>MONITOR_DATA_DIR</key>
    <string>${DATA_ROOT}</string>
    <key>SERVICES_CONFIG</key>
    <string>${CONFIG_DIR}/services.yaml</string>
    <key>BESZEL_DB_PATH</key>
    <string>${DATA_ROOT}/beszel/data.db</string>
${extra_host_xml}
    <key>PATH</key>
    <string>${SEARCH_PATH}</string>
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

render_initial_vector_config() {
  local src="$1"
  local dst="$2"
  local docker_sock="${3:-}"
  local local_host_name="${4:-$(detect_local_host_name)}"
  python3 - "$src" "$dst" "$HOME" "$docker_sock" "$local_host_name" <<'PY'
import sys, re

src, dst, home, sock, host_name = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5]
with open(src, "r", encoding="utf-8") as f:
    text = f.read()

text = text.replace("${HOME}", home).replace("${LOCAL_HOST_NAME}", host_name)
if sock:
    text = text.replace("${DOCKER_HOST}", f"unix://{sock}")
else:
    # 无本机 Docker/Colima/OrbStack 时自动裁剪容器采集源，确保纯宿主机日志校验通过
    text = re.sub(r'  # 1\. 容器日志.*?  # 2\. 宿主机', '  # 1. 宿主机', text, flags=re.S)
    text = re.sub(r'  filter_docker:.*?  normalize_host:', '  normalize_host:', text, flags=re.S)
    text = text.replace('      - normalize_docker\n', '')

with open(dst, "w", encoding="utf-8") as f:
    f.write(text)
PY
}

render_initial_agent_env() {
  local dst="$1"
  local docker_sock="${2:-}"
  {
    echo "# Beszel Hub SSH 公钥（自动同步）"
    echo "KEY="
    echo "LISTEN=127.0.0.1:45876"
    if [[ "$(uname -m)" == "arm64" && -n "$MACMON_BIN" ]]; then
      echo "GPU_COLLECTOR=macmon"
    fi
    if [[ -n "$docker_sock" ]]; then
      echo "DOCKER_HOST=unix://${docker_sock}"
    fi
    echo "PATH=${SEARCH_PATH}"
  } > "$dst"
  chmod 600 "$dst"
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
  [[ -f "$plist" ]] || return 0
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

# 全新 Mac 首次部署时，自动为本机 Beszel 创建管理员用户并注册初始本机节点，免去手动访问 :8090 点配
bootstrap_beszel_local_host() {
  local db_path="$DATA_ROOT/beszel/data.db"

  for _ in $(seq 1 25); do
    curl -fsS "http://${BESZEL_HTTP}/api/health" >/dev/null 2>&1 && break
    sleep 0.4
  done
  [[ ! -f "$db_path" ]] && return 0

  local sys_count
  sys_count="$(python3 - "$db_path" <<'PY'
import sqlite3, sys
try:
    con = sqlite3.connect(sys.argv[1])
    print(con.execute("SELECT count(*) FROM systems").fetchone()[0])
    con.close()
except Exception:
    print(-1)
PY
)"
  if [[ "$sys_count" != "0" ]]; then
    return 0
  fi

  local host_name
  host_name="$(detect_local_host_name)"
  local admin_env="$CONFIG_DIR/beszel-admin.env"
  local admin_email="admin@localhost.local"
  local admin_pass=""

  if [[ -f "$admin_env" ]]; then
    admin_email="$(grep -E '^BESZEL_ADMIN_EMAIL=' "$admin_env" | head -n 1 | cut -d'=' -f2- || true)"
    admin_pass="$(grep -E '^BESZEL_ADMIN_PASS=' "$admin_env" | head -n 1 | cut -d'=' -f2- || true)"
  fi
  admin_email="${admin_email:-admin@localhost.local}"
  if [[ -z "$admin_pass" ]]; then
    admin_pass="$(python3 -c 'import secrets; print(secrets.token_urlsafe(18))')"
    printf 'BESZEL_ADMIN_EMAIL=%s\nBESZEL_ADMIN_PASS=%s\n' "$admin_email" "$admin_pass" > "$admin_env"
    chmod 600 "$admin_env"
  fi

  "$BESZEL_BIN" superuser upsert "$admin_email" "$admin_pass" --dir="$DATA_ROOT/beszel" >/dev/null 2>&1 || true

  python3 - "http://${BESZEL_HTTP}" "$admin_email" "$admin_pass" "$host_name" <<'PY'
import json, sys, urllib.error, urllib.request

base, email, pw, host_name = sys.argv[1:5]

def api_req(method, path, body=None, token=None):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = token
    data = json.dumps(body).encode("utf-8") if body is not None else None
    req = urllib.request.Request(f"{base}{path}", data=data, headers=headers, method=method)
    with urllib.request.urlopen(req, timeout=8) as r:
        return json.loads(r.read().decode("utf-8"))

try:
    auth = api_req("POST", "/api/collections/_superusers/auth-with-password", {"identity": email, "password": pw})
    token = auth["token"]

    # Beszel >= 0.9 / 0.21 requires a non-empty `users` relation on `systems`
    users_res = api_req("GET", "/api/collections/users/records?perPage=5", token=token)
    items = users_res.get("items") or []
    user_id = None
    for u in items:
        if u.get("role") == "admin":
            user_id = u.get("id")
            break
    if not user_id and items:
        user_id = items[0].get("id")

    if not user_id:
        created_user = api_req(
            "POST",
            "/api/collections/users/records",
            {
                "email": email,
                "password": pw,
                "passwordConfirm": pw,
                "role": "admin",
                "verified": True,
                "emailVisibility": True,
            },
            token=token,
        )
        user_id = created_user["id"]

    api_req(
        "POST",
        "/api/collections/systems/records",
        {
            "name": host_name,
            "host": "127.0.0.1",
            "port": "45876",
            "users": [user_id],
        },
        token=token,
    )
    print(f"[OK] 已为全新节点自动注册 Beszel 本机系统：{host_name} (127.0.0.1:45876)")
except urllib.error.HTTPError as e:
    detail = ""
    try:
        detail = e.read().decode("utf-8", "replace").strip()
    except Exception:
        pass
    print(f"[WARN] Beszel 自动注册失败（可手动访问 http://127.0.0.1:8090 添加）：HTTP {e.code} {detail}")
except Exception as e:
    print(f"[WARN] Beszel 自动注册跳过（可手动访问 http://127.0.0.1:8090 添加）：{e}")
PY
}

build_and_stage_app() {
  local next_dir="$DATA_ROOT/app.next"
  local prev_dir="$DATA_ROOT/app.prev"
  local prev_old="$DATA_ROOT/app.prev.old"
  local pkg_ver commit_sha built_at build_src build_tag

  rm -rf "$next_dir" "$prev_old"
  mkdir -p "$next_dir/bin"

  if [[ -n "${MHM_PREBUILT_TARBALL:-}" && -f "${MHM_PREBUILT_TARBALL}" ]]; then
    echo ">>> 使用官方预构建 Rust Release 产物（免本地编译，零 Node 运行时）..."
    local extract_tmp
    extract_tmp="$(mktemp -d)"
    tar -xzf "$MHM_PREBUILT_TARBALL" -C "$extract_tmp"
    local pkg_root
    pkg_root="$(find "$extract_tmp" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
    [[ -z "$pkg_root" ]] && pkg_root="$extract_tmp"

    local bin_src=""
    if [[ -f "$pkg_root/bin/mhm" ]]; then
      bin_src="$pkg_root/bin/mhm"
    elif [[ -f "$pkg_root/mhm" ]]; then
      bin_src="$pkg_root/mhm"
    fi

    if [[ -z "$bin_src" || ! -f "$pkg_root/web/index.html" ]]; then
      rm -rf "$extract_tmp"
      echo "预构建包缺少必要运行文件（bin/mhm 或 web/index.html）" >&2
      exit 1
    fi

    cp "$bin_src" "$next_dir/bin/mhm"
    chmod 755 "$next_dir/bin/mhm"
    cp -R "$pkg_root/web" "$next_dir/web"
    if [[ -d "$pkg_root/skills/mac-host-monitor" ]]; then
      mkdir -p "$next_dir/skills"
      cp -R "$pkg_root/skills/mac-host-monitor" "$next_dir/skills/mac-host-monitor"
    fi

    if [[ -f "$pkg_root/build-meta.json" ]]; then
      cp "$pkg_root/build-meta.json" "$next_dir/build-meta.json"
    else
      pkg_ver="$(awk -F'"' '/^version = / {print $2; exit}' "$REPO_DIR/backend/Cargo.toml" 2>/dev/null || echo "2.0.0")"
      built_at="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"
      cat > "$next_dir/build-meta.json" <<EOF
{
  "version": "${pkg_ver}",
  "tag": "${MHM_BUILD_TAG:-v${pkg_ver}}",
  "commit": "release",
  "builtAt": "${built_at}",
  "source": "release-dist"
}
EOF
    fi
    pkg_ver="$(awk -F'"' '/"version"/ {print $4; exit}' "$next_dir/build-meta.json" 2>/dev/null || echo "release")"
    commit_sha="$(awk -F'"' '/"commit"/ {print $4; exit}' "$next_dir/build-meta.json" 2>/dev/null || echo "release")"
    rm -rf "$extract_tmp"
  else
    command -v cargo >/dev/null 2>&1 || { echo "缺少 Rust 工具链 (cargo)，请先安装 rustup 或使用官方预构建 Release 包。" >&2; exit 1; }
    command -v pnpm >/dev/null 2>&1 || { echo "缺少 pnpm（用于构建 frontend/ 静态资源），请先执行 brew install pnpm。" >&2; exit 1; }

    echo ">>> 构建独立前端 SPA (frontend/)..."
    (
      cd "$REPO_DIR/frontend"
      if [[ ! -d node_modules ]]; then
        COREPACK_ENABLE_STRICT=0 npm_config_manage_package_manager_versions=false pnpm install --frozen-lockfile
      fi
      COREPACK_ENABLE_STRICT=0 npm_config_manage_package_manager_versions=false pnpm run build
    )

    echo ">>> 构建原生 Rust 后端与 mhm CLI (backend/)..."
    (
      cd "$REPO_DIR/backend"
      cargo build --release --bin mhm
    )

    pkg_ver="$(awk -F'"' '/^version = / {print $2; exit}' "$REPO_DIR/backend/Cargo.toml" 2>/dev/null || echo "2.0.0")"
    commit_sha="$(git -C "$REPO_DIR" rev-parse --short HEAD 2>/dev/null || echo "local")"
    built_at="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"
    build_src="${MHM_BUILD_SOURCE:-local-build}"
    build_tag="${MHM_BUILD_TAG:-v${pkg_ver}}"

    cp "$REPO_DIR/backend/target/release/mhm" "$next_dir/bin/mhm"
    chmod 755 "$next_dir/bin/mhm"
    cp -R "$REPO_DIR/frontend/dist" "$next_dir/web"
    if [[ -d "$REPO_DIR/skills/mac-host-monitor" ]]; then
      mkdir -p "$next_dir/skills"
      cp -R "$REPO_DIR/skills/mac-host-monitor" "$next_dir/skills/mac-host-monitor"
    fi
    cat > "$next_dir/build-meta.json" <<EOF
{
  "version": "${pkg_ver}",
  "tag": "${build_tag}",
  "commit": "${commit_sha}",
  "builtAt": "${built_at}",
  "source": "${build_src}"
}
EOF
  fi

  echo ">>> 校验待切换二进制 (mhm version --json)..."
  env -u MONITOR_DATA_DIR "$next_dir/bin/mhm" version --json >/dev/null

  if [[ -d "$prev_dir" ]]; then
    mv "$prev_dir" "$prev_old"
  fi
  if [[ -d "$APP_RUNTIME_DIR" ]]; then
    mv "$APP_RUNTIME_DIR" "$prev_dir"
  fi
  mv "$next_dir" "$APP_RUNTIME_DIR"
  rm -rf "$prev_old"

  install_mhm_wrapper
  echo "[OK] 已原子同步运行产物到 $APP_RUNTIME_DIR (v${pkg_ver}, ${commit_sha})"
}

cmd_build() {
  require_bins
  ensure_dirs
  build_and_stage_app
  echo ">>> 平滑重启一体化监控台 (local.monitor.web)..."
  if [[ ! -f "$LAUNCH_AGENTS_DIR/local.monitor.web.plist" ]] || grep -q "server\.mjs" "$LAUNCH_AGENTS_DIR/local.monitor.web.plist"; then
    write_plists
    bootstrap_label "local.monitor.web"
  else
    launchctl kickstart -k "gui/${UID_NUM}/local.monitor.web" >/dev/null 2>&1 || bootstrap_label "local.monitor.web"
  fi
  for _ in $(seq 1 20); do
    if curl -fsS "http://127.0.0.1:${WEB_PORT}/api/health" >/dev/null 2>&1; then
      break
    fi
    sleep 0.4
  done
  cmd_status
}

cmd_update() {
  local mhm_bin
  mhm_bin="$(resolve_bin mhm || echo "$HOME/.local/bin/mhm")"
  if [[ ! -x "$mhm_bin" ]]; then
    echo "未找到全局 mhm CLI，请先执行 ./scripts/manage.sh install" >&2
    exit 1
  fi
  exec "$mhm_bin" update "$@"
}

install_mhm_wrapper() {
  local bin_dir=""
  if [[ -d "${BREW_PREFIX}/bin" && -w "${BREW_PREFIX}/bin" ]]; then
    bin_dir="${BREW_PREFIX}/bin"
  else
    bin_dir="$HOME/.local/bin"
    mkdir -p "$bin_dir"
  fi
  cat > "${bin_dir}/mhm" <<EOF
#!/usr/bin/env bash
exec "${APP_RUNTIME_DIR}/bin/mhm" "\$@"
EOF
  chmod 755 "${bin_dir}/mhm"
  echo "[OK] 已安装全局 CLI 命令：${bin_dir}/mhm"
}

find_tailscale() {
  for p in "$(command -v tailscale 2>/dev/null || true)" "${BREW_PREFIX}/bin/tailscale" /opt/homebrew/bin/tailscale /usr/local/bin/tailscale /Applications/Tailscale.app/Contents/MacOS/Tailscale; do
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
  if [[ -z "$CLOUDFLARED_BIN" ]]; then
    echo "未找到 cloudflared，请先执行 brew install cloudflared" >&2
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

write_node_plist() {
  mkdir -p "$LAUNCH_AGENTS_DIR" "$LOG_DIR"
  cat > "$LAUNCH_AGENTS_DIR/${NODE_AGENT_LABEL}.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>${NODE_AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>${APP_RUNTIME_DIR}/bin/mhm</string>
    <string>node-agent</string>
  </array>
  <key>WorkingDirectory</key>
  <string>${APP_RUNTIME_DIR}/bin</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>MONITOR_CONFIG_DIR</key>
    <string>${CONFIG_DIR}</string>
    <key>MONITOR_DATA_DIR</key>
    <string>${DATA_ROOT}</string>
    <key>SERVICES_CONFIG</key>
    <string>${CONFIG_DIR}/services.yaml</string>
    <key>PATH</key>
    <string>${SEARCH_PATH}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>${LOG_DIR}/node-agent.log</string>
  <key>StandardErrorPath</key>
  <string>${LOG_DIR}/node-agent.log</string>
</dict>
</plist>
EOF
}

cmd_install_node() {
  require_node_bins
  ensure_dirs
  local docker_sock=""
  docker_sock="$(detect_docker_socket || true)"

  if [[ ! -f "$CONFIG_DIR/services.yaml" ]]; then
    cp "$REPO_DIR/config/services.yaml" "$CONFIG_DIR/services.yaml"
    echo "[OK] 已初始化 $CONFIG_DIR/services.yaml"
  fi
  build_and_stage_app
  echo "[OK] Sub-Node 运行产物就绪（可执行 mhm join --hub <HUB_URL> --token <CODE> 完成配对）。${docker_sock:+（Docker Socket: $docker_sock）}"
}

cmd_upgrade_node() {
  if [[ ! -f "$CONFIG_DIR/node.env" ]]; then
    echo "缺少 $CONFIG_DIR/node.env，请先使用 --node --hub <HUB_URL> --token <CODE> 完成配对。" >&2
    exit 1
  fi
  require_node_bins
  ensure_dirs
  build_and_stage_app
  write_node_plist
  bootstrap_label "$NODE_AGENT_LABEL"
  sleep 1
  local pid=""
  pid="$(launchctl list | awk -v l="$NODE_AGENT_LABEL" '$3 == l {print $1}' || true)"
  if [[ -n "$pid" && "$pid" != "-" ]]; then
    echo "[OK] Sub-Node 已就地升级并重启：${NODE_AGENT_LABEL} (PID: ${pid})"
  else
    echo "[WARN] 已更新 ${NODE_AGENT_LABEL}.plist，但未检测到运行中 PID，请查看 $LOG_DIR/node-agent.log" >&2
  fi
}

cmd_install() {
  local reset_cfg="false"
  [[ "${1:-}" == "--reset-config" ]] && reset_cfg="true"

  require_bins
  ensure_dirs

  local docker_sock=""
  docker_sock="$(detect_docker_socket || true)"

  if [[ "$reset_cfg" == "true" || ! -f "$CONFIG_DIR/vector.yaml" ]]; then
    render_initial_vector_config "$REPO_DIR/config/vector.yaml" "$CONFIG_DIR/vector.yaml" "$docker_sock" "$(detect_local_host_name)"
    echo "[OK] 已生成 $CONFIG_DIR/vector.yaml${docker_sock:+（检测到容器 Socket: $docker_sock）}"
  else
    echo "[KEEP] 保留已有 $CONFIG_DIR/vector.yaml（如需恢复模板可传 --reset-config）"
  fi

  if [[ "$reset_cfg" == "true" || ! -f "$CONFIG_DIR/services.yaml" ]]; then
    cp "$REPO_DIR/config/services.yaml" "$CONFIG_DIR/services.yaml"
    echo "[OK] 已初始化 $CONFIG_DIR/services.yaml"
  else
    echo "[KEEP] 保留已有 $CONFIG_DIR/services.yaml（如需恢复模板可传 --reset-config）"
  fi

  if has_beszel && [[ "$reset_cfg" == "true" || ! -f "$CONFIG_DIR/beszel-agent.env" ]]; then
    render_initial_agent_env "$CONFIG_DIR/beszel-agent.env" "$docker_sock"
    echo "[OK] 已初始化 $CONFIG_DIR/beszel-agent.env"
  fi

  echo ">>> 校验 Vector 配置..."
  "$VECTOR_BIN" validate --no-environment --config-yaml "$CONFIG_DIR/vector.yaml" --config-dir "$CONFIG_DIR/vector.d"

  build_and_stage_app

  if has_beszel; then
    cp "$REPO_DIR/scripts/run-beszel-agent.sh" "$CONFIG_DIR/run-beszel-agent.sh"
    chmod 700 "$CONFIG_DIR/run-beszel-agent.sh"
  fi
  cp "$REPO_DIR/scripts/watchdog-self.sh" "$CONFIG_DIR/watchdog-self.sh"
  cp "$REPO_DIR/scripts/run-cloudflared.sh" "$CONFIG_DIR/run-cloudflared.sh"
  chmod 700 "$CONFIG_DIR/watchdog-self.sh" "$CONFIG_DIR/run-cloudflared.sh"

  echo ">>> 生成 LaunchAgents（本机默认主机名：$(detect_local_host_name)）..."
  write_plists

  echo ">>> 启动日志与存储底座 (VictoriaLogs)..."
  bootstrap_label "local.monitor.victorialogs"

  if has_beszel; then
    echo ">>> 启动可选兼容底座 (Beszel Hub + Agent)..."
    bootstrap_label "local.monitor.beszel-hub"
    for _ in $(seq 1 20); do
      if [[ -f "$DATA_ROOT/beszel/id_ed25519" || -f "$DATA_ROOT/beszel/id_ed25519.pub" ]]; then
        sync_beszel_key "false" || true
        break
      fi
      sleep 0.5
    done
    bootstrap_beszel_local_host
    bootstrap_label "local.monitor.beszel-agent"
  else
    echo "[INFO] 未安装 Beszel（本机与配对子 Mac 已使用原生监控采集，Linux/NAS 可后续选装）。"
  fi

  echo ">>> 启动采集器、一体化监控台 (:${WEB_PORT})、节点网关 (:${NODE_GATEWAY_PORT}) 与看门狗..."
  bootstrap_label "local.monitor.vector"
  bootstrap_label "local.monitor.web"
  bootstrap_label "local.monitor.watchdog"

  if has_cloudflared_token && [[ -n "$CLOUDFLARED_BIN" ]]; then
    echo ">>> 启动 Cloudflare Tunnel (Zero Trust 公网入口)..."
    bootstrap_label "$CLOUDFLARED_LABEL"
  fi

  sleep 2
  cmd_status
}

cmd_start() {
  for label in "${CORE_LABELS[@]}"; do
    bootstrap_label "$label"
  done
  if has_beszel; then
    for label in "${BESZEL_LABELS[@]}"; do
      bootstrap_label "$label"
    done
  fi
  if [[ -f "$LAUNCH_AGENTS_DIR/${NODE_AGENT_LABEL}.plist" ]]; then
    bootstrap_label "$NODE_AGENT_LABEL"
  fi
  if has_cloudflared_token && [[ -n "$CLOUDFLARED_BIN" ]]; then
    bootstrap_label "$CLOUDFLARED_LABEL"
  fi
  sleep 1
  cmd_status
}

cmd_stop() {
  for label in "${LABELS[@]}" "$NODE_AGENT_LABEL" "$CLOUDFLARED_LABEL"; do
    bootout_label "$label"
  done
  echo "已停止全部监控与日志服务。"
}

cmd_status() {
  echo "================ 服务运行状态 ================"
  for label in "${CORE_LABELS[@]}"; do
    local pid
    pid="$(launchctl list | awk -v l="$label" '$3 == l {print $1}')"
    if [[ -n "$pid" && "$pid" != "-" ]]; then
      printf "  [RUNNING] %-30s (PID: %s)\n" "$label" "$pid"
    elif [[ "$label" == "local.monitor.watchdog" ]] && launchctl print "gui/${UID_NUM}/${label}" >/dev/null 2>&1; then
      printf "  [ACTIVE]  %-30s (每 120s 定时巡检)\n" "$label"
    elif [[ -f "$LAUNCH_AGENTS_DIR/${label}.plist" ]]; then
      printf "  [STOPPED] %-30s\n" "$label"
    fi
  done
  for label in "${BESZEL_LABELS[@]}" "$NODE_AGENT_LABEL"; do
    local pid
    pid="$(launchctl list | awk -v l="$label" '$3 == l {print $1}')"
    if [[ -n "$pid" && "$pid" != "-" ]]; then
      printf "  [RUNNING] %-30s (PID: %s)\n" "$label" "$pid"
    elif [[ -f "$LAUNCH_AGENTS_DIR/${label}.plist" ]]; then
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

  if curl -fsS "http://127.0.0.1:${NODE_GATEWAY_PORT}/api/node/ping" >/dev/null 2>&1; then
    echo "  [OK] 节点接入网关   -> http://${NODE_GATEWAY_HOST}:${NODE_GATEWAY_PORT} (配对与子机回传)"
  elif [[ -f "$LAUNCH_AGENTS_DIR/${NODE_AGENT_LABEL}.plist" ]]; then
    echo "  [NODE] 子节点模式   -> outbound 主动连接 Hub"
  else
    echo "  [WARN] 节点接入网关未响应 (127.0.0.1:${NODE_GATEWAY_PORT})"
  fi

  if curl -fsS "http://${BESZEL_HTTP}/api/health" >/dev/null 2>&1; then
    echo "  [OK] Beszel 兼容层  -> ${BESZEL_HTTP} (可选 Linux/NAS 扩展)"
  else
    echo "  [OPTIONAL] Beszel 未启用（原生 Mac Hub/Sub-Node 无需此组件）"
  fi

  if curl -fsS "http://${VICTORIALOGS_HTTP}/health" >/dev/null 2>&1; then
    echo "  [OK] VictoriaLogs   -> ${VICTORIALOGS_HTTP} (同域 /select/vmui/)"
  elif [[ -f "$LAUNCH_AGENTS_DIR/${NODE_AGENT_LABEL}.plist" ]]; then
    echo "  [NODE] 日志转发至 Hub /api/node/logs/ingest"
  else
    echo "  [ERR] VictoriaLogs 未响应"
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
    node|node-agent)      tail -n 60 -f "$LOG_DIR/node-agent.log" "$LOG_DIR/node-agent.err.log" ;;
    beszel-hub|hub)       tail -n 60 -f "$LOG_DIR/beszel-hub.log" ;;
    beszel-agent|agent)   tail -n 60 -f "$LOG_DIR/beszel-agent.log" ;;
    victorialogs|vl|logs) tail -n 60 -f "$LOG_DIR/victorialogs.log" "$LOG_DIR/victorialogs.err.log" ;;
    vector)               tail -n 60 -f "$LOG_DIR/vector.log" "$LOG_DIR/vector.err.log" ;;
    watchdog)             tail -n 60 -f "$LOG_DIR/watchdog.log" ;;
    cloudflared|tunnel)   tail -n 60 -f "$LOG_DIR/cloudflared.log" ;;
    all)                  tail -n 25 "$LOG_DIR"/*.log ;;
    *)
      echo "可选服务名：web | node | beszel-hub | beszel-agent | victorialogs | vector | watchdog | cloudflared | all" >&2
      exit 1
      ;;
  esac
}

cmd_uninstall() {
  cmd_stop
  for label in "${LABELS[@]}" "$NODE_AGENT_LABEL" "$CLOUDFLARED_LABEL"; do
    rm -f "$LAUNCH_AGENTS_DIR/${label}.plist"
  done
  echo "已卸载全部 LaunchAgents（历史数据 $DATA_ROOT 与配置 $CONFIG_DIR 已保留）。"
}

usage() {
  cat <<EOF
用法: ./scripts/manage.sh <command>

命令:
  install | apply [--reset-config]
                    构建前后端、自动检测本机环境（支持 Apple Silicon 与 Intel Mac），
                    启动 Hub 主控服务 (:${WEB_PORT}) 与节点网关 (:${NODE_GATEWAY_PORT})（Beszel 为可选扩展）
  install-node      仅分发 Sub-Node 运行时与 mhm CLI（供 --node 配对脚本调用，不启动 Hub 服务）
  upgrade-node      保留已有 node.env 节点身份，就地升级 Sub-Node 运行时并重写 local.monitor.node.plist
  build             本地开发快速构建前后端与 CLI，并仅平滑重启 Web 进程（不断日志与 Tunnel）
  update [args]     通过 mhm CLI 检查或升级至最新官方 GitHub Release（如 update --check）
  start             启动全部服务
  stop              停止全部服务
  restart           重启全部服务
  status            查看服务 PID、HTTP 健康状态与入口状态
  sync-key          将 Beszel Hub 公钥同步到 beszel-agent.env 并重启 Agent
  bootstrap-beszel  补齐 Beszel 管理员用户与本机系统注册（适用于 systems 为空时）
  tunnel-on         启动 Cloudflare Tunnel LaunchAgent（需先配置 ~/.config/macmini-monitor/cloudflared.env）
  tunnel-off        停止 Cloudflare Tunnel LaunchAgent
  tailscale-on      开启 Tailscale Serve HTTPS 入口 (443 -> 127.0.0.1:${WEB_PORT})
  tailscale-off     关闭 Tailscale Serve 代理
  logs [service]    查看运行日志（web | node | beszel-hub | beszel-agent | victorialogs | vector | watchdog | cloudflared | all）
  uninstall         卸载 LaunchAgents（保留历史数据）
EOF
}

case "${1:-}" in
  install|apply) cmd_install "${2:-}" ;;
  install-node)  cmd_install_node ;;
  upgrade-node)  cmd_upgrade_node ;;
  build)         cmd_build ;;
  update)        shift; cmd_update "$@" ;;
  start)         cmd_start ;;
  stop)          cmd_stop ;;
  restart)       cmd_stop; cmd_start ;;
  status)        cmd_status ;;
  sync-key)         sync_beszel_key "true" && bootstrap_label "local.monitor.beszel-agent" && sleep 1 && cmd_status ;;
  bootstrap-beszel) sync_beszel_key "false" || true; bootstrap_beszel_local_host; launchctl kickstart -k "gui/${UID_NUM}/local.monitor.beszel-agent" >/dev/null 2>&1 || true; sleep 1; cmd_status ;;
  tunnel-on)     cmd_tunnel_on ;;
  tunnel-off)    cmd_tunnel_off ;;
  tailscale-on)  cmd_tailscale_on ;;
  tailscale-off) cmd_tailscale_off ;;
  logs)          cmd_logs "${2:-all}" ;;
  uninstall)     cmd_uninstall ;;
  *)             usage; exit 1 ;;
esac
