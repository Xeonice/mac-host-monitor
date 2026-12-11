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

REPO_URL="${MHM_REPO_URL:-https://github.com/Xeonice/mac-host-monitor.git}"
BRANCH="${MHM_BRANCH:-main}"
INSTALL_DIR="${MHM_INSTALL_DIR:-$HOME/mac-host-monitor}"
SKIP_BREW="${MHM_SKIP_BREW:-0}"

log()  { printf '[mac-host-monitor] %s\n' "$*"; }
warn() { printf '[mac-host-monitor][WARN] %s\n' "$*" >&2; }
die()  { printf '[mac-host-monitor][ERROR] %s\n' "$*" >&2; exit 1; }

if [[ "$(uname -s)" != "Darwin" ]]; then
  die "Mac Host Monitor Hub is designed for macOS (Apple Silicon & Intel). For Linux/NAS worker nodes, see https://hostmonitor.douglasdong.com/#multi-node"
fi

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

  install_formula_if_missing() {
    local bin_name="$1"
    local formula="$2"
    if ! command -v "$bin_name" >/dev/null 2>&1; then
      log "Installing ${formula} via Homebrew..."
      brew install "$formula"
    fi
  }

  install_formula_if_missing beszel beszel
  install_formula_if_missing victoria-logs victorialogs
  install_formula_if_missing vector vectordotdev/brew/vector
  install_formula_if_missing node node
  install_formula_if_missing pnpm pnpm

  if [[ "$ARCH" == "arm64" ]]; then
    if ! command -v macmon >/dev/null 2>&1; then
      log "Installing macmon for Apple Silicon GPU/power/fan/thermal telemetry..."
      brew install macmon || warn "macmon install failed; continuing with degraded Apple Silicon telemetry"
    fi
  fi
fi

# Verify Node >= 22.18 (required for built-in node:sqlite)
NODE_MAJOR="$(node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo 0)"
if (( NODE_MAJOR < 22 )); then
  die "Node.js >= 22.18 is required (found $(node -v 2>/dev/null || echo none)). Run: brew install node"
fi

if [[ -d "$INSTALL_DIR/.git" ]]; then
  log "Updating existing repository at $INSTALL_DIR..."
  git -C "$INSTALL_DIR" fetch --depth=1 origin "$BRANCH"
  if [[ -z "$(git -C "$INSTALL_DIR" status --porcelain)" ]]; then
    git -C "$INSTALL_DIR" checkout "$BRANCH" >/dev/null 2>&1 || true
    git -C "$INSTALL_DIR" merge --ff-only "origin/$BRANCH" || warn "Could not fast-forward $INSTALL_DIR; keeping current checkout"
  else
    warn "Local modifications detected in $INSTALL_DIR; skipping git pull"
  fi
else
  log "Cloning repository to $INSTALL_DIR..."
  git clone --depth=1 --branch "$BRANCH" "$REPO_URL" "$INSTALL_DIR"
fi

log "Installing dashboard dependencies..."
(
  cd "$INSTALL_DIR/app"
  pnpm install --frozen-lockfile 2>/dev/null || pnpm install
)

if [[ -n "${MHM_HOST_NAME:-}" ]]; then
  export LOCAL_HOST_NAME="$MHM_HOST_NAME"
fi

log "Installing LaunchAgents, building app + mhm CLI, and starting services..."
(
  cd "$INSTALL_DIR"
  ./scripts/manage.sh install
)

log "Installation complete!"
printf '\n'
printf '  Dashboard:  http://127.0.0.1:8095\n'
printf '  CLI tool:   %s\n' "$(command -v mhm || echo "$HOME/.local/bin/mhm")"
printf '  Next step:  mhm discover --json   (scan local services to monitor)\n'
printf '              mhm doctor --json     (verify installation health)\n\n'
