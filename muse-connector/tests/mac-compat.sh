#!/bin/bash
# Run against a local Universal build. Deployment targets alone do not
# guarantee compatibility with older frameworks.
set -euo pipefail
cd "$(dirname "$0")/.."
app=${1:-src-tauri/target/universal-apple-darwin/release/bundle/macos/MuseLink.app}
bin="$app/Contents/MacOS/muse-connector"
archs=" $(lipo -archs "$bin") "
[[ "$archs" == *" x86_64 "* && "$archs" == *" arm64 "* ]]
check_minimum() {
  local arch="$1" expected="$2" version
  version=$(otool -arch "$arch" -l "$bin" | awk '
    $1 == "cmd" { mac = ($2 == "LC_VERSION_MIN_MACOSX" || $2 == "LC_BUILD_VERSION") }
    mac && ($1 == "version" || $1 == "minos") { print $2; mac = 0 }
  ')
  echo "$arch minimum $version"
  [[ "$version" == "$expected" ]]
}
check_minimum x86_64 10.13
check_minimum arm64 11.0
[[ "$(plutil -extract LSMinimumSystemVersion raw "$app/Contents/Info.plist")" == 10.13 ]]
# security-framework 3.7 directly imports this macOS 10.14 symbol.
# 3.6 dynamically resolves it and evaluates trust via SecTrustEvaluate on 10.13.
imports=$(nm -arch x86_64 -um "$bin")
if grep -Fq 'external _SecTrustEvaluateWithError ' <<< "$imports"; then
  echo "Unexpected direct import of SecTrustEvaluateWithError on Intel" >&2
  exit 1
fi
echo "Intel trust API check passed"
