# Throwaway channel session

A disposable Claude Code session, `mc-s1-throwaway`, wired to a scratch Mission Control hub through `mc channel`. It is for the step 5 live test. It never touches the real the agent session or the live store.

## Files

- `mcp.json.template`: runs `mc channel --session mc-s1-throwaway` with `MC_STATE_DIR`, `MC_PORT` and `MC_SESSION` set, and `MC_CONFIG=none`, so no settings file is read. `launch.sh` fills in the binary, state folder and port.
- `launch.sh <state_dir> <port>`: writes the filled-in config to a scratch folder under the job's tmp (`$MC_SCRATCH` overrides it). It then starts `claude -n mc-s1-throwaway --mcp-config <file> --dangerously-load-development-channels server:mission-control` there, in a new detached tmux session `mc-s1-throwaway`. It refuses the store this Mac's settings name (`mc config`'s `state_dir`) and an existing tmux session of that name.

It launches with a clean environment (`env -i`, plus `-e` for each variable to tmux, plus `env -i` again around `claude`). Only `HOME`, `USER`, `LOGNAME`, `SHELL`, `TERM`, `LANG`, `TMPDIR`, a `PATH` that starts with the `mc` binary's folder, the `MC_*` variables and `CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=0` reach it. Started from a Claude session, tmux would otherwise hand that session's `CLAUDE_*` variables (session id, messaging socket, Code Mode) to the throwaway, which then shows up under the parent's name. `MODEL=…` picks the model.

## Running it

```sh
S=$CLAUDE_JOB_DIR/tmp/mc-s1-state
export MC_CONFIG=none   # never the settings file: the scratch hub is set by the variables alone
MC_STATE_DIR=$S target/debug/mc init
MC_STATE_DIR=$S MC_PORT=8749 MC_SESSION=mc-s1-throwaway target/debug/mc serve &
scripts/throwaway-channel/launch.sh "$S" 8749
MC_STATE_DIR=$S MC_PORT=8749 target/debug/mc status   # adapter connected, channel unconfirmed
```

The hub must run with `MC_SESSION=mc-s1-throwaway` (the agent's session), or it will not deliver to this adapter. `MC_AGENT_STATUS_CMD` may be left unset: the hub then runs `claude agents --json`, which is the shape to check.

Stop it with `tmux kill-session -t mc-s1-throwaway`, then stop the hub.
