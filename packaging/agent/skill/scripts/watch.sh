#!/bin/bash
# Wakes the agent by exiting, and only while the user is at the Mac (input within
# active-within seconds) when the hourly sweep is due: it prints SWEEP DUE, then the blocked
# sessions, then exits. While the user is away it stays quiet, however long the sweep is due.
#
# Blocked sessions: those with a "needs" line, and those blocked blocked-seconds or more with an
# empty one (a silent prompt). A session the user typed in within active-within seconds is left
# out: they are already there. Sessions message the agent themselves otherwise.
#
# The next sweep's time is kept in <state-dir>/next-sweep, so a restart keeps it.
# Checks every 60 s. Needs bash 3.2 or later, jq and claude; no network.
#
# Usage: watch.sh <session> <state-dir> [sweep-seconds] [active-within-seconds] [blocked-seconds]
#   <session>    the agent's own session name, left out of the blocked list
#   <state-dir>  where it keeps its files (the agent's folder's watch/)
usage="usage: watch.sh <session> <state-dir> [sweep-seconds] [active-within-seconds] [blocked-seconds]"
self=${1:?$usage}
state_dir=${2:?$usage}
sweep=${3:-3600}
active_within=${4:-600}
blocked_after=${5:-600}

US=$'\x1f' # field separator: not whitespace, so empty fields survive `read`
blocked_since="$state_dir/blocked-since" # blocked sessions: id US epoch first seen
deadline="$state_dir/next-sweep"         # epoch when the next sweep is due; survives restarts
mkdir -p "$state_dir" || exit 1
touch "$blocked_since"
case "$(cat "$deadline" 2>/dev/null)" in
  '' | *[!0-9]*) echo $(( $(date +%s) + sweep )) > "$deadline" ;;
esac

# One row per blocked session: id, name, needs. Returns 1 if the list can't be read.
snapshot() {
  local json rows
  json=$(claude agents --json 2>/dev/null) || return 1
  rows=$(printf '%s' "$json" | jq -r --arg self "$self" --arg us "$US" '.[]
      | select(((.name // "") | ascii_downcase) != ($self | ascii_downcase) and .state == "blocked")
      | [.id, ((.name // "") | gsub("[\t\r\n\u001f]"; " "))] | join($us)') || return 1
  [ -z "$rows" ] && return 0
  printf '%s\n' "$rows" | while IFS="$US" read -r id name; do
    needs=$(jq -r '(.needs // "") | gsub("[\t\r\n\u001f]"; " ") | sub("^ +"; "") | sub(" +$"; "")' \
      "$HOME/.claude/jobs/$id/state.json" 2>/dev/null)
    printf '%s\n' "$id$US$name$US$needs"
  done | sort
}

# Seconds since the user last typed in a session directly (transcript origin.kind == "human");
# huge if never.
human_quiet_seconds() {
  local sid t last
  sid=$(jq -r '.sessionId // empty' "$HOME/.claude/jobs/$1/state.json" 2>/dev/null)
  t=$(ls "$HOME"/.claude/projects/*/"$sid".jsonl 2>/dev/null | head -1)
  { [ -z "$sid" ] || [ -z "$t" ]; } && { echo 999999; return; }
  last=$(tail -n 5000 "$t" | jq -r 'select(.origin.kind? == "human") | .timestamp | sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601' 2>/dev/null | tail -1)
  [ -z "$last" ] && { echo 999999; return; }
  echo $(( $(date +%s) - last ))
}

# Seconds since the last keyboard or mouse input; huge if it can't be read.
idle_seconds() {
  local s
  s=$(ioreg -c IOHIDSystem 2>/dev/null | awk '/HIDIdleTime/ {print int($NF / 1000000000); exit}')
  echo "${s:-999999}"
}

# Blocked sessions worth the user's attention, skipping ones they typed in recently.
print_blocked() {
  local id name needs first out=""
  while IFS="$US" read -r id name needs; do
    [ -z "$id" ] && continue
    if [ -z "$needs" ]; then
      first=$(awk -F"$US" -v id="$id" '$1 == id {print $2; exit}' "$blocked_since")
      { [ -z "$first" ] || [ $(( $(date +%s) - first )) -lt "$blocked_after" ]; } && continue
    fi
    [ "$(human_quiet_seconds "$id")" -lt "$active_within" ] && continue
    out="$out$id	$name	$needs
"
  done <<EOF
$snap
EOF
  [ -z "$out" ] && return
  echo "SESSIONS BLOCKED (id, name, needs; empty needs = stuck on a silent prompt ${blocked_after}s+):"
  printf '%s' "$out"
}

snap=""
while true; do
  now_ts=$(date +%s)
  # Track when each session started sitting blocked. A failed read changes nothing.
  if s=$(snapshot); then
    snap=$s
    printf '%s\n' "$snap" | awk -F"$US" 'NF >= 2 {print $1}' > "$state_dir/blocked-ids"
    awk -F"$US" 'NR == FNR {k[$1] = 1; next} $1 in k' "$state_dir/blocked-ids" "$blocked_since" > "$blocked_since.tmp" &&
      mv "$blocked_since.tmp" "$blocked_since"
    while read -r id; do
      grep -q "^$id$US" "$blocked_since" || printf '%s\n' "$id$US$now_ts" >> "$blocked_since"
    done < "$state_dir/blocked-ids"
  fi

  if [ "$(idle_seconds)" -lt "$active_within" ] && [ "$now_ts" -ge "$(cat "$deadline")" ]; then
    echo $(( now_ts + sweep )) > "$deadline"
    echo "SWEEP DUE"
    print_blocked
    exit 0
  fi
  sleep 60
done
