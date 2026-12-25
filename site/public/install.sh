#!/usr/bin/env bash
# Mac Host Monitor — One-command macOS installer (human & AI Agent friendly)
# Official site: https://hostmonitor.douglasdong.com
# Repository:    https://github.com/Xeonice/mac-host-monitor (GPLv3)
#
# Usage:
#   Hub Mac (default):
#     curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash
#   Paired Sub-Node Mac (lightweight outbound agent, zero listening ports):
#     curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash -s -- --node --hub <HUB_URL> --token <CODE>
#   Hub Mac with optional Beszel legacy Linux/NAS bridge:
#     curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash -s -- --with-beszel
#
# Optional environment variables:
#   MHM_INSTALL_DIR   Target clone directory (default: ~/mac-host-monitor)
#   MHM_HOST_NAME     Override display hostname (default: current Mac hostname)
#   MHM_REPO_URL      Custom git clone URL (default: https://github.com/Xeonice/mac-host-monitor.git)
#   MHM_VERSION       Pin a specific GitHub Release tag (e.g. v2.0.0)
#   MHM_BRANCH        Override git branch (disables latest Release lookup, e.g. main)
#   MHM_WITH_BESZEL   Set to 1 to also install beszel/beszel-agent on Hub
#   MHM_SKIP_BREW     Set to 1 to skip brew install checks

set -euo pipefail

log()  { printf '[mac-host-monitor] %s\n' "$*"; }
warn() { printf '[mac-host-monitor][WARN] %s\n' "$*" >&2; }
die()  { printf '[mac-host-monitor][ERROR] %s\n' "$*" >&2; exit 1; }

usage() {
  cat <<'EOF'
Mac Host Monitor Installer

Hub (default):
  curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash
  curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash -s -- --with-beszel

Paired Sub-Node Mac:
  curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash -s -- --node --hub <HUB_URL> --token <CODE> [--name <HOST_NAME>]
  curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash -s -- --node --upgrade
EOF
}

install_formula_if_missing() {
  local bin_name="$1"
  local formula="$2"
  if ! command -v "$bin_name" >/dev/null 2>&1; then
    log "Installing ${formula} via Homebrew..."
    NONINTERACTIVE=1 HOMEBREW_NO_AUTO_UPDATE=1 brew install "$formula" </dev/null
  fi
}

resolve_latest_release_tag() {
  local api_url="https://api.github.com/repos/Xeonice/mac-host-monitor/releases/latest"
  local tag=""
  tag="$(curl -fsSL --max-time 8 -H 'Accept: application/vnd.github+json' "$api_url" 2>/dev/null \
    | grep -oE '"tag_name"[[:space:]]*:[[:space:]]*"v[0-9]+\.[0-9]+\.[0-9]+[^"]*"' \
    | head -n 1 \
    | sed -E 's/.*"([^"]+)"$/\1/' || true)"
  printf '%s' "$tag"
}

download_prebuilt_release() {
  local tag="$1"
  local out_dir="$2"
  local arch="$3"
  local base_url="https://github.com/Xeonice/mac-host-monitor/releases/download/${tag}"
  local arch_tarball="mac-host-monitor-${tag}-darwin-${arch}.tar.gz"
  local legacy_tarball="mac-host-monitor-${tag}-dist.tar.gz"
  local tarball_name=""
  local tarball_path=""
  local sums_path="${out_dir}/SHA256SUMS.txt"

  if curl -fsSL --max-time 60 "${base_url}/${arch_tarball}" -o "${out_dir}/${arch_tarball}" 2>/dev/null; then
    tarball_name="$arch_tarball"
    tarball_path="${out_dir}/${arch_tarball}"
  elif curl -fsSL --max-time 60 "${base_url}/${legacy_tarball}" -o "${out_dir}/${legacy_tarball}" 2>/dev/null; then
    tarball_name="$legacy_tarball"
    tarball_path="${out_dir}/${legacy_tarball}"
  else
    return 1
  fi

  if ! curl -fsSL --max-time 15 "${base_url}/SHA256SUMS.txt" -o "$sums_path" 2>/dev/null; then
    warn "SHA256SUMS.txt unavailable for ${tag}; falling back to source build"
    rm -f "$tarball_path"
    return 1
  fi

  local expected actual
  expected="$(awk -v f="$tarball_name" '{n=$2; sub(/^.*\//, "", n); sub(/^\*/, "", n); if (n == f) { print tolower($1); exit }}' "$sums_path")"
  if [[ -z "$expected" ]]; then
    warn "No SHA256 entry for ${tarball_name} in SHA256SUMS.txt; falling back to source build"
    rm -f "$tarball_path"
    return 1
  fi

  actual="$(shasum -a 256 "$tarball_path" | awk '{print tolower($1)}')"
  if [[ "$actual" != "$expected" ]]; then
    warn "SHA256 mismatch for ${tarball_name}; falling back to source build"
    rm -f "$tarball_path"
    return 1
  fi

  printf '%s' "$tarball_path"
  return 0
}

main() {
  # Prevent Corepack / pnpm from walking up into an unrelated ~/package.json packageManager field
  export COREPACK_ENABLE_STRICT=0
  export npm_config_manage_package_manager_versions=false

  local REPO_URL="${MHM_REPO_URL:-https://github.com/Xeonice/mac-host-monitor.git}"
  local EXPLICIT_BRANCH="${MHM_BRANCH:-}"
  local EXPLICIT_VERSION="${MHM_VERSION:-}"
  local INSTALL_DIR="${MHM_INSTALL_DIR:-$HOME/mac-host-monitor}"
  local SKIP_BREW="${MHM_SKIP_BREW:-0}"
  local NODE_MODE="${MHM_NODE_MODE:-0}"
  local UPGRADE_MODE="0"
  local HUB_URL="${MHM_HUB_URL:-}"
  local PAIR_TOKEN="${MHM_PAIR_TOKEN:-}"
  local NODE_NAME="${MHM_HOST_NAME:-}"
  local WITH_BESZEL="${MHM_WITH_BESZEL:-0}"

  while [[ $# -gt 0 ]]; do
    case "$1" in
      --node)
        NODE_MODE="1"
        shift
        ;;
      --upgrade)
        UPGRADE_MODE="1"
        shift
        ;;
      --hub)
        HUB_URL="${2:-}"
        shift 2
        ;;
      --hub=*)
        HUB_URL="${1#*=}"
        shift
        ;;
      --token)
        PAIR_TOKEN="${2:-}"
        shift 2
        ;;
      --token=*)
        PAIR_TOKEN="${1#*=}"
        shift
        ;;
      --name)
        NODE_NAME="${2:-}"
        shift 2
        ;;
      --name=*)
        NODE_NAME="${1#*=}"
        shift
        ;;
      --with-beszel)
        WITH_BESZEL="1"
        shift
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        die "Unknown argument: $1"
        ;;
    esac
  done

  local EXISTING_NODE_ENV="${MONITOR_CONFIG_DIR:-$HOME/.config/macmini-monitor}/node.env"
  if [[ "$NODE_MODE" == "1" ]]; then
    if [[ "$UPGRADE_MODE" != "1" && -z "$HUB_URL" && -z "$PAIR_TOKEN" && -f "$EXISTING_NODE_ENV" ]]; then
      UPGRADE_MODE="1"
      log "Detected existing ${EXISTING_NODE_ENV}; switching to in-place --upgrade mode (preserving node identity)."
    fi
    if [[ "$UPGRADE_MODE" == "1" ]]; then
      [[ -f "$EXISTING_NODE_ENV" ]] || die "--node --upgrade requires existing ${EXISTING_NODE_ENV}; pair first with --hub <HUB_URL> --token <CODE>"
    else
      [[ -n "$HUB_URL" ]] || die "--node mode requires --hub <HUB_URL>"
      [[ -n "$PAIR_TOKEN" ]] || die "--node mode requires --token <PAIRING_CODE>"
    fi
  fi

  if [[ "$(uname -s)" != "Darwin" ]]; then
    die "Mac Host Monitor Hub is designed for macOS (Apple Silicon & Intel). For Linux/NAS worker nodes, see https://hostmonitor.douglasdong.com/#multi-node"
  fi

  local ARCH BREW_PREFIX
  ARCH="$(uname -m)"
  if [[ "$ARCH" == "arm64" && -d /opt/homebrew ]]; then
    BREW_PREFIX="/opt/homebrew"
  else
    BREW_PREFIX="/usr/local"
  fi
  export PATH="${BREW_PREFIX}/bin:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$PATH"

  command -v git >/dev/null 2>&1 || die "git is required. Run: xcode-select --install"

  if [[ "$SKIP_BREW" != "1" ]]; then
    if ! command -v brew >/dev/null 2>&1; then
      die "Homebrew is required. Install it from https://brew.sh and re-run this script."
    fi

    install_formula_if_missing vector vectordotdev/brew/vector

    if [[ "$NODE_MODE" != "1" ]]; then
      install_formula_if_missing victoria-logs victorialogs
      if [[ "$WITH_BESZEL" == "1" ]] || command -v beszel >/dev/null 2>&1; then
        install_formula_if_missing beszel beszel
        install_formula_if_missing beszel-agent beszel-agent
      fi
    fi

    if [[ "$ARCH" == "arm64" ]]; then
      if ! command -v macmon >/dev/null 2>&1; then
        log "Installing macmon for Apple Silicon GPU/power/fan/thermal telemetry..."
        NONINTERACTIVE=1 HOMEBREW_NO_AUTO_UPDATE=1 brew install macmon </dev/null \
          || warn "macmon install failed; continuing with degraded Apple Silicon telemetry"
      fi
    fi
  fi

  # Resolve official GitHub Release tag by default (unless MHM_BRANCH is explicitly set)
  local TARGET_REF=""
  local IS_RELEASE_TAG="0"
  if [[ -n "$EXPLICIT_VERSION" ]]; then
    TARGET_REF="$EXPLICIT_VERSION"
    IS_RELEASE_TAG="1"
  elif [[ -n "$EXPLICIT_BRANCH" ]]; then
    TARGET_REF="$EXPLICIT_BRANCH"
  else
    local LATEST_TAG=""
    LATEST_TAG="$(resolve_latest_release_tag || true)"
    if [[ -n "$LATEST_TAG" ]]; then
      TARGET_REF="$LATEST_TAG"
      IS_RELEASE_TAG="1"
      log "Installing latest official GitHub Release: $TARGET_REF"
    else
      TARGET_REF="main"
      log "No official GitHub Release found yet; installing from branch: $TARGET_REF"
    fi
  fi

  if [[ -d "$INSTALL_DIR/.git" ]]; then
    log "Updating existing repository at $INSTALL_DIR ($TARGET_REF)..."
    if [[ -z "$(git -C "$INSTALL_DIR" status --porcelain)" ]]; then
      if [[ "$IS_RELEASE_TAG" == "1" ]]; then
        git -C "$INSTALL_DIR" fetch --depth=1 origin "refs/tags/${TARGET_REF}:refs/tags/${TARGET_REF}" </dev/null
        git -C "$INSTALL_DIR" checkout --detach "refs/tags/${TARGET_REF}" </dev/null
      else
        git -C "$INSTALL_DIR" fetch --depth=1 origin "$TARGET_REF" </dev/null
        git -C "$INSTALL_DIR" checkout -B "$TARGET_REF" FETCH_HEAD </dev/null
      fi
    else
      warn "Local modifications detected in $INSTALL_DIR; skipping git update"
    fi
  else
    log "Cloning repository ($TARGET_REF) to $INSTALL_DIR..."
    git clone --depth=1 --branch "$TARGET_REF" "$REPO_URL" "$INSTALL_DIR" </dev/null
  fi

  _MHM_PREBUILT_TMP=""
  local PREBUILT_TARBALL=""
  if [[ "$IS_RELEASE_TAG" == "1" ]]; then
    _MHM_PREBUILT_TMP="$(mktemp -d)"
    trap '[[ -n "${_MHM_PREBUILT_TMP:-}" ]] && rm -rf "$_MHM_PREBUILT_TMP"' EXIT
    log "Downloading prebuilt Release bundle (${TARGET_REF}, darwin-${ARCH})..."
    if PREBUILT_TARBALL="$(download_prebuilt_release "$TARGET_REF" "$_MHM_PREBUILT_TMP" "$ARCH")"; then
      log "Prebuilt Release verified (SHA256 OK); zero Node.js/Rust compile required."
      export MHM_PREBUILT_TARBALL="$PREBUILT_TARBALL"
      export MHM_BUILD_SOURCE="release-dist"
      export MHM_BUILD_TAG="$TARGET_REF"
    else
      warn "Prebuilt Release asset unavailable; falling back to local source build"
      PREBUILT_TARBALL=""
    fi
  fi

  if [[ -z "$PREBUILT_TARBALL" ]]; then
    export PATH="$HOME/.cargo/bin:$PATH"
    if [[ -d "$INSTALL_DIR/frontend" ]]; then
      command -v cargo >/dev/null 2>&1 || die "Rust toolchain (cargo) is required for source builds. Run: curl https://sh.rustup.rs -sSf | sh (or brew install rust)"
      if [[ "$SKIP_BREW" != "1" ]]; then
        install_formula_if_missing node node
        install_formula_if_missing pnpm pnpm
      fi
      log "Installing frontend SPA dependencies..."
      (
        cd "$INSTALL_DIR/frontend"
        COREPACK_ENABLE_STRICT=0 npm_config_manage_package_manager_versions=false \
          pnpm install --frozen-lockfile </dev/null 2>/dev/null \
          || COREPACK_ENABLE_STRICT=0 npm_config_manage_package_manager_versions=false pnpm install </dev/null
      )
    elif [[ -d "$INSTALL_DIR/app" ]]; then
      if [[ "$SKIP_BREW" != "1" ]]; then
        install_formula_if_missing node node
        install_formula_if_missing pnpm pnpm
      fi
      log "Installing legacy dashboard dependencies..."
      (
        cd "$INSTALL_DIR/app"
        COREPACK_ENABLE_STRICT=0 npm_config_manage_package_manager_versions=false \
          pnpm install --frozen-lockfile </dev/null 2>/dev/null \
          || COREPACK_ENABLE_STRICT=0 npm_config_manage_package_manager_versions=false pnpm install </dev/null
      )
    fi
    if [[ "$IS_RELEASE_TAG" == "1" ]]; then
      export MHM_BUILD_SOURCE="release-source"
      export MHM_BUILD_TAG="$TARGET_REF"
    fi
  fi

  if [[ -n "$NODE_NAME" ]]; then
    export LOCAL_HOST_NAME="$NODE_NAME"
  fi

  if [[ "$NODE_MODE" == "1" ]]; then
    if [[ "$UPGRADE_MODE" == "1" ]]; then
      log "Upgrading existing Sub-Node runtime in place (preserving node.env & identity)..."
      (
        cd "$INSTALL_DIR"
        ./scripts/manage.sh upgrade-node </dev/null
      )

      local MHM_BIN=""
      for cand in "${BREW_PREFIX}/bin/mhm" "${HOME}/.local/bin/mhm" "$(command -v mhm 2>/dev/null || true)"; do
        if [[ -n "$cand" && -x "$cand" ]]; then
          MHM_BIN="$cand"
          break
        fi
      done

      log "Sub-Node in-place upgrade complete!"
      printf '\n'
      printf '  Role:       Paired Sub-Node (preserved existing pairing)\n'
      printf '  CLI tool:   %s\n' "${MHM_BIN:-mhm}"
      printf '  Next step:  mhm doctor --json     (verify sub-node & Hub reachability)\n\n'
      return 0
    fi

    log "Staging Mac Host Monitor Sub-Node runtime + mhm CLI..."
    (
      cd "$INSTALL_DIR"
      ./scripts/manage.sh install-node </dev/null
    )

    local MHM_BIN=""
    for cand in "${BREW_PREFIX}/bin/mhm" "${HOME}/.local/bin/mhm" "$(command -v mhm 2>/dev/null || true)"; do
      if [[ -n "$cand" && -x "$cand" ]]; then
        MHM_BIN="$cand"
        break
      fi
    done
    [[ -x "$MHM_BIN" ]] || die "mhm CLI not found after install-node"

    log "Joining Hub at ${HUB_URL}..."
    if [[ -n "$NODE_NAME" ]]; then
      "$MHM_BIN" join --hub "$HUB_URL" --token "$PAIR_TOKEN" --name "$NODE_NAME" </dev/null
    else
      "$MHM_BIN" join --hub "$HUB_URL" --token "$PAIR_TOKEN" </dev/null
    fi

    log "Sub-Node installation & pairing complete!"
    printf '\n'
    printf '  Role:       Paired Sub-Node (outbound-only, zero open ports)\n'
    printf '  Hub URL:    %s\n' "$HUB_URL"
    printf '  CLI tool:   %s\n' "$MHM_BIN"
    printf '  Next step:  mhm doctor --json     (verify sub-node & Hub reachability)\n'
    printf '              mhm leave             (unpair & stop local.monitor.node)\n\n'
    return 0
  fi

  log "Installing LaunchAgents, deploying app + mhm CLI, and starting Hub services..."
  (
    cd "$INSTALL_DIR"
    ./scripts/manage.sh install </dev/null
  )

  local mhm_cli=""
  mhm_cli="$(command -v mhm 2>/dev/null || echo "$HOME/.local/bin/mhm")"
  local EFF_WEB_URL="" EFF_NODE_GATEWAY_HOST="" EFF_NODE_GATEWAY_PORT=""
  if [[ -x "$mhm_cli" ]] && "$mhm_cli" deploy settings --help >/dev/null 2>&1; then
    local settings_out=""
    if settings_out="$("$mhm_cli" deploy settings 2>/dev/null)" && [[ -n "$settings_out" ]]; then
      eval "$settings_out"
    fi
  fi
  if [[ -z "$EFF_WEB_URL" ]]; then
    EFF_WEB_URL="http://127.0.0.1:${PORT:-${WEB_PORT:-8095}}"
  fi
  EFF_NODE_GATEWAY_HOST="${EFF_NODE_GATEWAY_HOST:-${NODE_GATEWAY_HOST:-0.0.0.0}}"
  EFF_NODE_GATEWAY_PORT="${EFF_NODE_GATEWAY_PORT:-${NODE_GATEWAY_PORT:-8096}}"

  log "Installation complete!"
  printf '\n'
  printf '  Dashboard:    %s\n' "$EFF_WEB_URL"
  printf '  Node Gateway: http://%s:%s (Tailnet/LAN sub-node pairing & telemetry)\n' "$EFF_NODE_GATEWAY_HOST" "$EFF_NODE_GATEWAY_PORT"
  printf '  CLI tool:     %s\n' "$(command -v mhm || echo "$HOME/.local/bin/mhm")"
  printf '  Next step:    mhm discover --json   (scan local services to monitor)\n'
  printf '                mhm doctor --json     (verify installation health)\n'
  printf '                mhm nodes --json      (list Hub & paired Mac sub-nodes)\n'
  printf '                mhm update --check    (check future official Releases)\n\n'
}

main "$@"
