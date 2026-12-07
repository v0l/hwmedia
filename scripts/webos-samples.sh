#!/usr/bin/env bash
set -euo pipefail

out=${1:-/tmp/hwmedia-samples}
mkdir -p "$out"
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=1280x720:rate=30 -t 10 \
  -c:v libx264 -profile:v main -pix_fmt yuv420p -bf 0 -g 30 -bsf:v h264_mp4toannexb \
  -f h264 "$out/sample.h264"
ffmpeg -y -loglevel error -f lavfi -i "sine=frequency=440:sample_rate=48000" -t 10 -ac 2 \
  -c:a libopus -b:a 64k -frame_duration 20 -f ogg "$out/sample.opus"
ls -l "$out"
