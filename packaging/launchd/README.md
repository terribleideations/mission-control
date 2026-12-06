# Running the hub under launchd

TDD section 10 assumes something restarts the hub if it stops. On the Mac, that is a launchd user
agent. `mission-control.plist.template` is that agent, as a template. Nothing in this repo
installs or loads it. That is an install step, done by hand (see `docs/install.md`).

The template sets nothing the settings file holds: not the store's folder, not the ports, not
phone access. `mc serve` reads them from `~/.config/mission-control/config.toml`, as every `mc`
command does, so the hub and your shell always agree. Write the settings file first.

The commands below use the template's label, `local.missioncontrol.hub`. A copy installed before
the label was renamed keeps its old label; put that one in their place.

## Fill in the template

| Placeholder | Value |
|---|---|
| `__MC_BIN__` | Absolute path of the installed `mc` binary, e.g. `/Users/<you>/.local/bin/mc` |
| `__STATE_DIR__` | The store's folder, as `mc config` shows it (`state_dir`): the agent's working folder and where its logs go |
| `__HOME__` | Your home folder |

Logs go to `__STATE_DIR__/logs/`. Create that folder (0700) before the first load. launchd does not
create it.

## Check the environment before loading

launchd starts the agent with only the variables in the plist. The status poller runs
`claude agents --json`, so `claude` must resolve on the plist's `PATH`:

```sh
env -i HOME="$HOME" PATH="<the plist's PATH>" sh -c 'command -v claude && claude agents --json >/dev/null && echo ok'
```

If this prints nothing, or fails, put the folder that holds `claude` into the plist's `PATH`.
Otherwise the hub shows the agent as down, and nothing is re-sent.

The settings the hub will use are the ones `mc config` prints in the same environment:

```sh
env -i HOME="$HOME" __MC_BIN__ config
```

## Load, check, unload

```sh
plutil -lint ~/Library/LaunchAgents/local.missioncontrol.hub.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/local.missioncontrol.hub.plist
launchctl print gui/$(id -u)/local.missioncontrol.hub | grep -E 'state|pid'
mc status        # hub.up true, and stateDir the folder you expect
launchctl bootout gui/$(id -u)/local.missioncontrol.hub
```

`mc status` asks the hub over the socket in the store's folder that `mc` itself resolves, so
`hub.up: true` also says the hub and your shell use the same folder.

With `KeepAlive`, launchd restarts the hub whenever it exits. Stopping the process by hand only
restarts it. Use `bootout` to stop it. A hub that cannot start is retried every 10 seconds
(`ThrottleInterval`); its reason is in `logs/hub.out.log`. Examples are a taken port, another
hub on the same folder, and a settings file with a mistake (the message names the file and the
line).

## Phone access (slice 2)

Without phone settings the hub serves the Mac only. With them, it also listens for the phone on
its own port, `127.0.0.1:8741` by default (`phone_port`). Point `tailscale serve` at that port,
never at the Mac's 8740:

```sh
tailscale serve --bg --https=443 http://127.0.0.1:8741
```

Then add both of these to the settings file and restart the hub (`bootout`, then `bootstrap`):

```toml
phone_host = "macbook.tail1234.ts.net"   # the Mac's MagicDNS name: no scheme, no port
tailscale_login = "you@example.com"      # your tailnet login, as tailscale status shows it
```

Set both or neither: with only one, `mc serve` refuses to start (and launchd retries it every
10 s). `phone_host` must end in `.ts.net`. To use another phone port, set `phone_port` too, and
point `tailscale serve` at it. To pair the phone, run `mc pair --phone` (it prints a QR code), or
use Pair phone on the Mac page. Never use Tailscale Funnel.

## Upgrading with a schema change

A binary whose schema is newer than the store's (`PRAGMA user_version`) migrates the store the
first time it opens it. Before it changes anything it writes a checked copy,
`<state>/backups/pre-v<N>-<time>.db`, and logs one line saying where. After the migration an
older binary refuses the store ("store schema version N is newer than this mc"), so going back
means restoring a copy, not only swapping the binary back.

Do it with the hub stopped, so the old hub never sees the new schema:

```sh
S=<state>; B=<path of the new mc>; LIVE=~/.local/bin/mc
# 1. Stop the hub (KeepAlive would restart a killed one).
launchctl bootout gui/$(id -u)/local.missioncontrol.hub
# 2. Your own copy as well, with SQLite's backup (consistent even with WAL frames pending).
sqlite3 "$S/mc.db" ".backup '$S/backups/manual-before-upgrade-$(date -u +%Y%m%dT%H%M%SZ).db'"
# 3. Swap the binary: copy next to it, then rename over it (atomic).
cp "$B" "$LIVE.new" && mv "$LIVE.new" "$LIVE"
# 4. Migrate and check. Prints the backup line on stderr, then {"ok": true}.
"$LIVE" check
# 5. Start the hub, and see it up.
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/local.missioncontrol.hub.plist
"$LIVE" status
```

The agent's shell uses the same `~/.local/bin/mc`, so from step 3 on it runs the new binary too.
If its `mc` opens the store between steps 3 and 4, that open migrates it (with the same backup),
and step 4 only checks.

If step 4 reports a problem, leave the hub stopped. To roll back: put the old binary back, and
copy the `pre-v<N>-*.db` backup (or your own from step 2) over `$S/mc.db`, after removing
`$S/mc.db-wal` and `$S/mc.db-shm`. Then start the hub.

## Migrating the user's own tasks

Personal tasks are imported with `mc item add --import`, one item per call. Their body carries
`"addedBy": "user"`. An import writes the item only. It makes no event, so nothing reaches the
agent's session and nothing is delivered. Do not use the page's Add for this: Add records a
user action, and the hub delivers it.
