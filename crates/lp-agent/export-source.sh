#!/usr/bin/env bash
# Copy the LPC agent's source into the clone of the public repo (github.com/zDox/lpc-agent) and
# check that it builds and tests there on its own. Does not commit or push.
#   export-source.sh [CLONE_DIR]   (default ~/.cache/lan-party/lpc-agent-repo)
# Exported: crates/lp-agent, lp-api, lp-proto, schema/, agent/ffmpeg, a workspace with only these
# crates, Cargo.lock. The clone's README.md and LICENSE are kept. Scan for personal details before
# pushing (names, IPs, paths): the check at the end greps for the obvious ones.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
dest="${1:-${HOME}/.cache/lan-party/lpc-agent-repo}"
[[ -d "${dest}/.git" ]] || { echo "${dest} is not a git clone" >&2; exit 1; }

for d in crates/lp-agent crates/lp-api crates/lp-proto schema agent/ffmpeg; do
  mkdir -p "${dest}/${d}"
  rsync -a --delete --exclude target/ "${repo}/${d}/" "${dest}/${d}/"
done

# the private workspace also holds the controller and connectors: keep only the agent's crates
awk '
  /^members *=/ { print "members = [\"crates/lp-agent\", \"crates/lp-api\", \"crates/lp-proto\"]"; next }
  /^# dev-stack.sh images only/ { skip = 1 }
  skip && /^\[/ && !/^\[profile.fastdev\]/ { skip = 0 }
  !skip { print }
' "${repo}/Cargo.toml" > "${dest}/Cargo.toml"
cp "${repo}/Cargo.lock" "${dest}/Cargo.lock"
printf 'target/\n' > "${dest}/.gitignore"

# standalone check: the lockfile shrinks to the agent's dependencies here
(cd "${dest}" && CARGO_TARGET_DIR="${HOME}/.cache/lan-party/lpc-agent-target" cargo test -q --workspace >/dev/null)
echo "builds and tests in ${dest}"

if grep -rniIE '/home/|192\.168\.88\.|@gmail|huracan' "${dest}" --exclude-dir=.git --exclude-dir=target --exclude=export-source.sh; then
  echo "personal details above: fix them before pushing" >&2
  exit 1
fi
