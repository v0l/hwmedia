#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: $0 --i-have-permission TV_ADDRESS [step]" >&2
  echo "needs a TV with a root telnet shell on port 23, writes only under /tmp/hwmedia on it" >&2
  echo "step is window, video, audio or both (default window)" >&2
  exit 2
}

[ "${1:-}" = "--i-have-permission" ] || usage
tv=${2:-}
[ -n "$tv" ] || usage
step=${3:-window}

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
port=${HWMEDIA_SERVE_PORT:-48216}
host=${HWMEDIA_SERVE_ADDR:?set HWMEDIA_SERVE_ADDR to this machine address as the TV sees it}
unit=hw-tv-serve
stage=$(mktemp -d /tmp/hwmedia-serve.XXXX)

cleanup() {
  systemctl --user stop "$unit" >/dev/null 2>&1 || true
  rm -rf "$stage"
}
trap cleanup EXIT

tvsh() {
  { sleep 2; printf '%s\n' "$1"; sleep "${2:-3}"; } | timeout "${3:-40}" telnet "$tv" 23 2>&1 | tr -d '\r'
}

target=armv7-unknown-linux-gnueabi
CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABI_LINKER=arm-linux-gnueabi-gcc \
  cargo build --release --target "$target" -p hwmedia --example webos_tv_check
cp "target/$target/release/examples/webos_tv_check" "$stage/tv_check"
arm-linux-gnueabi-strip "$stage/tv_check"
scripts/webos-samples.sh "$stage" >/dev/null
sha256sum "$stage"/*

systemd-run --user --unit="$unit" --collect --working-directory="$stage" \
  python3 -m http.server "$port" --bind "$host" >/dev/null
sleep 1

tvsh "mkdir -p /tmp/hwmedia && cd /tmp/hwmedia && for f in tv_check sample.h264 sample.opus; do wget -T 20 -q -O \$f http://$host:$port/\$f; done; chmod +x tv_check; sha256sum *" 15 60
tvsh "cd /tmp/hwmedia && env -i PATH=/usr/bin:/bin XDG_RUNTIME_DIR=/tmp/xdg WAYLAND_DISPLAY=wayland-0 HWMEDIA_WEBOS_APPID=org.hwmedia.tvcheck HWMEDIA_TV_STEP=$step timeout 30 ./tv_check /tmp/hwmedia /tmp/hwmedia/run.log; echo EXIT=\$?" 20 50
tvsh "rm -rf /tmp/hwmedia; ps | grep -E 'tv_check|hwmedia' | grep -v grep; echo cleaned" 4 20
