#!/usr/bin/env bash
# Cross-compile the LPC agent for Windows x86_64 (x86_64-pc-windows-gnu) in Docker.
# No sudo, no host toolchain: image rust:1.93 + mingw-w64 (built once, cached as lp-agent-build:1.93).
# Embeds ~/.cache/lan-party/ffmpeg/ffmpeg.exe (agent/ffmpeg/build-ffmpeg.sh).
# Output: ~/.cache/lan-party/agent/lpc-agent.exe
# LPC_VERSION=1.2.3: version of this build (default: Cargo.toml); release.sh signs it for the self-update.
# Usage: build-windows.sh [clippy]   (clippy: lint the Windows target instead of building)
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cache="${HOME}/.cache/lan-party/agent"
image="lp-agent-build:1.93"
mkdir -p "${cache}/cargo" "${cache}/target"

if ! docker image inspect "${image}" >/dev/null 2>&1; then
  # Host Docker build DNS is broken: --network host is required.
  docker build --network host -t "${image}" - <<'DOCKERFILE'
FROM rust:1.93-slim-bookworm
RUN apt-get update \
 && apt-get install -y --no-install-recommends gcc-mingw-w64-x86-64 \
 && rm -rf /var/lib/apt/lists/* \
 && rustup target add x86_64-pc-windows-gnu \
 && rustup component add clippy
DOCKERFILE
fi

ffmpeg="${HOME}/.cache/lan-party/ffmpeg/ffmpeg.exe"
if [[ ! -f "${ffmpeg}" ]]; then
  echo "missing ${ffmpeg}: run agent/ffmpeg/build-ffmpeg.sh first" >&2
  exit 1
fi

mode="${1:-build}"
case "${mode}" in
  build) cargo_cmd='cargo build --release -p lp-agent --target x86_64-pc-windows-gnu' ;;
  clippy) cargo_cmd='cargo clippy -p lp-agent --target x86_64-pc-windows-gnu --all-targets -- -D warnings' ;;
  *) echo "usage: $0 [build|clippy]" >&2; exit 2 ;;
esac

version_env=()
[[ -n "${LPC_VERSION:-}" ]] && version_env=(-e "LPC_VERSION=${LPC_VERSION}")

docker run --rm --network host \
  --user "$(id -u):$(id -g)" \
  -e HOME=/tmp/home -e CARGO_HOME=/cache/cargo -e CARGO_TARGET_DIR=/cache/target \
  -e CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
  "${version_env[@]}" \
  -e LPC_FFMPEG=/ffmpeg/ffmpeg.exe -v "${ffmpeg%/*}:/ffmpeg:ro" \
  -v "${repo}:/src:ro" -v "${cache}:/cache" -w /src \
  "${image}" bash -c "${cargo_cmd}"

if [[ "${mode}" == build ]]; then
  cp "${cache}/target/x86_64-pc-windows-gnu/release/lpc-agent.exe" "${cache}/lpc-agent.exe"
  echo "${LPC_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "${repo}/crates/lp-agent/Cargo.toml" | head -1)}" > "${cache}/lpc-agent.exe.version"
  ls -l "${cache}/lpc-agent.exe"
fi
