#!/usr/bin/env bash
# Starts a throwaway Claude Code session, mc-s1-throwaway, with the Mission Control channel, in a
# new detached tmux session of the same name. See README.md. Usage: launch.sh <state_dir> <port>
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: $0 <state_dir> <port>" >&2
  exit 2
fi
state_dir=$(cd "$1" && pwd)
port=$2
case "$port" in
  '' | *[!0-9]*) echo "port must be a number" >&2; exit 2 ;;
esac

name=mc-s1-throwaway
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
mc_bin=${MC_BIN:-$repo/target/debug/mc}
# The session's working folder must already be trusted by Claude Code, or a folder-trust prompt
# appears. A plain folder (not its own git repository) under this repo's target/ inherits the
# repo's trust; a fresh clone does not.
scratch=${MC_SCRATCH:-$repo/target/throwaway}

[ -x "$mc_bin" ] || { echo "no mc binary at $mc_bin (cargo build, or set MC_BIN)" >&2; exit 2; }
# Never this Mac's own store: the one its settings name, without MC_STATE_DIR.
live=$(env -u MC_STATE_DIR "$mc_bin" config | jq -r '.settings.state_dir.value')
case "$state_dir/" in
  "$live/"*)
    echo "refusing: $state_dir is this Mac's own store ($live); use a scratch state folder" >&2
    exit 2
    ;;
esac
[ -f "$state_dir/mc.db" ] || { echo "no store in $state_dir (run mc init)" >&2; exit 2; }
if tmux has-session -t "=$name" 2>/dev/null; then
  echo "tmux session $name already exists" >&2
  exit 2
fi

mkdir -p "$scratch"
config="$(mktemp -d)/mcp.json"
sed -e "s|__MC_BIN__|$mc_bin|" -e "s|__STATE_DIR__|$state_dir|" -e "s|__PORT__|$port|" \
  "$here/mcp.json.template" > "$config"

# A clean environment. Started from a Claude session, tmux would otherwise pass on that session's
# CLAUDE_* variables (session id, messaging socket, Code Mode), and the throwaway would show up
# under the parent's name. Only these variables go through: to tmux (env -i), to the new tmux
# session (-e, in case a tmux server is already running with a dirtier global environment), and
# to claude itself (env -i again inside the session).
mc_dir=$(dirname "$mc_bin")
clean=(
  "HOME=$HOME"
  "USER=${USER:-$(id -un)}"
  "LOGNAME=${LOGNAME:-$(id -un)}"
  "SHELL=${SHELL:-/bin/zsh}"
  "TERM=${TERM:-xterm-256color}"
  "LANG=${LANG:-en_US.UTF-8}"
  "TMPDIR=${TMPDIR:-/tmp/}"
  "PATH=$mc_dir:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
  "MC_STATE_DIR=$state_dir"
  "MC_PORT=$port"
  "MC_SESSION=$name"
  "MC_CONFIG=none"
  "CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=0"
)
tmux_env=()
for kv in "${clean[@]}"; do
  tmux_env+=(-e "$kv")
done
q() { printf '%q' "$1"; }
inner="env -i"
for kv in "${clean[@]}"; do
  inner+=" $(q "$kv")"
done
inner+=" claude -n $name"
[ -n "${MODEL:-}" ] && inner+=" --model $(q "$MODEL")"
# The agent's channel rules (TDD 7, the changes to the agent's skill), as standing instructions.
inner+=" --append-system-prompt $(q "$(cat "$here/instructions.txt")")"
inner+=" --mcp-config $(q "$config") --dangerously-load-development-channels server:mission-control"

env -i "${clean[@]}" tmux new-session -d -s "$name" -x 200 -y 50 -c "$scratch" "${tmux_env[@]}" "$inner"
echo "started tmux session $name in $scratch (attach: tmux attach -t $name)"
