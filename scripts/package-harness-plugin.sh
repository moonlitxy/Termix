#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PLUGIN_ID="${1:-opencode}"
PLUGIN_DIR="$ROOT/plugins/harnesses/$PLUGIN_ID"
ADAPTER_DIR="$PLUGIN_DIR/adapter"

if [[ ! -f "$PLUGIN_DIR/harness.json" ]]; then
  echo "plugin package not found: $PLUGIN_DIR" >&2
  exit 1
fi

IS_ACP=0
if grep -q '"protocol"[[:space:]]*:[[:space:]]*"acp"' "$PLUGIN_DIR/harness.json"; then
  IS_ACP=1
fi
if [[ "$IS_ACP" -eq 0 && ! -f "$ADAPTER_DIR/Cargo.toml" ]]; then
  echo "plugin package not found: $ADAPTER_DIR/Cargo.toml" >&2
  exit 1
fi

SYSTEM="$(uname -s)"
MACHINE="$(uname -m)"
case "$SYSTEM:$MACHINE" in
  Darwin:arm64) PLATFORM="darwin-arm64" ;;
  Darwin:x86_64) PLATFORM="darwin-x64" ;;
  Linux:x86_64) PLATFORM="linux-x64" ;;
  Linux:aarch64 | Linux:arm64) PLATFORM="linux-arm64" ;;
  *)
    echo "unsupported packaging host: $SYSTEM $MACHINE" >&2
    exit 1
    ;;
esac

BIN_NAME=""
ADAPTER_BIN=""
if [[ "$IS_ACP" -eq 0 ]]; then
  cargo build --release --manifest-path "$ADAPTER_DIR/Cargo.toml"

  ADAPTER_COMMAND="$(sed -n 's/.*"command"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$PLUGIN_DIR/harness.json" | head -n 1)"
  BIN_NAME="$(basename "$ADAPTER_COMMAND")"
  if [[ -z "$BIN_NAME" || "$BIN_NAME" == "." ]]; then
    BIN_NAME="termix-harness-$PLUGIN_ID"
  fi
  ADAPTER_BIN="$ADAPTER_DIR/target/release/$BIN_NAME"
  if [[ ! -x "$ADAPTER_BIN" ]]; then
    echo "adapter binary not found: $ADAPTER_BIN" >&2
    exit 1
  fi
fi

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/termix-harness-package.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT
PACKAGE_ROOT="$STAGE/$PLUGIN_ID-$PLATFORM"
mkdir -p "$PACKAGE_ROOT"
if [[ "$IS_ACP" -eq 0 ]]; then
  mkdir -p "$PACKAGE_ROOT/bin"
  cp "$PLUGIN_DIR/harness.json" "$PACKAGE_ROOT/harness.json"
  if [[ -f "$PLUGIN_DIR/versions.json" ]]; then
    cp "$PLUGIN_DIR/versions.json" "$PACKAGE_ROOT/versions.json"
  fi
  if [[ -f "$PLUGIN_DIR/README.md" ]]; then
    cp "$PLUGIN_DIR/README.md" "$PACKAGE_ROOT/README.md"
  fi
  cp "$ADAPTER_BIN" "$PACKAGE_ROOT/bin/$BIN_NAME"
  chmod 755 "$PACKAGE_ROOT/bin/$BIN_NAME"
else
  for file in "$PLUGIN_DIR"/*; do
    if [[ -f "$file" ]]; then
      cp "$file" "$PACKAGE_ROOT/"
    fi
  done
fi

OUT_DIR="$ROOT/dist/harness-plugins"
mkdir -p "$OUT_DIR"
OUTPUT="$OUT_DIR/${PLUGIN_ID}-${PLATFORM}.zip"
rm -f "$OUTPUT" "$OUTPUT.sha256"

if command -v zip >/dev/null 2>&1; then
  (
    cd "$STAGE"
    zip -qr "$OUTPUT" "$(basename "$PACKAGE_ROOT")"
  )
else
  python3 - "$STAGE" "$OUTPUT" "$(basename "$PACKAGE_ROOT")" <<'PY'
import os
import sys
import zipfile

stage, output, root = sys.argv[1:]
with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_DEFLATED) as archive:
    base = os.path.join(stage, root)
    for directory, _, files in os.walk(base):
        for name in files:
            path = os.path.join(directory, name)
            archive.write(path, os.path.relpath(path, stage))
PY
fi

if command -v shasum >/dev/null 2>&1; then
  shasum -a 256 "$OUTPUT" > "$OUTPUT.sha256"
else
  sha256sum "$OUTPUT" > "$OUTPUT.sha256"
fi

echo "plugin package: $OUTPUT"
echo "digest: $(cat "$OUTPUT.sha256")"
