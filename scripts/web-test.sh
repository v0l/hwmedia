#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
tools=${HWMEDIA_WEB_TOOLS:-${XDG_CACHE_HOME:-$HOME/.cache}/hwmedia-web}
unit=${HWMEDIA_WEB_UNIT:-hwm-web-test}
browser=${HWMEDIA_WEB_BROWSER:-chrome}
mkdir -p "$tools"

locked=$(awk '/^name = "wasm-bindgen"$/{getline; gsub(/[version = "]/,""); print; exit}' "$root/Cargo.lock")
if [ ! -x "$tools/cli-$locked/bin/wasm-bindgen-test-runner" ]; then
  cargo install wasm-bindgen-cli --version "$locked" --locked --root "$tools/cli-$locked"
fi

json=$tools/webdriver-$unit.json
case $browser in
chrome)
  chrome=${CHROME:-$(command -v google-chrome || command -v chromium || command -v chrome || true)}
  [ -n "$chrome" ] || { echo "no Chrome found, set CHROME" >&2; exit 1; }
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
  driver_var=CHROMEDRIVER
  profile=$tools/profile-$unit
  rm -rf "$profile"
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
  ;;
firefox)
  gecko=0.37.1
  driver=$tools/geckodriver-$gecko/geckodriver
  if [ ! -x "$driver" ]; then
    mkdir -p "$tools/geckodriver-$gecko"
    curl -sfL "https://github.com/mozilla/geckodriver/releases/download/v$gecko/geckodriver-v$gecko-linux64.tar.gz" |
      tar -xz -C "$tools/geckodriver-$gecko"
  fi
  driver_var=GECKODRIVER
  echo '{"moz:firefoxOptions": {"args": ["-headless"], "prefs": {"dom.webgpu.enabled": true, "gfx.webgpu.ignore-blocklist": true}}}' > "$json"
  ;;
*)
  echo "HWMEDIA_WEB_BROWSER is chrome or firefox, not $browser" >&2
  exit 1
  ;;
esac

export PATH="$tools/cli-$locked/bin:$PATH"
export "$driver_var=$driver"
export WASM_BINDGEN_TEST_WEBDRIVER_JSON="$json"
export WASM_BINDGEN_TEST_TIMEOUT=240

cd "$root"
package=${HWMEDIA_WEB_PACKAGE:-hwmedia}
if [ -n "${HWMEDIA_WEB_NO_SYSTEMD:-}" ] || ! command -v systemd-run >/dev/null; then
  exec cargo test -p "$package" --target wasm32-unknown-unknown "$@"
fi
exec systemd-run --user --unit="$unit" --collect --wait --pipe -p MemoryMax=8G \
  --setenv=PATH="$PATH" --setenv=HOME="$HOME" --setenv="$driver_var=$driver" \
  --setenv=WASM_BINDGEN_TEST_WEBDRIVER_JSON="$json" --setenv=WASM_BINDGEN_TEST_TIMEOUT=240 \
  --working-directory="$root" \
  cargo test -p "$package" --target wasm32-unknown-unknown "$@"
