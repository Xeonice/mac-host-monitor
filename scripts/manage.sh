#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
UID_NUM="$(id -u)"

# shellcheck source=scripts/stage-bundle.sh
source "$REPO_DIR/scripts/stage-bundle.sh"

CONFIG_DIR="${MONITOR_CONFIG_DIR:-$HOME/.config/macmini-monitor}"
DATA_ROOT="${MONITOR_DATA_DIR:-$HOME/.local/share/macmini-monitor}"
APP_RUNTIME_DIR="$DATA_ROOT/app"
LOG_DIR="$HOME/Library/Logs/macmini-monitor"
LAUNCH_AGENTS_DIR="$HOME/Library/LaunchAgents"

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
# 一次性更新任务的 plist 在数据目录而非 LaunchAgents，跑完后 launchd 仍保留登记，仅在卸载时单独清理
UPDATER_LABEL="local.monitor.updater"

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

resolve_installed_mhm() {
  if [[ -x "$APP_RUNTIME_DIR/bin/mhm" ]]; then
    echo "$APP_RUNTIME_DIR/bin/mhm"
    return 0
  fi
  local found=""
  found="$(resolve_bin mhm || true)"
  if [[ -n "$found" && -x "$found" ]]; then
    echo "$found"
    return 0
  fi
  if [[ -x "$HOME/.local/bin/mhm" ]]; then
    echo "$HOME/.local/bin/mhm"
    return 0
  fi
  return 1
}

require_deploy_mhm() {
  local mhm_bin="${1:-}"
  if [[ -z "$mhm_bin" ]]; then
    mhm_bin="$(resolve_installed_mhm || true)"
  fi
  if [[ -z "$mhm_bin" || ! -x "$mhm_bin" ]]; then
    echo "未找到已安装的 mhm，请先执行 ./scripts/manage.sh install" >&2
    exit 1
  fi
  if ! "$mhm_bin" deploy --help >/dev/null 2>&1; then
    echo "当前已安装的 mhm 版本过旧，不支持部署子命令；请先执行 ./scripts/manage.sh install" >&2
    exit 1
  fi
  echo "$mhm_bin"
}

query_local_host_name() {
  local mhm_bin
  mhm_bin="$(require_deploy_mhm)"
  MONITOR_CONFIG_DIR="$CONFIG_DIR" MONITOR_DATA_DIR="$DATA_ROOT" \
    "$mhm_bin" deploy host-name
}

refresh_effective_config() {
  local mhm_bin="${1:-}"
  if [[ -z "$mhm_bin" ]]; then
    mhm_bin="$(resolve_installed_mhm || true)"
  fi
  if [[ -n "$mhm_bin" && -x "$mhm_bin" ]] && "$mhm_bin" deploy settings --help >/dev/null 2>&1; then
    local settings_out=""
    if settings_out="$(MONITOR_CONFIG_DIR="$CONFIG_DIR" MONITOR_DATA_DIR="$DATA_ROOT" "$mhm_bin" deploy settings 2>/dev/null)" && [[ -n "$settings_out" ]]; then
      eval "$settings_out"
      return 0
    fi
  fi
  # 无 mhm 或旧版 mhm 时仅回退 环境变量 -> 默认值（不自行解析 monitor.env，不认通用 HOST）
  EFF_WEB_HOST="${WEB_HOST:-127.0.0.1}"
  EFF_WEB_PORT="${PORT:-${WEB_PORT:-8095}}"
  EFF_WEB_URL="http://127.0.0.1:${EFF_WEB_PORT}"
  EFF_NODE_GATEWAY_HOST="${NODE_GATEWAY_HOST:-0.0.0.0}"
  EFF_NODE_GATEWAY_PORT="${NODE_GATEWAY_PORT:-8096}"
  EFF_NODE_GATEWAY_ENABLED="${NODE_GATEWAY_ENABLED:-true}"
  EFF_GATEWAY_URL="http://127.0.0.1:${EFF_NODE_GATEWAY_PORT}"
  EFF_VICTORIALOGS_HTTP="${VICTORIALOGS_HTTP:-127.0.0.1:9428}"
  EFF_VICTORIALOGS_URL="${VICTORIALOGS_URL:-http://${EFF_VICTORIALOGS_HTTP}}"
  EFF_VICTORIALOGS_URL="${EFF_VICTORIALOGS_URL%/}"
  EFF_BESZEL_HTTP="${BESZEL_HTTP:-127.0.0.1:8090}"
  EFF_BESZEL_URL="http://${EFF_BESZEL_HTTP}"
}

refresh_effective_config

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
  local mhm_bin="${1:-}"
  mhm_bin="$(require_deploy_mhm "$mhm_bin")"
  local args=(
    deploy write-plists hub
    --victorialogs-bin "${VICTORIALOGS_BIN:-victoria-logs}"
    --vector-bin "${VECTOR_BIN:-vector}"
    --search-path "$SEARCH_PATH"
  )
  if has_beszel; then
    args+=(--beszel-bin "$BESZEL_BIN")
  fi
  MONITOR_CONFIG_DIR="$CONFIG_DIR" MONITOR_DATA_DIR="$DATA_ROOT" \
    "$mhm_bin" "${args[@]}"
}

sync_hub_runtime_files() {
  local strict="${1:-false}"
  if has_beszel; then
    cp "$REPO_DIR/scripts/run-beszel-agent.sh" "$CONFIG_DIR/run-beszel-agent.sh" || return 1
    chmod 700 "$CONFIG_DIR/run-beszel-agent.sh" || return 1
  fi
  cp "$REPO_DIR/scripts/watchdog-self.sh" "$CONFIG_DIR/watchdog-self.sh" || return 1
  cp "$REPO_DIR/scripts/run-cloudflared.sh" "$CONFIG_DIR/run-cloudflared.sh" || return 1
  chmod 700 "$CONFIG_DIR/watchdog-self.sh" "$CONFIG_DIR/run-cloudflared.sh" || return 1

  local mhm_bin=""
  mhm_bin="$(resolve_installed_mhm || true)"
  if [[ -z "$mhm_bin" || ! -x "$mhm_bin" ]] || ! "$mhm_bin" deploy --help >/dev/null 2>&1; then
    if [[ "$strict" == "true" ]]; then
      require_deploy_mhm "$mhm_bin" >/dev/null || return 1
    else
      echo "[WARN] 当前已安装的 mhm 缺失或版本过旧（不支持 deploy 子命令），跳过重生成 plist，照旧加载现有配置。" >&2
      refresh_effective_config
      return 0
    fi
  fi

  write_plists "$mhm_bin" || return 1
  refresh_effective_config "$mhm_bin"

  if "$mhm_bin" deploy sync-vector-sinks --help >/dev/null 2>&1; then
    MONITOR_CONFIG_DIR="$CONFIG_DIR" MONITOR_DATA_DIR="$DATA_ROOT" \
      "$mhm_bin" deploy sync-vector-sinks --no-reload || return 1
  fi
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

# 全新 Mac 首次部署时，自动为本机 Beszel 创建管理员用户并注册初始本机节点，免去手动访问 Beszel 后台点配
bootstrap_beszel_local_host() {
  local db_path="$DATA_ROOT/beszel/data.db"

  for _ in $(seq 1 25); do
    curl -fsS "${EFF_BESZEL_URL}/api/health" >/dev/null 2>&1 && break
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
  host_name="$(query_local_host_name)"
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

  python3 - "${EFF_BESZEL_URL}" "$admin_email" "$admin_pass" "$host_name" <<'PY'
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
    print(f"[WARN] Beszel 自动注册失败（可手动访问 {base} 添加）：HTTP {e.code} {detail}")
except Exception as e:
    print(f"[WARN] Beszel 自动注册跳过（可手动访问 {base} 添加）：{e}")
PY
}

PREPARED_BUNDLE_TMP=""
PREPARED_BUNDLE_DIR=""
STAGED_MHM_BIN=""

cleanup_prepared_bundle() {
  if [[ -n "${PREPARED_BUNDLE_TMP:-}" && -d "$PREPARED_BUNDLE_TMP" ]]; then
    rm -rf "$PREPARED_BUNDLE_TMP"
  fi
  PREPARED_BUNDLE_TMP=""
  PREPARED_BUNDLE_DIR=""
  STAGED_MHM_BIN=""
}

trap 'cleanup_prepared_bundle' EXIT

prepare_bundle_dir() {
  cleanup_prepared_bundle
  PREPARED_BUNDLE_TMP="$(mktemp -d)"

  if [[ -n "${MHM_PREBUILT_TARBALL:-}" && -f "${MHM_PREBUILT_TARBALL}" ]]; then
    echo ">>> 使用官方预构建 Rust Release 产物（免本地编译，零 Node 运行时）..."
    tar -xzf "$MHM_PREBUILT_TARBALL" -C "$PREPARED_BUNDLE_TMP"
    local pkg_root
    pkg_root="$(find "$PREPARED_BUNDLE_TMP" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
    [[ -z "$pkg_root" ]] && pkg_root="$PREPARED_BUNDLE_TMP"

    local bin_src=""
    if [[ -f "$pkg_root/bin/mhm" ]]; then
      bin_src="$pkg_root/bin/mhm"
    elif [[ -f "$pkg_root/mhm" ]]; then
      bin_src="$pkg_root/mhm"
    fi

    if [[ -z "$bin_src" || ! -f "$pkg_root/web/index.html" ]]; then
      echo "预构建包缺少必要运行文件（bin/mhm 或 web/index.html）" >&2
      exit 1
    fi

    chmod 755 "$bin_src"
    PREPARED_BUNDLE_DIR="$pkg_root"
    STAGED_MHM_BIN="$bin_src"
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

    local pkg_ver commit_sha built_at build_src build_tag
    pkg_ver="$(awk -F'"' '/^version = / {print $2; exit}' "$REPO_DIR/backend/Cargo.toml" 2>/dev/null || echo "2.0.0")"
    commit_sha="$(git -C "$REPO_DIR" rev-parse --short HEAD 2>/dev/null || echo "local")"
    built_at="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"
    build_src="${MHM_BUILD_SOURCE:-local-build}"
    build_tag="${MHM_BUILD_TAG:-v${pkg_ver}}"

    PREPARED_BUNDLE_DIR="$PREPARED_BUNDLE_TMP/bundle"
    stage_bundle_dir \
      "$PREPARED_BUNDLE_DIR" \
      "$REPO_DIR/backend/target/release/mhm" \
      "$REPO_DIR/frontend/dist" \
      "$REPO_DIR/skills/mac-host-monitor" \
      "$pkg_ver" \
      "$build_tag" \
      "$commit_sha" \
      "$built_at" \
      "$build_src"
    STAGED_MHM_BIN="$PREPARED_BUNDLE_DIR/bin/mhm"
  fi
}

install_prepared_bundle() {
  echo ">>> 校验并原子切换运行产物 (mhm version --json)..."
  local wrapper_path=""
  wrapper_path="$(MONITOR_CONFIG_DIR="$CONFIG_DIR" MONITOR_DATA_DIR="$DATA_ROOT" \
    "$STAGED_MHM_BIN" deploy install-bundle \
      --source "$PREPARED_BUNDLE_DIR" \
      --bin-dir "${BREW_PREFIX}/bin")"

  local pkg_ver commit_sha
  pkg_ver="$(awk -F'"' '/"version"/ {print $4; exit}' "$APP_RUNTIME_DIR/build-meta.json" 2>/dev/null || echo "release")"
  commit_sha="$(awk -F'"' '/"commit"/ {print $4; exit}' "$APP_RUNTIME_DIR/build-meta.json" 2>/dev/null || echo "release")"

  cleanup_prepared_bundle
  if [[ -n "$wrapper_path" ]]; then
    echo "[OK] 已安装全局 CLI 命令：${wrapper_path}"
  fi
  echo "[OK] 已原子同步运行产物到 $APP_RUNTIME_DIR (v${pkg_ver}, ${commit_sha})"
}

build_and_stage_app() {
  prepare_bundle_dir
  install_prepared_bundle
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
    if curl -fsS "${EFF_WEB_URL}/api/health" >/dev/null 2>&1; then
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
  "$ts" serve --bg --https=443 --yes "${EFF_WEB_URL}"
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
  local mhm_bin
  mhm_bin="$(require_deploy_mhm)"
  MONITOR_CONFIG_DIR="$CONFIG_DIR" MONITOR_DATA_DIR="$DATA_ROOT" \
    "$mhm_bin" deploy write-plists node --mhm-bin "$APP_RUNTIME_DIR/bin/mhm"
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
  echo "[OK] Sub-Node 运行产物就绪（可执行 mhm join --hub <HUB_URL> --token <CODE> 完成配对）。${docker_sock:+（Docker Socket: ${docker_sock}）}"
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

  local need_vector_render="false"
  if [[ "$reset_cfg" == "true" || ! -f "$CONFIG_DIR/vector.yaml" ]]; then
    need_vector_render="true"
  else
    echo "[KEEP] 保留已有 $CONFIG_DIR/vector.yaml（如需恢复模板可传 --reset-config）"
    echo ">>> 校验 Vector 配置..."
    "$VECTOR_BIN" validate --no-environment --config-yaml "$CONFIG_DIR/vector.yaml" --config-dir "$CONFIG_DIR/vector.d"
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

  prepare_bundle_dir

  if [[ "$need_vector_render" == "true" ]]; then
    local render_args=(deploy render-vector)
    [[ "$reset_cfg" == "true" ]] && render_args+=(--reset)
    if [[ -n "$docker_sock" ]]; then
      render_args+=(--docker-socket "$docker_sock")
    else
      render_args+=(--no-docker)
    fi
    MONITOR_CONFIG_DIR="$CONFIG_DIR" MONITOR_DATA_DIR="$DATA_ROOT" \
      "$STAGED_MHM_BIN" "${render_args[@]}"
    echo "[OK] 已生成 $CONFIG_DIR/vector.yaml${docker_sock:+（检测到容器 Socket: ${docker_sock}）}"
    echo ">>> 校验 Vector 配置..."
    "$VECTOR_BIN" validate --no-environment --config-yaml "$CONFIG_DIR/vector.yaml" --config-dir "$CONFIG_DIR/vector.d"
  fi

  install_prepared_bundle

  local resolved_host
  resolved_host="$(query_local_host_name)"
  echo ">>> 生成 LaunchAgents 并同步日志去向（本机默认主机名：${resolved_host}）..."
  sync_hub_runtime_files "true"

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

  echo ">>> 启动采集器、一体化监控台 (:${EFF_WEB_PORT})、节点网关 (:${EFF_NODE_GATEWAY_PORT}) 与看门狗..."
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

start_services_only() {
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

cmd_start() {
  local regen_rc=0
  if [[ -f "$LAUNCH_AGENTS_DIR/local.monitor.web.plist" ]]; then
    if ! sync_hub_runtime_files "false"; then
      regen_rc=1
      echo "[WARN] 配置没有更新，按现有配置启动全部服务。" >&2
    fi
  fi
  start_services_only
  return "$regen_rc"
}

cmd_restart() {
  local regen_rc=0
  if [[ -f "$LAUNCH_AGENTS_DIR/local.monitor.web.plist" ]]; then
    if ! sync_hub_runtime_files "false"; then
      regen_rc=1
      echo "[WARN] 配置没有更新，按现有配置重启全部服务。" >&2
    fi
  fi
  cmd_stop
  start_services_only
  return "$regen_rc"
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
  refresh_effective_config
  if curl -fsS "${EFF_WEB_URL}/api/health" >/dev/null 2>&1; then
    echo "  [OK] 一体化监控台   -> ${EFF_WEB_URL} (唯一主入口)"
  else
    echo "  [ERR] 一体化监控台未响应 (${EFF_WEB_URL})"
  fi

  local gw_enabled_lc
  gw_enabled_lc="$(printf '%s' "$EFF_NODE_GATEWAY_ENABLED" | tr '[:upper:]' '[:lower:]')"
  if [[ "$gw_enabled_lc" == "false" || "$gw_enabled_lc" == "0" ]]; then
    echo "  [OFF] 节点接入网关已禁用 (NODE_GATEWAY_ENABLED=${EFF_NODE_GATEWAY_ENABLED})"
  elif curl -fsS "${EFF_GATEWAY_URL}/api/node/ping" >/dev/null 2>&1; then
    echo "  [OK] 节点接入网关   -> http://${EFF_NODE_GATEWAY_HOST}:${EFF_NODE_GATEWAY_PORT} (配对与子机回传)"
  elif [[ -f "$LAUNCH_AGENTS_DIR/${NODE_AGENT_LABEL}.plist" ]]; then
    echo "  [NODE] 子节点模式   -> outbound 主动连接 Hub"
  else
    echo "  [WARN] 节点接入网关未响应 (${EFF_GATEWAY_URL})"
  fi

  if curl -fsS "${EFF_BESZEL_URL}/api/health" >/dev/null 2>&1; then
    echo "  [OK] Beszel 兼容层  -> ${EFF_BESZEL_HTTP} (可选 Linux/NAS 扩展)"
  else
    echo "  [OPTIONAL] Beszel 未启用（原生 Mac Hub/Sub-Node 无需此组件）"
  fi

  if curl -fsS "${EFF_VICTORIALOGS_URL}/health" >/dev/null 2>&1; then
    echo "  [OK] VictoriaLogs   -> ${EFF_VICTORIALOGS_HTTP} (同域 /select/vmui/)"
  elif [[ -f "$LAUNCH_AGENTS_DIR/${NODE_AGENT_LABEL}.plist" ]]; then
    echo "  [NODE] 日志转发至 Hub /api/node/logs/ingest"
  else
    echo "  [ERR] VictoriaLogs 未响应 (${EFF_VICTORIALOGS_URL})"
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
    node|node-agent)      tail -n 60 -f "$LOG_DIR/node-agent.log" ;;
    beszel-hub|hub)       tail -n 60 -f "$LOG_DIR/beszel-hub.log" ;;
    beszel-agent|agent)   tail -n 60 -f "$LOG_DIR/beszel-agent.log" ;;
    victorialogs|vl|logs) tail -n 60 -f "$LOG_DIR/victorialogs.log" "$LOG_DIR/victorialogs.err.log" ;;
    vector)               tail -n 60 -f "$LOG_DIR/vector.log" "$LOG_DIR/vector.err.log" ;;
    watchdog)             tail -n 60 -f "$LOG_DIR/watchdog.log" ;;
    cloudflared|tunnel)   tail -n 60 -f "$LOG_DIR/cloudflared.log" ;;
    updater)              tail -n 60 -f "$LOG_DIR/updater.log" ;;
    all)                  tail -n 25 "$LOG_DIR"/*.log ;;
    *)
      echo "可选服务名：web | node | beszel-hub | beszel-agent | victorialogs | vector | watchdog | cloudflared | updater | all" >&2
      exit 1
      ;;
  esac
}

cmd_uninstall() {
  # 最先卸掉更新任务，以免卸载途中它还在重启服务
  bootout_label "$UPDATER_LABEL"
  rm -f "$DATA_ROOT/${UPDATER_LABEL}.plist"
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
                    启动 Hub 主控服务 (:${EFF_WEB_PORT}) 与节点网关 (:${EFF_NODE_GATEWAY_PORT})（Beszel 为可选扩展）
  install-node      仅分发 Sub-Node 运行时与 mhm CLI（供 --node 配对脚本调用，不启动 Hub 服务）
  upgrade-node      保留已有 node.env 节点身份，就地升级 Sub-Node 运行时并重写 local.monitor.node.plist
  build             本地开发快速构建前后端与 CLI，并仅平滑重启 Web 进程（不断日志与 Tunnel）
  update [args]     通过 mhm CLI 检查或升级至最新官方 GitHub Release（如 update --check）
  start             启动全部服务（Hub 模式下自动按 monitor.env 同步 plist 与日志去向）
  stop              停止全部服务
  restart           重启全部服务（修改 monitor.env 后执行此命令即可生效）
  status            查看服务 PID、HTTP 健康状态与入口状态
  sync-key          将 Beszel Hub 公钥同步到 beszel-agent.env 并重启 Agent
  bootstrap-beszel  补齐 Beszel 管理员用户与本机系统注册（适用于 systems 为空时）
  tunnel-on         启动 Cloudflare Tunnel LaunchAgent（需先配置 ~/.config/macmini-monitor/cloudflared.env）
  tunnel-off        停止 Cloudflare Tunnel LaunchAgent
  tailscale-on      开启 Tailscale Serve HTTPS 入口 (443 -> ${EFF_WEB_URL})
  tailscale-off     关闭 Tailscale Serve 代理
  logs [service]    查看运行日志（web | node | beszel-hub | beszel-agent | victorialogs | vector | watchdog | cloudflared | updater | all）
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
  restart)       cmd_restart ;;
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
