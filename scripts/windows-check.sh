#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo xwin check --workspace --examples --target x86_64-pc-windows-msvc
cargo xwin check -p hwmedia --features wgpu --all-targets --target x86_64-pc-windows-msvc
