# Installing a copy of Mission Control

This sets up a copy on a Mac from nothing: the hub under launchd, the phone app, the window app
and the agent's Claude session. Step 7 adds another Mac's hub to the window app. Each copy is one Mac, one store and one agent; two copies (work
and personal) share nothing.

You need: the repository, `mise` (it brings the Rust toolchain the repo pins), Claude Code,
`tmux`, `jq`, and Tailscale for the phone.

## 1. Build and install `mc`

```sh
cd <the repository>
mise exec -- cargo build --release
mkdir -p ~/.local/bin
cp target/release/mc ~/.local/bin/mc.new && mv ~/.local/bin/mc.new ~/.local/bin/mc
```

`~/.local/bin` must be on your `PATH`.

## 2. Write the settings file

`~/.config/mission-control/config.toml`. Start from `examples/config.toml`, which lists every
field with its default. A copy for yourself might be:

```toml
agent_name = "Ada"
app_name = "Home Control"
session = "ada"
accent = "#b79bff"
face = "~/.config/mission-control/face.png"
```

- The pictures are square PNGs: `face` 32 px or larger, `icon` and `icon_maskable` 512 px or
  larger. Without them the built-in mark is used.
- The accent tells the copies apart on the phone. `mc` refuses one too faint to read, with its
  contrast. Keep away from red, amber and blue.
- The store goes to `~/.local/share/mission-control` unless `state_dir` says otherwise.

Then:

```sh
mc config      # every value and where it came from
mc init        # makes the store (a 0700 folder)
```

A mistake in the file stops every `mc` command with the file and the line.

## 3. The hub under launchd

Follow `packaging/launchd/README.md`: fill in `packaging/launchd/mission-control.plist.template`
(the `mc` path, the store's folder for the logs, your home), make `<state>/logs`, check that
`claude` is on the plist's `PATH`, and bootstrap it. Then:

```sh
mc status      # hub.up true, stateDir the store you expect
mc open        # the page in the browser, paired
```

## 4. The phone

```sh
tailscale serve --bg --https=443 http://127.0.0.1:8741
```

Add `phone_host` (the Mac's MagicDNS name) and `tailscale_login` to the settings file, restart
the hub (`launchctl bootout`, then `bootstrap`), and run `mc pair --phone`. Scan the code, then
add the page to the home screen: it installs under `app_name` with `icon`. Never use Tailscale
Funnel.

## 5. The window app

```sh
mise exec -- mac/build.sh
cp -R "mac/build/<app_name>.app" ~/Applications/
```

The build takes the app's name and Dock icon from the settings file (through `mc config`). The
app reads the same file each time it starts, for the store, its title, its menu-bar icon,
the link hosts and the message sound. See `mac/README.md`.

A message from the agent plays a sound in the window (not for the thread you are reading, and
at most one every 5 s): the Mac's alert sound, or the file `message_sound` names in the settings
file (WAV, AIFF, AIFC or CAF, at most 1 MiB; `mc config` checks it). "Sound for messages" in the
menu-bar menu turns it off and on; the app keeps that choice itself.

The repository has one to use, `examples/sounds/chirp.wav`:

```sh
cp examples/sounds/chirp.wav ~/.config/mission-control/
```

then set `message_sound = "~/.config/mission-control/chirp.wav"`.

## 6. The agent

The agent is a Claude Code session in tmux, with Telegram and the Mission Control channel. Its
files sit outside the app; `packaging/agent/` has a template for each:

| Template | Save as | Holds |
|---|---|---|
| `launch.sh.template` | `~/bin/<session>`, executable | Attaches to the agent's tmux session, or starts it there, resuming its newest Claude session |
| `mcp.json.template` | `<agent dir>/mcp.json` | The channel: `mc channel --session <session>` |
| `session-settings.json.template` | `<agent dir>/session-settings.json` | The session's plugins, the connectors it must not have, and the after-compaction reminder |
| `skill/` | `~/.claude/skills/<skill>/`, with `SKILL.md.template` renamed to `SKILL.md` | The agent's skill, and `scripts/watch.sh`, which wakes it for the hourly sweep |

Copy the skill's folder and rename the template:

```sh
cp -R packaging/agent/skill ~/.claude/skills/<skill>
mv ~/.claude/skills/<skill>/SKILL.md.template ~/.claude/skills/<skill>/SKILL.md
```

Fill in the blanks, the same values in every file: `__AGENT_NAME__` the agent's name (the
settings file's `agent_name`), `__SESSION__` its session (the settings file's `session`),
`__WORKDIR__` its working folder, `__SKILL__` its skill's folder name and `__AGENT_DIR__` the
folder its files live in, as absolute paths. `mcp.json` also takes `__MC_BIN__`, the path to
`mc`, and the session settings one `__CONNECTOR_THE_AGENT_MUST_NOT_USE__` entry per connector.
The agent keeps its notes in `<agent dir>/notes.md` and the watcher its state in
`<agent dir>/watch`.

The session settings deny every connector the agent must not use: a personal agent gets no work
connectors (work chat, the work issue tracker, work mail), whichever Claude account the Mac signs
in with.

### Its sources

The skill's Sources section lists what the agent watches besides Mission Control and Telegram.
It ships with one line, the Claude sessions on the Mac. Add a line for each source you want it
to watch: what it is, how to read it, and what in it needs you. The agent only ever reads a
source, and only through a tool its session is allowed to use (a connector or a command), so a
source needs one the session settings allow. For example:

- **Mail** (the mail connector's search): messages from people, not lists or notifications,
  that ask you for something or wait on your answer.
- **Calendar** (the calendar connector): today's and tomorrow's events; one that clashes, needs
  a reply or needs preparing.
- **GitHub** (`gh`): pull requests that ask for your review, and comments from people on your
  own pull requests.
- **Chat** (the chat connector): direct messages and mentions of you that ask for something or
  wait on your answer.

The agent adds a line itself when you ask it to watch something new.

You may rewrite the skill's Voice line to give the agent a character. You don't write
down your priorities: the first time it starts, the agent asks what matters most to you right
now and keeps the answer in its notes.

Give the agent its own Telegram bot, so messages from two agents do not mix.

Start it with `~/bin/<session>` and accept the development-channel dialog. Within a few seconds
the hub's startup ping reaches the agent; `mc status` then shows the adapter connected and the
channel live, and the page's status turns green.

## 7. A remote hub: another Mac's hub in this app

The window app shows this Mac's own hub (over its socket, as above) and can also show other
Macs' hubs, each in a tab of its window (the Mac's own window tabs). A remote hub is reached the way the phone reaches
it: HTTPS inside your tailnet through the other Mac's `tailscale serve`, with a device token from
a one-time link. Nothing new is opened on the other Mac.

This Mac needs macOS 14 or later: before that the app cannot keep a remote hub's page and its saved data apart from this Mac's own, so it refuses remote hubs. Both Macs must be on the same tailnet, and this Mac must be signed in to Tailscale as the login
the other Mac's settings name (`tailscale_login`). Below, **the other Mac** runs the hub you
want to add, and **this Mac** runs the app.

On the other Mac:

1. Install the new `mc` (step 1) and restart its hub (`packaging/launchd/README.md`,
   "Upgrading"). The hub must be this version or newer: it records the app's actions as the
   Mac's, not the phone's.
2. Set up phone access (step 4) if it is not already: `tailscale serve --bg --https=443
   http://127.0.0.1:8741`, then `phone_host` (the other Mac's own MagicDNS name;
   `tailscale status` shows it) and `tailscale_login` (the Tailscale login the app's Mac is
   signed in with) in its settings file, and restart its hub. `mc config` shows both. Never use Tailscale Funnel.
3. Check from the other Mac's browser that `https://<phone_host>/` loads the page (it says
   "Pair from the Mac" until paired; that is fine).

On this Mac:

4. Install the new `mc` and rebuild and reinstall the window app (step 5), then start it.

Then, within five minutes:

5. On the other Mac: `mc pair --mac`. It prints `{"url": "https://<phone_host>/#pair=...",
   ...}`. Copy the URL alone. The link works once and lasts 5 minutes. To get it to this Mac,
   use Universal Clipboard (both Macs signed in to the same Apple account, with Handoff on), or
   any way you trust. If it expires, run `mc pair --mac` again.
6. On this Mac: menu-bar menu, **Add hub from copied link…**. The app reads the link from the
   clipboard, shows the host it is about to pair with, and asks. Check the host is the other
   Mac's `phone_host`, then press Pair. The remote hub opens in a tab of its own, in front.
7. macOS may ask whether the app may use its Keychain item. Choose Always Allow. It asks
   again after each rebuild of the app, since the app is signed for this Mac only.

Check:

- The window has a tab bar with both hubs, each tab with its hub's name and urgent count
  ("● 3"). The Window menu and the menu-bar menu list both hubs: this Mac's under the app's
  name, the other under its own name, with a tick on each open one. Choosing one brings its tab
  forward (or opens it if it was closed); so does the tab bar's "+", which offers the closed
  hubs and Add hub.
- The menu-bar count is the total of urgent items on both hubs.
- On the other Mac, `mc auth list` shows a session with client `phone` and label `Mac` (the
  hub takes the label from the `--mac` link, not from the app). An
  action from the app is recorded there with device `mac`.
- Every open hub makes sounds, speaks and notifies, in front or behind. Closing a hub's tab
  makes it quiet (it stays in the list, and its urgent items still count in the menu bar);
  closing the last tab hides the window.
- On the remote hub's page, local paths stay text. Links open only to that hub's own
  `link_hosts`.

To remove it: menu-bar menu, **Remove hub**, then the hub. The app forgets it and deletes its
token from the Keychain. On the other Mac, `mc auth revoke <id>` ends the session there too
(`mc auth list` gives the id).

When the other Mac is asleep or off the tailnet, its page says "Hub down" and keeps trying.

## Upgrading

`packaging/launchd/README.md`, "Upgrading with a schema change": stop the hub, swap the binary,
`mc check`, start the hub. Rebuild the window app with `mac/build.sh` when its code, the app's
name or its icon changed.
