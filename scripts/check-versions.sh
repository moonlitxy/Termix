#!/usr/bin/env bash
# 校验发版版本号三处一致：package.json / src-tauri/Cargo.toml / src-tauri/tauri.conf.json。
# 可选传入 tag（如 v1.0.25），同时校验 tag 与版本号一致。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

PKG="$(node -p "require('./package.json').version")"
CONF="$(node -p "require('./src-tauri/tauri.conf.json').version")"
CARGO="$(awk '
  /^\[package\]/ { in_pkg = 1; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version[[:space:]]*=/ {
    line = $0
    sub(/^[^=]*=[[:space:]]*"/, "", line)
    sub(/".*$/, "", line)
    print line
    exit
  }
' src-tauri/Cargo.toml)"

if [[ -z "$CARGO" ]]; then
  echo "错误：未在 src-tauri/Cargo.toml 的 [package] 段找到 version" >&2
  exit 1
fi

if [[ "$PKG" != "$CONF" || "$PKG" != "$CARGO" ]]; then
  echo "错误：版本号不一致（package.json=$PKG, tauri.conf.json=$CONF, Cargo.toml=$CARGO）" >&2
  exit 1
fi

TAG="${1:-}"
if [[ -n "$TAG" ]]; then
  EXPECTED="${TAG#v}"
  if [[ "$PKG" != "$EXPECTED" ]]; then
    echo "错误：tag $TAG 与版本号 $PKG 不一致" >&2
    exit 1
  fi
fi

echo "版本号一致：$PKG"
