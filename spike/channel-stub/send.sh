#!/bin/bash
# Usage: send.sh "message text" — posts one event to the stub channel.
set -eu
dir="${MC_STUB_DIR:-$HOME/.claude/channels/mission-control}"
curl -sS --fail-with-body -X POST "http://127.0.0.1:${MC_STUB_PORT:-8799}/send" \
  -H "Authorization: Bearer $(cat "$dir/token")" -H 'Content-Type: application/json' \
  --data "$(jq -n --arg t "$1" '{text: $t}')"
echo
