#!/usr/bin/env bash
# Sign the built agent and hand it to a controller; connected agents then update themselves between games.
#   release.sh [CONTROLLER_DATA_DIR]   (default: only ~/.cache/lan-party/agent/release)
# Build first: LPC_VERSION=1.2.3 build-windows.sh   (agents only accept a higher version than their own)
# Needs the private key ~/.config/lan-party/agent-update.pem (never leaves this laptop; back it up:
# without it no agent out there can be updated). The public half is update-key.pub, built into the agent.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
key="${HOME}/.config/lan-party/agent-update.pem"
cache="${HOME}/.cache/lan-party/agent"
exe="${LPC_EXE:-${cache}/lpc-agent.exe}"
dest="${1:+$1/agent}"
dest="${dest:-${cache}/release}"

hex() { od -An -v -tx1 | tr -d ' \n'; }

version="$(cat "${exe}.version")"
[[ "$(openssl pkey -in "${key}" -pubout -outform DER | tail -c 32 | hex)" == "$(cat "${here}/update-key.pub")" ]] \
  || { echo "the private key does not match update-key.pub" >&2; exit 1; }

tmp="$(mktemp -d)"
trap 'rm -rf "${tmp:?}"' EXIT
{ printf 'lpc-agent %s\n' "${version}"; cat "${exe}"; } > "${tmp}/msg"
openssl pkeyutl -sign -rawin -inkey "${key}" -in "${tmp}/msg" -out "${tmp}/sig"
mkdir -p "${dest}"
# exe first: an agent that sees an old manifest with the new exe only fails the signature and retries
cp "${exe}" "${dest}/lpc-agent.exe.tmp" && mv "${dest}/lpc-agent.exe.tmp" "${dest}/lpc-agent.exe"
printf '{"version":"%s","signature":"%s"}\n' "${version}" "$(hex < "${tmp}/sig")" > "${dest}/release.json.tmp"
mv "${dest}/release.json.tmp" "${dest}/release.json"
echo "agent ${version} released to ${dest}"
