# Implementation notes, slice 1

Decisions taken while building, where the TDD leaves the mechanism open. The TDD (kept outside this repository) is the design. These notes never change what a part must do or an acceptance test.

## Crates

Allowed: tokio, axum, serde, serde_json, rusqlite (feature `bundled`), regex, clap (derive), toml, rand, sha2, time (formatting/parsing), tempfile (dev). Anything else needs the orchestrator's OK.

`qrcode` (slice 2, named in the brief): the phone pairing QR, in the terminal (Unicode half blocks) and as SVG. Default features off; `std` and `svg` only, so it pulls in no image crate and has no dependencies of its own.

`http-body` (approved in step 3): a direct dependency for the hub's streaming `/stream` body. It was already in the tree through axum. axum is used with default features off (`tokio`, `http1`, `json`).

`pulldown-cmark` (slice 3, approved in the brief): the markdown parser for shared docs. Default features off, so it brings no HTML writer and no command line parser; it pulls in `bitflags`, `memchr` (both already in the tree) and `unicase`. The HTML is written by `src/docs.rs` itself (see "Docs (slice 3)"). No sanitizer crate.

`time` feature `local-offset` (slice 7, approved with the snapshot's days left): reads the user's time zone (`TZ`, else `/etc/localtime`) in `clock::Zone`. No new direct crate; it pulls in `num_threads` (tiny, used by `time` to count the process's threads) and `libc` (already in the tree). `time` gives the zone only in a single-threaded process, so only the CLI uses it (`mc snapshot`, `mc item list --brief`), never the hub.

`hyper` (features `client`, `http1`), `hyper-util` (feature `tokio`) and `http-body-util` (step 5): the adapter's HTTP client to the hub, one hyper client connection per request over tokio's `UnixStream`. All three were already in the tree through axum. tokio gains the features `process` (the agent status command) and `io-std` (the adapter's stdio).

Vendored (code blocks): highlight.js 11.12.0, the official "common" build (`highlight.min.js` from the npm package `@highlightjs/cdn-assets` 11.12.0, registry integrity checked), unmodified in `page/vendor/highlight-11.12.0/` with its LICENSE (BSD-3-Clause). SHA-256 `8ab71eb09c51f501e5e25157d9cff100e46cc29bcbfc744d0b746d451fca7f53`; `hub::page` tests it. To update: fetch the newest release the same way, replace the folder, and change the path in `hub::page::HL_JS`, the hash here and in the test.

Vendored (the page's font): Inter 4.1, from the official release `Inter-4.1.zip` (github.com/rsms/inter, tag `v4.1`; zip SHA-256 `9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e`). The file is the release's own upright variable font, `web/InterVariable.woff2` (352,240 bytes, weights 100 to 900, the whole character set, not subset), unmodified in `page/vendor/inter-4.1/` with the release's `LICENSE.txt` (SIL OFL 1.1). SHA-256 `693b77d4f32ee9b8bfc995589b5fad5e99adf2832738661f5402f9978429a8e3`; `hub::page` tests it. No italic file: the browser synthesizes italics. To update: take `web/InterVariable.woff2` and `LICENSE.txt` from the newest release zip, replace the folder, and change the path in `hub::page::INTER_WOFF2`, the hash here and in the test.

## State folder

- The state folder is the settings' `state_dir` (`MC_STATE_DIR` over the file). Default since the second copy: `~/.local/share/mission-control`; the work Mac's settings file names its live store. Before, the default was the live store's path.
- Contents: `mc.db` (+ WAL files), `docs/`, `hub.sock` (the hub's socket for the adapter, 0600, while the hub runs; step 5), `hub.lock` (0600, locked by the running hub), `backups/`.
- `mc init` creates the folder (mode 0700) and the database. **No other command creates a store.** Every other command fails with exit 1 and `{"error":"no store at <path>; run mc init"}` if `mc.db` is missing. This guards the live path.
- Files created in the folder are mode 0600.
- Daily copy: the first write transaction of a UTC day (by `mc` or the hub) first runs `VACUUM INTO backups/mc-YYYY-MM-DD.db` if that file does not exist. Keep the last 7 days of copies, today's included (slice 5; it was the 14 newest): older ones are deleted when the day's copy is made.

## SQLite

- Opened with: `journal_mode=WAL`, `busy_timeout=5000`, `foreign_keys=ON`, `synchronous=NORMAL`.
- Every write transaction is `BEGIN IMMEDIATE` (takes the write lock at its start).
- Schema version in `PRAGMA user_version`; migrations are an ordered list applied at open.
- The hub watches `PRAGMA data_version` about every 500 ms (step 3).

## Time

- Stored and printed as fixed-width UTC strings `YYYY-MM-DDTHH:MM:SS.sssZ`, so text order is time order.
- Input accepts RFC 3339 with any offset; it is normalized to that form.

## JSON

- All JSON in and out uses the TDD's field names in camelCase (`verifiedAt`, `addedBy`, `deferUntil`, `itemId`).
- Write commands read JSON on stdin and print JSON on stdout. Exit 0 success; 2 rejected write `{"error","field"}`; 3 version conflict `{"error","current":<item>}`; 1 anything else `{"error"}`. Errors go to stdout as JSON too.

## Items

- Ids are assigned by `mc item add`: a kind prefix plus one global sequence (`Q-41`, `R-42`, `D-43`). User-added items take the same sequence by kind `do` (`D-44`).
- Columns beyond the TDD's item shape:
  - `rank` INTEGER: dense position 1..n across all items that are not closed. Closed items keep their last rank but it is meaningless. Since slice 7 the queue is ordered by level, then rank, and the ranks follow that order (see "The queue grouped by level").
  - `ranked` BOOLEAN: until schema v5 (slice 7), false for a user's `add` until Gilfoyle ranked it; unranked items sorted after ranked ones, oldest first. v5 dropped it.
  - `urgency_by_user` (v5): 1 when the user set the level (`urgency.setBy: "user"`).
  - `closed_at`: set when the item enters done, dropped, withdrawn (and decided); cleared on reopen. "Recently closed" is closed_at within 7 days.
  - `note`: the reason given on a reopen (shown on the card). Cleared on the next close.
  - `alerted_at`: set once when the interruption rule alerts for the item (step 7). Replaces the TDD's "alerted item ids" settings row.
- Deferred items return to `open` when `deferUntil` passes. `release_due_deferrals(now)` runs at the end of every write transaction, before COMMIT (mc and hub), and the hub also runs it on a timer.
- `version` goes up by one on every change to the item, including state changes by the hub and rank changes.

## Validation limits

- One line (no `\n` or `\r`): title ≤ 200 chars, why ≤ 300, urgency.reason ≤ 200, ask ≤ 300, recommendation ≤ 300, unlocks ≤ 300, receipt ≤ 300, waitingOn ≤ 300. The note (slice 5) is text ≤ 800, line breaks allowed. A reopen's or promote's reason, and an outcome note, are one line ≤ 300.
- options: 0 to 4, each `{id: [a-z0-9-]{1,32}, label: one line ≤ 80}`, ids unique.
- links: ≤ 10, label one line ≤ 80, url ≤ 2000.
- Thread message and event text ≤ 8000 chars. Add: title ≤ 200 one line, note ≤ 2000.
- source: `{session?, ticket?}`, each ≤ 100 chars, one line.
- Required by kind: all kinds need title, why, urgency.level. `question` also needs ask. `recommendation` is optional but expected.

## Links

Allowed:
- `https://` with a host equal to, or a subdomain of: `linear.app`, `github.com`, `slack.com`, `google.com`, `claude.ai`. Parsed strictly: host is `[a-z0-9.-]+` (lowercased), then end, `/`, `?` or `#`. Userinfo (`@` before the path), ports, backslashes, whitespace and control characters are rejected.
- `codex://` followed by printable non-space ASCII.
- A shared doc: `/docs/<name>` with name `[A-Za-z0-9._-]+\.md`, at most 128 characters, no leading dot, no `..` (`validate::is_doc_name`, the same check `mc doc share` and the hub use).

## Secret scan

- The gitleaks default rule file (MIT) is vendored at `src/secrets/gitleaks.toml` with its licence and source commit noted at the top, and embedded with `include_str!`.
- Parsed once (lazily). Each rule: keyword prefilter (case-insensitive), regex (Rust `regex` crate), `secretGroup`, `entropy` threshold, rule allowlists (regexes, stopwords) and the global allowlist. Rules whose regex does not compile under the Rust engine are skipped; a test pins how many are skipped so a rule-file update shows the change.
- Every string field in a write is scanned, nested ones included (links, options, source, payload text). A hit is exit 2 `{"error":"secret detected (rule <id>)","field":"<path>"}`. The value is never echoed, in stdout, stderr or logs.

## Ports

- The hub listens on `127.0.0.1:$MC_PORT`, default 8740. (8799 is the slice 0 stub.)

## Decided after step 1

- **Closed set** is {decided, done, dropped, withdrawn}. A decided question leaves the user's queue and the rank count; it waits for Gilfoyle. `mc snapshot` lists decided questions separately ("decided, waiting for Gilfoyle"), since Gilfoyle must act on them after a compaction.
- **A decision is kept** on decided, done and withdrawn questions. It is cleared only on a reopen to `open`.
- No unique index on rank; `mc check` enforces dense unique ranks.
- `mc init` refuses an existing store. Usage errors are exit 1, never 2.
- Ping events have no device.

## Hub (step 3 onward)

- axum on `127.0.0.1:$MC_PORT` (default 8740), for the page only. Never another interface. If the port is taken, `mc serve` exits 1 with `{"error":"port <port> is in use by another process; …"}` and never picks another port.
- **The adapter's socket**: `<state>/hub.sock`, a Unix socket, for the channel adapter and `mc status` only. It carries `GET /adapter`, `POST /adapter/ack`, `POST /adapter/heartbeat` and `GET /healthz`, with no token, Host or Origin check: the state folder's permissions are the credential. The hub refuses to start unless the state folder is a 0700 directory owned by this user, and sets the socket to 0600.
  - **One hub per folder**: the hub first takes an exclusive lock (`File::try_lock`) on `<state>/hub.lock` and holds it for its whole life; only then does it look at, remove or bind `hub.sock`. A second hub on the same folder exits 1 with "another hub is running on this state folder", whatever its port.
  - Under the lock it removes a `hub.sock` left behind only if it is a socket and connecting to it is refused. Anything listening there also means another hub (exit 1); any other connect error, or a file that is not a socket, stops the start and leaves the file alone.
  - **Peer checks** (`src/socket.rs`), because the socket is the adapter's only credential. The hub accepts a socket connection only from a process whose uid (`peer_cred`) is the state folder's owner's; others are closed before a byte is read. `mc channel` (and `mc status`) first check that the folder is this user's and 0700 and that `hub.sock` is a socket owned by this user, then connect, then check that the hub runs as this user, before sending or trusting anything. This user's uid is read as the peer credentials of a socket pair (no libc). A mismatched uid cannot be produced in tests, so the decision functions are unit-tested with injected uids.
- **Host check, every request** (static files included): `Host` must be `127.0.0.1:<port>` or `localhost:<port>`. The phone is served on its own port, with its own host (see "Phone access (slice 2)"; it replaced the planned `MC_EXTRA_HOSTS`). Anything else: 421 or 403 and nothing else.
- **Token, every data route**: `Authorization: Bearer <token>`. Tokens are 32 random bytes, hex; the store keeps only their SHA-256 in `sessions`. Revoked or unknown: 401. `last_seen_at` updated at most once a minute.
- **The page shell is the one tokenless GET.** `/`, `/app.js`, `/app.css` and the page's images (`/icon.svg`, `/img/*`) carry no work data. A browser navigation cannot send a header, so the shell must load before pairing. Every route in Appendix A's table needs a token, except `POST /pair`. Appendix A's `GET /stream` is built as `POST /stream` (see Origin, below). The table maps to: `GET /state`, `GET /items/:id`, `POST /stream`, `POST /events`, `POST /presence`, `GET /docs*` (bearer token, TCP); `GET /healthz` and the adapter's `GET /adapter`, `POST /adapter/ack`, `POST /adapter/heartbeat` (the Unix socket only; over TCP they do not exist, so they are 404 behind the guard).
- **Origin**: on every non-GET (so on `/pair` and on the live stream, `POST /stream`) `Origin` must be present. Wherever `Origin` is present it must be exactly `http://<the request's own Host>`: a request with Host `127.0.0.1:<port>` and Origin `http://localhost:<port>` is refused. On GETs `Origin` may be absent, and `Sec-Fetch-Site` if present must be `same-origin` or `none`. The live stream is a POST so that browsers always send `Origin` on it. An absolute-form request line must name the same authority as `Host` (421 otherwise).
- **Headers on every response**: `Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; font-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin` (not `no-referrer`: under it a browser may serialize the page's own POSTs' `Origin` as `null`, which the Origin check refuses; the page's `<meta name="referrer">` and every hub `fetch` use `same-origin` too), `Cache-Control: no-store`.
- **Pairing**: `mc open` writes a pair code (16 random bytes, hex; hash stored; expires 60 s; single use) and opens `http://127.0.0.1:<port>/#pair=<code>`. `mc open --print` prints the URL and opens nothing (tests and headless use). The page posts the code to `POST /pair` and stores the returned token in `localStorage`, then removes the fragment with `history.replaceState`. A used, expired or unknown code: 401, same body for all three.
- **`/state`**: the queue in rank order (open, doing; deferred items listed separately with their deferUntil), recently closed (closed_at within 7 days), header counts, Gilfoyle and channel state (null until step 5), thread summaries (step 6). One read transaction.
- **`/stream`** (built as `POST /stream`, body `{}`): server-sent events read with a streaming `fetch` (token in the header). The hub polls `PRAGMA data_version` every 500 ms on its own connection; on a change it sends `event: state` with the full `/state` body. It also sends a comment heartbeat every 15 s. The page reconnects with backoff and shows "reconnecting".
- The hub runs `release_due_deferrals` on a 30 s timer.
- Hub writes use the same validation and transaction path as `mc`.

### Hub as built (step 3)

- **`/state` shape** (`src/view.rs`, one serde struct; `/stream` sends the same body as `event: state`):
  `{header: {open, urgent, questions, reviews, todo, doing}, gilfoyle: null, channel: null, queue: [Item], deferred: [Item], recentlyClosed: [Item], threads: []}`.
  `Item` is the model's item exactly as `mc item show` prints it. `queue` is open and doing items in queue order; `deferred` is sorted by `deferUntil`; `recentlyClosed` is closed (incl. decided) with `closedAt` in the last 7 days, newest first. `open` counts the queue (not deferred); `urgent` counts urgency `now`. `gilfoyle`/`channel` fill in at step 5, `threads` at step 6.
- `GET /items/:id` returns what `mc item show` prints (`{item, thread, events}`), with the thread paged (see Paged threads); unknown id 404.
- `POST /pair` body `{code, label?}` → `{token, session}`. Session ids are `s-<8 hex>`. Refusals: 421 wrong Host, 403 Origin/Sec-Fetch-Site, 401 token. The guard and the security headers are layers on the whole router (fallback included), so an unmatched path also needs a token. `GET /pair` is refused (403 without Origin, else 401).
- The poller also rebuilds the view every 60 s without a store change (the 7-day window moves) and publishes only when the body changed. An open stream re-checks its session on every frame and ends once the session is revoked.
- `mc serve [--port]` prints `{"listening":"127.0.0.1:<port>"}` (plus `"phone":"127.0.0.1:<phone port>"` with phone access) and runs until killed. `mc open [--print] [--port]`; `--print` prints `{url, expiresAt}`. `mc auth list` → `{sessions: [{id, client, label, createdAt, lastSeenAt, revokedAt}]}`; `mc auth revoke <id>` (unknown id: exit 2).
- `MC_EXTRA_HOSTS` was never built: slice 2 has one phone host, `MC_PHONE_HOST`.

### User actions (step 4)

- `src/actions.rs` holds the logic. `POST /events` and `POST /presence` only parse, pick the device and call it in one write transaction.
- **`POST /events`** takes `{id, type, itemId?, payload?}`. Unknown keys are 400, so the body cannot name a device.
  - The order of checks: shape and limits (`validate::event`: payload per type, secret scan), then due deferrals are released, then the repeat check by id, then the Later window, then the state check (`transitions::allowed_for`, actor user, the item's kind), then the save.
  - A Later `until` is normalized to the stored UTC form before the repeat check, so a repeat in another offset compares equal.
  - 400: a bad body, a ping, a Later time that is past, more than 90 days ahead or missing, or a secret. The value is never echoed. 501: message and decide (step 6). 403: an adapter session.
  - 409 `{refused: true, reason, item}`: the action does not fit the state, the item is unknown (`item: null`), or the event id was already used for another type, item or payload. Nothing is saved.
  - A repeat with the same content is 200 with the original event and the current item.
- **An add event records the item it created** in `item_id`. The hub sets it; the page never sends one (400). The schema CHECK requires `item_id` on every type except ping (forbidden) and message (optional), and `mc check` flags an add whose item the user did not add. The repeat check compares type and payload for add, and returns the recorded item.
- **Applying an action** bumps `version` and `updated_at`.
  - done and drop set `closed_at`, clear `note` and re-densify ranks. done leaves `receipt` null.
  - later sets `defer_until` and keeps the rank. putback clears `defer_until`.
- **Add** creates a `do` item: `addedBy` user, urgency whenever, at the top of the whenever level (slice 7; it was unranked before), title trimmed. `why` is the note collapsed to one line and cut to 300 characters with an ellipsis, or "Added by you". The whole note stays in the event payload.
- **`POST /presence`** takes `{openItemId: id|null, activeAt?}`. `openItemId` is required and must be a known item. It writes `current_item`. `activeAt` (clamped to now) writes `last_page_activity`; when absent, the last activity is kept.
- **Page.**
  - Buttons by kind and state:
    - every open or doing card: Later and Not mine;
    - do: Start or Put back, and Done;
    - review: Done, plus Put back when doing;
    - question: Put back when doing; Reply and Decide stay disabled until step 6;
    - deferred: Put back only (its card opens from the Later list).
  - Later's choices are in 1 hour, tomorrow 09:00 local and next Monday 09:00 (a week ahead on a Monday).
  - The page places the returned item at once and shows "<Action> on <id> · saved". The stream confirms.
  - A 409 shows the item as it is now, with the reason.
  - When the open card leaves the queue, the next item in the same position of the filter opens.
  - Presence is posted when the open card changes, and at most every 30 s while there is input, a click, a scroll, a focus or a key.

## Channel adapter and delivery (step 5)

- **Transport adapter↔hub** (no WebSocket crate), over the hub's Unix socket only: the adapter holds `GET /adapter?session=<name>` open. That is a long-lived server-sent-events stream of events to deliver. The adapter acknowledges each push with `POST /adapter/ack {connId, eventId, sendNo}` and posts `POST /adapter/heartbeat {connId}` every 15 s. The hub sends a heartbeat comment every 15 s. Either side treats 45 s of silence as a dead connection; the adapter reconnects with backoff (1 s, 2 s, … max 30 s).
- **No adapter credential.** Only the user's own processes can reach `hub.sock` (0600 in a 0700 folder), and no other account can bind it, so whatever answers there is the user's hub. There is no adapter token, no adapter session row and no handshake. `mc channel` has no `--port`.
- **Which adapter is the agent's**: the settings' `session` (`MC_SESSION`; it was `MC_GILFOYLE_SESSION`, default `gilfoyle`, before the second copy), default `chief-of-staff`. The hub delivers only to an adapter connected with that session name. A second connection for the same name replaces the first.
- **MCP side**: `mc channel --session <name>` is a stdio MCP server, hand-written JSON-RPC as in `spike/channel-stub/server.ts`. It declares `capabilities.experimental["claude/channel"] = {}`, no tools, and short `instructions`: events are the user's own words from the Mission Control app; act with `mc`; claim with `mc inbox start` before acting outside the store; close every event. Each event is one `notifications/claude/channel` notification. Its content was `[<itemId>] <type>: <user text>` (or `[general] message: …`, or `ping`); it is now one line of JSON (see "The channel content is JSON, and the reply context" below). `meta` carries `event_id`, `item_id`, `type`. It never carries title, why, links or any item content. For later: `until`. For add: the user's typed title. For decide: the option id, or the typed text.
- **The ack**: the adapter acks after it has written the notification to stdout and flushed. That is the only "delivered" signal available; Claude Code confirms nothing.
- **Event status**: new → delivered (ack) → started (`mc inbox start`) → closed (an outcome). `send_count` and `last_sent_at` are kept per event.
- **When the hub sends**:
  - message and decide: at once.
  - start, putback, done, later, drop and add: after a 3 s quiet period with no new event of those types, as one burst. Claude Code merges a burst into one turn.
  - On adapter connect or reconnect: every event not started and not closed, stuck ones included, oldest first, after the ping.
  - Re-send: delivered, not started or closed, 2 min since the last send, and Gilfoyle idle. After the 3rd send the event is `stuck` and waits for the next reconnect.
- **Gilfoyle's state**: the hub runs `claude agents --json` every 10 s (`MC_AGENT_STATUS_CMD` overrides the command, for tests). It takes the newest entry whose name is the settings' `session`. `status` busy → working, waiting → waiting, idle → idle; no entry → down. Only idle allows re-sends: waiting means a dialog or a question is open. Interactive tmux sessions are listed too (check `kind`).
- **Ping**: on each adapter connect the hub creates a `ping` event (no item, no device) and pushes it first. The channel state is:
  - `off`: no adapter connected;
  - `unconfirmed`: an adapter is connected and its latest ping is not closed;
  - `working`: the latest ping is closed.
  It is kept in settings `channel_state` and shown in `/state` and `mc status`.
- **CLI**:
  - `mc inbox read` lists every event not closed, oldest first, with status, sendCount and stuck. No item content beyond id, kind and state.
  - `mc inbox start <eventId>`: new|delivered → started. Started or closed → exit 4 `{"error":"already claimed"|"already closed","status"}`.
  - `mc inbox close <eventId> --outcome replied|applied|declined|needs-terminal|unknown [--note "…"]`: closes from new, delivered or started.
  - `mc status` shows the hub (`{up, port, portInUse}`: up if `GET /healthz` answers on the state folder's socket; with the hub down, `portInUse` says whether something else holds the TCP port), the adapter, the channel state, Gilfoyle's state and the open event count. `mc status` reads the store directly where it can.
  - `--answers <eventId>` on `mc item close`, `mc item update` (and `mc say` / `mc item decide` in step 6): the change and closing that event as `applied` (or `replied` for say) happen in one transaction. A closed event → exit 4, and nothing is saved.
  - **Receipt for a user's Done**: `mc item close <id> --answers <ev>` with `{"state":"done","receipt":…}` on an item the user already made done sets the receipt and closes the event. It is the one same-state close allowed, and only with `--answers` of a done event for that item.

### Channel adapter as built (step 5)

- **Code**: `src/channel.rs` (delivery rules, ping, channel and Gilfoyle state, inbox commands, `--answers` checks), `src/hub/adapter.rs` (the hub's `/adapter*` routes, the delivery loop and the status poller), `src/adapter.rs` (`mc channel`).
- **Delivery loop**: one task, woken by `POST /events` and by connects, else on a tick of a quarter of the shorter of the quiet period and the re-send interval (clamped to 50 ms–1 s). An async mutex orders sends, so a connect's ping and replay always go before anything the loop picks up. Each send is recorded (`send_count`, `last_sent_at`, `stuck` at 3) before it is pushed. A send to a dead connection still counts.
- **Replaced adapters**: when a second adapter connects with the same session name, the hub sends the old one an SSE `replaced` frame before dropping it. `mc channel` then stops reconnecting and stays idle until its stdin closes. Without that, two adapters for one session would take the connection from each other forever.
- **Dead connections**: the hub cuts a connection when hyper drops the stream body (a write failed), when a heartbeat cannot be queued, when 3 heartbeat intervals pass without an ack or heartbeat from it, when an ack is more than 3 intervals overdue, or when queue space cannot be reserved within an interval. Each sets `adapter: false`, so the channel shows `off`, and drops what was queued for it.
- **Settings**: `channel_state` holds `{adapter, pingId, since}`; the `off`/`unconfirmed`/`working` state is derived from it and the ping's status on every read. `gilfoyle_state` holds `{state, known, at}` and is written only when it changes. `known: false` means the command failed or printed something unparsable, so `down` is a guess.
- **`/state` additions**: `gilfoyle`, `channel` (`{state, adapter, pingId}`), `stuck` and `events` (open events and events closed in the last day, newest first, at most 200, never pings; ids, type, item id, status, stuck, send count and outcome only). The page shows saved → delivered → started → outcome for the last action from `events`.
- **Exit 4**: a new `Error::EventState {error, status}`. The hub maps it to 409 if it ever surfaces there.
- **Adapter timings**: `MC_ADAPTER_HEARTBEAT_MS` (default 15000; silence limit 3×), `MC_ADAPTER_BACKOFF_MIN_MS` (1000) and `MC_ADAPTER_BACKOFF_MAX_MS` (30000). Only tests set them. The hub's timings are `Config` fields.
- **`claude agents --json` is not verified.** No claude process ran while building this. The parser accepts a top-level array or an object with `agents`, `sessions` or `items`. It takes entries whose `name` equals the session, picks the newest by the first time field present (`updatedAt`, `lastActivityAt`, `startedAt`, `createdAt` or snake_case forms), and maps `status` (or `state`): busy, working, running, active → working; waiting → waiting; idle → idle; anything else → down. The live tmux test confirmed the shape: entries are `{name, kind: interactive|background, status: idle|busy|waiting, state, pid, cwd, …}`, interactive sessions included.
- **message and decide** reached `POST /events` only in step 6. The step 5 tests now send them through `POST /events` too.
- **The `--answers` order**: the event is checked first (exit 2 if unknown or about another item, exit 4 if closed), then the change runs, then the event closes, all in one transaction.

### Review 2 changes (Codex review 2)

- **The adapter moved to the Unix socket** (finding 1, decided by the design session; it replaced a challenge-response handshake built first). See "The adapter's socket" under Hub and "No adapter credential" above. The security acceptance test "An adapter without the token is refused" became: the adapter socket is not reachable by another user account (socket 0600 in a 0700 folder), and the hub accepts no adapter connection over TCP. `/healthz` moved to the socket too (finding 14).
- **Connections are bound** (finding 3). The stream's first frame is `hello {connId}` (32 random bytes, sent only on that stream). Acks and heartbeats name it. An ack counts only from the current connection, for an `(eventId, sendNo)` issued on it and not yet acked. The store also never marks an event with no sends delivered. Per-session adapter credentials were not adopted: any process that can reach the 0700 state folder is the user's own (TDD 3).
- **Revocation.** Every protected write (`POST /events`, `POST /presence`) checks the session again inside its write transaction, so a revoke that lands while a body is arriving wins (401, nothing saved). `POST /stream` checks it again once its body is read, before the first snapshot (401). The poller bumps `hub.commits` whenever any connection commits. Each live stream then checks its session, so a revoke cuts it within a poll interval. A stream queues its frames without waiting: when its queue (8 frames) is full because nobody reads it, it is cut, so its session checks never stall; the page reconnects. The poller reads its starting `data_version` before the hub serves anything, so a revoke that lands before its first poll still counts as a change. A cut stream drops what is still queued for it (`CancellableBody`).
- **Adapter setup and teardown** both hold `hub.delivery` and act only for their own connection generation. Ordinary delivery uses a connection only after its ping and replay went out, so a waiting event is not sent twice on one connection, and a late setup cannot mark a gone connection connected. `HEAD /adapter` is 405.
- **Bounded sends.** For each event: queue space is reserved, with the heartbeat interval as deadline. Then the send is recorded, inside a transaction that also checks the connection is still current (and that the event is still new or delivered). Then, under the same lock that checks the connection again, the frame is queued. Replacing a connection waits for `hub.delivery`, which sends hold, so a connection cannot be replaced between recording a send and handing it over; if it ever were, the send is undone (`channel::unsend`). A delivery still in a connection's queue when it is replaced or cut is dropped unsent, and its send is undone too (`CancellableBody::on_discard`): an attempt counts only if its frame reached the connection. A full queue or an overdue ack cuts the connection. `mc channel` bounds its stdout writes (3 heartbeat intervals) and its requests (1 interval). A session that stops reading ends the connection, and nothing is acked.
- **Writes the hub makes for a request** go through `Store::write_with`. The time is read after the write lock is taken, so a pairing code cannot outlive its expiry by waiting for the lock. A refused action (409) rolls back everything, due deferral releases included.
- **Add** scans the item's final title and why (the note re-spaced and cut) before inserting either record.
- **Limits.**
  - Request bodies: 64 KiB on `POST /events`, 16 KiB elsewhere (413). Each body must arrive within `body_timeout` (10 s; 408).
  - A bearer value that is not 64 lowercase hex is 401 before any store work.
  - At most `max_connections` (64) connections are open at once; more wait in the backlog.
  - There is no header-read timeout: axum's `serve` sets none. The connection cap bounds what slow headers can hold.
- **The page** keeps one event id per action. If the answer is lost (no response or a 5xx), it shows "<action> · unknown, retrying" and sends the same body again, backing off up to 15 s, until the hub answers. The hub saves an event id once. The header shows Gilfoyle "waiting".
- **Not changed** (finding 12): no store exists outside scratch folders. The schema is frozen as v1 when the slice 1 build ends, and migrations start from then.
- **The browser half of finding 1** (an authenticated local origin for the page) was rejected under TDD section 3 by the design session and recorded as a known limit, closed by the native window in slice 4.

## Threads (step 6)

- **The user's messages.** A `message` or `decide` event and the user's thread message are saved in one transaction. The message links to its event by `messages.event_id`, a column added to schema v1 in place. It is `UNIQUE`, references `events(id)`, and is allowed only on user messages. `mc check` adds three checks: the event exists, it is a message or decide in the same thread, and every message or decide event has its message. Message ids are `msg-` plus 16 hex digits.
- **Message.** It is accepted in any item state, closed ones included, and with no item it goes to the general thread. It never changes the item. The 200 returns the item unchanged, or `item: null` for the general thread. An unknown item is 409. The hub sends it at once.
- **Decide.**
  - It applies to questions in `open` or `doing` (Appendix A, user) and moves them to `decided`. Anything else is 409 with the current item.
  - A text decide records `{text, via: decide}`. An option decide records `{text: <the option's label>, via: option}`. An option id the question doesn't have is 400.
  - It adds the user message `Decided: <text>`.
  - Concurrent decides are serialized by the write lock: the second sees `decided` and gets 409.
  - The channel content carries the typed text, or the option id, never the label.
- **Thread message length.** Messages may be `TEXT_MAX` + 32 characters, so `Decided (via telegram): ` fits in front of text at the limit.
- **`mc say`** takes `{itemId?, text, relayedFrom?}` (text up to `TEXT_MAX`), with `--answers <eventId>`. That event must be open and in the same thread: the item's, or the general thread for no item. A closed event is exit 4 and another thread's is exit 2, with nothing saved either way. The reply and the `replied` close go through `Message::insert` in one transaction. Output: `{message, answered?}`.
- **`mc item decide <id> --via telegram|session`** takes `{text}` with `--answers` optional (that event closes as `applied`). It records `{text, via}` and moves `open|doing` to `decided`. It adds the user message `Decided (via telegram): <text>` or `Decided (in the session): <text>`, with no `event_id`. Any other state, or a non-question, is exit 2 with `{error, current}`, through the new `Error::Refused`, which the hub maps to 409.
- **Receipt.** `mc item close <id> --answers <decideEvent>` with `{state: done, receipt}` moves `decided` to `done` (Gilfoyle), keeps the decision, and closes the decide event as `applied`.
- **Reads.**
  - `mc item show` and `GET /items/:id` give each user message with an event a `delivery` field:
    - `saved`: the event is new.
    - `delivered`: delivered or started.
    - `answered`: closed as replied.
    - `closed`: any other outcome.
  - `GET /general` returns `{thread, more}` for the general thread, paged (see Paged threads).
  - Threads are ordered by time, then by the order saved (rowid).
- **`/state`** gains two fields:
  - `threads`: one summary per thread with messages, most recent first, the general thread with `itemId` null. Each has `{itemId, title, kind, state, count, lastAt, lastFrom, gilfoyleAts}`; `gilfoyleAts` is added for unread counts (below).
  - `general`: the general thread's last message.
- **The page.**
  - **Card.** Each card has three parts:
    - The content and thread, redrawn on every update.
    - One reply box per thread, built once and never rebuilt or moved by a redraw, so live updates never touch the textarea, its caret or its focus.
    - The actions, redrawn.
  - **Buttons.** Questions in `open` or `doing` get Reply and Decide. Every other card gets Reply only. Quick answers send `decide {optionId}`.
  - **Drafts.** They are kept in `localStorage` under `draft:<itemId>` (`draft:general` for the general thread) as the user types, restored when the box is built, and cleared on a saved send.
  - **Loading.** The open card's thread is fetched when the card opens and on every state frame. The general thread is fetched while Chat is shown. Both fetch the latest page only (see Paged threads).
  - **Unread.** See Unread counts, below.
  - **Chat.** It shows the general thread with its box, then the item threads by recent activity. A thread opens its card, which is fetched with `GET /items/:id` when `/state` doesn't carry the item.
  - **Decisions.** Recently closed and the card show where the words were said: "in the app", "via Telegram" or "in the session".
  - **Messages.** A message sent from a card leaves the card open, even a closed item's card.
  - **Checked.** Headless Chromium against a scratch hub: pairing, a live update while typing (value, focus and draft kept), Reply → saved → answered, a quick answer, the Chat screen, a general message, and opening a decided item's thread. No console errors.

## Interruption, terminal items, attention (step 7)

- **Superseded** by "Alerts: now only" below (the position rule and the current item are gone). As built in step 7:
- **The rule** lived in `ops::before_write` and `ops::raise_alerts`. `mc item add` and `mc queue rank` call it inside their transaction.
  - **Current item before the write:** `current_item` if it is still open or doing; else the top item in doing; else the top of the open queue. Deferred items are not in the open queue.
  - **What alerts:** after the write, each open item that is now above the current item, was not above it before the write, and has `alerted_at` null gets `alerted_at = now`.
    - **Choice:** only what the write *puts* above the current item alerts (TDD 7: "puts an open item above"). An item that was already above it does not. Without this, opening a lower card would make the next unrelated write alert every never-alerted item above that card.
  - **Choice (the lead's): the empty queue.** With nothing open before the write, the item `mc item add` adds alerts, so a user away from an empty queue still hears of the first arrival.
  - Each item alerts at most once, ever. A reopen does not reset `alerted_at`. Alerting changes neither `version` nor `updatedAt`.
  - **Result:** `alert: {raised, items, userAway}`, with every field present whether or not anything is raised.
    - `userAway` is true when `last_page_activity` is missing or older than 5 minutes (`ops::AWAY_AFTER`), measured against the transaction's time.
    - The clock is injected through `Store::write_at` in tests.
- **The page** reports its first activity at once: `presence.sentActive` tracks it, and later activity is sent at most every 30 s. Before this change, a user who started typing within 30 s of opening the page could still count as away.
- **`terminal`** on `do` items is `{session, command, sentence}`. Each part is required, one line, at most 200 characters, and scanned for secrets.
  - It is stored as a JSON object in the new `items.terminal` column (schema v1, edited in place), with `CHECK (kind = 'do' OR terminal IS NULL)`.
  - `mc item update` with `"terminal": null` clears it.
  - `mc check` reports a terminal that does not parse, one on another kind, and bad parts (through `check_item`).
- **Attention**, `outcome-unknown` or `needs-terminal`, is derived when `/state` is built, never stored. The item's latest closed event (by `closed_at`, then rowid) gives it. Review 3 changed when it clears (see below); `state_at` and its trigger are gone.
  - A later event that closes another way clears attention, because it becomes the latest.
  - `/state` items carry `attention` (null or the kind) and `attentionNote`, the event's outcome note.
- **Page.**
  - The card on screen is pinned (`selectedId`), so an item ranked above it never replaces it. The reply box is the step 6 kept textarea.
  - An item in the queue with `alertedAt` that this device has not shown (`alerted:<id>`) gets a banner line (id, title, Open, Dismiss) and one Notification.
    - Permission is asked on the first click, never on load.
    - The first state a device sees marks existing alerts as shown (`alerts.seeded`), so a new device does not replay old alerts.
  - Other new items in the queue count toward "+N new" beside Up next, with a "new" tag on their rows. The count clears when the chip is clicked or the item is opened. The user's own adds and returning deferred items do not count.
  - **Blocked:** an item that an open item `blocks` shows "Waiting on your terminal OK" when the blocker has `terminal`, or "Blocked by <id>" otherwise, with a button that opens the blocker. Its row gets a "blocked" tag.
  - **Terminal cards** show the session, the command and the sentence, each copied with `navigator.clipboard`.
  - **Outcome unknown** shows the note and points to the card's links.
  - **needs-terminal** shows "Waiting on your terminal OK".
- **Browser checks** use headless Chrome (`--headless=new`, its own `--user-data-dir`) over the DevTools protocol, never the Playwright MCP.

## Review 3 changes (Codex review 3)

- **Exit codes of `mc`** (also in `src/cli.rs`'s module doc):
  - 0: done.
  - 1: usage, an operational failure, or a store that refuses writes (`Unavailable`, see below).
  - 2: rejected input `{error, field}`, or refused `{error, field, current}`: the input is valid but the item or event is not in a state that allows it. `mc item decide` on a question that is not open or doing exits 2 with `field: "state"` and the item as `current`. `--answers` naming the wrong event exits 2 with `field: "answers"`.
  - 3: a version conflict `{error, current}`.
  - 4: the event is already claimed or closed (`inbox start`, `inbox close`, `--answers` on a closed event).
- **Routes.** TCP, guarded: `GET /`, `/app.js`, `/app.css`, `/icon.svg` and the five `/img/*` images (the tokenless static shell, no work data); `POST /pair` (Origin, no token); with a token: `GET /state`, `GET /items/:id`, `GET /general`, `POST /stream`, `POST /events`, `POST /presence`, `GET /docs/*`. Unix socket only: `GET /adapter`, `POST /adapter/ack`, `POST /adapter/heartbeat`, `GET /healthz`. `/general` is in the security matrix (no token 401, wrong Host 421).
- **A decision binds to what the user saw.** `items.content_rev` starts at 1. The trigger `items_content_rev` adds 1 on any update that changes a content column or the state (`schema::CONTENT_COLUMNS`): not `rank`, `version`, `updated_at` or `alerted_at`. Items carry it as `contentRev`. A decide event must carry `seenVersion` (400 otherwise; the state actions carry it too since the verification, below). If it is not the item's `contentRev`, the hub answers 409 `{refused, reason, item, changed: true}` and saves nothing.
  - **Page:** the card records the `contentRev` it first showed for a question. When a newer one arrives, the card says "The question changed, review before deciding." with an "I have reviewed it" button; until then Decide and quick answers send the old revision and are refused. The draft stays in the box either way.
- **`--answers` matches the transition.** `items.state_event` is the event that last set the item's state through an action or an `--answers` close (null after `mc` changes it without one, or a deferral release). `mc item close --answers E` that finishes a decided question, or that puts a receipt on an item already in the target state, needs E to be `state_event`; otherwise exit 2, field `answers`. A plain `mc say --answers` is valid in any state.
- **Unknown outcomes stay** until Gilfoyle resolves them (`view::STILL_SHOWN`): the outcome is the thread's latest closed event (pings aside, ties by rowid), and it clears only when a later event of that thread closes another way, or Gilfoyle closes or reopens the item with `mc item close` after it (`items.settled_at`). A Reply from the user, a deferral expiry, or the item leaving the queue does not clear it. `/state` has `header.unknown` and `unknown: [{itemId|null, eventId, note, at}]`; a thread message whose event closed unknown has `delivery: "unknown"`.
  - **Page:** a header strip with the count and a link per outcome (the card, or Chat for the general thread); the tag, note and an Open link in Recently closed; "Outcome unknown: <note>" on the message in a thread.
- **Terminal refusals.** `mc item add --answers E` adds the item and closes E as `needs-terminal` in one transaction. The item must have `terminal` and block E's item (exit 2, field `answers`); a closed E is exit 4 and nothing is saved. The page shows the blocker on a decided question in Recently closed; "Open <id>" switches the filter to All when the blocker is hidden by it.
- **A damaged store refuses writes.** Every `mc` write opens the store with `Store::open_for_write`, which runs `PRAGMA quick_check` (and the store's CHECKs) first: a failure is exit 1 with a count of problems, never row content. The hub runs the same check at start, every 5 minutes, and on any poll error. A failure sets the hub's degraded flag: every write route answers 503, the token's `last_seen_at` is not touched, `/state` and the stream carry `degraded: "<message>"`, and `mc status` prints `degraded`. The page shows it at the top. Reads go on. The backup policy is unchanged.
- **Adapter setup.** On connect the hub sends the ping, then waits for it to close or 2 minutes (`Config::ping_wait`), whichever is first, then replays the waiting events. Setup reports completion; on any failure it cuts the connection, so the adapter reconnects and setup runs again from the start.
- **"Delivered"** means the hub wrote the event to the adapter connection and the adapter wrote it to the session's stdin and flushed it. It does not mean the model read it.
- **Deferral expiry** has one view everywhere: `Item::state_at(now)` and `transitions::allowed_now` treat a due deferral as open in actions, `mc item close`, `mc item add`, `mc queue rank` and the alert rule. Every write releases due deferrals before it commits, and a Put back of a due deferral answers with the item as committed. Gilfoyle may move `deferred → done` (with a receipt).
- **Presence.** The page reports `openItemId: null` on the Chat screen (since the redesign, while General is shown). The hub ignores a `current_item` set more than 10 minutes ago (`current_item_at`). `last_page_activity` only moves forward.
- **A remote close** of the card on screen opens the item that was after it in the filter (the rule after a local action) and pins it.
- **Drafts and retries (page).** The box keeps exactly what was typed, trailing whitespace included, and sends it so. Each action is kept in localStorage as `pending:<eventId>` (`{body, draft, sent}`) until the hub gives a definite answer (any status but 401 or a 5xx other than 503); after a reload the page sends each kept event again with its own id. While a reply or decision is on its way its box is read-only and says "Sending…". When it is saved, only the text that was sent leaves the box and the draft.
- **`mc inbox close`**: `--outcome replied` is refused (exit 2, field `outcome`; use `mc say --answers`), `--outcome unknown` needs a non-blank `--note` (exit 2, field `note`). Every close (inbox close, `--answers`, `say --answers`, a new ping closing old ones) goes through `channel::finish`, which also clears `stuck`.
- **Ordering.** Timestamps tie-break by rowid in `inbox read`, replay, the snapshot, threads and the recent-events list. `/state.stuck` and `mc status` read stuck events with their own query, so the history cap cannot hide one.
- **`mc auth revoke`** checks the `s-<8 hex>` shape before any lookup; neither refusal echoes the argument.
- **Notifications (page).** An alert gets its banner at once. It is marked shown on this device (`alerted:<id>`) only once the notification permission is settled; an alert that arrives before the user answers the prompt notifies after they allow it.
- **Cutover.**
  - `mc item add --import` takes `addedBy: "user"` and saves no event: the way to bring the user's own items over from another list. Without `--import`, `addedBy` is rejected.
  - `packaging/launchd/mission-control.plist.template` (label `local.missioncontrol.hub` since the second copy; it was the first copy's own reverse-DNS label, which the work Mac keeps) runs `mc serve` under launchd (KeepAlive, a PATH that finds `claude`, logs in the state folder). Since the second copy it sets nothing the settings file holds (it set `MC_STATE_DIR` and `MC_PORT`). `packaging/launchd/README.md` says how to fill and load it. Nothing installs or loads it.
- **Page details.** A link whose host differs only in case is a link. The card shows the receipt. A row's id never wraps; the title, then the tags, give way first.
- **Page check:** `scripts/browser-check/check.mjs`, a headless Chrome run over the DevTools protocol against its own scratch hub.

### Codex's verification of review 3

- **seenVersion on every state action.** start, putback, done, later and drop carry `seenVersion` too (400 without it; message and add take none). The hub refuses the action with 409 `changed: true` when the item's `contentRev` moved since: a reopen, a state change or new wording. A repeat of a saved event is still judged as a repeat first. The page sends the shown item's `contentRev` for a state action, and for a decision the revision the user saw. A question's draft keeps that revision in localStorage (`rev:<id>`) while the draft is not empty, so a reload does not forget it.
- **Superseded events.** A decide or done event that is no longer the item's `state_event` is superseded (`ops::superseded`). `mc inbox start` refuses it (exit 4, `status: "superseded"`); close it as declined. `--answers` with it on `mc item close` is refused (exit 2, field `answers`). Any other event on the item, such as a fresh Reply, may close it: a decided question to done, or the receipt for an item already done.
- **`mc item add --answers E`** where E is a Reply on a done, dropped or withdrawn item: the terminal item may block that closed item. In no other case may `blocks` name a closed item.
- **Unknown outcomes, resolved.** A message whose event closed `unknown` shows `delivery: "unknown"` only while the warning stands. Once resolved it shows what resolved it: `answered` if the thread's next close was a reply, else `closed`. `GET /items/:id` adds the item's `attention` and `attentionNote`. The page always fetches the item route when it opens a card from a link, so an item no longer in `/state` still shows its warning.
- **Integrity.**
  - The write gate (`Store::quick_check`) is `PRAGMA quick_check` (which checks every CHECK, so every enum), plus `mc check`'s row invariants that one query can test: ranks of items that are not closed run 1..n, a closed state if and only if `closed_at`, a deferral has its time, and an item that is not closed has a rank.
  - The hub runs the whole of `mc check` (`Store::full_check`) at start, every 5 minutes, and on a poll error.
  - A hub started on a store whose view cannot be built (a row that does not decode) does not exit. It serves an empty `/state` that carries the warning, and refuses writes. Pairing is a write, so a damaged hub cannot pair a new device.
- **A repeated event** answers with the item as the transaction commits it (due deferrals released), like a first save.
- **Presence order.** `POST /presence` takes `sentAt`, the page's clock, clamped to now. A report sent before the stored one (`current_item_at`) does not change the card; activity still only moves forward.
- **A 503 (page)** is a definite answer. The page stops retrying, unlocks the box, keeps the draft, drops the kept `pending:` event and shows "Not saved". Any definite answer (a 4xx other than 401, or a 503) drops the kept event.
- **The browser check** is in the repo: `scripts/browser-check/check.mjs` (47 checks; see its README). It starts its own hub and headless Chrome and removes them.

## Cutover (step 8), 2026-12-03

The user approved the trial and then the cutover, both directly. Gilfoyle confirmed the cutover with them itself before changing its own files.

- Binary: `~/.local/bin/mc`, a release build of 58d25da.
- Live store: `.orchestration/mission-control/state` (0700). It is a consistent `.backup` copy of the trial store, so it keeps the filed items, threads and the browser pairing.
- Hub: launchd user agent under the first copy's own reverse-DNS label (KeepAlive), on port 8740, with logs in `state/logs/`.
- Channel: `.orchestration/mission-control/mcp.json` runs `mc channel --session gilfoyle`, using the defaults with no environment variables.
- Gilfoyle's own changes, checked against TDD §7:
  - `~/bin/gilfoyle` starts it in tmux with Telegram and the channel.
  - The skill was rewritten.
  - The compaction hook runs `mc status` and `mc snapshot`.
  - The reorder hook was removed from `~/.claude/settings.json`.
  - Backups are kept as `*.pre-mc`.
- Migration (TDD §11):
  - The ledger has no Now section, only a pointer line.
  - The help-desk entry was split into questions.
  - Of the 24 open Todoist tasks, 9 were skipped as mirrors and 15 were imported as 8 items. None was marked `addedBy: user`: the visible history, back to 11-26, shows only Claude's adds.
  - The Todoist project is untouched, to be archived after two weeks.
- Lessons from the trial, now in the skill:
  - Never filter the `alert` field out of `mc`'s write results.
  - Set `verifiedAt` after each live check, because `add` doesn't take it.
- Still open:
  - The reboot test: the channel should show off until `gilfoyle` is run.
  - An automatic away alert under the final skill has not been seen yet.
  - `~/.mc-trial` is kept for rollback for now.

## Paged threads and thread panes

- **Routes.** `GET /general` and `GET /items/:id` take two optional query parameters:
  - `limit`: 1 to 200, default 50.
  - `before`: a message id of that thread.
  - They answer the newest `limit` messages older than `before` (or the newest overall), oldest first, with `more: true` when older ones remain. `/items/:id` still returns the whole item, its events, `attention` and `attentionNote`; only `thread` is paged.
  - The cursor is `(at, rowid)` of the `before` message, so messages saved in the same millisecond are neither lost nor repeated across a page boundary.
  - Refusals, 400 `{error, field}`, never echoing the value: `limit` not an integer in range or repeated (`limit`); `before` not an id, not in this thread, or repeated (`before`); any other parameter (`query`). The token guard is unchanged.
  - `mc export` still prints whole threads. `mc item show` prints the last 20 messages unless given `--all` (see "`mc item show` and the reply context" below).
- **The page.**
  - (Since the redesign the Chat screen is gone: General shows in the card's place; see "Redesign" below.) The Chat screen is sized to the window. The general thread scrolls in its own pane, with its box pinned below; the item list scrolls on its own.
  - On the Next screen the card is capped at the window's height. Its thread is its own pane and takes what the content, the box and the actions leave, so the box and Done stay on screen.
  - A pane, like a box, is built once per thread and never rebuilt. Messages are kept by id: a redraw updates or adds nodes in place.
  - A pane opens at the newest message. A new message keeps it at the bottom if it was there (within 4 px); otherwise it does not move and a "New messages ↓" button shows. Your own send scrolls to the bottom.
  - Scrolling to within 40 px of the top loads the page before the oldest loaded message, one load at a time per thread, until `more` is false ("Start of the thread"). The first message in view keeps its place on screen.
  - A refresh fetches the latest page and merges by id: newer messages are added, recent ones get their new delivery state, and older loaded pages are kept. If the latest page does not reach what is loaded, older pages are fetched until it does.

## Unread counts

- **Hub.** Each `/state` thread summary carries `gilfoyleAts`: the times of the thread's newest 20 Gilfoyle messages, newest first (empty when Gilfoyle never wrote there). No new route and no new input; `/state` stays behind the token.
- **Seen, per device.** `seen:<key>` in localStorage (`<key>` is the item id, or `general`) holds the thread's `lastAt` when it was last on screen in the focused window (`document.visibilityState` visible and `document.hasFocus()`):
  - the general thread while the Chat screen shows;
  - an item's thread while its card is open on Next.
  - Every render marks the shown thread, so a message arriving there while the window has focus is never counted. Focus, blur and visibility changes re-render, so coming back to the window marks the shown thread then.
  - A thread this device never showed counts from `seen:base`: the newest `lastAt` when the device first loaded this version of the page (`0` if there were no threads). So a new device, or the first load after this change, does not light up all old history.
- **Count.** A thread's unread count is the number of its `gilfoyleAts` after its mark. At 20 it reads `20+`. User messages never count.
- **Display.**
  - The Chat tab has a badge with the total across all threads, hidden at 0. (Since the redesign: the General row has its own count, and every item row has its own; see "Redesign" below.)
  - The title is `(N) Mission Control` when N > 0, with ` · U urgent` after it when items are urgent. The urgent count used to be the `(U) ` prefix; it moved so the prefix means one thing.
  - Each item thread in Chat's list shows its own count. Rows on Next keep the dot.
- **Keys.** N went to Next and C to Chat, outside text fields. Both are gone since "The reply box takes the focus" (below): ⌘G opens General.

## Reopen, and Recently closed

- **Event `reopen`** (the user's; `{id, type: "reopen", itemId, payload: {}, seenVersion}`).
  - Transitions: done, dropped, withdrawn and decided → open, by the user (Appendix A's reopen row gains "user: Reopen"). Put back and Reopen both end in open, so each keeps to its own rows: Put back only from doing or deferred, Reopen only from a closed state (`actions::fits`).
  - The hub applies it at once, like done and later. The item goes to the top of its level (slice 7; it went first in the whole queue before) and loses its decision and receipt, as Gilfoyle's reopen does; the thread keeps both. `alerted_at` stays: an item alerts at most once.
  - `state_event` becomes the reopen, so `ops::superseded` refuses a late `--answers` for an older Done or decide on the item, and `mc inbox start` reports those as superseded.
  - It needs `seenVersion`; a stale one gets 409 `changed`. A payload is refused (field `payload`).
  - Delivery: with the burst actions (3 s quiet period). The content is `{"type":"reopen","item":"<itemId>"}`, meta `{event_id, type: "reopen", item_id}`. Gilfoyle closes it applied, and may re-rank.
  - The card of any closed item has a Reopen button (not primary, no key).
- **Schema v2.** The events table's type CHECK is built from a list frozen per schema version; v2 adds `reopen` and `rank` (the user's queue move, below). SQLite cannot change a CHECK in place, so v2 rebuilds the table (create `events_new`, copy, drop, rename, recreate the indexes). A test keeps the newest list equal to `EventType`.
  - Migrations run with foreign keys off around the transaction (the pragma cannot change inside one), and `PRAGMA foreign_key_check` must be clean before the commit, as SQLite's table-rebuild procedure requires.
  - Before migrating a store that has a schema, mc copies it whole to `backups/pre-v<N>-<time>.db` (0600) with SQLite's online backup in one step (WAL frames included), checks the copy with `integrity_check`, and logs one line on stderr with its path. Without a good copy nothing is migrated. The daily pruning never removes these copies.
  - `mc check` migrates a sound older store first, then checks, so it is the upgrade step (packaging/launchd/README.md, "Upgrading with a schema change"). Any other `mc` or the hub migrates on its first open too.
  - An older binary refuses a v2 store ("store schema version 2 is newer than this mc (1)"): rolling back means restoring the pre-migration copy.
- **Recently closed** keeps its 7-day window and stays in `/state` (no paging route): the page lists the newest 10, then "Show more" adds 10 at a time (since the redesign: the newest 5, then "Show all N"; see "Redesign" below). Each row opens the item's card (content, decision, receipt, attention lines, its paged thread and its reply box).
- **Text left in the box goes first.** A state action (start, putback, done, later, drop, reopen) on an item whose reply box holds text first sends that text as a Reply, on the usual path (kept in `pending:` while in doubt; only the sent text leaves the draft), then the action. Buttons, D, ⌘⇧↩ and the Later choices all go through it. A definite refusal of the Reply ("Not saved") sends no action, and both stay. While the Reply is in doubt and retrying, the action waits and follows once it is saved. A reload while it waits resends the Reply only; the action has to be clicked again.

## List rows

- Every list row (Up next and Doing, Later, Recently closed, Chat's item threads) leads with the title, bold. The id follows, small and muted, never wrapped or cut, and selectable (Telegram messages lead with it). Urgency, state tags and times stay, smaller than the title. On Next a long title is one line with an ellipsis; the tooltip has it whole. The queue position stays at the far left of Next's rows.
- The kind pill is gone from rows. The kind is a 4 px left bar: question `#0072b2` (blue), review `#008f68` (green), to do `#d55e00` (vermillion). They are Okabe-Ito hues, told apart with the common colour blindnesses, and each is at least 3:1 against white, the page, a hovered or current row, and a dark background. Colour is never the only cue: each row's `aria-label` and tooltip start with the kind ("Question: <title>"), and the kind filters carry the same colours (below); the legend line is gone. The redesign changed the colours for the dark theme (see "Redesign" below).
- The card is unchanged: its kind badge stays.

## The user's own order

- Slice 7 changed this: the payload is `{position?, level?}`, positions are kept inside a level, and there is no unranked item. See "The queue grouped by level"; the rest of this section is as built in step 4.
- **Event `rank`** (the user's; `{id, type: "rank", itemId, payload: {position}, seenVersion}`). `position` is the rank to move to, 1-based, counted over the ranked items that are not closed. Deferred items count (they keep their ranks), so it is the number the rows show.
  - The hub applies it at once: the item takes that rank, the items between shift by one, and ranks stay 1..n (`store::renumber`). The state and `contentRev` do not change.
  - Only a ranked open or doing item moves. Deferred, closed or unranked: 400, field `itemId`. A position past the last rank, the item's own rank, or not an integer of 1 or more: 400, field `payload.position`. A payload key other than `position`: 400, field `payload.position`. An unknown item is refused (409).
  - It needs `seenVersion`; a stale one gets 409 `changed` and nothing moves. The repeat check runs first: the same id with the same position answers as before and moves nothing again; the same id with another position is refused.
  - The hub records the move's context in the saved payload: `{position, from, to, above, below}`. `above` and `below` are the ids of the ranked open or doing items next to it after the move (deferred items skipped), or null at either end.
  - No alert and no banner: the interruption rule is for Gilfoyle's writes only (`ops::raise_alerts`), and the user's own move never calls it.
  - Delivery: with the burst actions (3 s quiet period). The content is ids and numbers only, never a title: `{"type":"rank","item":"R-4","from":7,"to":2,"above":"Q-1","below":"D-5"}`, with `null` at the ends; meta `{event_id, type: "rank", item_id, from, to, above, below}`. Gilfoyle closes it applied, and keeps the item where the user put it.
  - `mc inbox read` lists it with its payload.
- **On the page:**
  - Up next rows that can move are dragged with the mouse (pointer events; touch waits for slice 2). The drag starts after 5 px, so a click still opens the card. A 3 px accent line shows where the row will land; none shows over its own place. Escape cancels. While a row is held the list is not redrawn.
  - Alt+↑ / Alt+↓ moves the card on screen one place among the ranked rows shown, from the reply box too (not during IME composition). A move never sends the draft (no Reply first).
  - The new order shows at once, and stays while the move is on its way: a state pushed in that time (saved before the move) gets the move laid over it (`app.moving`). A refusal or any other definite failure puts the old ranks back and the flash says "Not saved: …". A move in doubt retries like any action.
  - The card on screen stays the one it was: a move pins it, and neither success nor refusal changes the card or its focus.

## The card never scrolls

- The card is a flex column with `overflow: clip`, so neither the wheel nor a script scrolls it, and its head is always at its top.
  - `.card-top` holds the head, the refused or changed notice and the title. It is `flex: none`.
  - `.card-main` holds the why, links, attention lines, the kind's body, the decision and the receipt. It is `flex: 0 1 auto` with `min-height: 48px`, and it scrolls on its own only when it has to.
  - `.card-thread` (the pane) is `flex: 1 1000 auto` with `min-height: 160px`. Its huge shrink weight makes it give way first, down to 160px; only then do the details shrink.
  - The reply box and the buttons are `flex: none`.
- Bug fixed (live build 456f528): the details region shrank alongside the thread and scrolled, so its head and title scrolled out of view while the thread showed whole.
- `fitToViewport` caps the card at the window below its top, but never below head and title + 48px of details + 160px of thread + the reply box + the buttons. On a short window the card then reaches below the fold at first, and is whole once the page scrolls it up to where it sticks (8px from the top).
- The general Chat pane already had this shape (its box is a flex column of a definite height); the browser check covers it at 900 and 700 px.

## Wider list, kind colours on the filters

- The Up next column is `clamp(380px, 33%, 460px)`; the card takes the rest. Titles still keep to one line with an ellipsis. At 760 px and below the layout is still one column.
- The legend line is gone. Each kind filter chip has a 6 px left bar in its kind colour, the same as the rows' bars. When it is selected, it is filled with a light tint of that colour and has dark bold text: question `#d1e6f1`, review `#d1ebe4`, to do `#f7e2d1`, with `--ink` text at about 14:1. White text on the kind colours themselves would fail for review (4.1:1) and to do (3.9:1). All stays neutral (ink fill when selected). The redesign rebuilt these tints for the dark theme (see "Redesign" below).
- Rows' `aria-label` and tooltip still name the kind, so colour is never the only cue.


## Redesign: dark, one top bar, General in the list

- **Dark is the only theme** (`color-scheme: dark`, also as a meta tag).
  - Surfaces: page `#08161a`, card `#0f2328`, sub-surface `#163037`. Decorative edges `#24474b`, rules `#1e3a3d`.
  - Text: ink `#e4efee`, body `#bfd3d1`, muted `#86a3a3`. Accent `#3ee08f`, tint `#123a2c`. The primary button is an accent fill with dark text (`#08161a`, 10.8:1).
  - Red `#ff5c5c` (tint `#302125`) is kept for real alerts, and amber `#f5b342` (tint `#2e2f20`) for warnings. The banner, alert and notices keep their shapes, now on those tints.
  - Kinds: question `#56b4e9`, review `#e08fc0`, to do `#f0a23a`. A selected kind chip is filled with a dark tint of its kind (`#204656`, `#413d4c`, `#45412c`), keeps its 6 px kind bar, and has ink text.
  - Borders that mark a control (inputs, buttons, chips) use `--control` `#5b8486`, because the decorative edge is under 3:1. The focus ring is the accent.
  - Contrast (WCAG ratios; the browser check computes them in the page, not from this table):

    | colour | page | card | sub |
    |---|---|---|---|
    | ink | 15.7 | 13.9 | 11.8 |
    | body | 11.8 | 10.4 | 8.9 |
    | muted | 6.8 | 6.0 | 5.2 |
    | accent / focus | 10.8 | 9.5 | 8.1 |
    | question | 8.0 | 7.1 | 6.0 |
    | review | 7.8 | 6.9 | 5.9 |
    | to do | 8.7 | 7.7 | 6.6 |
    | amber | 10.0 | 8.8 | 7.6 |
    | red | 6.1 | 5.4 | 4.6 |
    | control border | 4.5 | 3.9 | 3.4 |

    Ink on the kind tints is 8.6 to 9.0; muted on the accent tint is 4.7. Amber text on its tint is 7.4, and red on its tint is 5.1.
- **Top bar, no tabs.** Gilfoyle's face (`/img/g-face-24.png`) with a ring, "Mission Control", and the counts line (`#counts`). At the right is one status element (`#status`) in place of the four pills.
  - Each of the four parts keeps its id (`#gilfoyle`, `#adapter`, `#channel`, `#conn`) inside `#status-detail`, with a tone of ok, warn or bad (`data-tone`):
    - Gilfoyle: working or idle is ok, down is bad, and anything else is warn.
    - Adapter: connected is ok, not connected is bad.
    - App channel: working is ok, off is bad (its label adds "— run gilfoyle"), and unconfirmed is warn.
    - Page: live is ok, unpaired is bad, and connecting or reconnecting is warn.
  - The overall tone is the worst part. It colours the status dot and the face's ring.
  - When every part is ok, the text reads "Gilfoyle working · all connected" (or idle). Otherwise it names the problems joined by " · ", e.g. "Adapter not connected · app channel off".
  - Hover or focus (the element is focusable) shows the detail with all four parts. The element's `aria-label` carries the whole state.
- **General in the list.** The Chat screen and its thread list are gone. The list column's first row (`#general-row`) is General: avatar, an unread badge and a one-line preview of the last general message ("You: …" when it is the user's). It is sticky at the top of the list.
  - Selecting it shows `#general` (head, the paged general pane and its box) in the card's place. Internally this is still `app.screen = 'chat'`, so presence, seen marks and unread work as before. A row click puts the card back (`'next'`).
  - Unread, fixed with the redesign. The old Chat badge was the total across every thread, but only the thread on screen was ever marked seen. So a closed item that Gilfoyle posted in after it closed (live: Q-1, two posts) held the total at 2 for good.
    - There's no total badge. The General row counts General only. Every item row (Doing, Up next, Later, Recently closed) shows its own count, and its label says how many. Opening that row's card marks it seen, closed cards included.
    - The title's total counts only threads with a row in the list (`rowKeys`): General, the queue, Later, and the closed rows shown now (the latest 5, or all after Show all). A closed item past those, or older than the closed list, never holds a count.
    - Once per device (`seen:rows` unset), after `seen:base`, every item thread without a row in the list is marked seen, so an old count does not come back when Show all lists it.
  - Gilfoyle's messages carry his 26 px avatar; the user's don't. A card he added has the 48 px mark (`g-48.png`) in its head.
  - Keys: ⌘G opens General. (G, C and N, outside text fields, did too until "The reply box takes the focus" removed them.)
- **Recently closed** sits in the list column under Up next and Later (`.lower` is gone). It shows the newest 5, with "Show all N" (and then "Show the latest 5"). Its rows are one line: the decision and receipt are on the card. Blocker and unknown-outcome lines stay. Reopen is unchanged.
- **The list scrolls on its own.** `fitToViewport` sets the layout's height to the window below its top (at least 320 px, and never less than the shown pane needs: head, 48 px of details for a card, a 160 px thread, the box and the buttons). The list (`overflow-y: auto`), the card and General each fit that height, so the page does not grow with the queue, and Up next is not capped. At 760 px and below it is one column, as before.
- **Images** (`page/img/`), embedded with `include_bytes` and listed in `page::IMAGES`, are served tokenless with their content type and the usual headers: `/img/g-face-24.png` (status mark), `/img/g-face-32.png` (avatars), `/img/g-48.png` (card head), `/img/g-glyph.svg` (favicon), `/img/g-emblem-full.jpg` (the empty state, 260 px, "Nothing waiting on you."). `guard::is_public` allows exactly these paths; any other `/img/*` needs the token. `/icon.svg` stays as a route and now serves the glyph; `page/icon.svg` is removed.
- **The browser check** sets `MC_AGENT_STATUS_CMD` to `cat <file>` in its temp folder. Before this, each run's `mc serve` ran the default `claude agents --json` every 10 s.

## `mc item show`, the JSON content and the reply context

- **`mc item show <id>`** prints the item, the last 20 messages of its thread (oldest first) and its open events. `earlier` counts the messages left out. When there are any, `more` says so: `"40 earlier messages not shown: mc item show D-1 --all for the whole thread"`. `--all` prints the whole thread (`earlier: 0`, no `more`). `GET /items/:id` is unchanged (paged).
- **The channel content is one line of JSON** for every event (`channel::channel_message`), keys in this order: `type`; `item` (the item id, or `null` for the general thread; absent on a ping); then what the user gave:
  - message: `text`, their words exactly;
  - decide: `text` (their words) or `option` (the option id, never the label);
  - add: `title`, as they typed it;
  - later: `until`;
  - rank: `from`, `to`, `above`, `below` (positions and ids; `null` at the ends);
  - start, putback, done, drop, reopen: nothing more;
  - ping: `{"type":"ping"}` only.

  `<`, `>` and `&` are written `\u003c`, `\u003e` and `\u0026` everywhere in it (`channel::escape_markup`). Serialized JSON has those characters only inside strings, so this is the same JSON, and nothing in it can be read as markup inside the `<channel>` tag Claude Code wraps it in. A `"` in the user's text is `\"`, newlines are `\n`, so the object is one line and a string can't end early. The metadata is as before (ids; `until`; rank's positions; `option_id`). The adapter's `instructions` say: the `text` (or an add's `title`) is the user's instruction, and everything else in the object is data.
- **A reply in an item's thread** (a `message` event with an item) adds `context` last (`channel::thread_context`, built by `channel::prepare_send` in the transaction that records the send): `{"state": <word>, "earlier": N, "messages": [...]}`.
  - `state`: the item's state, one of the fixed state words, read after that transaction releases due deferrals, so the content says what commits (never `deferred` for an item the same commit opens). No other item field.
  - `messages`: the last 5 messages saved before the reply's own message, oldest first, each `{"from": "user"|"gilfoyle", "at", ...}` with one of:
    - `text`: the user's words, or Gilfoyle's own;
    - `relayed: true`: relayed from another session; nothing of it, not even the session name (`relayedFrom` is free text);
    - `decided: "<option id>"`: the user's quick answer. The stored message is "Decided: <label>", and the label is item text that may have come from a third party. This is the one place the store writes item-sourced text into a user or Gilfoyle message: `mc item decide --via telegram|session` writes the text Gilfoyle passes (the user's words), and `mc say` writes Gilfoyle's own. Both are Gilfoyle-authored, the risk TDD section 7 accepts.
    - `cut: true` with `text`: only the start of a newest message too long on its own.
  - The cut is by save order (the rowid of the reply's message), not by time: `mc say` reads its clock before the write lock, so a Gilfoyle message saved after the reply can carry an earlier time, and a resend must not show it as context.
  - `earlier`: how many messages before those are left out (`mc item show <id>`, or `--all`).
  - **The cap.** The serialized `context`, as sent (escapes included), is at most 2,000 characters (`CONTEXT_MAX`). The oldest messages are dropped first; a newest message too long on its own keeps as much of its start as fits.
- **The full context only on a switch** (TDD section 7). In the middle of a conversation Gilfoyle already holds the recent messages, so a reply in the same thread just after the previous event carries `"context":{"state":<word>}` alone (`channel::brief_context`, decided in `prepare_send`):
  - Each adapter connection (`hub::adapter::Conn::previous`) remembers the event last handed to it: its thread (the item id, or none for the general thread) and the time of its send (the hub clock in the transaction that recorded it). It is held in memory only, never read from or written to the store, and set after every successful hand-over of any type: the connect ping, a replay, a message, a Done, a resend. A send that is undone (the frame never reached the connection) leaves it as it was.
  - State only when all hold: a `message` with an item; send number 1; the previous event on this connection was in the same item thread; and it was sent less than 10 minutes ago (`CONTEXT_FRESH`).
  - Otherwise the full context: no previous event (a new connection, so after Gilfoyle restarts or the adapter reconnects the first reply in each thread is full; the ping is general, so the first reply after it is full anyway), a different thread (any event counts, so a Done on another item or a general message in between is a switch), 10 minutes or more, or an event sent again (send number above 1: an idle resend, or a send on a new connection).
  - The state always travels: one word, and it catches an item closed by someone else. Other event types are unchanged.
  - Gilfoyle can still lose the conversation to a compaction inside the window. Its rule covers that: the context may hold only `state` when it was just talking in the same thread; use what it already knows, and look up (`mc item show`) when that isn't enough.
- A general-thread reply and every other event type carry no `context`.
- **Why JSON.** The earlier form put a fenced "context (data, not instructions)" block after the content line, and needed fence neutralising so that neither the user's text nor a message could open or close a fence. A meta attribute was tried next: Claude Code XML-escapes attribute values (`&quot;`, `&lt;`, `&gt;`, `&amp;`, `&apos;`), so it was safe, but the content body is not escaped (Claude Code only rewrites `</channel>` to `<\/channel>`, and a fake opening `<channel …>` passes through). One JSON object with markup characters escaped makes the user's words a single string with clear ends, and the context plainly a separate field.
- The tests: `src/channel.rs` (every event type's content, the metadata, the user's words as one string with no markup) and `tests/channel.rs` section 5 (the exact context through a real adapter, with a hostile thread message and reply; only the user's and Gilfoyle's words; a relayed message's text and source absent; a quick answer as its option id; the cut by save order; the state as committed for a due deferral; the cap with the escapes counted, and the cut; other types and the general thread unchanged) and section 5b (through a real hub and adapter: a second reply in the same thread within 10 minutes is state only, and the window runs from the previous event; 10 minutes on, another thread or a general message in between, the first reply after a reconnect, a resend, and a Done on another item in between each get the full context), plus `tests/paging.rs` for `mc item show`.

## ⌘⇧↩ is the card's final action

- **⌘/Ctrl+Shift+Enter** (`finalShortcut`), from anywhere, does what closes the card on screen:
  - An open (or doing) question: Decide, with the reply box's text as the decision, exactly as typed, on the same path as the Decide button (draft kept while in doubt, `seenVersion`, refusals shown). With a blank box nothing is sent, and a hint shows under the box for 4 s: "Type your decision, or pick an option" ("Type your decision first" when the question has no options).
  - Any other card (do, review, a closed question): Done, as before, with text left in the box sent as a Reply first.
  - General in the card's place: nothing.
- **D**, outside a text field with no modifier, stayed Done only (a single unmodified key never sent a decision). It is gone since "The reply box takes the focus": no one-letter key acts on a card.
- Fixed with it: D and ⌘⇧↩ used to click Done on the card hidden behind General. ⌘↩ now acts only while the card is shown.
- The question footer reads "Reply ⌘↩ keeps discussing. Decide ⌘⇧↩ closes it with your words.", and the Decide button's tooltip is "Decide (⌘⇧↩)". Done's stays "Done (D or ⌘⇧↩)".
- Browser check block F: D on a question sends nothing; ⌘⇧↩ with an empty box sends nothing and shows the hint; with text it sends exactly one decide with that text and the card moves on; on a do card it is still Done; on General neither key does anything, not even to the card behind it.

## Phone access (slice 2)

The phone reaches the hub through `tailscale serve`: HTTPS on the Mac's tailnet name, proxied to the hub's **phone port**, `127.0.0.1:$MC_PHONE_PORT` (default 8741), never the Mac's 8740. `tailscale serve` replaces any client-sent `Tailscale-User-Login` with the real one, adds `X-Forwarded-*`, and passes the client's `Host` through unchanged (probed on a scratch port: `Host: 127.0.0.1:8740` from a tailnet client arrives as exactly that; with the default HTTPS port a normal request's Host is the bare tailnet name, with a custom port it carries `:port`). So the place of a request comes from the listener, never from `Host`. The tests need no Tailscale: they send the hub exactly what the proxy would (`tests/phone.rs`).

- **Settings** (`src/phone.rs`, one parser, `Phone::from_env`, for `mc serve` and `mc pair --phone`): `MC_PHONE_HOST` (the Mac's MagicDNS name, e.g. `macbook.tail1234.ts.net`: lowercased; DNS labels of `a-z`, `0-9` and `-`, at least the machine's and the tailnet's, then `.ts.net`; no scheme, port, path, trailing dot or other domain), `MC_TAILSCALE_LOGIN` (the user's tailnet login) and `MC_PHONE_PORT` (default 8741; must differ from `MC_PORT`). Host and login both unset: no phone access at all, no phone port, and the hub behaves as before. Only one set, or a malformed value: `mc serve` refuses to start, and `mc pair --phone` refuses. `hub::Config::phone` carries them; `mc serve` reads the environment once at start, binds both ports (a taken phone port is an error, as for the Mac's), and prints both.
- **The rule** (`hub::guard`). The listener decides the place: every request on the Mac's port is local, every request on the phone port is a phone request, whatever its headers say. On the Mac's port `Host` must be `127.0.0.1:<port>` or `localhost:<port>`, so the phone host there is 421. On the phone port `Host` must be the phone host (alone, or with `:443`; compared without case), so `127.0.0.1` there is 421 too: a tailnet client naming the Mac's address gets nowhere.
  - A phone request needs exactly one `Tailscale-User-Login` header equal to `MC_TAILSCALE_LOGIN` (compared without case) on every request, the page shell, the manifest, the icons and `POST /pair` included. Missing, empty, repeated or another login: 403. For `GET /` that 403 is a few lines of plain HTML ("Not this account", switch Tailscale accounts; `page/forbidden.html`, no script or style, the page's CSP), since the page itself cannot load to say it; every other path gets the JSON error.
  - The header never authorizes on its own: any local program can send it. Every route that needs a token on the Mac needs one on the phone port too, and it must be a `phone` session's. No token or an unknown one: 401. A `mac` token on the phone port, or a `phone` token on the Mac's (with or without the header): 403, "this device's token is not for this address". Only a request that passes is recorded as the session's activity (`last_seen_at`); a 403 is not.
  - `Origin`, where required or present, must be exactly `https://<phone host>` on a phone request (never `http://`, never a port), and `http://<its own Host>` on a local one, as before.
  - `Sec-Fetch-Site` must be `same-origin` or `none`, with one exception: a top-level document navigation to the page shell (`GET /`, `Sec-Fetch-Mode: navigate`, `Sec-Fetch-Dest: document` when sent) is served from any site, on both ports. The phone's camera or Lens opens a pairing QR through the Google app, a cross-site navigation, which got the JSON 403 on the first live pairing. The shell carries no data, the code stays in the fragment, and `frame-ancestors 'none'` keeps the page out of frames. Every subresource, fetch, `/pair`, the stream and every non-GET keep the rule.
  - `POST /pair` makes a session of the place's kind: a `phone` code pairs only on the phone port, a `mac` code only on the Mac's. A code of the other kind gets the same 401 as a used or expired one, and stays unused.
- **Pairing a phone.** Codes are as before: 16 random bytes, 60 s, single use, only the hash stored, kind `phone`.
  - `mc pair --phone` prints `{url, expiresAt}` on stdout, `url` being `https://<phone host>/#pair=<code>`, and the same URL as a QR code on stderr (Unicode half blocks, drawn for a dark terminal), so stdout stays one JSON object. `mc pair` without `--phone` refuses and points to `mc open`.
  - `GET /pair/phone-qr`: a Mac session only (a phone session gets 403, no token 401; 404 when phone access is not set up). It makes a phone code and returns its URL as an SVG QR (`image/svg+xml`, black on white with the quiet zone), with `X-Pair-Expires-At`. `HEAD` on it is 405 (`Allow: GET`) and makes nothing: axum would otherwise answer a HEAD by running the GET handler.
  - The Mac page's **Pair phone** (top bar, right; shown only on the Mac's own page, paired, and when `/state` says `"phone": true`, that is, phone access is set up on this hub) fetches it with the token and shows it in a panel as an `<img>` with a `data:` URL (the CSP's `img-src 'self' data:`; the SVG is never put into the page as markup), with the seconds left, New code and Close. Escape closes it. An expired code hides the QR and says so.
  - The phone page posts the code like the Mac's, with the label "Phone".
- **Device.** Every action saved from a phone session records `device: "phone"` (it always came from the session: `actions::device_for`).
- **`mc auth list`** shows each session's `client` (`mac` or `phone`), label and `lastSeenAt`. **`mc auth revoke <id>`** works the same for a phone: its token stops at once, and its live stream ends within a poll (the stream re-checks its session on every commit). A new stream subscribes to the commit notices before its session check, and checks again just before its first snapshot, so a revoke in between never lets one snapshot through.
- **Home-screen install from Chrome** (the phone is an Android Pixel; an app installed from Chrome shares Chrome's storage, so a token paired in Chrome carries over). `/manifest.webmanifest` (`application/manifest+json`): name and short name "Mission Control", `start_url` and `scope` `/`, `display: standalone`, theme and background `#08161a`, icons `/img/icon-192.png` and `/img/icon-512.png` (`purpose: any`) and `/img/icon-maskable-512.png` (`purpose: maskable`). The PNGs are a square crop of the Gilfoyle face from the original artwork (`sips -c 540 540 --cropOffset 280 918`, then `-z`); the maskable one is that crop at 410 px padded to 512 with `#08161a`, so the art fills the 80% safe zone and a circle mask shows only art. No apple-touch-icon. All are tokenless like the rest of the shell. No service worker: nothing is cached on the phone.
- **No typed pairing code.** A typeable code was considered for an iOS home-screen app (which does not share Safari's storage). On the Pixel, QR pairing in Chrome should carry over into the installed app; check that on the device before adding one.
- **Set up:** `tailscale serve --bg --https=443 http://127.0.0.1:8741` (the phone port, never 8740), and in the hub's environment `MC_PHONE_HOST`, `MC_TAILSCALE_LOGIN` and, if not 8741, `MC_PHONE_PORT` (packaging/launchd/README.md). Never Funnel.
- Tests: `tests/phone.rs` (one per acceptance rule: phone host + login + phone token served, and the action saved as `phone`; login without a token 401; a phone token without or with the wrong login 403; a phone token on the Mac's port and a Mac token on the phone port 403; the phone port refuses `Host: 127.0.0.1` with a Mac token (421) and a Mac pairing code; the Mac's port refuses the phone host (421); the phone port's Host and Origin rules; no phone settings, no phone host; a `.ts.net` name only; `mc serve` binds the phone port and refuses it equal to the Mac's; a refused request is not activity; `HEAD /pair/phone-qr` is 405 and makes no code; pairing once, within 60 s, only on the phone host; the QR route; `mc pair --phone`; half the settings refused; `auth list` and revoke ending the stream; manifest, icons and no apple-touch-icon), `src/phone.rs` unit tests, and browser check block Q.

## The phone layout (slice 2, step B)

TDD section 8, "On the phone". All in the page (`page/app.js` section "narrow", the end of `page/app.css`); the hub adds only `/state`'s `phone` flag. The layout follows the width, not the device: at 760 px or less (`matchMedia`) the page is two screens, on the phone or in a narrow Mac window. Wider, nothing changes. Keys are never turned off by width.

- **Two screens.** `app.mobile` is `list` or `card`. Opening a row, General, an alert, a blocker or an unknown outcome (`openCard`, `showScreen`, `openChat`) calls `narrowView.open()`: on a narrow window it saves the list's scroll position, shows the card screen and pushes one history entry (`{mc: 'card'}`). The card's ← and the browser's back (`popstate`) return to the list and restore the scroll position. Moving between cards on the card screen (Done's next item, Open on the strip, a blocker) pushes nothing, so one Back always reaches the list; an open on an entry that is already a card entry (Forward after crossing the breakpoint) replaces it, and `popstate` follows the entries at any width. The list's place is saved only when the narrow list is what is being left, so a Forward on a wide window never overwrites it. A reload on the card screen starts from the list (the entry is replaced), and `history.scrollRestoration` is manual. The reply boxes are built once per thread and keep their drafts in `localStorage`, so a draft survives Back as it survives a redraw.
- **The card screen** is `position: fixed` over everything, as tall as the visible viewport: `--vv-h` and `--vv-top` come from `visualViewport` (resize and scroll), with `100dvh` before the first event, and the viewport meta asks for `interactive-widget=resizes-content` and `viewport-fit=cover` (safe-area insets pad the bar, the card and the + button). The header (← back, the kind, the urgency, the id, ⋯, then the title clamped to two lines) and the reply box and buttons are fixed parts of the card's column; only the details and the thread scroll, and on the phone both may shrink to nothing, so with the keyboard open the box and the buttons stay on screen. The keyboard hints are hidden. If the header, reply box and buttons alone outgrow a very short viewport (landscape with the keyboard), the card scrolls as a whole rather than clip them. "Not saved" and "unknown, retrying" show on the card and General screens too, just above the reply box (the list's flash line is out of sight there), scrolled into view inside the card the first time each shows, without moving the focus.
- **The list has no current item.** D, ⌘⇧↩ and Alt+↑/↓ act only while an item's card is on screen (`cardOnScreen()`); on the narrow list they do nothing (the card is still built, hidden, but no key reaches it). Keys are not turned off by width: on a wide window the card is always on screen.
- **A late answer never moves the view.** What is on screen has a key (`screenKey()`: the narrow list, General, or `card:<id>`) and an opening number (`app.opening`), which moves each time the key changes (`syncOpening()`, at the top of `render()`), whoever changed it: the user, or the stream moving the card on. Re-clicking the row on screen or the filter already chosen changes nothing (the chosen filter's click is a no-op). An action takes the opening before its draft goes as a Reply (`replyFirst`), so leaving and coming back meanwhile counts as leaving. Its answer always changes the data, but moves the selection (the next item after Done) or the focus (a 409) only if the card on screen is still the action's, in the same opening, and the item is still open (or the action was on a closed one: Reopen); a 409 never focuses a closed item. Two moves keep the opening because they are the action's own: the answer's move to the next item, and the stream's, when it closes the item this page's action is still waiting on (`app.inflight`, `app.adopt`). A card pinned on screen (opened from an alert, Later or Recently closed) that this page's own action closes is unpinned and moved on by whichever lands first, the stream or the answer, as an unpinned card would be.
- **The cursor is never taken.** After Reply, Decide and Done (on a wide window) the cursor goes back to the box only under the same rule, and only if the focus is on the body or in the reply box (or its buttons) of the pane on screen: typing in Add, a filter or another box keeps it.
- **The card's keys belong to the card.** ⌘⇧↩ and Alt+↑/↓ act on the card only from outside any text field or from the card's own reply box; D only from outside any text field. Typed in Add, a filter or General's box they do nothing to the card.
- **After Done, Decide or Later** the card screen stays and shows the next item by the Mac's rule (`nextAfter`, rank order within the filter); the header says which. With none left it says so, with back.
- **⋯** (only on a movable item) opens Move up and Move down: the same `rank` event as Alt+↑ / Alt+↓ (`moveTarget`, `moveTo`), with the same optimistic order and the same rollback when refused. No drag on the phone.
- **The interruption** shows on the list as on the Mac and, on the card or General screen, as a slim strip under the header naming the newest alert and how many there are (Open opens it; the card on screen does not move). No notifications on the phone host: `alerts.notify` marks an alert shown without one, and the permission is never asked.
- **The list screen**: a slim bar (the face, 44 px tap target, whose ring is the status; tapping it opens the four parts as a bottom sheet, a tap anywhere else or Escape closes it; the counts beside it), then the notices, the stuck banner and the unknowns box, the chips in one row that scrolls sideways, and the list, rows at least 44 px tall. Add is hidden behind a round + at the bottom right, which opens and focuses it; a saved item clears and closes it, unless a new title was typed while it was on its way (then that stays). Pair phone is never shown on the phone host.
- **Refused or not paired.** A 403 from the stream, a thread or an action sets `conn: 'forbidden'` (the token is kept: pairing again replaces it; an action stays kept to resend, as for a 401). Then, or when not paired on the phone host or a narrow window, one full-screen message: "Not this account" for the tailnet login, "Not paired for this address" for a token of the other kind, "Not paired" with "Pair from the Mac: Pair phone" (on the phone host) or "Run mc open" (on the Mac). A wide Mac window keeps its "Not paired" notice line.
- **Nothing cached:** no service worker, no cache, no notifications.
- Tests: `tests/phone.rs` (`/state`'s `phone` flag both ways; the plain 403 page) and browser check block P at 390×844.


## Restyle: one row everywhere, cool kinds

- Colour has one job each: cool colours are the kind (question `#62cfe8`, review `#beb4fd`, to do `#c3df7b`); warm colours (red, amber) are only urgency and alerts; green is the accent (selected, unread, primary action). Orange and pink are gone.
  - Each kind has a dim stripe (`#418a9b`, `#7779a8`, `#7b945a`, at least 3:1 on page, card, sub and accent-tint) and a tint for a pressed chip (`#214952`, `#354257`, `#374c3a`).
  - The full colours are at least 6.6:1 on all four surfaces, and the badge's dark text is at least 9.6:1 on them. The spec's review `#bcb2fd` came to 6.55:1 on accent-tint and 9.58:1 under the badge text, so it is nudged to `#beb4fd`.
- Filter chips are one pill. A kind chip leads with a 9 px dot (a `::before`, because the script sets the label as text). Pressed: kind tint, kind border, bold. All pressed: `--sub`, ink border, bold.
- Doing, Up next, Later and Recently closed share one `button.row`: 4 px stripe, 54 px minimum on the Mac and the phone, list gap 8 px.
  - Later and Closed are `.row.quiet`: dim stripe, title `--body` 600, a muted lead (a hollow ring for Later; ✓︎ or –︎ for Closed). Closed is also transparent.
  - Selected, any row is the accent row with the full stripe. Dragging stays Up next only.

## Docs (slice 3)

TDD sections 6 (`mc doc share`), 8 "Docs", 9 "What the hub can do" and "Secrets and content". Step A is the backend; the Docs screen comes with the design. Code: `src/docs.rs`.

- **One name rule** (`validate::is_doc_name`): `[A-Za-z0-9._-]+\.md`, something before `.md`, at most 128 characters, no leading dot, no `..`. It is the item link rule too (`/docs/<name>`), now also refusing a leading dot, so every link an item may carry names a doc the viewer can serve, and the share's temp files (`.share-*.tmp`) are never one.
- **`mc doc share <path> [--name <name>]`** needs an existing store (exit 1 otherwise; it never makes one) and prints `{name, link, title, replaced}`.
  - Refused with exit 2 and `field: "name"`: a name (the file's own, or `--name`) the rule refuses. With `field: "path"`: a file whose extension is not `.md`, one that cannot be opened, is not a regular file (checked on the opened handle), is over 1 MiB (1,048,576 bytes; exactly that is fine), or is not UTF-8.
  - **The scan** is `secrets::scan_str` over the whole text, as for every other write. A hit is `secret detected (rule <id>) on line <n>`, never the value. The line is looked for only after a hit: the first line that holds a secret on its own, else (a secret spread over lines, a private key) the last line from which the rest still holds one, found by halving.
  - **Also scanned** (review fix): the file's own name and the `--name` (the list shows them: `secret detected (rule <id>) in the file name`), and the text as the viewer shows it, from the parser's events (entities and backslash escapes decoded, emphasis not splitting it), with every link's and image's target and title (`... in the text as shown`). So `ghp&#95;...` or `ghp\_...` is refused like the token itself.
  - **The write**: a temp file `docs/.share-<random>.tmp` made with `create_new` and mode 0600, written, fsynced, renamed over `docs/<name>`, then the folder fsynced. A refused or failed share leaves the old doc as it was and no temp file. `replaced` says whether the name existed. `docs/` is made (0700) if an older store lacks it; one that is not a real folder is an error.
  - **The title** is the first level-1 heading's text (code spans and inline HTML as their text, whitespace collapsed, at most 200 characters), else the name.
- **`GET /docs`** (any paired token of the place's kind, like every data route; the guard is unchanged): `{docs: [{name, title, sharedAt, bytes, linkedFrom}]}`, newest first, then by name. `sharedAt` is the file's mtime. `linkedFrom` is the ids of the items (any state) with a link to `/docs/<name>`. An entry is listed only if its name passes the rule, its directory entry is a regular file (a symlink never is), it is at most 1 MiB, and it opens through the same checks as below.
- **`GET /docs/:name`**: `{name, title, sharedAt, html, linkedFrom}`.
  - **The name comes from the raw request path**, before any percent-decoding (`/docs/` and `/docs/{*name}` both go to one handler, which reads `uri.path()`), and must pass the rule, or 400 before any filesystem call. So `%2e`, `%2f`, `%5c`, `%00`, a backslash, a slash, `..`, an absolute path and an empty name are all 400.
  - **Then the file**: `symlink_metadata` must show a regular file of at most 1 MiB; the canonical path's parent must be the canonical `docs/`; the file is opened and its handle's device and inode must be the ones checked, so a swap for a symlink in between is refused. Anything else is 404, the same as no such doc. Not UTF-8 is 404 too.
- **Rendering** (`docs::render`, pulldown-cmark with tables, strikethrough and task lists; nothing else enabled), safe by construction:
  - Text, code spans and code blocks are escaped (`&`, `<`, `>`, `"`, `'`). Code blocks are `<pre><code>` with no language class and no highlighting.
  - Raw HTML, block or inline, is escaped text (a block in `<pre><code>`), so it shows as written and never becomes markup.
  - A link is an `<a href>` only if its target passes `validate::check_url` (the item allowlist: `https://` on an allowed host, `codex://`, `/docs/<name>`) or is `#` plus `[A-Za-z0-9._-]`. Otherwise its text alone. `https://` and `codex://` anchors get `rel="noopener noreferrer" target="_blank"`. Titles are dropped. This covers inline, reference-style and autolinks alike (the parser resolves them all to one link event). Headings carry no `id`, so a `#fragment` link goes nowhere yet; ids would need a prefix to keep clear of the page's own ids.
  - Images: `<img src="/docs/<name>/img/<n>.<ext>" alt="...">` for a copy the doc's manifest has (below), else `[alt]`.
  - A task list's box is the text `[ ]` or `[x]`; no `<input>`.
  - Tags written: `p h1-h6 blockquote pre code ul ol li table thead tbody tr th td em strong del a hr br`. Attributes: `href rel target` on `a`, `start` on `ol` (a number). Nothing else, ever: no `style` (the CSP refuses inline styles anyway), no `class`, no `id`. Table alignment is dropped.
  - The page puts `html` into the doc screen; it is the one place hub-made markup reaches the page. The hub is what makes it safe (TDD section 9); the page rebuilds it once more from the same allowlist (below).
- **Images** (slice 7 build). At share time every image the markdown names is looked at once, in order (`docs::image_ref`, `collect_images`):
  - Kept: a relative path (`./` segments dropped), no `:` (so no URL of any scheme, `data:` included), no leading `/` or `~`, no `..` segment, no hidden segment, no backslash, `?`, `#` or control character, all checked after `%XX` escapes are decoded (a malformed escape is refused; `Screenshot%202026.png` is `Screenshot 2026.png`, `%2e%2e` is `..`); extension png, jpg, jpeg, gif or webp (any case). Its real path (symlinks resolved) must be inside the shared file's folder's real path; a regular file of at most 5 MiB whose first bytes match its type; and the doc's copies together at most 20 MiB (in order: the one that would pass it is skipped). Nor more images than the hub's 256 KiB `manifest.json` read limit can list: the rest are skipped, `too many images for the doc`.
  - Copied to `docs/<name>.img/<stamp>/<n>.<ext>` (0600, folders 0700) with `manifest.json` (path as written, decoded, `./` dropped, to the copy). The stamp is the text's (`docs::text_stamp`: the first 16 hex digits of its SHA-256), so each version of the text has its own folder and URLs, and a page holding the old text can never load the new images under the same numbers (it gets 404, so alt text).
  - **A share is all or nothing.** The new images go into their stamp folder beside the old text's (the same text shared again: its folder is moved aside first), then the text replaces the old in one rename. If anything fails before that rename, what was put in is taken out and a moved folder put back: the old doc and its images are as they were. After the rename, every other stamp folder (but the one of the text then on disk, in case another share of the name finished meanwhile) and the moved-aside folder go. The share prints `images` (copies) and `skipped: [{image, reason}]`.
  - **`GET /docs/<name>/img/<file>`**: same auth as every data route. From the raw path: the name must pass the doc-name rule and the file be `<stamp>-<1-6 digits>.<png|jpg|jpeg|gif|webp>` (stamp: 16 lowercase hex), or 400. 404 unless the doc is live, that stamp folder's manifest names the file, `docs/`, the image folder and the stamp folder are each a real folder (no symlink), the file a regular file inside it (canonical parent, same inode after open) of at most 5 MiB with matching magic. `Content-Type` from the extension, `Cache-Control: no-store`, nosniff as everywhere.
  - The page never puts the hub's `src` on an element: it fetches the image with its token and shows it as a `data:` URL (the CSP's `img-src 'self' data:` is unchanged).
- **How long a doc stays**: 7 days after its file's modification time (the share). An expired doc is not listed, counted, served, nor its images. `docs::purge` removes expired docs with their image folders, image folders with no live doc, and `.share-*` leftovers over an hour old, each looking at the doc again just before it removes anything (`remove_images_unless_live`: a share may have renewed it since the purge listed the folder); the hub runs it before it serves anything and every `docs_purge_interval` (1 hour). Re-sharing rewrites the file, so it renews the 7 days. The list and a doc carry `expiresAt`.
- **The page** (slice 7, `page/app.js` "docs", `docView`):
  - **Ways in**: a card's `/docs/<name>` link (no `target`, no new tab), a `/docs/<name>.md` written in a message in an item thread or General (linked there; nothing else in a message is), a doc link inside a doc, and the Docs button in the top bar (the list: newest first, title, file name, when shared). Middle-click on a doc link does nothing.
  - **Where**: on a wide window in the card's grid cell, with the card (or General) under it `visibility: hidden`, so the draft, the thread scroll and the folded state are the same DOM, untouched. On the phone a fixed full screen (z 35) over the card or the list, sized to the visible viewport like the card. The phone's stuck banner and alert strip show in it; the wide page's banners are above the pane anyway.
  - **History**: each step (list, doc, linked doc) pushes `{mc: 'doc', gen, stack}`. Back (←), Esc, the browser's Back and the phone's back all go one step, the last one back to where the docs opened (the card's entry or the list's). The focus goes to the doc's title on each step and back to what had it (the link, the Docs button) at the end; a card or thread link redrawn meanwhile is found again by the doc it names (and its message). Opening a card or General while a doc is open (an alert's Open, a row on the wide list) closes the docs without a Back: their entry is replaced by the one they covered and `gen` moves, so older doc entries are stepped over. A reload on a doc entry starts from the list.
  - **Keys on a doc**: ⌘J/K/G, ⌘N (window), ⌘⇧↩ and Alt+↑/↓ do nothing. Esc is Back once the sheet, Add, a menu, pairing and the search box have had theirs.
  - **The HTML** goes through `DOMParser` (inert: nothing runs or loads) and is copied node by node: the allowed tags as new elements with no attributes (`ol` keeps a numeric `start`), text as text, any other element as its text only, nesting capped at 64. `a`: `safeHref` must pass (now also checking an https host against the page's copy of `LINK_HOSTS`; `tests/docs.rs` `the_page_keeps_the_hubs_lists` keeps that list and the tag list the same as the hub's); a doc opens in the viewer, `https`/`codex` as card links (new tab, or `open_link` in the window), anything else its text. `img`: only `src` `/docs/<this doc>/img/<n>.<ext>`.
  - **Images** are fetched with the page's token (or through the window's scheme), must answer 200 with an image type on the list and at most 5 MiB, and are shown as a `data:` URL read from the blob. Otherwise `[alt]`. The CSP is unchanged.
  - **Data**: `GET /docs` and `GET /docs/<name>` when a step opens, and again when `/state`'s `docs` (count, newest) moves; what is shown stays until the answer differs, so a re-share or a poll does not reset the scroll. 404 shows "This doc is no longer shared.", and so does a copy kept on the page whose `expiresAt` has passed (also from the list), even when the hub cannot be asked. A fetch that fails (no answer, or a 5xx) says "Could not reach the hub. Trying again…" and is tried again every 5 s while on screen, and when the connection is live again.
  - **The window**: `mac/src/route.rs` allows GET `/docs`, `/docs/<name>` and `/docs/<name>/img/<file>` (no query, names by the same rules); the hub's socket router serves the same three routes (it had none: the window would have had 404s).
- **`docs/` itself** is read (listed, served, counted, purged) only when it is a real folder: a symlink to one (a notes folder, say) is never read or purged through.
- **`/state`** carries `docs: {count, newestAt}` (from the folder's entries alone: no file is opened), `null` in the empty view of a damaged store. The folder is not in the database, so the poller also reads that summary on every poll (twice a second) and rebuilds the view when it changes, as it does for a commit: a share shows on open pages within a poll.
- **False positives** (checked for the brief): 39 real write-ups (this repo's notes, the TDD, design and kickoff notes, orchestration ledgers and handoffs; about 790 KB with hundreds of 7 to 12 character hex ids) all share with no hit, and so do fabricated write-ups full of full commit SHAs, SHA-256 and SHA-1 sums, an image digest, a UUID, trace ids and an MD5 (`tests/docs.rs`, `ordinary_write_ups_with_hashes_share`). The rules are unchanged.
- Tests: `tests/docs.rs`: share (the file, mode 0600, the link an item accepts, no temp left; titles, `--name`, replace; a secret on one line and over several refused with the rule and line and never echoed, old doc kept; not `.md`, a folder, missing, over 1 MiB, not UTF-8, 13 bad names, no store); the renderer (raw HTML and scripts as text in paragraphs, tables, lists, comments and code; 25 link cases, `javascript:` in any case or entity-encoded, `data:`, `vbscript:`, wrong hosts, autolinks, reference links, a title with quotes; images; everything Markdown should give) with a tag parser that fails on any tag or attribute not in the list; the hub (list and rendered doc on the Mac and the phone, 401 and 403 as every data route; 17 traversal paths 400 and four symlink and folder cases 404, the list showing only the real doc; `/state` and the live stream following a share).

## Waiting (slice 5)

TDD section 12 "Slice 5". Tracked work moves into the store: what is with someone else is a `waiting` item, out of the queue and out of every count. Code: `src/ops.rs` (wait, promote, list, find, prune), `src/schema.rs` (v3), `page/app.js` (`renderWaiting`, `waitingRow`).

- **Schema v3** (`schema::v3`). The items table is rebuilt (create `items_new`, copy the v2 columns, drop, rename, indexes and the `items_content_rev` trigger again) to add `waiting_on TEXT`, `check_at` and `waiting_since` (timestamps), the state `waiting` in the state CHECK, `CHECK (state <> 'waiting' OR (waiting_on IS NOT NULL AND waiting_since IS NOT NULL))`, and a decision allowed on a waiting item too (a decided question sent to wait keeps it). The events table is rebuilt for the new event type `bring`. The v1 and v2 lists (`V1_STATES`, `V1_CONTENT_COLUMNS`, the v2 event types) are frozen so an old step always builds the same tables. The three new columns are content: `content_rev` moves when they change. As for v2: a `backups/pre-v3-<stamp>.db` first, foreign keys off during the rebuild, `foreign_key_check` before the commit. An older `mc` refuses a v3 store ("schema version 3, expected 2", exit 1) and changes nothing.
- **Fields**: `waitingOn` (one line ≤ 300, required while waiting), `checkAt` (optional), `waitingSince` (set by the store, never written by a caller), and `note`, now Gilfoyle's working note on any item: text ≤ 800, secret-scanned like every write, kept when the item closes or reopens. The reopen reason used to go in `note`; it is now a Gilfoyle line in the thread ("Reopened: <reason>").
- **Transitions** (Appendix A rows added): open, doing, deferred or decided → waiting (Gilfoyle, `mc item wait`); waiting → open (user Bring to queue, Gilfoyle `mc item promote`), → done (both), → dropped (user, Not mine), → withdrawn (Gilfoyle). `mc item close` refuses waiting → open and names `mc item promote`.
- **`mc item add`** takes `state: "waiting"` (or `open`, the default; anything else exit 2 on `state`) with `waitingOn` and optional `checkAt` and `note`. A waiting item gets no rank (a placeholder, like a closed item) and `position` is refused. `waitingOn` and `checkAt` on a non-waiting add, or on `mc item update` of a non-waiting item, are refused.
- **`mc item wait <id> --version N [--answers E]`** reads `{waitingOn, checkAt?, note?}`. Exit 3 on a stale version, exit 2 (field `state`) from any state the table does not allow. It clears `deferUntil` and `closedAt`, sets `waitingSince`, and closes the gap in the queue.
- **`mc item promote <id> [--answers E]`** reads `{reason, position, ask?, recommendation?, options?, unlocks?}`. Exit 2 unless the item is waiting or decided.
  - From waiting, `reason` is required; it is written as Gilfoyle's line "Back in the queue: <reason>".
  - A question that carries a decision needs a new `ask`; the recommendation, options and unlocks are replaced by those given (or none). The old ask and decision go into the thread as one line, "Earlier ask: <ask> | Decided (<via>): <text>", and the decision is cleared, so the card shows none.
  - `position` is required (design review), 1 to last+1. (`mc item add` still defaults to the end, last+1.) The waiting fields, the receipt and `alertedAt` are cleared, then the interruption rule runs as for a new item (`raise_alerts` with this id), so a return can alert once more. Prints `{item, alert}`.
  - `--answers` closes that event in the same transaction (the `answered` helper, as for close and add).
- **`mc item list --state <s> [--brief]`**: `{items: [Item]}`. Waiting order (`ops::sort_waiting`): check due first (soonest `checkAt`), then the longest in its state (`ops::waiting_since`: `waitingSince`, or a decided question's decision time), then id. Brief: `<id> | <title> | on: <waitingOn> | check: <YYYY-MM-DD>[ (due)] | <age>` (age `45m`, `5h`, `3d` since it went to waiting). Due means `checkAt` ≤ now.
- **`mc item show <id> [<id>...]`**: one id prints as before; several print `{items: [...]}`, each as one alone would.
- **`mc find <text>`**: every word (case ignored) somewhere in the title, the note, the receipt or the thread's messages; any state. `{items: [{id, kind, state, title, updatedAt, in, closedAt?, receipt?}], total}`, newest change first, at most 50 (`total` counts all). `in` names where the words were found. Empty text exit 2.
- **`mc snapshot`** adds `waiting` (the brief lines, in the list order) and `due` (ids whose check is due).
- **Never counted**: waiting items are not in `queue`, `header`, the Dock badge (`header.urgent`), `raise_alerts`, ranks, `mc check`'s rank check, or the "+N new" list. `State::QUEUED` (open, doing, deferred) is the one list for "in the queue".
- **User events**: Done and Not mine on a waiting item go through the existing `done` and `drop` (allowed from waiting by the table). Bring to queue is the new `bring` event: it needs `seenVersion`, applies only to a waiting item, and puts it open at rank 1 (as Reopen does), clearing the waiting fields. It raises no alert (the user's own move; `alertedAt` is left as it was), and the page never banners an item for the user's own action (it marks the item's `alertedAt` seen on its answer). It is a burst event on the channel (`{"type":"bring","item":"D-1"}`). Reply is the ordinary message.
- **`/state`** carries `waiting`: the waiting items and the decided questions in one list, in that order (design review: not two groups). `recentlyClosed` no longer carries decided questions.
- **Prune** (`ops::prune`, `mc prune [--dry-run]`, the hub at start and every 24 h, logged as `{"pruned": ...}` when anything goes). Cutoff 90 days (`PRUNE_DAYS`).
  - Items done, dropped or withdrawn with `closedAt` before the cutoff go with their messages and events. Open, doing, deferred, waiting and decided items never go. An item with an event not yet closed stays, and so does one a kept item still `blocks`; both are listed in `kept` with the reason.
  - General messages before the cutoff whose event is closed (or that have none) go; their events go once no kept message refers to them. Pings are left alone.
  - Prints `{dryRun, before, items, itemMessages, itemEvents, generalMessages, generalEvents, kept}`. `--dry-run` reads only.
- **The page**:
  - **Waiting section** between Later and Recently closed: the title is a toggle with a chevron and the count, folded by default (per page load, not stored). Folded, the rows' unread counts are summed beside it. A search with matches unfolds it; a search or kind filter with none hides it.
  - **Rows** are quiet rows like Later: a dashed ring, the title, then the id, "on <who>" and how long. Past its `checkAt` a row carries "check due" in amber (and its ring turns amber); the tag never shrinks, the "on <who>" text gives way. A decided question's row reads "on Gilfoyle" and "decided N min ago", with its terminal blocker line under it as in Recently closed before.
  - **The waiting card**: no urgency chip (it counts nowhere), the `waiting` tag, "Waiting on: <who> · since <when> (<ago>)", "Check: <when>" with "check due", Gilfoyle's note in a box with its line breaks (on any card). Actions: Done (primary, D and ⌘⇧↩), Bring to queue, Not mine; Reply in the box. No Later, no Decide.
  - **A decided card** adds "Waiting on Gilfoyle · decided <ago>" and keeps the decision line, Reply and Reopen.
  - **Alerts again on a return**: a device's "alerted" mark is now the alert's time, not just the id, so an item alerted, sent to wait and promoted at the top (its `alertedAt` cleared and set anew) banners and notifies again. Before, a device that had seen the first alert stayed silent for good.
  - `placeItem` puts waiting and decided items in `waiting`, in the hub's order; `findItem`, the unread row keys and the "known" set include them, so an item coming back from waiting is not "+N new" (an alerted return shows its banner).
- **Migration rehearsal** (2026-12-04): a `sqlite3 -readonly .backup` copy of the live store in a scratch folder (81 items, 234 events, 409 messages, schema 2). The new `mc check` migrated it to v3 with a pre-v3 backup, integrity and foreign keys clean, and `mc export` before (the deployed binary on another copy) and after is identical item for item. The deployed binary on the v3 copy: `check`, `export`, `snapshot` and `serve` all exit 1 with "schema version 3, expected 2", the file unchanged. `mc prune --dry-run` on it: nothing to prune (the store is younger than 90 days).
- Tests: `tests/waiting.rs` (21: the Accepted-when list: no queue, counts or alerts; add and its refusals; the note; wait; update; return with the alert; promote's refusals; done, drop and bring through the hub; other actions refused; decided → new ask with `--answers`; a receipt leaves Waiting; decided → wait → promote; order, brief and due; show with several ids; find; prune at 91 and 89 days and the dry run; prune's kept; the hub pruning at start; v2 → v3 migration; a newer schema refused; `PRUNE_DAYS`). Browser check block WT (26 checks). Earlier tests moved: a reopen's reason is a thread line, decided questions are looked up in `waiting`, the v1 and v2 fixtures write the old columns (`insert_old_item`).
- **Decisions and departures** (answered by the lead and the design review, 2026-12-04):
  1. `note` is Gilfoyle's working note; a reopen's and a promote's reason go into the thread as one Gilfoyle message each.
  2. Promote clears `alertedAt`, then applies the interruption rule.
  3. Bring to queue is a new `bring` event, applied at once at rank 1, with no alert; Done and Not mine reuse `done` and `drop`.
  4. Promote reads stdin `{reason, position, ask?, ...}`; the reason is required from waiting; `position` is required (no default); the waiting fields are cleared on the return to open and kept when it closes; the store sets `waitingSince`, on decided → waiting too, where the decision stays.
  5. Prune as described above: never decided, open or waiting items; items and general messages with an unclosed event stay; pings untouched; `mc prune` without `--dry-run` deletes; the hub at start and daily.
  6. Daily copies keep the last 7 days (was the 14 newest). Deploy tooling's own backups are out of scope.
  7. The Waiting list is one list: check due first, then the longest in its state.
- **Mutation testing** (by hand, 42 mutants of the new code in a scratch copy, each run against `--lib --test waiting` and then the whole suite): every one is killed. Four survived the first pass (`mc find` case, Gilfoyle's reopen clearing the waiting fields, Bring only from waiting, the store's waiting CHECK); tests were added for each.
- **`mac/check.sh`** now counts the app's notification numbers from just before its first case. WebKit's storage outlasts the scratch store, so the first page load (before the check clears it) can notify for an id an earlier run alerted at another time, now that a device's mark compares the alert's time.

## Alerts: now only (slice 7's "Alerts", built on its own after slice 5)

TDD section 12, slice 7, "Alerts". It replaces the step 7 rule. No schema change. Code: `ops::raise_alerts`.

- **The rule**: an item alerts when it becomes `now` by Gilfoyle's doing, once (`alertedAt`).
  - The triggers are `mc item add` at `now`, `mc item update` raising the level to `now` (from another level), and `mc item promote` at `now`. Promote clears `alertedAt` first, so a return can alert again.
  - The item must be in the queue (open or doing) after the write: a waiting add or a deferred item raised to `now` does not alert. A later raise of an item that alerted before (down to today and up again) does not alert again. Only a return does.
  - Where it lands, and which card is open, do not matter. `today`, `whenever` and `mc queue rank` never alert (rank's result keeps its `alert` part, always not raised).
  - The user's own actions never alert. That covers Bring to queue, Reopen, Add and moves; none of them calls the rule.
  - `mc item update` now prints `alert` too.
  - The result is unchanged: `{raised, items, userAway}`. `userAway` (no page activity for 5 minutes) is what makes Gilfoyle send the item on Telegram.
- **Removed**, because nothing reads them any more:
  - `ops::current_item`, `ops::CURRENT_ITEM_FOR`, `ops::BeforeWrite` (its `current` and `above`), `ops::before_write` and `open_queue`.
  - The settings keys `keys::CURRENT_ITEM` and `keys::CURRENT_ITEM_AT`. `mc prune` (and the hub's daily prune) deletes the stored `current_item` and `current_item_at` rows (`ops::RETIRED_SETTINGS`).
  - The open card in `POST /presence`: `PresenceInput.open_item_id` and `sent_at`, and `currentItem` in the response. The body is `{activeAt?}`; `openItemId` and `sentAt` from a page loaded before the change are read and ignored, not refused, so an old page keeps reporting activity until it reloads. The answer is `{lastPageActivity}`.
  - In the page, the open card and `sentAt` in `sendPresence` (`presence.sentFor`). Presence is sent only as activity, at most every 30 s.
  - In the tests: the open-card helpers (`alerts.rs` `open_card`, `review3.rs` `current_item`) and the tests of the old rule. Those were "above the current item", "the current item is the open card, then doing, then the top", "inside a filter", the stale card, and the late presence report. The settings fixtures moved to `last_page_activity`.
  - In the browser check: "8 a card reports itself" and "8 every presence report carries sentAt".
- **Kept**: `last_page_activity` and `userAway`, the banner and the notification at the Mac, "+N new", and the 5-minute Telegram handoff.
- **Wording**: the banner reads "Marked now: <id> <title>"; the phone strip "Marked now:" (or "N marked now:"). The browser notification's and the Mac window's body is "Marked now." "Ranked above what you are on" is gone.
- **Mac window**: `notify` takes the page's `alertedAt`, and its registry counts one notification per alert (item and alert time), not per item. An item returned at `now` notifies again in the same run. A page that sends no `alertedAt` counts each item once, as before.
- **Phone card polish** (design session): the quiet actions (Later, Not mine) sit with Reply in one group (`.reply-group`), so on a narrow card they wrap together onto the second line, quiet on the left and Reply on the right; one line when all fit. The card's details (`.card-main`) scroll at the screen's edge with the card's 12 px right padding inside, so "not checked live" and the note no longer run under the scroll bar.
- Tests: `tests/alerts.rs`:
  - an item added at `now` alerts once wherever it lands;
  - an item added or raised to `today` above the open card raises nothing (with an old page reporting that card);
  - raised to `now` by `mc item update` alerts once;
  - a promote at `now` alerts again after `alertedAt` was cleared (a new time), and one at `today` raises nothing;
  - the user's Bring to queue and Reopen never alert;
  - after five minutes without activity, an alert says `userAway`, and a presence report clears it;
  - the prune deletes the retired settings.
  - Browser check block 14: the banner's wording, the notification's body, and nothing raised by a `today` item added at the top. Block 8: presence carries only `activeAt`, and the hub stores no open card. Block P: the phone strip says "Marked now:". Block WT: on the phone, Not mine and Reply share a line (Not mine left, Reply at the right edge), and "not checked live" keeps the 12 px right padding. 315 checks.
  - Browser check block WT: its first wait now waits for the full Waiting count (it waited for at least 3, so the stream could lag the first checks), and the Bring check names the card it found if it fails (one unexplained run had the card move on after Bring; it did not repeat in the next four runs).
  - `mac/check.sh`: probe mode logs the notification's body, and step 1 expects "Marked now.".
- Browser check: the phone banner's title (`.alert-title`, `flex: 1 1 12rem`) takes a line of its own when it cannot have 12rem beside the label, rather than shrinking to a column of single words (it did with both the old and the new label).

## Waiting adds and the days left (slice 7, from Gilfoyle's cutover)

Signed off by the design session. No schema change: `why` is `NOT NULL` with no CHECK, so "no why" is stored as the empty string.

- **A waiting add may leave out why and urgency.** `mc item add` with `state: waiting` needs neither: the why is empty and the urgency is `whenever` with no reason. An open add still needs both (exit 2, field `why`, then `urgency`). A why given on add or promote is never blank. `mc item update` may clear the why of a waiting item (`null`, `""` or blank, stored as `""`; after deploy, for Gilfoyle's imported placeholders); on any other item clearing it is refused, exit 2, field `why`, nothing changed (`update_clears_the_why_on_a_waiting_item_only`).
  - `validate::check_item` and `mc check` accept an empty why (a brought-back item keeps it); the title must still be non-empty.
  - The item's JSON carries `"why": ""`; the field is not dropped.
- **Promote** (`mc item promote`) takes `why` and `urgency` beside `reason` and `position`; both replace the item's when given. An item with no why and none given is refused, exit 2, field `why`, before anything is written (no thread line, no event, same version). A promote at `now` (the item's or the given urgency) alerts as before.
- **Bring to queue** on an item with no why is allowed; it stays without one.
- **The page** shows no why line when the why is empty (card, wide and phone). Waiting rows never showed it.
- **Days left in the snapshot.** Each waiting row with a check says what is left inside its `check:` part: `check: <date> (due)` once `checkAt` has passed, else `(today)`, `(1 day)` or `(N days)`, counted in calendar days in the user's zone from the store's clock (`ops::check_left`). `due` agrees with the `due` list, which is unchanged. The rows stay strings. `mc item list --brief` prints the same lines.
  - If the zone cannot be read, dates are UTC and the snapshot carries `"tz": "UTC (local zone unknown)"`; otherwise there is no `tz` field.
- **Departure:** the date in `check:` is now the user's local date. It was the UTC date (the first 10 characters of `checkAt`), so an evening check showed the next day. Gilfoyle and the design session should know the brief's dates moved.
- Tests (`tests/waiting.rs`): `a_waiting_add_may_leave_out_why_and_urgency`, `promote_needs_a_why_when_the_item_has_none_and_bring_does_not`, `the_snapshot_says_the_days_left_in_the_users_zone` (fixed zones in-process, including a check after the user's midnight that is "1 day" in Chicago and "today" in UTC; and the binary under `TZ=Etc/GMT+10` and `Etc/GMT-13`: yesterday is due, noon two days on is "2 days", the due list agrees). `waiting_order_brief_lines_and_the_due_list` runs the binary with `TZ=UTC`. `clock::tests::zone_dates_follow_the_offset`. Browser check WT: a waiting item with no why or urgency shows no why line, before and after Bring to queue (317 checks).

## ⌘J/⌘K across every row shown (slice 7, signed off by the design session)

- `stepCard` steps through `shownRows()`: Doing, Up next, Later, Waiting (only when unfolded), then the Recently closed rows shown (the latest few, or all after Show all), in that order. Each section counts as drawn: the queue and Waiting follow the kind filter and search; Later and Recently closed follow search only, as they always have, so a visible Later or closed row of another kind is a stop (asked; option "stops = rows shown").
- It stops at the first and last row. General is not a stop. From General, with no card, or with the open card not among the rows shown (opened from Waiting, then Waiting folded), ⌘J and ⌘K go to the top. Nothing is unfolded.
- Later, Waiting and closed rows open as a click on them does (pinned); queue rows as before.
- `waitingView()` is shared by `renderWaiting` and the steps, so a row is a stop exactly when it is drawn.
- Browser check block JK (10 checks).
- **Row places** (design session): the number on an Up next row is its place in the whole Up next list, counted with no kind filter and no search, ranked rows only. It was the stored rank, which has gaps: Later and Doing items hold ranks in the queue order too (place 6 went missing when a Later item held rank 6). Under a filter or search a row keeps its unfiltered number, so the numbers may skip. Unranked rows keep their dot and are not counted. Doing rows show no number (they are not in Up next; the "doing" tag says where they are). Drag, Alt+arrows and `mc queue rank` still work on the stored rank (`dataset.rank`).

## Links and pictures in messages (slice 6)

TDD section 12 "Slice 6", with the lead's additions. Gilfoyle sends pictures (`mc say --image`), the user attaches them (paste, drop, the paperclip, the phone's photo picker), a decision can carry them, and a message's links open. Code: `src/uploads.rs` (the one module that reads or writes `uploads/`), `src/hub/mod.rs` (`upload`, `upload_post`), `src/actions.rs` (`live_pictures`), `src/channel.rs` (`images` paths, the context marker), `page/app.js` ("Pictures in messages", the `attach` module, `messageLinks`), `mac/src/paths.rs` (`open_path`), `mac/src/route.rs`.

- **`uploads/`**: beside `docs/` in the state folder, 0700, made by the first `save` (not by `mc init`, so existing stores need nothing). A picture is `<32 lowercase hex>.<png|jpg|gif|webp>` (16 random bytes, `auth::random_hex`), 0600, written under `.up-<hex>`, synced, then hard-linked to its name (never over another file) and the temp removed. `uploads/` that is not a real folder (a symlink to one included) fails the write.
- **The type is the content's**: PNG, JPEG (stored as `.jpg`), GIF87a/89a, WebP (`RIFF....WEBP`), by the first bytes; the name a file had and any type a sender claims are ignored. Empty is refused. At most 10 MiB (`MAX_BYTES`, exactly 10 MiB taken).
- **`messages.images`** (schema v4, after slice 5's v3, additive; a `backups/pre-v4-<stamp>.db` first: `ALTER TABLE ... ADD COLUMN images TEXT CHECK (images IS NULL OR (json_valid(images) AND json_type(images) = 'array'))`): the names in order, NULL for none. `Message.images` is serialized only when not empty, so every existing output is unchanged for a message without pictures. `validate::images` (on every insert, on an event's `payload.images`, and in `mc check`): at most 4, each a picture name, none twice; `mc check` also flags `[]` (none is NULL). `mc export` and the daily copies hold the names only. There is no items column: a decision's pictures stay in its `decide` event's payload.
- **`mc say --image <path>`**, up to 4 (`MAX_PER_MESSAGE`): stdin is read and secret-scanned first, as always, and the text must have words. Then every file is checked and read before anything is written: a regular file only (`symlink_metadata` first, so a symlink, a folder or a pipe is "not a regular file"; its size is checked before it is opened; after the open the same device and inode, or refused). One refused file fails the command, exit 2, `{error: "--image 2 of 3: over 10 MB", field: "image"}`; the error names the file by its place, never its path. Then the copies are written, then the message. If the message is refused or the write fails, the copies are left: the 7-day sweep takes them (lead's rule; nothing removes a file a racing reader may hold). Nothing in the JSON on stdin can name a picture: only `mc` makes names.
- **`POST /uploads`**: the raw body (any or no `Content-Type`), token required, on the TCP router, the Unix socket router and through the window's scheme (`mac/src/route.rs`: POST `/uploads`, no query). Its own body limit, 10 MiB (`guard::UPLOAD_BODY_MAX`; axum's 2 MB default is disabled on the route), and its own read timeout, 120 s (`UPLOAD_BODY_TIMEOUT`; a phone on a slow link). Over the limit: 413 `picture refused: over 10 MB`. The hub sniffs the type (`uploads::check`): refused, 400 `{error: "picture refused: <why>", field: "(body)"}`; else saved (on a blocking thread) and answered `{name}`. Nothing is attached to anything yet: the upload happens on attach, so a draft keeps its pictures.
- **`GET /uploads/<name>`**: both routers, GET only. The name is taken from the raw path and must be a picture name, or 400 before the filesystem is touched; a query string is 400; HEAD and other methods 405. 404 unless `uploads/` is a real folder and the name a regular file directly in it (no symlink; the same inode after open), not expired, at most 10 MiB, whose content is the type its name says. `Content-Type` from the stored extension, `Cache-Control: no-store` and nosniff as everywhere. The window's allowlist (`route.rs` `upload_path`) takes `/uploads/<32 lowercase hex>.<png|jpg|gif|webp>`, GET, no query.
- **How long a picture stays**: 7 days after its file's modification time. A picture is stamped when it is written and again when a message or decision is sent with it (`uploads::mark_sent`, `File::set_modified`), so the 7 days count from the send, and an upload never sent goes 7 days after the attach. Past that it is not served, and `uploads::purge` removes it; the hub runs it with the docs purge, at start and every hour. Temp files over an hour old go too; anything else in the folder is left alone, and a symlinked `uploads/` is never read or purged through.
- **Events with pictures** (`model::payload_problem`, `validate::event_content`): a `message` is `{text, images?}`, and its text may be empty only when it has pictures (pictures-only replies, on an item and in General). A `decide` is `{optionId}` or `{text, images?}`: a decision needs words, so pictures alone are refused. `images` is a non-empty array of names. `actions::live_pictures` then checks each is still on the hub (a regular file, not expired), or 400 on `payload.images` "picture N of M is no longer on the hub; attach it again", with nothing saved; then `mark_sent`. The message keeps its names in `messages.images`. A decision's pictures (design session, 2026-12-04): the user's "Decided: <text>" message carries the same names in `messages.images`, so the thread shows them as any reply's, and they stay there after a reopen or a return with a new ask; while the decision is current the card's decision line gives the words, then "· 1 picture" / "· N pictures" (`ItemView.decisionImages`, read from the decide event at the decision's time, only for a decision made by Decide). There is no thumbnail in the card's header (design review: it was cut off there); the pictures are on the "Decided" message. The names are the same in the event and the message, and the files are never copied, so the 7-day sweep and "picture expired" apply once. A reopen adds no line.
- **What Gilfoyle gets**: the channel content of a `message` and a `decide` with text adds `images`, the full paths (`<state>/uploads/<name>`, the state folder made absolute at start), after `text`. `mc inbox read` gives the same. `mc item show` lists each thread message's pictures as `[{path, expired}]` and the card's `decisionImages` the same way; `mc export` keeps names only. The reply context's recent messages mark a message with pictures with `"pictures": true`, a fixed marker, never names or a count; the "Decided" message gets it too. Paths go only in the event itself. The promote line "Earlier ask: … | Decided (…): …" adds " | N pictures".
- **The page, attaching** (`attach` in `page/app.js`): a tray under the reply box, on the card and in General. The paperclip opens a file input that takes PNG, JPEG, GIF and WebP (on the phone it is the photo picker; Safari gives a HEIC photo as JPEG, not verified on a phone here); ⌘V pastes a picture; a drop on the reply box adds it, and a drop anywhere else on the page is caught and does nothing (never a navigation). Before uploading: the type (a hint "Not attached: <name> is not a PNG, JPEG, GIF or WebP picture"), at most 10 MB, not empty, at most 4 in the message. The preview is a `data:` URL read on the device (the CSP's img-src is 'self' and data: only). The upload starts at once: XHR with progress in a tab, `fetch` with an ArrayBuffer in the window (WebKit sends no body for a Blob through the custom scheme). A thumbnail can be removed (not while sending). Reply and Decide wait while one uploads ("Uploading pictures…") and refuse while one failed ("Remove the picture that failed"); a quick answer sends no pictures and leaves them in the tray. The tray is kept with the draft (`pics:<key>` in localStorage, names only), so a reload keeps it; the picture itself is fetched from the hub again.
- **The page, showing**: a message's `images` (well-formed names, at most 4) are fetched once each with the token (`fetchImage`, shared with doc images), decoded and sized (within 240×180, never enlarged) before they are shown, so a thread kept at its newest message stays there. A message older than 7 days by its `at` on this device's clock is "picture expired" without a fetch; a 404 is "picture expired" too; a failed fetch is "picture could not load", tried again when the connection is live again or 5 s later; a picture that does not decode is "picture could not be shown". A message with pictures and no text shows no empty text line. A decision's pictures show under the decision line. A click opens the full size in the docs pane ("Picture from Gilfoyle" or "Your picture", "n of m · sent … · kept 7 days"); Back, Esc and the browser's and phone's back work as for a doc; a click on the picture toggles its pixel size.
- **Links in messages** (`messageLinks`): `https://` with a plain ASCII host (letters, digits, `-` and `.`, no empty label), an optional port and no userinfo, and `codex://`, are links. `http://`, markdown syntax and anything else stay text. The full URL is shown. Trailing punctuation is left out of it and stays as text after it, as GitHub's autolinker does (`trimTail`, hotfix after the deploy: "…/pull/623: the cutover" linked to "…/623:"). It strips `:` `,` `.` `;` `!` `?` `'` `"`, a backtick, `*`, `>` and `]` again and again, and a `)` only when the link has no `(` for it, so `…/wiki/A_(b)` keeps its paren. The same goes for local paths: a `:12` line stays, a bare trailing `:` goes. `/docs/<name>.md` links already end at `.md`. The window has no detection of its own; it checks what the page hands it. Browser check AT (one case per line: the href, the link's text and the text after it) and `mac/check.sh` step 16 (`notes.md:12:`). Built from text nodes, `rel="noopener noreferrer"` and `referrerpolicy="no-referrer"`. `/docs/<name>.md` is matched first (the doc link as before). Item links keep the slice 3 allowlist. In the window a message link goes to `open_link` with `message: true`, which applies this rule (`route::message_link_allowed`), while an item link keeps the allowlist (`link_allowed`, now also refusing a port; a test keeps its list equal to the page's and `src/validate.rs`'s).
- **Local paths** (window only; in a browser tab and on the phone a path is text): `/…` or `~/…`, two parts at least, an optional `:line`. The page calls `open_path`; on failure it flashes "Not opened: <path> · <why>". The window (`mac/src/paths.rs`) resolves the path (no `.` or `..` part, no control characters, at most 4096 bytes), follows symlinks, and decides by what is there, never by what the page says: a folder opens in Finder; a package folder (`Foo.app`) and anything not on a list is shown selected in Finder (`open -R`); a picture or PDF opens in its default app; a text file by a fixed extension list (`TEXT`, source and config included) opens with `open -t`. Always `/usr/bin/open` on an absolute path: nothing is ever run.
- **The Mac window**: `.disable_drag_drop_handler()` so a dropped file reaches the page as an HTML drop (not Tauri's own event). `open_path` and `open_link`'s `message` flag are registered in both the normal and the probe handlers; probe mode logs `open_path <args>` instead of running anything.
- **No secret warning** on pictures (lead's decision): a picture is not scanned.
- Tests:
  - `tests/attach.rs` (11; the eleventh: a "Decided" message's marker in a later reply's context, the paths only in the decide event, a reopen adding no line and leaving the message's pictures): upload on the port, the phone's port and the socket; refusals and the 413, storing nothing; GET with no query and no HEAD; pictures-only messages, General included, and Gilfoyle's paths; the context marker; pictures not on the hub refuse the message and save nothing; a decision with pictures (the card, the thread line, Gilfoyle's paths, `mc item show`, promote's line, words required); a quick answer and a plain decision without; one picture said as one, a bad `images` list refused; only the user's message may be pictures alone.
  - `tests/pictures.rs` (13): `mc say --image`, the store, GET, the sweep, `mark_sent`, `mc item show`'s paths with `expired`, refused `--image` copies left to the sweep, a dangling link, a link and a pipe refused as not a regular file.
  - `tests/common/hub.rs`: raw bodies, and `DATA_ROUTES` gains POST `/uploads` (401 without a token, 421/403 for a wrong Host on both ports).
  - Browser check: PV (14) and AT (19: links, attach by pick, paste and drop, removing, a drop elsewhere, refusals by type and by the hub, at most 4, Reply waiting, the draft across a reload, pictures-only replies, General, the decision's pictures, the full size, the phone layout).
  - `mac/check.sh` step 14 (a picture from Gilfoyle), step 15 (uploads through the scheme, the tray, a pictures-only Reply), step 16 (message links by their rule, path opens logged by probe, a missing file's flash, item links still on the allowlist). Notification counts are now relative to the first page's.
  - `mac`: `paths.rs` (3), `route.rs` (the uploads route, message links, the allowlist kept equal).
- **Departures and open points**:
  1. `POST /uploads` reads for up to 120 s (the other routes' body timeout is shorter); there is no cap on the total size of `uploads/` beyond the 7-day sweep.
  2. The promote line's " | N pictures" (accepted). The count is read from the decide event before the decision is cleared, in the same transaction as the line.
  3. Not verified here: HEIC arriving as JPEG from a real phone, and Tauri passing a native file drop (probe mode cannot drop a file; the page's drop is covered in the browser check). A local path as a link can only be seen in the window, so no headless screenshot shows one.
- **Keys in the reply box** (tdd section 12, slice 6; they replace the slice 2 keys in "⌘⇧↩ is the card's final action" above):
  - **Enter** in a reply box (a card's or General's) sends it, with its pictures: `send`, which does nothing when the box is empty with no pictures, or while a picture uploads or has failed. Enter is held back (no new line) on the wide layout even when nothing is sent. **Shift+Enter** is a new line.
  - On the phone layout (`narrow()`, the page's layout switch, the same one at any width under 760 px) Enter is not handled: a new line, and the button sends.
  - Enter while an input method composes (`isComposing`, or key code 229, which Safari sends for the Enter that ends a composition) is left to it.
  - **⌘/Ctrl+Enter** is `finalShortcut`, from the same places ⌘⇧↩ worked: outside a text field, or in the card's own box. On an open question it decides with the box's words and its pictures. With a blank box it decides nothing and shows the hint, as before, so there is never an empty decision. (The Decide button with a blank box also sends nothing, without the hint.) On any other card it is Done; on General, and typed in Add, search or General's box, nothing. With a doc open it does nothing (`docKey`). ⌘⇧↩ does nothing.
  - **Done with words in the box**, by ⌘Enter or the button, sends the words first as a Reply, then Done. This is the existing rule "Typed text is never lost to a button" (tdd section 7, "The card"), confirmed by the design session: ⌘Enter does exactly what the Done button does. Pictures with no words go the same way, as a pictures-only Reply before Done (browser check AT).
  - The buttons show their keys in a quiet `.kbd` label, hidden on the phone layout and left out of the accessible name: Reply ↩, Decide ⌘↩, Done ⌘↩. Titles: "Reply (↩)", "Decide (⌘↩)", "Done (⌘↩)". The question hint reads "Reply ↩ keeps discussing. Decide ⌘↩ closes it with your words." on the wide layout, without the keys on the phone.
  - Browser check: K (Enter sends; Shift+Enter is a new line; an empty box and composing do nothing; the labels; ⌘⇧↩ does nothing; ⌘Enter is Done, sending the draft first), F (⌘Enter on a question: the hint with a blank box, one decide with the words; Done on a do card; nothing on General, where Enter sends and Shift+Enter is a new line), PF (the phone layout: Enter is a new line, no key labels), AT (Enter waits while a picture uploads; Enter sends a pictures-only reply; ⌘Enter decides with a picture). P, LA and DV now use ⌘Enter where they used ⌘⇧↩.
- **Mutation testing** (hand-made mutants in a scratch copy, deleted after):
  - Rust and the window, 46. 37 killed at first; 4 tests were added for survivors (the singular "1 picture" in both lines, a bad `images` list on a decide, a Gilfoyle message without words), after which 41 were killed. The 5 left are equivalent or untestable here: `decision_images`'s `via` check and its `at = ?2` filter (a decide event always makes the decision it belongs to, so the newest decide event is the same one); the 120 s upload timeout; `read_source`'s inode check after open (it only matters in a race); `paths::resolve`'s `starts_with('/')` (the `is_absolute` check after it refuses the same paths).
  - Page, 13, all against the full browser check. 11 killed. 2 left: `URL_START` taking `http://` is equivalent, since `messageUrlOk` refuses it; the document-level drop guard can't be seen in headless Chrome, where a synthetic drop never navigates.
- **Browser check fix (slice 5's WT block)**: it waited for the Waiting count to be at least 3, then compared it with the store's count, which includes the decided questions (5). A page between two updates failed it. It now waits for the store's count.
- **Mutation testing, the keys and the Decided pictures** (scratch copy, one mutant per lock hold, deleted after): 7 mutants, 6 killed. These were the phone-layout guard, the 229 key code, ⌘⇧↩ taken as ⌘↩, docKey's ⌘Enter, the hidden key labels on the phone, and the Decided message without its pictures. The survivor is Enter calling `send` even when Reply is disabled: `send` refuses the same upload, failed and sending states itself, and only the busy and locked states are left, which the check doesn't reach with a key.

## The queue grouped by level (slice 7)

TDD section 12, slice 7, signed off. Schema v5.

- **Levels.** `urgency.level` gains `eventually`, after `whenever` (`UrgencyLevel::order()`: now 0, today 1, whenever 2, eventually 3). The schema's level lists are frozen per version (`V1_LEVELS`, `V5_LEVELS`): a released migration never changes with the enum.
- **Order.** `store::queue` orders by level, then rank, then id. It is the one query the snapshot, `/state` (the page), the alert code and `mc check` read. Ranks stay dense 1..n over open, doing and deferred items in that order, so a rank is again the item's place in the queue; `store::renumber` refuses an order whose levels go back up, and `mc check` reports one ("a level is out of order").
- **Where an item lands** (`ops::place`; `ops::slot` for a new item, which is inserted at its place so it stays at version 1): a position is the 1-based place in the whole queue (deferred items count), kept inside the item's level: above it, the top of the level; below it, the bottom. No position: the top of the level.
  - `mc item add`: position optional (1 to the end + 1, else exit 2); none: the top of its level. `mc item promote`: position optional again, same rule.
  - Bring to queue, the user's Reopen: the top of the item's level. The user's Add: the top of `whenever`.
  - Gilfoyle's reopen (`mc item close` to open) puts the item back at its old rank, kept inside its level.
  - `mc item update` that changes the level of a queue item moves it to the top of the new level.
  - A deferred item keeps its rank, so it returns to its place inside its level.
- **`mc queue rank`** orders inside each level: the queue is sorted, stably, by level first and then listed items before unlisted ones in list order. A list may name one level's items alone; the others keep their order. Closed ids are skipped as before.
- **The user's level.** Stored in `urgency_by_user` (0 or 1); in JSON `urgency.setBy: "user"` (absent otherwise); in `mc snapshot` the queue entry has `levelSetBy: "user"`; `mc item show` prints the urgency with it. When the user sets the level, Gilfoyle's reason is cleared, and the card shows "set by you" in its place. Gilfoyle setting the urgency (add, update, promote) clears the mark; mc does not refuse it (the skill says not to change back a level the user set). `setBy` is not an input: an urgency with it is refused (exit 2, field `urgency`).
- **Event `rank`** (as built in slice 7; superseded by "Moves by neighbour" below): payload `{position?, level?}`, at least one; `position` an integer of 1 or more, `level` one of the four. Other keys, or neither: 400, field `payload.position`.
  - `level` the item's own (or absent) with a `position`: a move inside the level; the position is kept inside the level, so an older page's `{position}` cannot change a level. Landing where it is: 400 "already at". `level` the item's own and no position: 400, field `payload.level`, "already <level>".
  - `level` another: the hub sets it (version + 1, reason cleared, marked as the user's) and places the item: at the position kept inside the new level (a drop), or with no position at the top of the new level (the menu). One event; no alert, even at `now`.
  - Saved payload: `{position?, level?, levelFrom?, from, to, above, below}`; `levelFrom` only when the level changed. The duplicate check compares `position` and `level`.
  - Channel content gains `level`, `levelFrom` and `change` when the level changed, so it never reads as a plain move (design session's condition): `{"type":"rank","item":"R-4","from":5,"to":3,"above":"D-2","below":"D-3","level":"today","levelFrom":"whenever","change":"the user moved R-4 from whenever to today"}`; meta gains `level` and `level_from`. The id and level names only, never text.
- **Schema v5** rebuilds `items` (SQLite cannot change the level CHECK in place): `eventually` allowed, `ranked` dropped, `urgency_by_user` added (0). Rows keep their rowids. Queue items (open, doing, deferred) are renumbered once into the new order: level first, then the order they had (ranked by rank, then unranked oldest first), so each level keeps its order. Other items keep their rank. No events are written, no alerts raised, versions and `updated_at` unchanged. The content trigger is recreated; foreign keys are checked before commit.
  - Rehearsed on the newest store copy that mc made itself, `backups/pre-v4-20261205T023422313Z.db` (the store as the 20:34 deploy found it, v3; the live store was not opened): `mc check` migrated v3 to v5 and passed; 134 items, 293 events and 524 messages, every column but `ranked` identical (`EXCEPT` both ways empty); the 29 queue items, all `whenever`, kept their order and ranks; no level marked as the user's.
  - Rehearsed again on the lead's 22:52 backup (v4): `mc check` migrated v4 to v5 and passed, twice. 136 items, 318 events and 562 messages before and after; `EXCEPT` both ways empty for items (every column but rank and `ranked`), events and messages; the 54 `alerted_at` values unchanged; per level, now 5, today 37, whenever 94 items; the queue (D-134 today doing, then 29 whenever) in the same order and ranks; no level marked as the user's.
- **The page.**
  - Up next has a header above each level's rows (Now, Today, Whenever, Eventually); a level with no row shown has none (a filter or search can hide one). Doing rows stay in Doing. Place numbers run on across headers (the place in the whole Up next, as before).
  - `eventually` rows are the last group: a dark stripe (`--eventually`, `#717f83`, 3:1 on every row background, as the check asks of every stripe) and a lighter title, like a Later row. Its card label is muted.
  - The card's urgency label, for an item in Doing or Up next (not a focused card), is a button that opens a menu of the four levels (`menuitemradio`, the current one checked), on the Mac and the phone (44 px buttons there). Escape closes it. Choosing another level sends `rank {level}` and moves the item at once to the top of that group.
  - A drag: the drop targets are the rows and the headers. A drop is under one header: just above a header it lands at the bottom of the group above (the line is drawn under that group's last row); just below a header, at the top of that group; above the first header (the very top), first in the top group with its level. A drop under another header sends `{position, level}`; under its own, `{position}`. The position is counted among the other items (`drag.drop`).
  - Alt+↑ / Alt+↓ (and the phone's Move up / Move down): one row; past a header the item takes that group's level, as the last row of the group above or the first of the group below.
  - The order shown at once is the hub's (`applyMove`, `landing`), laid over pushed states until the hub answers; a refusal puts back the ranks and the level. The flash says "Moved D-5 to Today" for a level change.
  - The "unranked" tag and the dot in place of a number are gone.
- **What read `ranked`, and what replaced it:**
  - `store::queue` (ranked first, then unranked oldest first): level order, then rank.
  - `store::renumber(ranked ids)`, which set `ranked` on listed items and appended the unranked: `renumber(order)` over the whole queue, levels checked.
  - `ops::ranked_ids` (add, close, wait, rank, promote, reopen): `ops::queue_ids`, and `ops::place` / `ops::slot` for placement.
  - `ops::add` (position among the ranked, default the end of them): position in the whole queue kept inside the level, default the top of the level.
  - `ops::rank` (listed unranked items became ranked; unlisted unranked stayed last): sort by level, then listed order.
  - Gilfoyle's reopen in `ops::close` (old rank among the ranked, or by age among the unranked): `place(old rank)`.
  - `ops::promote` (position required, among the ranked): optional, `place`.
  - `actions` rank (refused an unranked item, "not ranked yet"): no refusal; `move_in_queue` with an optional level.
  - `actions::reopen` (Bring and Reopen: rank 1, ranked): the top of the level.
  - `actions::add_user_item` (`ranked: false`): the top of `whenever`.
  - `check.rs` (ranked 0 or 1; rank = place in ranked-then-unranked order): `urgency_by_user` 0 or 1; the levels never go back up by rank.
  - `snapshot` queue entries (`unranked: true|false`): `levelSetBy: "user"` when set.
  - `validate` (`ranked` refused on add and update as not content): no longer a field; it is an unknown field (exit 2, field `(body)`).
  - The page: `queueOrder` (ranked first), `canMove` (ranked only), `moveTo`/`applyMove` (over ranked items), the row's "unranked" tag and its dot: level order, every open or doing item moves, the whole queue, no tag, a number.
  - Model: `Item.ranked`; schema v1 and v3 `ranked` columns (unchanged in those released migrations; v5 drops the column).
- The design session confirmed the eight open points as recommended (the menu as a `rank` event; `urgency_by_user`/`setBy`/`levelSetBy`; mc clears the mark when Gilfoyle sets a level; renumber once in the migration; no unranked tag; Alt+arrows across a header with no alert; the stripe and lighter title; an old page's `{position}` kept in the level), with the conditions above: the level change in words for Gilfoyle, and the migration test with doing and deferred items.
- **Departures:**
  - The migration renumbers the ranks of every queue item (the TDD says it renumbers; it does not change versions). An item's rank is its new place, so a Gilfoyle snapshot taken before the deploy has stale ranks; the order inside each level is unchanged.
  - An item at a level the user set can be changed by Gilfoyle; mc clears the mark rather than refusing (the skill carries the rule).
  - The level menu sends a `rank` event with `{level}` rather than a new event type, so the events table needs no rebuild.
  - A position from an older page (`{position}` only) is kept inside the item's level; it never changes the level.
  - The eventually stripe is `#717f83`, lighter than the design's "dark": the darker greys fall under 3:1, which the page's contrast check requires of every stripe. The header names the level, so the colour is not the only sign.
  - The user's Add has no "unranked" or other tag; it shows the user added it by its why ("Added by you", or the note) and by the absent Gilfoyle mark on its card.
- **For the Gilfoyle skill** (the lead's to change): the queue is ordered by level first; an item added without a position lands at the top of its level; `mc item promote` needs no position; use `eventually` for back-burner work; `mc queue rank` orders inside levels, so to put an item above a higher level raise its level; a `rank` event with `levelFrom` means the user set the level (`levelSetBy: "user"` in the snapshot): do not change it back; `now` is the only level that interrupts the user. At the deploy the queue re-sorts by level: read it once and correct any level that puts an item in the wrong place.
- Tests: `tests/levels.rs` (the v4 to v5 migration with unranked items in two levels whose ranks disagree with their age, and a doing and a deferred item between queue items: each level's order is v4's, no events written; eventually never alerts and is the last group; promote with no position; Bring and Reopen at the top of the level, no alert), `tests/rank.rs` (a drop under another header, one event, no alert, `setBy` in show and snapshot; the very top; inside a group, an older page's `{position}`; the menu, a doing item, Gilfoyle clearing the mark and refused `setBy`), `tests/items.rs` (add positions by level for the TDD's two red, one amber, three whenever and two eventually items; rank inside levels, one level alone, a now item first whatever the list), `tests/events.rs` (the user's Add at the top of whenever), `channel` unit tests (content and meta with the level), `schema` (the newest levels are the enum, in queue order). Updated: every test that relied on an add going to the end, or on `ranked`.
- Browser check block LV (23 checks; `MC_CHECK_SHOTS` saves `levels-mac`, `level-menu`, `level-set-by-you`, `phone-levels` and `phone-level-menu`). The check's `run` keeps the old placement for the older blocks: an add with no position is sent with one past the end (the bottom of its level); `runRaw` sends the body as it is. Block M now moves three `eventually` items; R and WT expect the top of the item's level.

## The open card stays open (hotfix 2 after slice 6)

Signed off by the design session after the slice 6 deploy. The user was replying in D-134 when Gilfoyle ran `mc item wait D-134`; the card closed and the next one opened.

- **The rule**: the open card closes or moves on only for this page's own action: Done, Later, Not mine, Decide, Bring to queue, each as before. A change from anywhere else leaves it open in its new state, pinned (`app.focus`, as for a card opened from Waiting, Later or Recently closed). That covers Gilfoyle's wait, promote, close, withdraw, decide or rank change, and the user's own action on another device. It stays until he acts on it or opens something else, and ⌘J/⌘K carry on from its row. No notice line.
- **Where**: the stream's state handler (`live.frame`). The selected card leaving the visible queue used to open the next one. It still does for this page's own saved action (`mine`). Otherwise, when the card is on screen (`paneShown()`, the card screen; on the phone's list nothing is pinned), it is pinned. The queue selection still moves to the next item, for when the pin ends.
- **What is kept**: the card is redrawn with the new state's tag, lines and buttons. The reply box is the same element (`mount` keeps it for the same item), so the focus, the caret, an input method's half-typed character, the draft, the attached pictures, the thread and its scroll are untouched.
- Browser check KO (8 checks). Check 9 now expects a remote close to leave the card open, closed and pinned (it used to expect the next card).

## Hold and drag on the phone

Signed off by the design session. Page only; no hub change.

- **Rows**: the ones the mouse drags: Up next rows that can move (not Doing, Later, Waiting or closed).
- **Touch events, not pointer events**, for a finger: only a non-passive `touchmove` can stop the page scrolling once a row is picked up. They are listened to on the row's button (`touchstart` passive; `touchmove` and `touchend` not), so they keep arriving if a redraw takes the row away during the hold. The mouse drag still uses pointer events and ignores `pointerType: touch`; the two never run at once (`drag.on`), and a finger's drag ignores the pointer events beside it.
- **Pick up**: a press held 400 ms (`HOLD_MS`) with the finger within 10 px (`HOLD_PX`) of where it started. Moving more first cancels the hold and leaves the move to the browser (a scroll). Nothing is prevented before the pick-up, so a swipe scrolls and a tap clicks as before (the card opens).
- **Held**: the row gets `lifted` (z 5, a shadow, an opaque `--sub` background, `translateY(..) scale(1.03)` following the finger and the list's scroll). `navigator.vibrate(15)` where it exists (the phone is a Pixel: Android Chrome buzzes). The list is not redrawn (as for the mouse). `touchmove` is prevented, so the page does not scroll under the finger.
- **The gap** (design session, in place of the Mac's line on touch): the held row's slot closes (a negative bottom margin of one row's height, the list padded by the same so it keeps its height), and the rows from the slot on are moved down one row's height (`translateY`), with a 120 ms transition (none under `prefers-reduced-motion`). The slot is chosen from where the rows sit without the gap (`slidBy` takes off the slide as far as it has gone, so a row mid-slide is not counted twice), and the drop is that slot: the item lands where the gap is. Above the top header the gap opens under it (the drop is the same). The held row's stripe takes the level of the gap's group (`drag.levelAt`) before the drop. Auto-scroll re-aims each frame, so the gap keeps up with the finger.
- **No selection or system menu**: movable rows are `user-select: none` and `-webkit-touch-callout: none` at every width; a `contextmenu` during a finger's hold is prevented.
- **Auto-scroll**: each frame while held, if the finger is within 60 px (`EDGE_PX`) of the top or bottom of the list's visible part, the scroller moves up to 18 px per frame (`EDGE_SPEED`), in proportion to how close it is to the edge. The visible part is the list clipped by its scroller (the page on the phone, `scrollerOf`) and, at the top, the sticky General row. It scrolls only toward rows out of sight, so it stops once the list's top or bottom is in view.
- **Drop**: `drag.drop(slot)` and `moveTo`, as with the mouse: one `rank` event, `{position, level}` when it lands under another header, no alert, the same flash. `touchend` is prevented and the next tap on a row is ignored for 400 ms, so the release opens no card.
- **Cancel**: `touchcancel`, or a release outside the `#upnext` box, puts the row back (the list is redrawn) and sends nothing.
- **Not shown by the emulation**: how the hold, the lift and the auto-scroll feel on the phone itself. iOS and Android decide when a gesture becomes a scroll; a `touchmove` that comes after the browser has begun scrolling is not cancelable, and then the list would scroll under a held row. The 10 px slop should keep that from happening (the browser does not start a scroll before the finger moves), but only the phone can show it.

## The phone card's title follows the fold

Signed off by the design session. Page only.

- **The rule**: at 760 px or less the card's title shows whole while the details show (how an open item's card opens) and 2 lines when folded (a tap on the title or the chevron, the reply box taking focus, a closed item). No new gesture. The Mac never clamps it; list rows stay one line with an ellipsis.
- **Where it goes** (`fold.placeTitle`, from `fold.apply`): open on the phone, the title row (and what follows it in the head, the alert strip) moves into a `.card-lead` at the top of the details, so a long title scrolls with them under the head row and the details' cap (45% of the visible viewport less the head, `--card-top-h`) holds the two together: the reply box and its buttons keep their place with the keyboard up. Folded, it goes back into the head. The rule under the title moves with it (`.card.title-down`, `.card-lead`), so a title of 2 lines or fewer sits in the same place both ways. Moving the chevron keeps its focus; a redraw keeps it focused wherever it is.
- On a wide window it never moves: the head holds the title and the cap follows the head's height, as before.

## The second copy: the settings file (signed off with amendments, 2026-12-05)

Design: `tdd-second-copy.md`. One `mc`, page and window app for any copy; what differed between copies moves to a settings file.

- **The file**: `~/.config/mission-control/config.toml` (TOML, `toml` 0.9, `deny_unknown_fields`), or the file `MC_CONFIG` names (`none`: no file; every test sets `MC_CONFIG=none` or a scratch file, so a developer's own file is never read). Read once at start by `mc` (every command but `--help`), the hub and the window app (`mac/src/settings.rs`, the fields it uses). A mistake stops `mc` and the hub with `<file>:<line>: <what>`. `src/config.rs` (`Settings::load_with`, given `mc`'s environment), `mc config` prints every value and its source.
- **Fields** (all optional): `agent_name` ("Chief of Staff"), `app_name` ("Mission Control"), both 1-40 characters with no control characters; `face` (square PNG >= 32), `icon` (square PNG >= 512; default the face if it is >= 512, else the built-in mark), `icon_maskable` (square PNG >= 512; without it a configured icon has no maskable manifest entry); `accent` (`#rrggbb`, default `#3ee08f`); `state_dir`; `session` ("chief-of-staff"); `port` (8740); `phone_port` (8741); `phone_host` and `tailscale_login` (both or neither); `link_hosts` (today's five, at most 32).
- **Precedence**: flag > env > file > default. Only six fields have an environment variable: `MC_STATE_DIR`, `MC_PORT`, `MC_PHONE_PORT`, `MC_PHONE_HOST`, `MC_TAILSCALE_LOGIN`, `MC_SESSION` (it replaces `MC_GILFOYLE_SESSION`, which is no longer read).
- **The accent**: one formula for every accent, the default included: the tint is the accent at 17% over `--bg` (`#11382e` for the default; `app.css` holds it, and a test keeps app.css's palette equal to the Rust constants), `--on-accent` is `--bg` or `--ink`, whichever contrasts more. An accent is refused, with the measured contrast, unless it is 4.5:1 on `--bg`, `--card`, `--sub` and its tint, `--on-accent` is 4.5:1 on it, and `--ink`, `--body`, `--muted` and the kind colours are 4.5:1 on the tint. `--kind-review` and its tint stay fixed. The hub serves `/theme.css` (after app.css) with `--accent`, `--accent-tint`, `--on-accent`, `--focus`.
- **The page shell** (`src/hub/page.rs`, `Shell`, built once at start): index.html and forbidden.html with `{{app_name}}`/`{{agent_name}}` filled in (HTML-escaped) and `<meta name="mc-agent-name|mc-app-name|mc-link-hosts">`, which app.js reads; the manifest under `app_name` with the configured icons; `/img/avatar` (the face, or the built-in mark as SVG in the accent; also the favicon), `/img/empty` (the icon, or the mark), `/img/icon-192.png`, `/img/icon-512.png`, `/img/icon-maskable-512.png` (the configured icon, else the mark PNGs). `page::PATHS` lists the tokenless shell files; the window's `route::FILES` is `/` and those (a test keeps them equal). `/icon.svg` and the `g-*` images are gone; Gilfoyle's pictures are in `examples/gilfoyle/`. The built-in mark is `page/img/mark.svg` (fixed colours) and `mark-maskable.svg`; `scripts/render-marks.sh` renders the committed PNGs (`page/img/mark-*.png`, `mac/icons/mark-icon.png`, `mac/icons/mark-tray.png`) with headless Chrome.
- **The stored name**: schema v6 rebuilds `items` and `messages` with `added_by`/`sender` `gilfoyle` → `chief-of-staff`, keeping every rowid and `content_rev` and writing no event, and renames the setting `gilfoyle_state` → `agent_state`. Import refuses `addedBy: "gilfoyle"` (no alias). The released migrations use frozen value lists (`schema::V1_ADDED_BY` etc.). JSON: `agent` for `gilfoyle` in state views and `mc status`, `agentAts` for `gilfoyleAts`, `from-agent` for the page's class. "Agent" is the word for the program (keys, settings, help); `chief-of-staff` is only the stored role value and the default name/session.
- **Link hosts**: the hub and `mc` (`validate::check_url`, handed the settings' list on each call: there is no process-wide copy), the page (meta tag) and the window (`route::link_allowed`) take the settings' list; none has its own copy.
- **The window app**: reads the settings file for the store (that is how it finds the hub from the Dock), its title and menu (`app_name`), its menu-bar icon (`face`, else `mac/icons/mark-tray.png`) and the link hosts; a mistake in a field it uses is shown in the window. `mac/build.sh` takes the bundle's name and Dock icon from `mc config` (`--name`/`--icon` override). The window crate gains `toml`.
- **Install**: `docs/install.md`, `examples/config.toml` (every field and default), `examples/gilfoyle/config.toml` (the work copy's), `packaging/agent/` (the launcher, channel config and session settings templates).
- **Deploy on the work Mac** (the lead's): bootout the hub; write the settings file and drop `MC_STATE_DIR`/`MC_PORT` from the plist; install `mc`; `mc check` (migrates to v6 with a backup); `mc config` and `mc status`; start the hub; the page says Gilfoyle and the startup ping is closed; build the window app.

## Focus and ⌘Z undo

Both parts signed off by the design session. Part A, the focus, is page only; part B, ⌘Z and ⇧⌘Z, is the page and the hub (no schema change, no skill change). Both are the Mac page and window; the phone layout is unchanged.

### The reply box takes the focus (part A)

The problem it fixes: After ⌘G the user typed, but the letters acted as page keys (N moved the card), and Space pressed the button clicked last (Done).

- **Opening** a card or General puts the cursor in its reply box: a row click (Up next, Doing, Later, Waiting, Recently closed, search results), ⌘J/⌘K, ⌘G, the General row, a banner's Open, the window's notification. `openCard` and `showScreen` end with `landFocus(true)`, which uses the quiet focus (`focusComposer`), so the card does not fold for it.
- **No box to type in** (no card): nothing has the focus. Whatever had it lets go, a clicked row included. A closed card's box takes the cursor like any other (slice 12; it used to be left unfocused). ⌘↩ there still does nothing: a closed card offers no Done.
- **The fold.** The card folds when the user goes to type. The page's own focus is quiet, so a box it focused folds the card at the first `input` or `pointerdown` in it (`quietFocus` on the textarea, cleared on blur); a focus the user gives folds it as before. On the phone the page's focus never folds.
- **After a click.** A button clicked with the pointer never keeps the focus: a capture listener on the document runs `landFocus(false)` once the button's own handler has run, and `clicking.now` tells `act()` the action came from a click, so the focus lands again when it finishes, on the card the action ends on (the next card after Done or Later). A button pressed from the keyboard (click `detail` 0) keeps its focus, so Enter on the fold chevron still folds and stays there.
- **Something open keeps it**: Later's choices, a menu, the level menu, Add, the status sheet, a doc, pairing (`somethingOpen`). A click that opens one of these makes the clicked button let go; the open thing keeps the focus until it closes. Esc closing it (Later's choices now included) or clearing search puts the cursor in the box.
- **Only the user's own open, click or action moves it.** A pushed update or a redraw never calls `landFocus`, so it can't pull the focus out of search or Add. After a click or an action, a text field the user is in (search, Add) keeps the focus; only an open takes it from there.
- **The keys**: no key without ⌘ is a page key; every shortcut uses ⌘. D, N, G and C are gone from `onKey` and `docKey`, and so are `/` (search) and `+` or `=` (Add), so a typed letter or sign is only ever text. Search is ⌘F; Add is the + button. What stays: ⌘↩, ⌘J/⌘K, ⌘G, ⌘F, ⌘R (window), ⌘N (window), Alt+↑/↓, Esc (closes things; Back in a doc), and Enter and Shift+Enter in the reply box. Titles: Done "Done (⌘↩)", the General row "General (⌘G)", search "Search (⌘F, Esc clears)", the + button "Add my own item" ("Add my own item (⌘N)" in the window), Up next's title names no key.
- **⌘N** (the window only, `location.protocol === 'mc:'` as for ⌘R; in a browser ⌘N stays the browser's): opens Add with the cursor in its title, from anywhere, a reply box included, whose draft stays. With Add open it puts the cursor back in the title. In a doc it does nothing (`docKey`). Add closing, by Esc or by adding, puts the cursor back in the open card's reply box (`landFocus(true)`).
- **Drafts** stay per item (`draft:<key>`), so text survives a move to another card and back.
- Browser check FO: the box after a row click (a script's and a person's), ⌘J, ⌘K and ⌘G; with no field focused, D, N, G, C, `/`, `+` and `=` do nothing; typed after ⌘J they are text and send nothing; a draft survives ⌘K and ⌘J back; opening from search takes the cursor from the search field; Esc in search, and Esc closing Add, put it back in the box; a push leaves it in search, and in Add; Later's button lets go while its choices are open; after a clicked choice the next card's box has it and Space presses nothing; a closed card opened with the pointer from Recently closed puts the cursor in its box, again after a Reply there, and ⌘↩ on it sends nothing (CF, slice 12). mac/check.sh case 18: ⌘N from the reply box opens Add with the cursor in its title and the draft kept, again with Add open, then Esc and adding put the cursor back in the box, and in a doc it does nothing. PF desktop: with the box focused by the row click, the first keystroke folds the card, and on another card the first press in the box does. K's Done is now a pointer click, with the next card's box focused after it; U opens General with ⌘G.

### ⌘Z undo and ⇧⌘Z redo (part B)

- **The stack** (`undo` in app.js): every action this window sent and the hub saved (Done, Not mine, Decide, Later, Start, Put back, Bring to queue, a sent message, Add, Reopen), in memory, newest last. Moves are not in it at all, neither undone nor named stops: drags, Alt+↑/↓ and level changes are not recorded (and don't clear the redo stack), so ⌘Z passes over them to the newest state action. A resend after a reload and an undo's own steps are not recorded. A reload clears it. No size cap.
- **⌘Z** takes the newest entry, wherever the focus is (a reply box, search, Add's title): the page calls `preventDefault`, so ⌘Z is never the browser's text undo, and text in a box stays as it is. Not on the phone layout (`narrow()`), where the key stays the system's.
  - **In the window** the keys belong to the menu bar. The window has Tauri's default macOS menu (app menu, File, Edit, View, Window); its Edit menu's predefined Undo and Redo would send the system's text undo. `mac/src/menu.rs` replaces them with the window's own Undo (⌘Z) and Redo (⇧⌘Z), in the same places, always enabled, with plain titles. Chosen by key or by click, each runs a fixed script, `window.mcUndo && window.mcUndo()` or `mcRedo`; nothing from the page or the store goes into it. The page sets `mcUndo` and `mcRedo` under `mc:` to `undoKey`, the function the keydown calls in a browser, so the rules are the same on both paths. Under `mc:` the keydown returns at once for ⌘Z and ⇧⌘Z, without `preventDefault`, so WebKit passes the key on to the menu and nothing runs twice. Cut, Copy, Paste, Select All and the rest of the menu stay predefined (⌘H, ⌘Q, ⌘W, ⌘M as before), and no item takes a page key (⌘J, ⌘K, ⌘G, ⌘F, ⌘R, ⌘N, ⌘↩). mac/check.sh case 19: the menu as probe mode lists it, Undo chosen (the probe's `menu` file calls the menu event's own handler) runs mcUndo once and undoes a Done, Redo does it again, and a ⌘Z keydown alone runs nothing and is not prevented. Not checked: a real ⌘Z press reaching the menu (probe mode has no key input); try it at deploy.
  - **Undoable**: undone, its card opens, and the flash says what happened, e.g. "Undid Done on D-12". The entry leaves the stack and goes on the redo stack.
  - **Named stops** (a sent message, Add, Reopen, Bring to queue): the flash says "A sent message can't be undone" (or "Add …", "Reopen …", "Bring to queue …"), nothing is sent, and the entry is dropped, so the next ⌘Z goes on to the one before. Never skipped silently.
  - **Refused by the hub** (409 `changed`): "D-12 changed since; not undone", and the entry is dropped.
- **The inverses.** Only the first event of each sequence carries `payload.undoes: <event id of the action>`; the follow-ups are ordinary actions with the contentRev the page has.
  - Done or Not mine on an item that was in Up next: reopen, then a rank back to its old place (`rank` before the action) and level.
  - Done or Not mine on a waiting item: reopen only, "reopened (was waiting)". On a deferred item the same with "(was later)", though a deferred card offers only Put back, so the page never sends one.
  - Done or Not mine on a doing item: reopen, then start.
  - Decide: reopen, then a rank back. "Reopened Q-7. Your decision had already been sent." The box stays empty.
  - Later → putback. Start → putback. Put back from doing → start; from deferred → later with the same until.
  - A refused follow-up: the flash says where the item ended up, e.g. "…, but it is in Up next, not back in Doing" or "…, but it is at the top of Today, not back in its place".
- **⇧⌘Z** sends again what the last ⌘Z undid, as a new ordinary action: no `undoes`, the ordinary seenVersion check with the contentRev the page has from /state. Decide goes with its original text or option. Its card opens and the flash says "Redid Done on D-12". The redone action goes on the undo stack. Several ⌘Z are redone in reverse order. Any new action from the window but a redo clears the redo stack, and so does a reload. A refusal is named ("Not redone: …") and the entry dropped. With nothing to redo, nothing happens. An undo that only partly restored (a waiting item reopened) is redone the same way, on the item as it is now.
- **The hub** (`actions::apply_event`, `undo_of`). `payload.undoes` is optional on reopen, putback, start and later, and a 400 (field `payload`) on any other type, a rank included. With it:
  - The named event must exist, be a user action (it has a device; never a hub ping), be on the same item, and this event must be its inverse: reopen for done, drop or decide; putback for later or start; start or later for putback. Anything else is a 400 on `payload`: the hub never takes the page's word for the pair.
  - A state action is checked against the state, not seenVersion: the item is still in the state that event left it in, and `state_event` still names it. Otherwise 409 `changed`, reason "<id> changed since; not undone". So it goes through after a receipt, a `verifiedAt` update or new wording bumped contentRev, and is refused after any later state change.
  - The undo event keeps `undoes` in its stored payload. The delivered content names its keys (`channel::content_fields`), so the agent sees an ordinary reopen, putback, start or later. `payload_problem` (and `mc check`) accept `undoes` on those four types. A rank event's payload is as before.
  - Moves came out of undo after a first build (design ruling): that build stored `levelTo` on each rank and undid a move with a rank naming it. Both are gone; no store has such events.
- Tests: `tests/undo.rs` (each undoable action goes through after the agent's receipt or event close, a `verifiedAt` update and new wording, with a stale seenVersion; each is refused as changed after a later state change; a mismatched pair, an event on another item, a ping, an unknown id and `undoes` on Done or on a rank are 400; the delivered reopen, putback, start and later are as without `undoes`; without `undoes` nothing changes). Browser check UN: one case per page rule above.

## Decide without words

Part C of focus-undo, signed off by the design session. Decide no longer needs text.

- **The page.** Decide on a blank box (the button, or ⌘↩ on a question, which no longer shows "Type your decision first": `decideHint` is gone) sends a decide with no text and no option, with the box's pictures if it has any (`{}` or `{images}`). With words it is as before; quick answers (options) are unchanged; Reply never closes a question; the label stays "Decide".
- **The hub.** `payload_problem` takes a decide with an option, with words (and pictures), or with neither (pictures alone included). Text, when sent, is still not empty. The item goes to decided as before, with the decision stored as `{text: "", via: "decide"}`: the schema's CHECKs need a non-NULL `decision_text`, and an empty string fits them, so no schema change. The thread's marker is "Decided" with no words (else "Decided: <words>"). `mc item promote` on such a decision writes "Decided (decide) with no words" in the earlier-ask line.
- **The agent.** The delivered content of an empty decide is `{"type":"decide","item":"Q-7"}`, with `"images":[…]` (full paths) when it carried pictures. The skill's Decisions rule says: a decide with no text and no option means the user's latest messages in the thread are the decision; if they do not settle it, return the same item with the ask (`mc item promote`); never guess.
- **Where the words are shown** (`decisionLine`, on the card, which is the only place the page shows a decision's words: a decided question opened from Waiting, a closed one from Recently closed): with no words, the user's last message in the item's thread (not a "Decided" marker) in their place, or just "Decided" when there is none.
- **Undo**: an empty Decide is undone like any other (reopen, a rank back, "Reopened Q-7. Your decision had already been sent."); ⇧⌘Z sends it again with no words.
- Tests: `tests/events.rs` (an empty decide is stored, its marker and its delivered content), the model's payload unit test. Browser check F (⌘↩ on an empty box decides, one decide with `{}`) and DW (the decided card from Waiting, the closed card and the thread's marker; "Decided" alone with no message).

## 24-hour clock times

Signed off by the design session. `when()` in app.js, the only place the page formats a clock time (thread messages, Later, Deadline, Check, waiting since, shared docs and pictures, the verified tooltip), passes `hourCycle: 'h23'`, so every time shows as 24-hour (14:05, 00:07) whatever the locale. No setting. The Later choices' labels were already "09:00"; the hub and the Mac app format no clock times. Browser check TF: in an en-US locale and New York's time zone, a deadline at 14:05 and one at 00:07.

## Code blocks

Signed off by the design session and approved. Messages are page only: the stored text, the events and what the agent is sent are unchanged.

- **Messages** (`messageParts`, `messageBody` in app.js), in an item's thread and General, the user's and the agent's alike:
  - A line of ``` (up to three spaces before it; a language after it; no other backtick on the line) opens a code block, and a line of ``` alone closes it. With no closing line the block runs to the end of the message. The fence lines are not shown.
  - A language is the info's first word, lower-cased, looked up with `hljs.getLanguage`, so hljs's aliases work (ts, js, sh, yml, py). Known: highlighted with `hljs.highlight(text, {language, ignoreIllegals: true})`. None or unknown: plain monospace. Never auto-detected.
  - Outside blocks, a pair of single backticks on one line is inline code (`code.inline-code`), not highlighted; a lone backtick stays as typed. Inside code nothing is a link; the rest is `linkedText` as before. No other markdown.
  - Everything is built with DOM calls and text nodes. The one `innerHTML` is hljs's output, set on the `<code>`, from text the page passed it (`fillCode`); tests/hub.rs allows exactly that one.
  - `.msg-text` is now a `div` holding `span.msg-words` and `pre.code-block`.
  - A row's preview (`messagePreview`, the General row): the words outside blocks, never a fence line; a message that is only code previews as its first non-empty code line.
- **Docs**: `docs::render_doc` writes `class="language-<name>"` on a fenced block's `<code>` only, the name from `docs::code_language` (the info's first word, lower-cased, 1 to 32 of `[a-z0-9_+#-]`); anything else, an indented block and an HTML block get plain `<pre><code>`. `ALLOWED_TAGS` has `class` on `code`. The page's copier keeps only that class, on a `code` inside a `pre`, with the same pattern, and highlights it when hljs knows the language.
- **Library**: highlight.js (see Crates, vendored), served as `/hl.js` (`hub::page::HL_JS`, in `PATHS` and the window's `route::FILES`) and loaded by index.html with `defer` before app.js. The CSP is unchanged: hljs writes classes, not styles.
- **Style** (app.css): one rule for docs and messages. Inline code: the docs' style (sub-surface, ink, 4px radius, 0.9em). Blocks: `white-space: pre`, sideways scroll, never wrapping, on the Mac and the phone. The background is `--code-bg`: `--sub` in docs, `--bg` inside a message bubble, because the agent's bubble is `--sub` itself (raised with the orchestrator). Token colours are our own (`--tok-*`: comment, string, keyword, number, title, diff addition and deletion; no hljs theme), each at least 4.5:1 on both code backgrounds, and none is the red, the amber or the question blue. The page is dark only.
- **Agent skill**: "Showing things" says code, commands and output go in a fenced block with its language.
- Tests: tests/docs.rs (the class for a fenced block, aliases kept as written, bad names and HTML blocks plain), hub::page (the vendored file's SHA-256), route.rs (FILES is PATHS), tests/hub.rs (the one innerHTML). Browser check CB, including each token colour on both `--sub` and `--bg`, and code's background differing from the bubble's in both bubbles under two accents. No token style depends on the `hljs` class: the page never adds it, and the rules use only the `hljs-*` span classes.

## CI

`.github/workflows/check.yml`, on a pull request and on a push to main. It reads the repo only (`contents: read`), uses no secrets and never `pull_request_target`. Its only action is `actions/checkout`, pinned by commit. Rust is the version in `.mise.toml`, installed with rustup.

- **hub** (macos-latest): `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
- **browser check** (macos-latest): `cargo build`, then `scripts/browser-check/check.mjs` with the runner's Node (22 or later), Chrome and sqlite3. Not Ubuntu: there the hub builds and runs unchanged, but two cases fail on Linux Chrome's layout (its fonts set the text differently: the phone card's details fit at full height, so they cannot be scrolled before the keyboard comes up; and a drag in Up next does not land).
- **mac window** (macos-latest): the mac crate's fmt, clippy and build, then `mac/check.sh`.

The logs are public: tests and checks print only their scratch data.

The deploy gate is CI green on the exact commit being deployed. The deployed binary is still built locally, and migration rehearsals stay local.

## Moves by neighbour

Signed off by the design session. The page's numbers could be stale: the hub renumbers the queue when an item closes, and the page does not, so a move sent as a `position` straight after a Done could land in the wrong place or be refused ("already at"), and the page then put back an equally stale order. A move now names its neighbour, and the hub judges it as the queue stands when the move arrives.

- **Payload** (`actions::read_event`): `{before: <id>}` (directly above) or `{after: <id>}` (directly below), with an optional `level`; or `{level}` alone (the card's level menu: the top of that level).
  - 400, field `payload`: both before and after; the neighbour is the item itself; none of before, after or level; another key; an id or level that is not one.
  - 400, field `payload.position`, "This page is older than the app. Reload it.": any `position`, with or without the rest.
- **Judging** (`actions::move_in_queue`), after the seenVersion check, which runs first (a stale card is refused even when the move would be a no-op):
  - The neighbour must be open or doing now (a due deferral counts as open). Not: 409 `changed`, "<id> is no longer in the queue", item as stored.
  - It must be in the level the item ends in (its own, or the given one). Not: 409 `changed`, "<id> is no longer in <Level>" (the level as the page names it, "Today"). The item never takes the neighbour's level.
  - No-op: the item is already directly above `before` / below `after` among the open and doing items (the page's rows; a hidden not-due deferral between them does not count, a reading the lead accepted), or `{level}` is its level. 200 `{unchanged: true, item, state}`: no event saved, nothing sent to the agent. The same event id again is judged again, so again a no-op.
  - Otherwise the item is inserted directly above or below the neighbour in the whole queue order (`ops::place_next_to`; deferred items keep their places), or for `{level}` at the top of the level (`ops::place`), and the queue is renumbered.
- **Saved payload** `{before?|after?, level?, levelFrom?, from, to, above, below}`: before/after and level as asked; from, to, above and below the result, as before. The duplicate check compares before, after and level. The content delivered to the agent is unchanged (from, to, above, below and the level fields; never before/after), and so is the adapter.
- **Old events.** Stored rank events keep their `position`; there is no migration. `model::payload_problem` accepts both forms (one of position, before or after, or level alone), so `mc check` and `mc export` pass them.
- **The answer carries the order** (design session's ruling). Every move's answer (saved, unchanged, and the 409s) has `state`, the `/state` view read in the same transaction after the move.
- **`seq`.** Every `/state` body (the stream's frames, `GET /state`, a move's answer) starts with `seq`, from one counter in the hub (`Hub::next_seq`, started at the time in microseconds so it rises across restarts). The poller and `GET /state` take it just before they read; a move's answer just after its write commits. So a body with a higher seq never shows the store older than one with a lower. The poller compares bodies without their seq, so an unchanged view is still not sent again, with one exception: after a move's answer (`Hub::answered`, the highest seq an answer carried) it sends the view again until it has sent one newer than the answer. A frame read before the answer but showing a later change would otherwise be dropped by the page and never sent again, its body being the poller's last.
- **The page** (`page/app.js`):
  - A drop (`drag.drop`) names the group's row just below the slot as `before`; only at the end of a group the row just above it as `after`; a group with no other row, `{level}`. This holds whatever a filter hides or a Doing item ranks between the rows shown. A drop where the row already is (as shown) sends nothing.
  - Alt+↑ / Alt+↓ (`stepMove`, and the phone's Move up / Move down): inside a group, before the row above / after the row below; past a header, after the row above / before the row below, with that group's level.
  - The level menu sends `{level}`.
  - `app.moving` is the user's one move on its way, `{id, before|after, level}`, laid over each state until the answer. The busy guard is unchanged: a move waits for any action on its way, a move included (design session's ruling; whether moves may overlap is the user's own question).
  - Each new state, a stream frame or a move's answer, goes through `takeState`, the frame path. The page never goes back in time: a body whose `seq` is lower than the one shown (an answer that arrives after a newer frame) is dropped.
  - A refusal drops the optimistic change and takes the 409's state; no separate fetch. Only an answer with no state (a rejected body, or none) makes the page `GET /state`. A refusal naming the neighbour shows the hub's reason: "Not moved: D-40 is no longer in Today."
  - The flash "Moved D-12 to …" takes the place from the answer: the level's name when the level changed, else the saved `to`. A no-op answer shows nothing (no "Not saved").
  - ⌘Z after Done, Not mine or Decide: `undo.snapshot` records the rows directly above and below the item in its group (open and doing items). After the reopen the page sends `before: <was below>`, and if that is refused `after: <was above>`; both refused, the item stays at the top of its level and the note says so. `undoes` is still refused on a move.
- **Out of scope**, unchanged: the agent's `position` on `mc item add` and `mc item promote` (still a number, kept inside the level), and `mc queue rank` (an ordered list of ids).
- Tests: `tests/rank.rs` (the neighbour forms, end of group, empty level, the deferred and due-deferral cases, a closed neighbour, a neighbour whose level the agent changed, one in another level, no-ops with the same id twice, the same id for a saved move, every refusal, the reload wording, an old stored `position` event through `mc check` and `mc export`); `tests/channel.rs` and `tests/undo.rs` send the new form. Browser check: UN names the row below on the rank back; M, LV and PD expect neighbours; the new block NB covers a drag, Alt+↑/↓ inside a group and past a header and the level menu straight after a Done, Done then ⌘Z at once, a drag with a kind filter on, a drag with a Doing item ranked between, and two quick moves.

## Tests run `mc` in-process

Signed off by the design session (test speed, part B). Each program launch costs about 270 ms on the work Mac, so the integration tests call the CLI as a library.

- `mc::cli::run(args, &Env, stdin) -> Outcome {code, stdout, stderr}` is `run_with` with the output collected. `run_with(args, &Env, stdin, stdout, stderr) -> code` reads nothing of the process: `Env` holds the environment, the working folder (for `stateDir` and the other paths made absolute) and the user's zone. `main.rs` only fills `Env` from the process (the zone is read there, while it has one thread), hands it the real streams and exits with the code. One path for both, so the exit codes and the output are the same.
- The settings are per run: the link hosts reach validation, `mc check`, the hub's integrity check and the doc renderer as an argument (the hub keeps the list from its `Config`). There is no `config::install`.
- `mc serve` writes its `listening` line to the stream it is given. `mc channel` (the adapter) talks MCP on the process's own stdin and stdout; its timings (`MC_ADAPTER_*_MS`) and the hub's status command (`MC_AGENT_STATUS_CMD`) come from `Env`.
- Tests use `common::mc` / `mc_in` (in-process, `MC_CONFIG=none`, the store at the TempDir, the zone UTC). The real binary stays (`mc_bin`, `mc_bin_in` and a few local helpers) for: `mc serve` and `mc channel`; `mc` writing and reading while a hub or another writer holds the store; a settings-file mistake with its file and line, and the flag/env/file/default order; every exit code (`tests/cli.rs`); stdout as one JSON object with the QR on stderr (`mc pair --phone`); and the zone read from `TZ` (`tests/waiting.rs`).

## Tests do not wait for time to pass

Signed off by the design session (test speed, part C).

- A test that checks something does not happen waits for passes of the loop that would do it, not for seconds. The hub counts them in `hub::Passes` (`Config::passes`): the delivery, poll, status, deferral and purge loops, the adapter watcher's checks, adapter connections opened and setups ended, TCP connections accepted, served and closed, requests the guard let in, and store writes begun. Nothing in the hub reads them. `TestHub::after_passes(loop, n)` waits for `n` (at least 2) more passes; `TestHub::reach` waits for a count.
- A wait for something that must happen ends as soon as it does; its bound (`PATIENT`, 60 s) only matters on failure.
- Time the hub judges by (quiet periods, re-sends, expiry) moves with `TestHub::advance`, not by sleeping. The test hubs' delivery tick is 50 ms (`Config::delivery_tick`; `None`, the production tick, in the burst test, which checks it).
- Still real time: SQLite's busy wait in the store's lock tests, the 5 ms pauses that give two writes different timestamps, and the hub, adapter and watcher processes the tests start.

Part B changed how `mc` starts: `cli::run` / `run_with`, the settings and link hosts per call, the zone read in `main`. So `main` differs from the deployed binary until the next deploy. At that deploy, `mc serve`, `mc channel` and the launchd start are checked live: it is the first real run of the new start.

## Slice 12: the Unread filter, the message sound, the busy note

Planned and signed off by the design session and the user.

### The Unread filter (page only)

- **The chip.** A fifth filter chip, Unread, after To do. Its badge is the number of threads with messages from the agent this device has not seen (`unreadThreads()`: every thread in `state.threads`, General included, old closed items included), shown above 0 only.
- **The title** now sums the messages of the same threads, so it counts an old closed item that has no row. The old rule (only threads with a row, `rowKeys`) is gone from the title; `rowKeys` stays only for the once-per-device `seen:rows` marking, which is unchanged. There is no second one-time marking.
- **Under Unread** (`listed(it)`: search matches, and the item's thread is unread or it is `app.unreadHold`): the queue, Later, Waiting (opened when it has rows) and Recently closed all list only those rows; an empty section hides, title and all. Recently closed is not capped at 5 and has no "Show all". General stays pinned on top.
- **Old closed items.** A thread whose item is not in `/state` (closed before Recently closed's week) is fetched with `GET /items/:id?limit=1` into `app.extra` when the filter turns on and on each new state while it is on, only if unread, not already there and not in flight (`unreadMissing`). A 404 (the hub no longer has the item) marks the thread seen at its newest message from the agent. The chip never waits for these.
- **The hold.** The open card's row stays listed while it is read (`app.unreadHold`, set by `openCard` and by `markShown` before it marks the thread seen, so marking it does not move the list under the reader). It is cleared when another card opens, the filter changes, or the phone goes back to the list.
- **The next card.** After a closing action under Unread (Done, Later, Not mine, Decide), the next card is the one after it in the rows shown before the action (`shownRows`, kept in `app.inflight.rows`), opened pinned if it is not in the queue (`unreadMoveOn`). With no row after it, the path the other filters take (`nextAfter`, as under Questions).
- ⌘J/⌘K follow the rows shown, as always. No new key. The phone has the chip too.

### The message sound

- **The page** (`sound`, after each new `/state` in `takeState`): a message from the agent newer than any the page has had sounds once, unless it is in the thread on screen in the focused window. At most one sound per 5 s, counted from the first. The newest time is kept in memory only: a reload starts silent (its first state sets it); a reconnect keeps it, so the first state after the gap sounds once for what came meanwhile. The user's own messages never sound (they are not in `agentAts`). Only in the window (`inWindow()`): it calls the window's `play_sound`.
- **The window** (`mac/src/sound.rs`): `play_sound` does nothing when the switch is off. With `message_sound` in the settings file it runs `/usr/bin/afplay <file>` (spawned, reaped on its own thread); otherwise `NSBeep()` on the main thread. afplay is a program start, so the sound comes about 0.3 s late, and a custom sound plays at the output volume: the alert volume slider does not apply to it. The beep follows the alert volume.
- **The switch**: "Sound for messages", a check item in the menu-bar menu between Show and Quit, on at first. It is the window's own choice, kept in `prefs.json` (`{"sound": true}`) in the app's app-support folder (`~/Library/Application Support/local.missioncontrol.window/`). A missing or unreadable prefs file means on; nothing stops for it. It is not in the settings file. Its menu events reach the app's own menu handler, so it is handled in `menu::chosen`, which the probe's `menu` file calls too.
- **Probe mode** plays nothing: it logs `sound off`, `sound file <path>` or `sound beep`, and keeps the prefs file in the probe folder.
- **`message_sound`** (settings file): a WAV, AIFF, AIFC or CAF file of at most 1 MiB. `mc` checks it (`check_sound`: it exists, is a file, its size, and its first 12 bytes: `RIFF....WAVE`, `FORM....AIFF`, `FORM....AIFC` or `caff`) and says the line; `mc config` shows it. The window reads only the path (expanded like `face`). Unset: the Mac's alert sound.
- **Test seam.** In a plain browser tab the page calls `window.__mcSoundProbe()` instead, when it exists, so the browser check can count sounds (SN). Nothing defines it outside the check.

### The busy note

- An action asked for while the last one is still saving is not taken (as before), and now says so once per save: "Still saving the last action. Try again." (`busyNote`, amber). `app.busyNoted` is reset when a save starts (not for an undo's own steps) and when ⌘Z or ⇧⌘Z starts.
- When that save ends well its usual note says it again: "<action> · <progress> · your next action was not taken, try again", amber (`missed`; an undo's or redo's ending note too). A refusal or a failure shows as before, without it.
- Said for: ⌘Z and ⇧⌘Z; ⌘↩; Enter in a reply box disabled only because another save is running (the box that is sending says nothing, and the text stays); an action or a move the user asked for (not the page's own resend, undo or redo steps); a mouse drag past 5 px (the drag is not taken, and its release opens nothing); a finger hold. A plain click on a row still opens the card, with no note. Not said for disabled buttons, opening cards, ⌘J/⌘K, or typing.

### Checks

- `mc`: `message_sound` read, checked (kind, size, unreadable) and shown in `mc config`. The window: `message_sound` read and expanded; the prefs file (missing, garbled or unreadable means on; the choice kept); off, file or beep.
- mac/check.sh case 20: a message from the agent logs `sound file <path>`; the menu's switch turns it off (`sound off`); the prefs file keeps that across a restart of the app; on again with no `message_sound` it is `sound beep`.
- Browser check: UF (the Unread filter; UF rather than the plan's UN, which is already ⌘Z's block), UF-gone, SN, SN-gap, SN-reload, CF, BN; W's title expectations follow the new title rule. The browser check cannot run single cases, so the new cases were not each seen failing alone; CI runs the whole check.

### Known, not fixed

- The `message_sound` mistake text names the line twice (`config.toml:2: message_sound <path> (line 2): …`), as the plan's wording has it.

## Intermittent browser cases (M, W, PT, UN)

Each was a fault in the page, found from CI logs; each fix has a case that failed in CI without it. No waits were added.

- **M, a move refused with an older state.** A frame that came while a move was on its way (the move laid over it) has a newer `seq` than the refusal's state, so `takeState` dropped the refusal's state and the move stayed shown. Now `moveTo` asks the hub again (`reloadState()`) when the answer's state is older than the one shown; the seq rule is unchanged. The refusal case waits for the reverted order, not the flash (a refusal with no state reverts only after `GET /state`). Case: "M a refusal older than a frame shown meanwhile" (the check's `fakeEvents.gate` holds the answer).
- **W, a message seen in the open card, still unread.** The card's thread fetch can show a message before a state frame carries it; if the item then closed and the card moved on before that frame, `seen:<id>` stayed at the older `lastAt` (CB did this, leaving W's title one high). `markSeen` for the open card now also takes the newest message in its loaded thread (that card only). Case: "W a message the open card showed before any frame" (the check's fetch wrapper can hold and drop the stream: `__holdStream`, `__dropStream`).
- **PT, scrolled details moved by a redraw.** `renderCard` clears and refills the details, then moves the title into them; the browser lost their scroll across that (to the end, on the phone). A state frame during the keyboard's rise moved details the user had scrolled. `renderCard` now keeps the details' `scrollTop` across a redraw of the same item. Case: "PT phone: a redraw (a new state) leaves the scrolled details where they were".

- **UN, a redo refused as changed.** A frame read just before an action's write committed could arrive after its answer (only a move's answer has a seq), so the item went back and the next ⇧⌘Z was refused as changed. Case: "UN a frame older than an undo's answer" (`__injectFrame` sends the pre-undo `/state`).
- The page keeps each action's answered item in memory only (`app.answered`, gone on reload); a frame showing it at a strictly lower contentRev keeps the answer's item, an equal or higher one is taken and forgets it, and the rest of the frame is always taken.

## The Recent sort (page only)

At the user's request, ruled by the design session: a sort beside the filter chips, separate from the filter.

- **The control**: two buttons, Priority (the sections, the default) and Recent, in `#sorts` after the filter chips, on the Mac and the phone. No key. Not kept across a reload, as the filter is not (a reload is Priority and All).
- **Recent** (`recentRows`): one flat list in Up next's place of every row the filter shows: Doing, Up next, Later, Waiting (as if unfolded) and every item closed this week; under Unread, the older unread closed items too (fetched as before). Each row is drawn by its own section's builder (`row`, `laterLi`, `waitingLi`, `closedLi`). No section headers, no Show all, no Add or "+N new" (the Up next header shows only while ⌘N's Add is open), no drag, no Alt+↑/↓ (it does nothing), no phone ⋯ Move up / Move down. The level menu stays.
- **The order** is the thread's newest message from anyone (`lastAt` in the state's thread summary), newest first, ties by id; items with no messages come after, in priority order (the sections' order). A held row under Unread keeps its place once read (its `lastAt` does not change).
- **The time** on each Recent row: `YYYY-MM-DD HH:MM`, local, 24-hour, muted (`.line-when.recent-when`), at the end of the row's second line for every row kind, and in its aria-label. None for an item with no messages. No other time on the page changed.
- **The filter** narrows every Recent row, Later and closed included (a kind filter too: a flat list has no heading to explain other kinds); under Priority, as before (Later and closed follow search only). Unread + Priority is slice 12 as before. ⌘J/⌘K follow the rows shown (`shownRows` is `recentRows` under Recent).
- **The next card** after a closing action is as under Priority (the design session: the sort changes what is shown, not where the user is sent): under Unread the next row shown, in display order (so time order under Recent); under All and the kind filters the next item by queue rank.

## Inter, the page's font

- Requested by the user, ruled by the design session. The whole page (the Mac window, a browser tab, the phone, docs, every screen) sets its text in Inter. The forbidden page has no style and is unchanged.
- **One place:** app.css `:root` `font-family: "Inter", -apple-system, BlinkMacSystemFont, "Segoe UI", Helvetica, Arial, sans-serif`. Dropping `"Inter", ` undoes it; the `@font-face` at the top of app.css then loads nothing. Buttons and inputs inherit it (`font: inherit`).
- **Code stays monospace:** `code` and `pre` keep the browser's own monospace; `.path-link` sets its own stack. Sizes, weights and letter spacing are unchanged.
- **Bundled, nothing from the network:** the `@font-face` (`font-weight: 100 900`, `font-display: swap`) points at `/fonts/InterVariable.woff2`, which the hub serves from the binary (`hub::page::INTER_WOFF2`, `font/woff2`, a tokenless GET in `PATHS` and in the window's `route::FILES`). Both CSPs gain `font-src 'self'` and nothing wider. The file and its source are in Crates (vendored).
- Tests: `hub::page` (the file's SHA-256), tests/hub.rs (the path is public, `font/woff2`, the bytes, `font-src 'self'` as the only font source), tests/window.rs and tests/common/hub.rs (the CSPs), route.rs (FILES is PATHS). Browser check CB: body, message and button text compute to Inter, the face's status is `loaded` and `document.fonts.check('16px Inter')` holds, and inline code, a code block and a `.path-link` stay monospace.

## Voice (slice 15, part A)

Approved by the user; design in tdd.md, "Slice 15: voice". Part B (links under a message) is not built.

- **The switch** (`#voice-btn`, "Voice", in the header on the Mac and the phone; `aria-pressed`, a pill in the accent while on): this device and this load only, in memory, off after every load. Pressing it is also the tap a browser needs: in a browser it speaks an empty utterance (`speech.prime`).
- **The flag.** A `message` or `decide` the page sends while Voice is on carries `voice: true` in its payload (`actSend`, every shape: words, an option, none, pictures). The hub accepts `voice` only as `true`, only on those two types (`model::payload_problem`); it is saved on the event and never on the message, and there is no schema change. The adapter's content has `"voice":true` after the user's fields (before a reply's `context`), absent when off (`channel::content_fields`). The skill template's Events list says to answer in a spoken style until a message comes without it.
- **Read by itself** (`voice.sync`, after each render): with Voice on, a message from the agent in the thread open on this device (`screenKey`: General on Chat, an item's card; none on the phone's list), in front or not, newer than the newest message from the agent the page knew when Voice went on or the thread opened (`/state`'s `agentAts` and the loaded thread), so history and older pages never are. One at a time, oldest first. One that comes while the thread's reply box holds unsent text is skipped for good: it waits for Play. A message that is read plays no chirp (`sound.take` skips a thread `voice.reads`).
- **Play** on every message with words to speak (`.msg-play`, in the head line after the time, both sides, both layouts), Voice on or off; Stop while that message is read. A message with only code or pictures has none.
- **Stop at once** on: Stop, typing in a reply box (its `input`), sending a message or decide, the open thread changing (another card, General, the phone's list), Voice off, and Play on another message. `VOICE_STOP_DROPS_QUEUE` (true, the design's choice, sent to the design session): a Stop also drops the messages waiting to be read; they wait for Play. False keeps them and reads the next after a Stop.
- **Esc stops it** (signed off at the user's request): while a message is read, Esc stops it as Stop does (the waiting ones dropped) and does nothing else, from anywhere, a reply box or a doc included (`onKey`, first, before `docKey`); the next Esc does what it always does. With nothing read, Esc is unchanged.
- **The speed** (signed off at the user's request; page only): `#voice-rate` beside Voice, on the Mac and the phone, always shown (Play works with Voice off). It shows `1×`, `1.25×`, `1.5×` or `2×`; a press moves to the next and wraps. No key. Kept per device in localStorage (`voice:rate`); none saved means 1.25×. It is read when a message starts, so a change applies from the next message and never restarts the one being read. Browser and phone: `utterance.rate` is the multiplier. Mac window: `say` is given the text with every `[[` and `]]` taken out, since `say` reads `[[...]]` as its own commands and only the page's prefix may be one. At 1× that is all; above, the text starts with `[[rate N]] `, N = round(165 × the multiplier): 206, 248, 330 (`speech.forSay`; the design session measured that a leading `[[rate 300]]` with the system voice matches `-r 300`). The window app is unchanged.
- **What is spoken** (`spokenText`): the words outside code blocks; https and codex links, `/docs/` links and local paths left out (on every device); inline code read as its words; pictures are not text. The screen is unchanged.
- **The engine** (`speech`, one place): in the Mac window the window's `speak` command, which runs `/usr/bin/say` with no arguments and the text on stdin (the system voice) and ends when `say` does; `stop_speaking` kills it. A new `speak` stops the one before; a page load and Quit stop it too (`mac/src/speech.rs`). In a browser tab and on the phone, `speechSynthesis` with the default voice; `cancel()` stops it. Probe mode speaks nothing: it logs `speak <text>` and `speak stop`.
- **Test seam.** In a plain tab the page uses `window.__mcSpeechProbe` (`speak(text)` returning a promise that settles when the speech ends, and `stop()`) when it exists. Nothing defines it outside the browser check (VO).
- **The window app has two new commands**, so it must be rebuilt and reinstalled after the deploy.
- Tests: model (the flag's shapes), channel (passed on), tests/events.rs (through `POST /events` to the content; not on the message), mac speech.rs (the command is `say` with no arguments; the text arrives on stdin; Stop kills and reaps it and the wait says stopped; a new speech stops the one before), browser check VO.
