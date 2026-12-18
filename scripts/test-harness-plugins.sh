#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
failed=0

for manifest in "$ROOT"/plugins/harnesses/*/adapter/Cargo.toml; do
  [[ -f "$manifest" ]] || continue
  dir="$(dirname "$manifest")"
  name="$(basename "$(dirname "$dir")")"
  echo "==> Harness plugin adapter tests: $name"
  if ! (cd "$dir" && cargo test --locked); then
    failed=1
  fi
done

if [[ "$failed" -ne 0 ]]; then
  echo "Harness plugin adapter tests failed" >&2
  exit 1
fi
