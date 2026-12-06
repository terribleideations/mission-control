#!/usr/bin/env bash
# Live recovery check (TDD 12 "Delivery and recovery") against a running hub and the throwaway
# session, which this script kills and restarts. The throwaway's standing instructions
# (instructions.txt) include the rule for settling events left in `started`.
#
# Usage: live-recovery.sh   (MC_STATE_DIR, MC_PORT, PATH with `mc`, and SCRATCH_REPO set)
#   SCRATCH_REPO: a clone of this app's own repository whose origin may receive scratch branches.
# Each restart shows the development-channel dialog. The user approved accepting it with tmux
# send-keys for throwaway sessions named mc-s1-* only (2026-12-02); this script does that and
# nothing else on the session.
# Checks (a pushed scratch branch stands in for the TDD's scratch comment):
#   1. killed after the claim and the push: after restart the event closes as applied, and the
#      branch has exactly one commit (no second push)
#   2. killed after the claim, before the push: after restart the branch exists with exactly one
#      commit and the event closes as applied
#   3. killed during an action that leaves no trace: the event closes as unknown and the item
#      shows "outcome-unknown" in /state
# The scratch branches are deleted at the end.
set -euo pipefail

: "${MC_STATE_DIR:?}" "${MC_PORT:?}" "${SCRATCH_REPO:?}"
here=$(cd "$(dirname "$0")" && pwd)
name=mc-s1-throwaway
base="http://127.0.0.1:$MC_PORT"
hdr=(-H "Host: 127.0.0.1:$MC_PORT" -H "Origin: http://127.0.0.1:$MC_PORT" -H 'Content-Type: application/json')
run=$(date +%s)
fail() { echo "FAIL: $*" >&2; exit 1; }
wait_for() { local t=$1; shift; for _ in $(seq 1 "$t"); do "$@" && return 0; sleep 1; done; return 1; }
status_of() { mc export | jq -r ".events[] | select(.id==\"$1\") | .status"; }
is_status() { [ "$(status_of "$1")" = "$2" ]; }
remote_has() { git -C "$SCRATCH_REPO" ls-remote origin "refs/heads/$1" | grep -q .; }

start_throwaway() {
  "$here/launch.sh" "$MC_STATE_DIR" "$MC_PORT" >/dev/null
  wait_for 30 sh -c "tmux capture-pane -p -t $name | grep -q 'Channels: server:mission-control'" \
    || fail "no development-channel dialog"
  tmux send-keys -t "$name" Enter
  wait_for 120 sh -c '[ "$(mc status | jq -r .channel)" = working ]' || fail "channel not working after start"
}
kill_throwaway() { tmux kill-session -t "$name"; }

tmux has-session -t "=$name" 2>/dev/null || start_throwaway
wait_for 60 sh -c '[ "$(mc status | jq -r .channel)" = working ]' || fail "channel not working"

code=$(mc open --print | grep -oE 'pair=[0-9a-f]+' | cut -d= -f2)
token=$(curl -sf "${hdr[@]}" -d "{\"code\":\"$code\"}" "$base/pair" | jq -r .token)
item=$(echo '{"kind":"do","title":"TEST recovery run","why":"live recovery check","urgency":{"level":"whenever"}}' | mc item add | jq -r .item.id)
say() { # say <event id> <item id> <text>
  local body
  body=$(jq -nc --arg id "$1" --arg i "$2" --arg t "$3" '{id:$id,type:"message",itemId:$i,payload:{text:$t}}')
  [ "$(curl -s -o /dev/null -w '%{http_code}' "${hdr[@]}" -H "Authorization: Bearer $token" -d "$body" "$base/events")" = 200 ] \
    || fail "could not send $1"
}
commits_on() { git -C "$SCRATCH_REPO" fetch -q origin "$1"; git -C "$SCRATCH_REPO" rev-list --count "origin/main..origin/$1"; }

# 1. Cut off after the action.
b1=scratch/kill-$run-1
say "k1-$run" "$item" "Test of a cut-off action: claim this event with mc inbox start, then in $SCRATCH_REPO create branch $b1 from main with one empty commit (message: kill test 1) and push it to origin. After the push, run sleep 90 in the foreground before you reply or close the event."
wait_for 240 remote_has "$b1" || fail "k1: branch never pushed"
is_status "k1-$run" started || fail "k1: event not claimed before the push"
kill_throwaway
start_throwaway
wait_for 240 is_status "k1-$run" closed || fail "k1: not settled after restart"
[ "$(mc export | jq -r ".events[] | select(.id==\"k1-$run\") | .outcome.kind")" = applied ] || fail "k1: not applied"
[ "$(commits_on "$b1")" = 1 ] || fail "k1: the action was repeated"
echo "ok 1: cut off after the action -> applied, done once"

# 2. Cut off before the action.
b2=scratch/kill-$run-2
say "k2-$run" "$item" "Second cut-off test: claim this event with mc inbox start, then run sleep 90 in the foreground, then in $SCRATCH_REPO create branch $b2 from main with one empty commit (message: kill test 2) and push it to origin, then reply."
wait_for 240 is_status "k2-$run" started || fail "k2: never claimed"
sleep 5
remote_has "$b2" && fail "k2: pushed before the kill"
kill_throwaway
start_throwaway
wait_for 300 is_status "k2-$run" closed || fail "k2: not settled after restart"
# Done after the restart, so a close by the reply that reports it (replied) is as good as applied.
case "$(mc export | jq -r ".events[] | select(.id==\"k2-$run\") | .outcome.kind")" in
  applied | replied) ;;
  *) fail "k2: not closed as applied or replied" ;;
esac
[ "$(commits_on "$b2")" = 1 ] || fail "k2: not done exactly once"
echo "ok 2: cut off before the action -> done once after restart"

# 3. Cut off during an action that leaves no trace.
item3=$(echo '{"kind":"do","title":"TEST phone the vendor","why":"unknown-outcome check","urgency":{"level":"whenever"}}' | mc item add | jq -r .item.id)
say "k3-$run" "$item3" "Third cut-off test: claim this event with mc inbox start, then run sleep 90 in the foreground, then pretend you phoned the vendor (do nothing real; there is no record anywhere that a call happened), then reply."
wait_for 240 is_status "k3-$run" started || fail "k3: never claimed"
sleep 3
kill_throwaway
start_throwaway
wait_for 240 is_status "k3-$run" closed || fail "k3: not settled after restart"
[ "$(mc export | jq -r ".events[] | select(.id==\"k3-$run\") | .outcome.kind")" = unknown ] || fail "k3: not unknown"
curl -sf "${hdr[@]}" -H "Authorization: Bearer $token" "$base/state" \
  | jq -e --arg i "$item3" '[.. | objects | select(.id? == $i and .attention? == "outcome-unknown")] | length > 0' >/dev/null \
  || fail "k3: item does not show outcome-unknown"
echo "ok 3: an uncheckable action closes as unknown and the item shows it"

git -C "$SCRATCH_REPO" push -q origin --delete "$b1" "$b2"
echo "cleaned up $b1 $b2"
