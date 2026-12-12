#!/bin/bash
# Single-Mac regression run. Requires the project dependencies, Chrome, and
# Playwright WebKit. Does not install software or change system permissions.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ "$(uname -s)" == Darwin ]] || { echo "Requires macOS" >&2; exit 1; }
unset WEBKIT LEGACY_WEBKIT
pnpm build
swift tests/webkit-smoke.swift "$PWD/dist"
cargo fmt --manifest-path src-tauri/Cargo.toml --all -- --check
cargo test --manifest-path src-tauri/Cargo.toml --locked
if [[ "$(uname -m)" == arm64 ]]; then
  # Never trigger the macOS Rosetta installer on an unprepared machine.
  if [[ -e /Library/Apple/usr/libexec/oah/libRosettaRuntime || -e /usr/libexec/rosetta/runtime ]] &&
     [[ -d "$(rustc --print target-libdir --target x86_64-apple-darwin)" ]]; then
    echo "Running x86_64 tests through Rosetta on the current macOS"
    MACOSX_DEPLOYMENT_TARGET=10.13 cargo test --manifest-path src-tauri/Cargo.toml --locked --target x86_64-apple-darwin
  else
    echo "SKIP x86_64 tests (Rosetta or x86_64 target unavailable)" >&2
  fi
fi
for fs in APFS "Case-sensitive APFS" JHFS+ ExFAT; do
  echo "Testing disposable $fs volumes"
  bash tests/mac-volumes.sh "$fs"
done
pnpm test:reliability
WEBKIT=1 pnpm test:reliability
WEBKIT=1 LEGACY_WEBKIT=1 pnpm test:reliability
