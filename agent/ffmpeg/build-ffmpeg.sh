#!/usr/bin/env bash
# Builds the minimal LGPL ffmpeg.exe for the LPC agent (Windows x64, static).
# Output: ~/.cache/lan-party/ffmpeg/ffmpeg.exe (not in the repo).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out="${HOME}/.cache/lan-party/ffmpeg"
mkdir -p "$out"
# Host Docker build DNS is broken on this laptop → --network host (docs/LESSONS.md).
docker build --network host -t lp-ffmpeg-win "$here"
id=$(docker create lp-ffmpeg-win)
trap 'docker rm "$id" >/dev/null' EXIT
docker cp "$id:/out/bin/ffmpeg.exe" "$out/ffmpeg.exe"
ls -la "$out/ffmpeg.exe"
