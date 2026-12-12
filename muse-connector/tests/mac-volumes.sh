#!/bin/bash
# Only use freshly generated images, with a unique volume name for each run.
set -euo pipefail
cd "$(dirname "$0")/.."
# ExFAT labels must fit in eleven characters.
fs=${1:-APFS}
case "$fs" in
  APFS|"Case-sensitive APFS"|JHFS+|ExFAT) ;;
  *) echo "Unsupported test filesystem" >&2; exit 2 ;;
esac
MUSE_QA_HOME="$(mktemp -d /tmp/MLQXXXXXXXX)"
export MUSE_QA_HOME
name="${MUSE_QA_HOME##*/}"
mount="/Volumes/$name"
[[ ! -e "$mount" ]] || exit 1
device=""
cleanup() {
  if [[ -n "$device" ]]; then hdiutil detach "$device" || return; fi
  rm -rf "$MUSE_QA_HOME"
}
trap cleanup EXIT
attach() {
  local result
  result=$(hdiutil attach -noautoopen "$MUSE_QA_HOME/$1.sparseimage")
  device=$(awk 'NR==1 {print $1}' <<< "$result")
  grep -Fq "$mount" <<< "$result"
}
detach() {
  hdiutil detach "$device"
  device=""
}
check() {
  MUSE_QA_STAGE=$1 cargo test --manifest-path src-tauri/Cargo.toml --locked --lib disposable_volume_cycle -- --ignored
}
for id in a b; do
  hdiutil create -size 80m -fs "$fs" -volname "$name" -type SPARSE "$MUSE_QA_HOME/$id"
done
attach a
check new
MUSE_QA_MOUNT_NAME="$name" cargo test --manifest-path src-tauri/Cargo.toml --locked --lib production_full_mode_exposes_unix_root_and_operates_via_handle
detach
check offline
attach a
check reconnect
detach
attach b
check replacement
