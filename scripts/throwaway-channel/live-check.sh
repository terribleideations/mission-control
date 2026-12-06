#!/usr/bin/env bash
# Live delivery check against a running hub and a throwaway Claude Code session with the channel
# (see README.md). It pairs a test client, adds items, sends user actions through POST /events,
# and waits for the throwaway to close every event. Exit 0 when every check passes.
#
# Usage: live-check.sh            (MC_STATE_DIR, MC_PORT and PATH with `mc` must be set)
# Checks:
#   1. the channel is working (the ping was closed)
#   2. five Done actions 0.5 s apart are each delivered once and closed
#   3. the channel text in the throwaway's pane holds ids and actions, never the item titles
set -euo pipefail

: "${MC_STATE_DIR:?}" "${MC_PORT:?}"
base="http://127.0.0.1:$MC_PORT"
hdr=(-H "Host: 127.0.0.1:$MC_PORT" -H "Origin: http://127.0.0.1:$MC_PORT" -H 'Content-Type: application/json')
tmux_name=${MC_THROWAWAY:-mc-s1-throwaway}
fail() { echo "FAIL: $*" >&2; exit 1; }

wait_for() { # wait_for <seconds> <command...>
  local t=$1; shift
  for _ in $(seq 1 "$t"); do "$@" && return 0; sleep 1; done
  return 1
}

channel_working() { [ "$(mc status | jq -r .channel)" = working ]; }
inbox_empty() { [ "$(mc inbox read | jq '.events|length')" = 0 ]; }

wait_for 60 channel_working || fail "channel not working (status: $(mc status))"
echo "ok 1: channel working"

code=$(mc open --print | grep -oE 'pair=[0-9a-f]+' | cut -d= -f2)
token=$(curl -sf "${hdr[@]}" -d "{\"code\":\"$code\"}" "$base/pair" | jq -r .token)
[ ${#token} -eq 64 ] || fail "pairing"

run=$(date +%s)
ids=()
for i in 1 2 3 4 5; do
  id=$(echo "{\"kind\":\"do\",\"title\":\"SECRETTITLE-$run-$i\",\"why\":\"live check\",\"urgency\":{\"level\":\"whenever\"}}" \
    | mc item add | jq -r .item.id)
  ids+=("$id")
done
for i in 0 1 2 3 4; do
  curl -sf "${hdr[@]}" -H "Authorization: Bearer $token" \
    -d "{\"id\":\"live-$run-$i\",\"type\":\"done\",\"itemId\":\"${ids[$i]}\",\"payload\":{},\"seenVersion\":1}" "$base/events" >/dev/null
  sleep 0.5
done
wait_for 120 inbox_empty || fail "events not closed: $(mc inbox read)"
bad=$(mc export | jq "[.events[] | select(.id|startswith(\"live-$run-\")) | select(.sendCount != 1 or .status != \"closed\")] | length")
[ "$bad" = 0 ] || fail "$bad events sent more than once or not closed"
echo "ok 2: five Done actions delivered once each and closed"

pane=$(tmux capture-pane -p -t "$tmux_name" -S -200)
echo "$pane" | grep -qF "\"type\":\"done\",\"item\":\"${ids[0]}\"" || fail "no channel line for ${ids[0]}"
echo "$pane" | grep "← mission-control:" | grep -q "SECRETTITLE-$run" && fail "an item title reached the channel"
echo "ok 3: channel lines carry ids and actions, no titles"
