#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

# Single source of truth for synced site public assets: "source:target" relative to REPO_DIR.
ASSET_MAPPINGS=(
  "scripts/install.sh:site/public/install.sh"
  "skills/mac-host-monitor/SKILL.md:site/public/SKILL.md"
)

usage() {
  cat <<'EOF'
Usage: scripts/sync-site-assets.sh [--check]

Synchronize duplicated public site assets from their canonical repo sources.

Options:
  --check   Compare files without modifying them; exit non-zero if any differ.
  -h,--help Show this help message.
EOF
}

MODE="sync"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --check)
      MODE="check"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

status=0

for entry in "${ASSET_MAPPINGS[@]}"; do
  src_rel="${entry%%:*}"
  dst_rel="${entry#*:}"
  src="$REPO_DIR/$src_rel"
  dst="$REPO_DIR/$dst_rel"

  if [[ ! -f "$src" ]]; then
    echo "ERROR: missing source file: $src_rel" >&2
    status=1
    continue
  fi

  if [[ "$MODE" == "check" ]]; then
    if [[ ! -f "$dst" ]]; then
      echo "OUT OF SYNC (missing): $dst_rel (expected copy of $src_rel)" >&2
      status=1
      continue
    fi
    # Use cksum via stdin because the site build environment does not have cmp.
    src_sum="$(cksum < "$src")"
    dst_sum="$(cksum < "$dst")"
    if [[ "$src_sum" != "$dst_sum" ]]; then
      echo "OUT OF SYNC (content): $dst_rel != $src_rel" >&2
      status=1
    elif { [[ -x "$src" ]] && [[ ! -x "$dst" ]]; } || { [[ ! -x "$src" ]] && [[ -x "$dst" ]]; }; then
      echo "OUT OF SYNC (permissions): $dst_rel != $src_rel" >&2
      status=1
    fi
  else
    mkdir -p "$(dirname "$dst")"
    cp -p "$src" "$dst"
    echo "Synced: $src_rel -> $dst_rel"
  fi
done

if [[ "$MODE" == "check" ]]; then
  if [[ "$status" -ne 0 ]]; then
    echo "Run 'scripts/sync-site-assets.sh' to sync site assets." >&2
    exit "$status"
  fi
  echo "Site assets are in sync."
fi

exit "$status"
