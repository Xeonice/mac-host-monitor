#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FRONTEND_DIR="$REPO_DIR/frontend"
BACKEND_DIR="$REPO_DIR/backend"
BRIDGE_DIR="$REPO_DIR/scripts/legacy-v1-bridge"
OUT_DIR="${MHM_RELEASE_OUT_DIR:-$REPO_DIR/release-dist}"

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
export COREPACK_ENABLE_STRICT=0
export npm_config_manage_package_manager_versions=false

TAG=""
RUST_TARGET=""
SKIP_FRONTEND="0"
LEGACY_BRIDGE="0"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --target)
      RUST_TARGET="${2:-}"
      shift 2
      ;;
    --target=*)
      RUST_TARGET="${1#*=}"
      shift
      ;;
    --skip-frontend)
      SKIP_FRONTEND="1"
      shift
      ;;
    --legacy-bridge)
      LEGACY_BRIDGE="1"
      shift
      ;;
    -h|--help)
      echo "Usage: ./scripts/package-release.sh [TAG] [--target <rust-triple>] [--skip-frontend] [--legacy-bridge]"
      exit 0
      ;;
    *)
      if [[ -z "$TAG" ]]; then
        TAG="$1"
        shift
      else
        echo "[package-release][ERROR] Unknown argument: $1" >&2
        exit 1
      fi
      ;;
  esac
done

PKG_VERSION="$(awk -F'"' '/^version = / {print $2; exit}' "$BACKEND_DIR/Cargo.toml")"
TAG="${TAG:-v${PKG_VERSION}}"
VERSION="${TAG#v}"
COMMIT="$(git -C "$REPO_DIR" rev-parse --short HEAD 2>/dev/null || echo "release")"
BUILT_AT="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"

write_checksums() {
  (
    cd "$OUT_DIR"
    shopt -s nullglob
    tarballs=(mac-host-monitor-"${TAG}"-*.tar.gz)
    if (( ${#tarballs[@]} > 0 )); then
      if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "${tarballs[@]}" > SHA256SUMS.txt
      else
        shasum -a 256 "${tarballs[@]}" > SHA256SUMS.txt
      fi
    fi
  )
}

if [[ "$LEGACY_BRIDGE" == "1" ]]; then
  echo "[package-release] Tag=$TAG Version=$VERSION Mode=legacy-bridge Commit=$COMMIT BuiltAt=$BUILT_AT"
  if [[ ! -f "$BRIDGE_DIR/mhm.mjs" || ! -f "$BRIDGE_DIR/server.mjs" || ! -f "$BRIDGE_DIR/web/index.html" ]]; then
    echo "[package-release][ERROR] Missing legacy bridge files under $BRIDGE_DIR" >&2
    exit 1
  fi
  if command -v node >/dev/null 2>&1; then
    node --check "$BRIDGE_DIR/mhm.mjs"
    node --check "$BRIDGE_DIR/server.mjs"
  fi

  STAGE_ROOT="$(mktemp -d)"
  trap 'rm -rf "$STAGE_ROOT"' EXIT

  PKG_NAME="mac-host-monitor-${TAG}-dist"
  PKG_DIR="$STAGE_ROOT/$PKG_NAME"
  mkdir -p "$PKG_DIR"
  cp "$BRIDGE_DIR/server.mjs" "$PKG_DIR/server.mjs"
  cp "$BRIDGE_DIR/mhm.mjs" "$PKG_DIR/mhm.mjs"
  cp -R "$BRIDGE_DIR/web" "$PKG_DIR/web"
  if [[ -d "$REPO_DIR/skills/mac-host-monitor" ]]; then
    mkdir -p "$PKG_DIR/skills"
    cp -R "$REPO_DIR/skills/mac-host-monitor" "$PKG_DIR/skills/mac-host-monitor"
  fi

  cat > "$PKG_DIR/build-meta.json" <<EOF
{
  "version": "${VERSION}",
  "tag": "${TAG}",
  "commit": "${COMMIT}",
  "builtAt": "${BUILT_AT}",
  "source": "release-dist",
  "bridge": true
}
EOF

  mkdir -p "$OUT_DIR"
  TARBALL="${PKG_NAME}.tar.gz"
  tar -C "$STAGE_ROOT" -czf "$OUT_DIR/$TARBALL" "$PKG_NAME"
  write_checksums
  echo "[package-release] Bridge Artifact: $OUT_DIR/$TARBALL"
  cat "$OUT_DIR/SHA256SUMS.txt"
  exit 0
fi

NATIVE_ARCH="$(uname -m)"
if [[ -n "$RUST_TARGET" ]]; then
  case "$RUST_TARGET" in
    aarch64-apple-darwin) ARCH_SLUG="arm64" ;;
    x86_64-apple-darwin)  ARCH_SLUG="x86_64" ;;
    *)
      echo "[package-release][ERROR] Unsupported target: $RUST_TARGET" >&2
      exit 1
      ;;
  esac
else
  case "$NATIVE_ARCH" in
    arm64)  ARCH_SLUG="arm64" ;;
    x86_64) ARCH_SLUG="x86_64" ;;
    *)
      echo "[package-release][ERROR] Unsupported architecture: $NATIVE_ARCH" >&2
      exit 1
      ;;
  esac
fi

echo "[package-release] Tag=$TAG Version=$VERSION Arch=$ARCH_SLUG Target=${RUST_TARGET:-native} Commit=$COMMIT BuiltAt=$BUILT_AT"

if [[ "$SKIP_FRONTEND" != "1" ]]; then
  (
    cd "$FRONTEND_DIR"
    pnpm run typecheck
    pnpm run build
  )
fi

if [[ ! -f "$FRONTEND_DIR/dist/index.html" ]]; then
  echo "[package-release][ERROR] Missing $FRONTEND_DIR/dist/index.html (build frontend first or omit --skip-frontend)" >&2
  exit 1
fi

if [[ -n "$RUST_TARGET" ]]; then
  (
    cd "$BACKEND_DIR"
    cargo build --release --target "$RUST_TARGET" --bin mhm
  )
  BIN_SRC="$BACKEND_DIR/target/${RUST_TARGET}/release/mhm"
else
  (
    cd "$BACKEND_DIR"
    cargo build --release --bin mhm
  )
  BIN_SRC="$BACKEND_DIR/target/release/mhm"
fi

if [[ ! -x "$BIN_SRC" ]]; then
  echo "[package-release][ERROR] Missing built Rust binary at $BIN_SRC" >&2
  exit 1
fi

STAGE_ROOT="$(mktemp -d)"
trap 'rm -rf "$STAGE_ROOT"' EXIT

PKG_NAME="mac-host-monitor-${TAG}-darwin-${ARCH_SLUG}"
PKG_DIR="$STAGE_ROOT/$PKG_NAME"
mkdir -p "$PKG_DIR/bin"

cp "$BIN_SRC" "$PKG_DIR/bin/mhm"
chmod 755 "$PKG_DIR/bin/mhm"
cp -R "$FRONTEND_DIR/dist" "$PKG_DIR/web"

if [[ -d "$REPO_DIR/skills/mac-host-monitor" ]]; then
  mkdir -p "$PKG_DIR/skills"
  cp -R "$REPO_DIR/skills/mac-host-monitor" "$PKG_DIR/skills/mac-host-monitor"
fi

cat > "$PKG_DIR/build-meta.json" <<EOF
{
  "version": "${VERSION}",
  "tag": "${TAG}",
  "commit": "${COMMIT}",
  "builtAt": "${BUILT_AT}",
  "source": "release-dist",
  "arch": "${ARCH_SLUG}"
}
EOF

if [[ "$ARCH_SLUG" == "$NATIVE_ARCH" ]]; then
  echo "[package-release] Smoke-testing native binary..."
  env -u MONITOR_DATA_DIR "$PKG_DIR/bin/mhm" version --json >/dev/null
fi

mkdir -p "$OUT_DIR"
TARBALL="${PKG_NAME}.tar.gz"
tar -C "$STAGE_ROOT" -czf "$OUT_DIR/$TARBALL" "$PKG_NAME"
write_checksums

echo "[package-release] Artifact: $OUT_DIR/$TARBALL"
cat "$OUT_DIR/SHA256SUMS.txt"
