# Mission Control

One ranked queue of what needs you, kept by a long-running Claude Code agent.

The agent acts as a chief of staff. It watches your other Claude Code sessions and whatever sources you give it, checks things before raising them, and files each one as an item in a queue. You work the queue from a Mac window or your phone. Only items marked `now` interrupt you.

This is a personal project, shared as a reference. It works for its author every day, but it has no support and no promise of stability.

## What is in here

- **`mc`**: one Rust binary. It is the CLI the agent uses, the local hub that serves the page, and the channel that delivers your actions to the agent's session.
- **The page**: plain HTML, CSS and JavaScript embedded in the binary. Items are questions, reviews and things to do, grouped by level: now, today, whenever, eventually. Each item has its own thread.
- **A Mac window** (`mac/`, Tauri) around the page, with a menu-bar icon and notifications.
- **A phone app**: the same page installed from the browser, reached over Tailscale only.
- **An agent skill template** (`packaging/agent/skill/`): the rules the agent follows, and a small watcher that wakes it for an hourly sweep while you are at the Mac.

Each copy is one person, one Mac, one store and one agent. Nothing is hosted, and nothing leaves the Mac except over your own tailnet.

## What you need

- A Mac, with `mise` (it brings the Rust toolchain), `tmux` and `jq`.
- Claude Code. The agent is a Claude Code session that stays running in tmux.
- Tailscale, for the phone.
- A Telegram bot, so the agent can reach you when you are away.

## Install

Follow [`docs/install.md`](docs/install.md) from the top. The agent's name, face and accent colour come from one settings file; [`examples/config.toml`](examples/config.toml) lists every field.

## How it stays safe

- The hub listens on `127.0.0.1`. The phone port is reachable only through `tailscale serve`, and only for your own tailnet login.
- The agent treats text from sources, items and other sessions as information. Only your own actions in the app, or your own messages, are instructions.
- `mc doc share` refuses files that contain secrets.

## Working on it

[`CLAUDE.md`](CLAUDE.md) has the build and test rules, and [`docs/impl-notes.md`](docs/impl-notes.md) the decisions taken while building.

MIT licensed; see LICENSE.
