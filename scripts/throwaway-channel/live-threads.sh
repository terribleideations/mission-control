#!/usr/bin/env bash
# Live thread check (TDD 12 "Acting") against a running hub and the throwaway session. The
# throwaway runs with the standing instructions in README.md (the agent's rules for the channel).
# Usage: live-threads.sh   (MC_STATE_DIR, MC_PORT and PATH with `mc` set)
# Checks:
#   1. two Replies in a question's thread each get an answer there; the question stays open,
#      even after a reply that sounds final
#   2. Decide closes the question with the typed words; a receipt follows and the item is done
#   3. a quick answer closes another question with that option
#   4. a message in the general thread gets a reply there
#   5. deciding an already decided question is refused (409) and shows the first decision
set -euo pipefail

: "${MC_STATE_DIR:?}" "${MC_PORT:?}"
base="http://127.0.0.1:$MC_PORT"
hdr=(-H "Host: 127.0.0.1:$MC_PORT" -H "Origin: http://127.0.0.1:$MC_PORT" -H 'Content-Type: application/json')
fail() { echo "FAIL: $*" >&2; exit 1; }
wait_for() { local t=$1; shift; for _ in $(seq 1 "$t"); do "$@" && return 0; sleep 1; done; return 1; }

code=$(mc open --print | grep -oE 'pair=[0-9a-f]+' | cut -d= -f2)
token=$(curl -sf "${hdr[@]}" -d "{\"code\":\"$code\"}" "$base/pair" | jq -r .token)
post() { curl -s -o /dev/null -w '%{http_code}' "${hdr[@]}" -H "Authorization: Bearer $token" -d "$1" "$base/events"; }
# expect <http code> <message on failure> <event id> <type> <item id or ""> <payload json>
# Decide and the state actions name the content revision they were made on (seenVersion), as
# the page does.
expect() {
  local want=$1 msg=$2 body got seen=null
  case "$4" in
    decide|start|putback|done|later|drop) seen=$(mc item show "$5" | jq '.item.contentRev') ;;
  esac
  body=$(jq -nc --arg id "$3" --arg type "$4" --arg item "$5" --argjson payload "$6" --argjson seen "$seen" \
    '{id:$id, type:$type, payload:$payload} + (if $item == "" then {} else {itemId:$item} end)
     + (if $seen == null then {} else {seenVersion:$seen} end)')
  got=$(post "$body")
  [ "$got" = "$want" ] || fail "$msg (HTTP $got)"
}
run=$(date +%s)

event_closed() { [ "$(mc export | jq -r ".events[] | select(.id==\"$1\") | .status")" = closed ]; }
agent_msgs() { mc item show "$1" | jq '[.thread[]? // .messages[]? | select(.from=="chief-of-staff")] | length'; }

q1=$(echo '{"kind":"question","title":"TEST scratch cleanup","why":"live thread check","urgency":{"level":"today","reason":"test"},"ask":"Delete the scratch file scratch/tmp-'$run'.txt today?","recommendation":"Yes: nothing uses it"}' | mc item add | jq -r .item.id)
q2=$(echo '{"kind":"question","title":"TEST pick a colour","why":"live thread check","urgency":{"level":"whenever"},"ask":"Blue or green for the scratch label?","options":[{"id":"blue","label":"Blue"},{"id":"green","label":"Green"}]}' | mc item add | jq -r .item.id)

# 1. Two replies, the second sounding final.
expect 200 "reply 1 not saved" "t-$run-1" message "$q1" '{"text":"What would deleting it break?"}'
wait_for 120 event_closed "t-$run-1" || fail "reply 1 not answered"
expect 200 "reply 2 not saved" "t-$run-2" message "$q1" '{"text":"OK, yes, that is final, go ahead and delete it."}'
wait_for 120 event_closed "t-$run-2" || fail "reply 2 not answered"
answered_in() { # answered_in <item id or ""> <event id>: a message from the agent in that thread answers it
  mc export | jq -e --arg i "$1" --arg e "$2" \
    '[.messages[] | select(.from=="chief-of-staff" and .answers==$e and (.itemId // "")==$i)] | length == 1' >/dev/null
}
answered_in "$q1" "t-$run-1" || fail "reply 1 not answered in the item's thread"
answered_in "$q1" "t-$run-2" || fail "reply 2 not answered in the item's thread"
[ "$(mc item show "$q1" | jq -r '.item.state // .state')" = open ] || fail "a Reply closed the question"
echo "ok 1: two replies answered in the thread; the question is still open"

# 2. Decide with typed words.
expect 200 "decide not saved" "t-$run-3" decide "$q1" '{"text":"Keep it for now, do not delete."}'
wait_for 120 event_closed "t-$run-3" || fail "decide not closed"
show=$(mc item show "$q1")
[ "$(echo "$show" | jq -r '.item.state // .state')" = done ] || fail "decided question not done after receipt"
echo "$show" | jq -e '(.item // .).decision.text == "Keep it for now, do not delete."' >/dev/null || fail "decision words not kept"
echo "$show" | jq -e '(.item // .).receipt | length > 0' >/dev/null || fail "no receipt"
echo "ok 2: Decide closed it with the typed words; receipt: $(echo "$show" | jq -r '(.item // .).receipt')"

# 3. Quick answer.
expect 200 "quick answer not saved" "t-$run-4" decide "$q2" '{"optionId":"green"}'
wait_for 120 event_closed "t-$run-4" || fail "quick answer not closed"
mc item show "$q2" | jq -e '(.item // .).decision.text == "Green" and (.item // .).decision.via == "option"' >/dev/null || fail "quick answer decision"
echo "ok 3: quick answer closed it with the option"

# 4. General thread.
expect 200 "general message not saved" "t-$run-5" message "" "{\"text\":\"General check $run: reply with the word pong.\"}"
wait_for 120 event_closed "t-$run-5" || fail "general message not answered"
answered_in "" "t-$run-5" || fail "no general reply answering the message"
echo "ok 4: the general thread got a reply"

# 5. Second decision refused.
expect 409 "second decision not refused" "t-$run-6" decide "$q2" '{"optionId":"blue"}'
mc item show "$q2" | jq -e '(.item // .).decision.text == "Green"' >/dev/null || fail "first decision lost"
echo "ok 5: a second decision is refused and the first stands"
