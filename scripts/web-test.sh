#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
tools=${HWMEDIA_WEB_TOOLS:-${XDG_CACHE_HOME:-$HOME/.cache}/hwmedia-web}
unit=${HWMEDIA_WEB_UNIT:-hwm-web-test}
chrome=${CHROME:-$(command -v google-chrome || command -v chromium || command -v chrome || true)}
[ -n "$chrome" ] || { echo "no Chrome found, set CHROME" >&2; exit 1; }
mkdir -p "$tools"

locked=$(awk '/^name = "wasm-bindgen"$/{getline; gsub(/[version = "]/,""); print; exit}' "$root/Cargo.lock")
if [ ! -x "$tools/cli-$locked/bin/wasm-bindgen-test-runner" ]; then
  cargo install wasm-bindgen-cli --version "$locked" --locked --root "$tools/cli-$locked"
fi

major=$("$chrome" --version | grep -oE '[0-9]+' | head -1)
driver=$tools/chromedriver-$major/chromedriver
if [ ! -x "$driver" ]; then
  version=$(curl -sf https://googlechromelabs.github.io/chrome-for-testing/latest-versions-per-milestone.json |
    python3 -c "import json,sys; print(json.load(sys.stdin)['milestones']['$major']['version'])")
  mkdir -p "$tools/chromedriver-$major"
  curl -sf -o "$tools/cd-$major.zip" "https://storage.googleapis.com/chrome-for-testing-public/$version/linux64/chromedriver-linux64.zip"
  unzip -qjo "$tools/cd-$major.zip" 'chromedriver-linux64/chromedriver' -d "$tools/chromedriver-$major"
  chmod +x "$driver"
fi

profile=$tools/profile-$unit
rm -rf "$profile"
json=$tools/webdriver-$unit.json
cat > "$json" <<EOF
{
  "goog:chromeOptions": {
    "binary": "$chrome",
    "args": ["--headless=new", "--no-sandbox", "--disable-dev-shm-usage", "--user-data-dir=$profile",
             "--use-gl=angle", "--use-angle=swiftshader",
             "--enable-unsafe-webgpu", "--enable-unsafe-swiftshader", "--enable-features=Vulkan", "--use-vulkan=swiftshader", "--disable-vulkan-surface"]
  }
}
EOF

export PATH="$tools/cli-$locked/bin:$PATH"
export CHROMEDRIVER="$driver"
export WASM_BINDGEN_TEST_WEBDRIVER_JSON="$json"
export WASM_BINDGEN_TEST_TIMEOUT=240

cd "$root"
package=${HWMEDIA_WEB_PACKAGE:-hwmedia-web}
if [ -n "${HWMEDIA_WEB_NO_SYSTEMD:-}" ] || ! command -v systemd-run >/dev/null; then
  exec cargo test -p "$package" --target wasm32-unknown-unknown "$@"
fi
exec systemd-run --user --unit="$unit" --collect --wait --pipe -p MemoryMax=8G \
  --setenv=PATH="$PATH" --setenv=HOME="$HOME" --setenv=CHROMEDRIVER="$driver" \
  --setenv=WASM_BINDGEN_TEST_WEBDRIVER_JSON="$json" --setenv=WASM_BINDGEN_TEST_TIMEOUT=240 \
  --working-directory="$root" \
  cargo test -p "$package" --target wasm32-unknown-unknown "$@"
