#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
tools=${HWMEDIA_WEB_TOOLS:-/mnt/data/tmp/hwm}
unit=${HWMEDIA_WEB_UNIT:-hwm-web-test}
profile=$tools/profile-$unit
rm -rf "$profile"

json=$tools/webdriver-$unit.json
sed "s#/mnt/data/tmp/hwm/profile#$profile#" "$root/crates/hwmedia-web/webdriver.json" > "$json"

systemd-run --user --unit="$unit" --collect --wait --pipe -p MemoryMax=8G \
  --setenv=PATH="$tools/cli/bin:$PATH" \
  --setenv=HOME="$HOME" \
  --setenv=CHROMEDRIVER="$tools/chromedriver-linux64/chromedriver" \
  --setenv=WASM_BINDGEN_TEST_WEBDRIVER_JSON="$json" \
  --setenv=WASM_BINDGEN_TEST_TIMEOUT=240 \
  --working-directory="$root" \
  cargo test -p hwmedia-web --target wasm32-unknown-unknown "$@"
