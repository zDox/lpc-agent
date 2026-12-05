#!/usr/bin/env bash
# Pretends to be a host mod: appends made-up lines the way the real mods will (open, append, close).
#   fake-mod.sh GAME [MODS_DIR] [LINES] [SECONDS_BETWEEN]
# MODS_DIR: the agent's `<data dir>/mods` (Linux default: ~/.local/share/lan-party/mods).
set -euo pipefail
game=${1:?usage: fake-mod.sh among_us|peak|chained [MODS_DIR] [LINES] [SECONDS]}
dir=${2:-$HOME/.local/share/lan-party/mods}/$game
lines=${3:-20} pause=${4:-0.5}
[[ -d $dir ]] || { echo "$dir does not exist: start the agent first" >&2; exit 1; }
file=$dir/fake-$(date +%s).jsonl
for ((i = 1; i <= lines; i++)); do
  printf '{"id":"%s","ts":%s,"type":"height","player":"Player %d","m":%d}\n' \
    "$(cat /proc/sys/kernel/random/uuid)" "$(date +%s%3N)" $((i % 5 + 1)) $((i * 7)) >> "$file"
  sleep "$pause"
done
echo "wrote $lines lines to $file"
