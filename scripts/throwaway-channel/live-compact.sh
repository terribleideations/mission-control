#!/usr/bin/env bash
# Live compaction check (TDD 12 "After a compaction, the agent continues a thread without asking for
# context again") against a running hub and the throwaway session.
# Usage: live-compact.sh   (MC_STATE_DIR, MC_PORT and PATH with `mc` set)
# It states facts in a question's thread, runs /compact in the throwaway, then asks a follow-up
# that needs those facts. The check passes when the answer uses them (both figures named) and does
# not ask for them again. The answer is printed for a human to read as well.
set -euo pipefail

: "${MC_STATE_DIR:?}" "${MC_PORT:?}"
name=mc-s1-throwaway
base="http://127.0.0.1:$MC_PORT"
hdr=(-H "Host: 127.0.0.1:$MC_PORT" -H "Origin: http://127.0.0.1:$MC_PORT" -H 'Content-Type: application/json')
run=$(date +%s)
fail() { echo "FAIL: $*" >&2; exit 1; }
wait_for() { local t=$1; shift; for _ in $(seq 1 "$t"); do "$@" && return 0; sleep 1; done; return 1; }
closed() { [ "$(mc export | jq -r ".events[] | select(.id==\"$1\") | .status")" = closed ]; }

code=$(mc open --print | grep -oE 'pair=[0-9a-f]+' | cut -d= -f2)
token=$(curl -sf "${hdr[@]}" -d "{\"code\":\"$code\"}" "$base/pair" | jq -r .token)
q=$(echo '{"kind":"question","title":"TEST vendor choice","why":"compaction check","urgency":{"level":"whenever"},"ask":"Use Acme or Globex for the scratch mailer?","recommendation":"Globex: cheaper"}' | mc item add | jq -r .item.id)
say() {
  local body
  body=$(jq -nc --arg id "$1" --arg i "$q" --arg t "$2" '{id:$id,type:"message",itemId:$i,payload:{text:$t}}')
  [ "$(curl -s -o /dev/null -w '%{http_code}' "${hdr[@]}" -H "Authorization: Bearer $token" -d "$body" "$base/events")" = 200 ] || fail "send $1"
  wait_for 180 closed "$1" || fail "$1 not answered"
}

say "c1-$run" "For the record: Acme allows 12,000 sends a day and needs an annual contract. Globex allows 9,500 a day, month to month. Note that, no need to act."
compactions() { tmux capture-pane -p -t "$name" -S -2000 | grep -c 'Compacted' || true; }
before=$(compactions)
tmux send-keys -t "$name" '/compact' Enter
more_compactions() { [ "$(compactions)" -gt "$before" ]; }
wait_for 300 more_compactions || fail "compaction did not finish"
say "c2-$run" "Given the daily limits I gave you, which vendor fits a 10,000-a-day load, and why?"
answer=$(mc item show "$q" | jq -r '.thread[-1].text')
echo "answer: $answer"
echo "$answer" | grep -q '12,000\|12000' || fail "answer does not use Acme's limit from the thread"
echo "$answer" | grep -q '9,500\|9500' || fail "answer does not use Globex's limit from the thread"
echo "$answer" | grep -qi 'can you give\|could you share\|what are the limits\|remind me' && fail "answer asks for context again"
echo "ok: the thread continued after /compact without asking for context"
