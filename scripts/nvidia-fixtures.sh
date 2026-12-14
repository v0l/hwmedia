#!/usr/bin/env bash
set -euo pipefail
out="$(dirname "$0")/../crates/hwmedia/tests/fixtures/nvidia"
src=(-f lavfi -i testsrc2=size=320x240:rate=30 -frames:v 10)

make() {
  name="$1"
  pix="$2"
  crc_pix="$3"
  shift 3
  ffmpeg -v error -y "${src[@]}" -pix_fmt "$pix" "$@" "$out/$name"
  ffmpeg -v error -y -i "$out/$name" -pix_fmt "$crc_pix" -f framecrc "$out/${name%.*}.crc"
}

make h264_444.h264 yuv444p yuv444p -c:v libx264 -profile:v high444 -g 5 -bf 0 -x264-params aud=1 -f h264
make hevc_main10.h265 yuv420p10le p010le -c:v libx265 -g 5 -bf 0 -x265-params aud=1:log-level=error -f hevc
make hevc_444.h265 yuv444p yuv444p -c:v libx265 -g 5 -bf 0 -x265-params aud=1:log-level=error -f hevc
make hevc_444_10.h265 yuv444p10le yuv444p10le -c:v libx265 -g 5 -bf 0 -x265-params aud=1:log-level=error -f hevc
make av1_10.ivf yuv420p10le p010le -c:v libaom-av1 -g 5 -cpu-used 8 -f ivf
