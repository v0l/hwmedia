#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

sdk=${WEBOS_SDK:-}
target=${WEBOS_RUST_TARGET:-armv7-unknown-linux-gnueabi}
app_id=${WEBOS_APP_ID:-org.hwmedia.tvcheck}
out=${WEBOS_OUT:-$root/target/webos}
if [ -n "$sdk" ]; then
  linker=$sdk/bin/arm-webos-linux-gnueabi-gcc
  [ -x "$linker" ] || { echo "no cross gcc at $linker, did you run relocate-sdk.sh?" >&2; exit 1; }
else
  linker=$(command -v arm-linux-gnueabi-gcc) || { echo "install gcc-arm-linux-gnueabi and libc6-dev-armel-cross or set WEBOS_SDK" >&2; exit 1; }
fi

rustup target add "$target"
env_target=$(echo "$target" | tr 'a-z-' 'A-Z_')
export "CARGO_TARGET_${env_target}_LINKER=$linker"
cargo build --release --target "$target" -p hwmedia --example webos_tv_check

pkg=$out/pkg
rm -rf "$pkg"
mkdir -p "$pkg"
cp "target/$target/release/examples/webos_tv_check" "$pkg/tv_check"
cat > "$pkg/run.sh" <<'RUN'
#!/bin/sh
cd "$(dirname "$0")"
export APPID=org.hwmedia.tvcheck
exec ./tv_check "${HWMEDIA_SAMPLES:-/media/developer/hwmedia}" "${HWMEDIA_LOG:-/media/developer/hwmedia/tv_check.log}"
RUN
chmod +x "$pkg/run.sh" "$pkg/tv_check"
cat > "$pkg/appinfo.json" <<JSON
{
  "id": "$app_id",
  "version": "0.1.0",
  "vendor": "hwmedia",
  "type": "native",
  "main": "run.sh",
  "title": "hwmedia tv check",
  "icon": "icon.png"
}
JSON
printf '\211PNG\r\n\032\n\0\0\0\rIHDR\0\0\0\1\0\0\0\1\10\6\0\0\0\37\25\304\211\0\0\0\rIDATx\234c\370\377\377?\0\5\376\2\376\247\65\201\204\0\0\0\0IEND\256B`\202' > "$pkg/icon.png"

mkdir -p "$out"
ares-package --no-minify "$pkg" -o "$out"
ls -l "$out"/*.ipk
