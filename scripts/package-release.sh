#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_DIR="$REPO_DIR/app"
OUT_DIR="${MHM_RELEASE_OUT_DIR:-$REPO_DIR/release-dist}"

PKG_VERSION="$(node -p "require('$APP_DIR/package.json').version")"
TAG="${1:-v${PKG_VERSION}}"
VERSION="${TAG#v}"
COMMIT="$(git -C "$REPO_DIR" rev-parse --short HEAD 2>/dev/null || echo "release")"
BUILT_AT="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"

echo "[package-release] Tag=$TAG Version=$VERSION Commit=$COMMIT BuiltAt=$BUILT_AT"

(
  cd "$APP_DIR"
  pnpm run typecheck
  pnpm run build
)

STAGE_ROOT="$(mktemp -d)"
trap 'rm -rf "$STAGE_ROOT"' EXIT

PKG_DIR="$STAGE_ROOT/mac-host-monitor-${TAG}-dist"
mkdir -p "$PKG_DIR"

cp "$APP_DIR/dist/server.mjs" "$PKG_DIR/server.mjs"
cp "$APP_DIR/dist/mhm.mjs" "$PKG_DIR/mhm.mjs"
cp -R "$APP_DIR/dist/web" "$PKG_DIR/web"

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
  "source": "release-dist"
}
EOF

mkdir -p "$OUT_DIR"
TARBALL="mac-host-monitor-${TAG}-dist.tar.gz"
tar -C "$STAGE_ROOT" -czf "$OUT_DIR/$TARBALL" "mac-host-monitor-${TAG}-dist"

(
  cd "$OUT_DIR"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$TARBALL" > SHA256SUMS.txt
  else
    shasum -a 256 "$TARBALL" > SHA256SUMS.txt
  fi
)

echo "[package-release] Artifact: $OUT_DIR/$TARBALL"
cat "$OUT_DIR/SHA256SUMS.txt"
