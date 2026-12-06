# Mission Control: working rules

Mission Control is one Rust binary, `mc`. It runs the hub (the page, the phone app and the agent's channel), and its CLI is what the agent uses. Each copy runs on one Mac, with its own store, its own settings file and its own agent.

- **Installing a copy:** follow `docs/install.md` from the top. It covers `mc`, the settings file, the hub under launchd, the phone, the window app, and the agent (step 6, using the skill template in `packaging/agent/skill/`). The agent's skill comes from that template; there is no other skill to look for.
- **Settings:** `~/.config/mission-control/config.toml`. `mc config` prints every value and where it came from. `examples/config.toml` lists every field. `examples/gilfoyle/` is one existing copy's settings, kept as an example only.
- **Implementation decisions:** `docs/impl-notes.md`. Follow them. If one is wrong, say so rather than silently diverging. The notes were written while the first copy was built, so they name its agent, Gilfoyle; read that as "the agent".

## Build and test

- The Rust toolchain comes from mise, pinned in `.mise.toml`. Run cargo as `mise exec -- cargo <cmd>`.
- One compile or test run at a time; large builds can run the Mac out of memory. `.cargo/config.toml` caps build jobs.
- Before code is done: `cargo test` passes, and `cargo clippy --all-targets -- -D warnings` is clean. If `page/` changed, run `scripts/browser-check` too. Changes that touch no code (docs, templates, scripts) only need the checks that cover them.
- Use absolute paths and `git -C`. Don't `cd` inside compound commands.

## Store safety

- Tests and development use a scratch state folder (`MC_STATE_DIR`, a `tempfile::TempDir` in tests), plus `MC_CONFIG=none` or a scratch settings file. They never read or write `~/.config/mission-control/config.toml`.
- Never test against a running copy: not its store (the `state_dir` its settings file names), not its ports (8740 and 8741 by default), and not its agent's tmux session or skill. Channel tests use a throwaway tmux session.

## Code

- One crate, one binary `mc`, plus a library target so integration tests can call internals.
- Third-party crates: only those listed in `docs/impl-notes.md`. Ask before adding others.
- Page: plain HTML/CSS/JS in `page/`, embedded in the binary. No framework, no build step, and no inline scripts or styles (the CSP forbids them).
