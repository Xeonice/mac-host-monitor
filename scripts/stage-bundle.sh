#!/usr/bin/env bash
# Shared helper sourced by scripts/manage.sh and scripts/package-release.sh
# to assemble a release/runtime bundle directory (bin/mhm, web/, skills/, build-meta.json).

stage_bundle_dir() {
  local dst_dir="$1"
  local bin_src="$2"
  local web_src="$3"
  local skills_src="$4"
  local version="$5"
  local tag="$6"
  local commit="$7"
  local built_at="$8"
  local source="$9"
  local arch="${10:-}"

  mkdir -p "$dst_dir/bin"
  cp "$bin_src" "$dst_dir/bin/mhm"
  chmod 755 "$dst_dir/bin/mhm"
  cp -R "$web_src" "$dst_dir/web"

  if [[ -n "$skills_src" && -d "$skills_src" ]]; then
    mkdir -p "$dst_dir/skills"
    cp -R "$skills_src" "$dst_dir/skills/mac-host-monitor"
  fi

  local arch_field=""
  if [[ -n "$arch" ]]; then
    arch_field=",
  \"arch\": \"${arch}\""
  fi

  cat > "$dst_dir/build-meta.json" <<EOF
{
  "version": "${version}",
  "tag": "${tag}",
  "commit": "${commit}",
  "builtAt": "${built_at}",
  "source": "${source}"${arch_field}
}
EOF
}
