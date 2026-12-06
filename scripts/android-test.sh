#!/bin/bash
set -euo pipefail
export PATH=$PATH:$HOME/Android/Sdk/platform-tools
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
export ANDROID_NDK_HOME=${ANDROID_NDK_HOME:-$HOME/Android/Sdk/ndk/28.2.13676358}
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/mnt/data/cargo-target/hwmedia-1977}
abi=${HWMEDIA_ANDROID_ABI:-x86_64}
cargo ndk -t "$abi" -P 30 test -p hwmedia --features conformance --test conformance_android --no-run 2>&1 | grep -E "^(error|warning)" -A6 | head -60 || true
bin=$(ls -t "$CARGO_TARGET_DIR"/*-linux-android*/debug/build/hwmedia/*/out/conformance_android-* | grep -v '\.d$' | head -1)
adb push "$bin" /data/local/tmp/conformance_android >/dev/null
adb shell "cd /data/local/tmp && chmod +x conformance_android && timeout 400 ./conformance_android --nocapture --test-threads=1 $* 2>&1"
