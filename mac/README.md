# Mission Control for Mac (a trial)

A small Mac app that shows the hub's own page in a window of its own, with the urgent count in
the menu bar and on the Dock icon. It talks to the hub only over the hub's Unix socket
(`<state>/hub.sock`). The socket checks that the caller is the same Mac user, so the window needs
no token and no pairing.

- **Window.** The same page as the browser, loaded through the app's `mc://` scheme, titled
  with the hub's name (with two or more hubs open, this Mac's `app_name`). The live stream comes through the app over IPC. Closing the window hides it; Quit, in the menu bar
  menu, ends the app.
- **Menu bar and Dock.** The urgent count, refreshed every 2 s, with `!` when the channel is off
  or an event is stuck, and `–` when the hub is down.
- **Menu.** The system's default menu bar, except Edit's Undo (⌘Z) and Redo (⇧⌘Z): they undo
  the window's last action and redo the last undo (`src/menu.rs`), or, in a text field typed in,
  the text (the page decides).
- **Shortcut.** ⌃⌥M brings the window forward from anywhere. The key is one constant,
  `SHOW` in `src/shortcut.rs`. If another app holds it, the menu's first line says so.
- **Notifications.** The hub decides when to alert: an item that becomes `now` through the agent
  (added at now, raised to now, or promoted at now), once per alert. The notification names the
  item and says "Marked now.". In the window, the page asks the app to post the notification. Clicking it brings the window forward with that item's
  card open; for an item already closed, the window just shows the list.
- **Sound.** A message from the agent plays a sound (the page decides when: not for the thread
  on screen in the focused window, at most one every 5 s): the file `message_sound` names
  (`/usr/bin/afplay`, at the output volume), else the Mac's alert sound. "Sound for messages" in
  the menu bar menu, beside Show and Quit, turns it off and on; the choice is kept in
  `prefs.json` in the app's app-support folder (`src/sound.rs`).
- **Several hubs.** Besides this Mac's own hub (over the socket, always there), the app can show
  other Macs' hubs, reached over HTTPS inside the tailnet with a device token kept in the
  Keychain. Each open hub is a tab in one window (the system's own tabs; with one hub there is
  no tab bar), chosen from the menu-bar menu or the Window menu, or with the tab bar's "+".
  "Add hub from copied link…" pairs with a link from `mc pair --mac` on the other
  Mac, after asking with the host shown; "Remove hub" forgets one and deletes its token. Each
  hub's page has its own origin (`mc://<key>/`; this Mac's stays `mc://localhost/`). Each tab
  shows its hub's name and urgent count ("Work ● 3"); the open tabs come back after a restart.
  Closing a tab makes its hub quiet (it stays in the list); closing the last one hides the
  window. Only open hubs make sounds, speak or notify (naming their hub when there are two or
  more); the menu-bar count is the total of every hub, and the menu shows each hub's count. A remote hub's page cannot open local paths and opens links only to its own link
  hosts. See `docs/install.md` step 7 (`src/hubs.rs`, `src/remote.rs`, `src/keychain.rs`).
- **Hub down.** The window says "Hub down" and tries again every 2 s. The app never starts or
  stops the hub; launchd runs it.
- **Only the hub's page.** The window cannot leave its hub's page (`mc://localhost` for this
  Mac's hub). Only the page's own
  requests are forwarded to the socket; anything else, such as the adapter's routes, gets 403
  and never reaches the hub. Answers, and each frame of the live stream, are capped at 32 MiB;
  over that the window says "Too much data" and tries again every 30 s. Page requests and the
  stream's first answer must come within 15 s. Before sending anything,
  the app checks that the socket's server runs as you. If it doesn't, the window says
  "Hub not verified" and sends nothing.
- **Links.** An item's https and codex links open in the default browser or app, by the page's
  own link rule (`open -u`, so a link is never taken for a file path): https only to the
  settings file's `link_hosts`.
- **Settings.** The app reads `mc`'s settings file (`~/.config/mission-control/config.toml`,
  or the file `MC_CONFIG` names) each time it starts: the store's folder (`state_dir`; that is
  how it finds the hub when started from the Dock), the window's title and menu (`app_name`),
  the menu-bar icon (`face`, else the built-in mark), `link_hosts` and `message_sound`. `MC_STATE_DIR` is over
  the file, as in `mc`. If a field it uses has a mistake, the window says so instead of showing
  the page; `mc config` shows the whole file's state. After a change, quit the app and start it
  again.

It is its own crate (`mc-window`), with its own `Cargo.lock` and `target/`, and nothing in the
`mc` crate depends on it.

## Build

From the repo root:

```sh
mise exec -- mac/build.sh [--name <app name>] [--icon <square PNG, 512 px or more>]
```

This builds the release binary (`-j 4`, into `mac/target`), lays out the bundle by hand (no
tauri-cli), and signs it ad hoc for this Mac only. The result is `mac/build/<app name>.app`
(`Mission Control.app` by default).

The bundle's name and Dock icon come from the settings file, through `mc config` (`app_name`,
and `icon`, which is the face when the face is 512 px or more; with neither, the built-in mark
`icons/mark-icon.png`). macOS reads them from the bundle even when the app is not running, so
after changing either, build again. `--name` and `--icon` override the settings; `MC_BIN`
names the `mc` binary when it is not on `PATH`.

Debug builds also have a probe mode for tests (`MCW_PROBE_DIR`: hidden window, no menu bar item,
notifications written to a file). The release app does not contain it.

## Check

```sh
mise exec -- cargo build && mise exec -- cargo build --manifest-path mac/Cargo.toml --bins --examples
mac/check.sh
```

This is an end-to-end check that shows nothing on screen. It runs a scratch hub and the debug
app in probe mode, and checks that:

- an urgent arrival raises exactly one notification while the window is hidden;
- `mcOpenItem` opens that card, and it is still that card 5 s later;
- a closed or unknown item changes nothing;
- a notification click that comes before the page is ready is kept until it is;
- five reloads leave one stream open;
- the window cannot navigate away;
- the scheme refuses all but the page's own requests;
- links go out only by the rule;
- the window's title is the settings' `app_name`, and an item link goes by `link_hosts`.

To see which app a notification was posted as (it must be `local.missioncontrol.window`, not
Terminal), after one has shown:

```sh
/usr/bin/log show --last 5m --predicate 'process == "usernoted" AND eventMessage CONTAINS "Delivering"' | grep -o 'app:"[^"]*"'
```

## Install

```sh
cp -R "mac/build/Mission Control.app" ~/Applications/
open ~/Applications/"Mission Control.app"
```

(With another `app_name`, use that name.) The first notification makes macOS ask whether the app
may post notifications. There is
no login item; start it yourself, or add it in System Settings › General › Login Items if you
want one.

## Uninstall

Quit it from the menu bar menu, then:

```sh
rm -rf ~/Applications/"Mission Control.app"
```

Its notification setting stays in System Settings › Notifications until you remove it there.
The page's local storage and caches can be deleted too:

```sh
rm -rf ~/Library/WebKit/local.missioncontrol.window ~/Library/Caches/local.missioncontrol.window
```

## Removing the trial

Uninstall the app as above, then delete the crate:

```sh
rm -rf mac/
```

The hub's socket routes for the page (`src/hub/mod.rs`, `socket_router`) can stay. They serve the
page over the socket only, to callers the peer check allows, and nothing else uses them.

## Notification risk

The notification plugin (`tauri-plugin-notification`, via `notify-rust` and
`mac-notification-sys`) posts through `NSUserNotificationCenter`. Apple deprecated that API in
macOS 11, but it still works on this Mac (macOS 27). If a future macOS removes it,
notifications will stop: nothing is posted and no click comes back. Everything else keeps
working.

The fallback is Apple's UserNotifications framework, called directly through `objc2`. That
needs:

- `UNUserNotificationCenter` to post;
- a delegate that brings back the click (`didReceiveNotificationResponse`) and still shows the
  banner while the app is in front (`willPresentNotification`);
- the permission request (`requestAuthorizationWithOptions`).

UserNotifications needs a real bundle identifier. That only works from the `.app`, which this
build already makes.
