#!/usr/bin/env bash
# Mac Host Monitor — One-command macOS installer (human & AI Agent friendly)
# Official site: https://hostmonitor.douglasdong.com
# Repository:    https://github.com/Xeonice/mac-host-monitor (GPLv3)
#
# Usage:
#   curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash
#
# Optional environment variables:
#   MHM_INSTALL_DIR   Target clone directory (default: ~/mac-host-monitor)
#   MHM_HOST_NAME     Override display hostname (default: current Mac hostname)
#   MHM_REPO_URL      Custom git clone URL (default: https://github.com/Xeonice/mac-host-monitor.git)
#   MHM_BRANCH        Git branch (default: main)
#   MHM_SKIP_BREW     Set to 1 to skip brew install checks

set -euo pipefail

log()  { printf '[mac-host-monitor] %s\n' "$*"; }
warn() { printf '[mac-host-monitor][WARN] %s\n' "$*" >&2; }
die()  { printf '[mac-host-monitor][ERROR] %s\n' "$*" >&2; exit 1; }

node_meets_min() {
  local bin="$1"
  [[ -x "$bin" ]] || return 1
  "$bin" -e 'const [maj, min] = process.versions.node.split(".").map(Number); process.exit(maj > 22 || (maj === 22 && min >= 18) ? 0 : 1);' >/dev/null 2>&1
}

install_formula_if_missing() {
  local bin_name="$1"
  local formula="$2"
  if ! command -v "$bin_name" >/dev/null 2>&1; then
    log "Installing ${formula} via Homebrew..."
    NONINTERACTIVE=1 HOMEBREW_NO_AUTO_UPDATE=1 brew install "$formula" </dev/null
  fi
}

main() {
  local REPO_URL="${MHM_REPO_URL:-https://github.com/Xeonice/mac-host-monitor.git}"
  local BRANCH="${MHM_BRANCH:-main}"
  local INSTALL_DIR="${MHM_INSTALL_DIR:-$HOME/mac-host-monitor}"
  local SKIP_BREW="${MHM_SKIP_BREW:-0}"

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

    install_formula_if_missing beszel beszel
    install_formula_if_missing beszel-agent beszel-agent
    install_formula_if_missing victoria-logs victorialogs
    install_formula_if_missing vector vectordotdev/brew/vector
    install_formula_if_missing node node
    install_formula_if_missing pnpm pnpm

    if [[ "$ARCH" == "arm64" ]]; then
      if ! command -v macmon >/dev/null 2>&1; then
        log "Installing macmon for Apple Silicon GPU/power/fan/thermal telemetry..."
        NONINTERACTIVE=1 HOMEBREW_NO_AUTO_UPDATE=1 brew install macmon </dev/null \
          || warn "macmon install failed; continuing with degraded Apple Silicon telemetry"
      fi
    fi
  fi

  # Verify Node >= 22.18 (required for built-in node:sqlite)
  local NODE_CUR
  NODE_CUR="$(command -v node 2>/dev/null || true)"
  if ! node_meets_min "$NODE_CUR"; then
    if [[ "$SKIP_BREW" != "1" ]] && command -v brew >/dev/null 2>&1; then
      log "Upgrading Node.js via Homebrew (requires >= 22.18 for node:sqlite)..."
      NONINTERACTIVE=1 HOMEBREW_NO_AUTO_UPDATE=1 brew install node </dev/null || true
      NODE_CUR="${BREW_PREFIX}/bin/node"
    fi
  fi
  if ! node_meets_min "$NODE_CUR"; then
    die "Node.js >= 22.18 is required (found $(node -v 2>/dev/null || echo none)). Run: brew install node"
  fi

  if [[ -d "$INSTALL_DIR/.git" ]]; then
    log "Updating existing repository at $INSTALL_DIR..."
    git -C "$INSTALL_DIR" fetch --depth=1 origin "$BRANCH" </dev/null
    if [[ -z "$(git -C "$INSTALL_DIR" status --porcelain)" ]]; then
      git -C "$INSTALL_DIR" checkout "$BRANCH" >/dev/null 2>&1 </dev/null || true
      git -C "$INSTALL_DIR" merge --ff-only "origin/$BRANCH" </dev/null \
        || warn "Could not fast-forward $INSTALL_DIR; keeping current checkout"
    else
      warn "Local modifications detected in $INSTALL_DIR; skipping git pull"
    fi
  else
    log "Cloning repository to $INSTALL_DIR..."
    git clone --depth=1 --branch "$BRANCH" "$REPO_URL" "$INSTALL_DIR" </dev/null
  fi

  log "Installing dashboard dependencies..."
  (
    cd "$INSTALL_DIR/app"
    pnpm install --frozen-lockfile </dev/null 2>/dev/null || pnpm install </dev/null
  )

  if [[ -n "${MHM_HOST_NAME:-}" ]]; then
    export LOCAL_HOST_NAME="$MHM_HOST_NAME"
  fi

  log "Installing LaunchAgents, building app + mhm CLI, and starting services..."
  (
    cd "$INSTALL_DIR"
    ./scripts/manage.sh install </dev/null
  )

  log "Installation complete!"
  printf '\n'
  printf '  Dashboard:  http://127.0.0.1:8095\n'
  printf '  CLI tool:   %s\n' "$(command -v mhm || echo "$HOME/.local/bin/mhm")"
  printf '  Next step:  mhm discover --json   (scan local services to monitor)\n'
  printf '              mhm doctor --json     (verify installation health)\n\n'
}

main "$@"
