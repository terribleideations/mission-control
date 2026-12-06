# Slice 0 channel stub

Throwaway. A Claude Code channel (`claude/channel`) with no dependencies beyond Bun.

- `POST http://127.0.0.1:8799/send` with `Authorization: Bearer <token>` and `{"text": "..."}` appends the event to
  `~/.claude/channels/mission-control/inbox.jsonl` and pushes it into the session.
- The `reply` tool appends to `outbox.jsonl` in the same directory.
- `send.sh "text"` posts one event.

Register it in the launch directory's `.mcp.json` as `mission-control` and start Claude with
`--dangerously-load-development-channels server:mission-control`.
