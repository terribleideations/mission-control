# Browser check

`check.mjs` drives the real page in headless Chrome over the DevTools protocol. It covers what the Rust tests cannot see: what the page shows and sends. It uses Node only, with no npm packages.

## Run

```sh
cargo build
node scripts/browser-check/check.mjs                              # Node 22+
node --experimental-websocket scripts/browser-check/check.mjs     # Node 20
```

It prints `PASS` or `FAIL` for each check, then `ALL PASSED 461` or `FAILED n of 461`.

Exit codes:
- 0: every check passed.
- 1: a check failed, or the run broke (including the 15-minute limit).
- 2: a prerequisite is missing.

## What it needs

- `target/debug/mc`, or `MC_BIN=<path>`.
- Google Chrome. The default is the macOS app; set `CHROME=<path>` to use another binary.
- The `sqlite3` command-line tool. The check uses it to read the presence setting and to write the bad-row fixture.
- `MC_CHECK_TMP=<dir>` (optional) sets where the temp folder goes. The default is the OS temp folder. Keep the path short: the hub's Unix socket path must fit in 104 bytes.
- `MC_CHECK_ACCENT=#rrggbb` (optional) runs the page with that accent in the settings file instead of the default #3ee08f. Every check runs; the ones about the accent (the theme check in V, the green ring, every contrast check) then test that theme. `MC_CHECK_ACCENT=#b79bff` is the second accent the second copy was checked with.
- `MC_CHECK_SHOTS=<dir>` (optional) also saves a few screenshots there (a card, the status detail, General, the scrolled list, 380 px, a doc, the alert banner `alert-banner` and the phone strip `alert-strip-phone`, and the pictures: `pic-wide-thread`, `pic-wide-full`, `pic-wide-general`, `pic-wide-expired`, `pic-phone-thread`, `pic-phone-full`; the user's: `links-wide`, `attach-wide-box`, `attach-wide-thread`, `decision-pic-wide`, `attach-phone-box`, `attach-phone-thread`; slice 7's levels: `levels-mac`, `level-menu`, `level-set-by-you`, `phone-levels`, `phone-level-menu`), to look at the page.
- `MC_CHECK_SLOW=<ms>` (optional, for checking the check) holds every answer to a `POST /events` that long before the page gets it, as a slow machine does: the store has the change first. The run's limit is then 30 minutes instead of 15. `MC_CHECK_SETTLE=0` (the same) turns `settled()` off. `MC_CHECK_CPU=<n>` (the same) runs the page n times slower through Chrome's CPU throttling, as on a slow CI runner; the limit is then 30 minutes too. With both, the cases that act on the page while it is still waiting for an answer fail, as they did on the CI runner.

## Waiting for the page: `settled()`

The hub saves an action before the page has its answer, and the page ignores input while an action is on its way (busy). So a case that waits for the store and then acts at once can act on a busy page, which a slow machine shows. `settled()` waits, up to 15 s, until the page has no request in flight:

- The injected script wraps `window.fetch` and counts the page's requests, the stream's excepted. One counts until the page has read its answer and one task more, so what the page does with it (busy cleared, the undo recorded, the render) has happened. An answer the page never reads stops counting after 1 s.
- It runs before every action the check takes on the page: a mouse press, a touch start, a key, `typeInto`, and any script it runs that clicks, submits or dispatches an event. And after the store-polling waits for the page's own actions (`becomes` and a few others).
- It is skipped while a case holds or fakes requests on purpose (`delayEvents`, `delayAnswers`, `failEvents`, `fakeEvents`): there the busy page is what the case checks.
- It only waits; nothing is retried. A page that still has a request in flight after 15 s is a failure of its own, `the page settled before <step>`.

## A wait that times out fails

`waitFor(what, f, ms)` waits up to `ms` (4 s by default) for `f`. If it times out, the check prints `(timed out waiting for <what>)` and adds a failure, `waited for <what>`, so a case can never pass on a wait that proved nothing. A wait whose timeout is meant takes `{ optional: true }`; none does now. A clean run has no timeouts, so its total is the number of cases; a failed run's total also counts the waits that timed out.

## What it starts, and cleans up

1. A temp folder `mc-browser-check-*`.
2. A scratch store in that folder (`mc init`, then five items: Q-1, D-2, D-3, R-4 at `today`, Q-5 at `whenever`).

Since slice 7 an item added without a position goes to the top of its level. Most blocks were written when it went to the end, so the check's `run` sends an add that has no position with one past the end (the bottom of its level); block LV uses `runRaw`, which sends the body as it is.
3. A settings file in the temp folder, passed as `MC_CONFIG`, like a copy's own: `agent_name = "Ada"`, `session = "ada"`, and a face (284 px), icon (600 px) and maskable icon (512 px) the check draws in the temp folder, so neither is the built-in mark's 512 px. The check never reads `~/.config/mission-control/config.toml`.
   `mc serve` on a free port, with `MC_AGENT_STATUS_CMD` reading a file in the temp folder for the agent's status, so the check never runs `claude agents` (it starts no claude process). Block V rewrites that file.
4. Headless Chrome (`--headless=new`) with its own profile in the temp folder, on a DevTools port that Chrome picks itself. Motion is emulated as `prefers-reduced-motion: no-preference` (the machine's own setting is printed), so a machine with Reduce Motion on, as a CI runner may be, checks the same; PD's reduced-motion case emulates `reduce`.

When the run ends, passed or failed, or on Ctrl-C, it stops Chrome and the hub, then deletes the temp folder. It never touches the live store or any other Chrome profile.

## What it checks

The numbers are Codex review 3 findings.

- **14, notifications:**
  - An alert that arrives before the notification permission is answered shows its banner at once.
  - It is marked shown (`alerted:<id>`) only after the permission is answered.
  - Its notification follows once the user allows it.
  - The banner names the item and says "Marked now:" (no "ranked above"); the notification body is "Marked now.".
  - An item added at `today` at position 1, above the open card, raises no banner and no notification.
- **1, a decision binds to what the user saw:**
  - When the question's wording changes, the card says "The question changed, review before deciding", and the draft stays in the box.
  - Deciding before reviewing gets a 409 (`changed`), and nothing is saved.
  - After "I have reviewed it", the decision is saved.
  - Done carries the `contentRev` the card showed (`seenVersion`).
  - A question's draft keeps the revision it was written against (`rev:<id>`). After a reload and a change of wording, the card says the question changed, and a decision from that draft is refused.
- **10, drafts and retries:**
  - The decision text is saved exactly as typed, trailing whitespace included.
  - A send whose request fails is kept in localStorage (`pending:<id>`).
  - While it waits, its box is read-only and shows "Sending…".
  - After a reload, the page sends it again with the same id. It is saved once, and only the sent text leaves the draft.
- **4, terminal refusals:**
  - A decided question in Waiting shows its blocker (`mc item add --answers`), and is not in Recently closed.
  - "Open <id>" switches the filter from Questions to All and opens the blocker's card.
- **9, remote close:** when `mc` closes the card on screen, the card stays open, closed, with Reopen (only this page's own action moves on). It stays pinned after a new item is ranked first.
- **17, page details:**
  - A closed item's row in Recently closed shows its unread badge. The receipt shows on its card.
  - A link whose host has capital letters is still a link.
  - At 380 px wide, no row id wraps, the list fits the window in one column, and titles stay on one line.
- **8, presence:** every presence report is `{activeAt}` alone (no open card, no `sentAt`), and the store holds no `current_item` or `current_item_at` setting.
- **3, unknown outcomes:**
  - A closed item's unknown outcome shows in Recently closed, with its note and an Open link.
  - The header shows a count and a link per outcome; the link opens the card.
  - An unknown outcome on a general-thread message shows on the message, and the header counts it with a General link.
  - Once the agent answers a later Reply, the first message shows "answered", not "Outcome unknown", and the header count drops.
  - An item aged out of Recently closed (its times moved back 10 days): its header link still opens a card with the warning.
- **K, the reply box's keys** (slice 6, as in Slack):
  - Enter sends the Reply with the words as typed, and the box has the focus again, empty. Shift+Enter is a new line and sends nothing.
  - Enter in an empty box does nothing, not even a new line. Enter while an input method composes (`isComposing`, or key code 229) sends nothing.
  - Reply shows ↩ and Done shows ⌘↩, on the buttons and in their titles.
  - A pointer click on Done is Done; the next card's box has the focus (a regression guard: it passes without the change too).
  - Ctrl+Shift+Enter does nothing. Ctrl+Enter in the box is Done, and the words in the box go first as a Reply (as for the Done button).
- **PF** adds: on the phone layout Enter is a new line and sends nothing, and no button shows a key. On the Mac the box a row click focused folds the card at the first keystroke or press in it, not at the focus.
- **F, ⌘↩ is the card's final action** (a question with options, a do item, General):
  - D outside a text field on the question sends nothing (no one-letter key acts on a card).
  - Ctrl+Enter with an empty box decides with no words: one decide with an empty payload, no hint.
  - The Decide button shows ⌘↩ and its tooltip names it; the hint reads "Reply ↩ keeps discussing. Decide ⌘↩ closes it with your words."
  - With text it sends exactly one decide event, with the text as typed (trailing spaces kept); the question is decided and the card moves on.
  - On a do card, outside a text field, it is Done.
  - On General, Ctrl+Enter (outside the box and in it) and D do nothing, not even to the card hidden behind General, and the words stay. Enter in General's box sends it; Shift+Enter there is a new line.
- **U, unread badges** (the check overrides `document.hasFocus` so it can take focus away and give it back):
  - A message from the agent in general while a card is open: the General row's badge shows 1, the title starts with `(1) `, and the row previews the message. ⌘G opens General in the card's place, which clears both.
  - A message from the agent in a thread whose card is not open: that item's row shows 1 (and its label says so), the title counts it, General's badge does not. Opening the card clears it.
  - A message in the open card's thread adds nothing.
  - With the window unfocused, a message in the shown thread counts. A user message never counts; the General row then previews "You: …". Focus back clears the count.
  - The General row's tooltip names ⌘G; Up next's names no one-letter key.
- **FO, the reply box takes the focus** (focus-undo part A; pointer clicks are real mouse events, so Chrome focuses the button as it does for a person):
  - A row click, a person's click on a row, ⌘J, ⌘K and ⌘G each put the cursor in the reply box of what opened.
  - With no field focused, D, N, G, C, /, + and = do nothing: nothing is sent, the card, the screen and the focus stay, search stays empty and Add stays closed.
  - The same keys typed right after ⌘J go into the box; nothing is sent and nothing else opens. A draft is still there after ⌘K and ⌘J back.
  - Opening a card from search takes the cursor from the search field. Esc in search, and Esc closing Add, put it back in the box.
  - A pushed update (a new item) leaves the cursor in search, and in Add (opened with the + button). The Add case is a regression guard: it passes without the change too.
  - With Later's choices open the Later button does not keep the focus; after a clicked choice the next card's box has it, and Space then presses nothing. The Later button and Space cases are regression guards: they pass without the change too.
  - CF (slice 12): a closed card opened with the pointer from Recently closed puts the cursor in its reply box, not on the row; after a Reply there it is back in the box; ⌘↩ (Ctrl+Enter here) on it sends nothing.
- **UN, ⌘Z undo and ⇧⌘Z redo** (focus-undo part B; real key presses, the hub's events and items say what happened):
  - Done on an Up next item: reopened at its old place and level, its card open, "Undid Done on <id>"; only the reopen names the Done (`undoes`), and the rank back names the row that was below it (`before`) and sends no level.
  - ⇧⌘Z does the Done again as a new event ("Redid Done on <id>"), and ⌘Z undoes the redone one.
  - ⌘Z in a reply box undoes the typing, ⇧⌘Z brings the words back, and one more ⌘Z in the emptied box leaves the queue alone; Ctrl+Z and Ctrl+Shift+Z send nothing there. In search and in Add's title ⌘Z undoes their text. The queue is untouched throughout. The keys carry the Mac's editing command (`commands`), which Chrome runs only if the page leaves the keydown alone.
  - In a box holding a restored draft, and right after a Done with the cursor in the next card's box, ⌘Z leaves the queue alone. Out of the field it undoes the last action, and a second one goes on (the cursor stays out of the box).
  - The Undo button: on the note after Done, Not mine, Decide, Later, Start and Put back; a click undoes the action, and the button goes. Not after a sent message, Add, Reopen, Bring to queue or a move, nor on the phone layout. The other UN and BN cases press ⌘Z with nothing focused.
  - A sent message, Add, Reopen and Bring to queue are named stops that send nothing; after the message, the next ⌘Z undoes the Start before it.
  - The agent reopened the item since: "<id> changed since; not undone", and the next ⌘Z goes on to the action before.
  - The inverses: Not mine on a waiting item (reopen only, "reopened (was waiting)"), Done on a doing item (reopen, then start), Decide ("Reopened <id>. Your decision had already been sent.", back in place, the box empty), Later, Put back from doing and from Later (the same time).
  - Moves are not in the stack: after a Done and then a drag in Up next, ⌘Z undoes the Done, with no step on the dragged row, which stays where it went.
  - A refused follow-up (the start, faked as a 409): "…, but it is in Up next, not back in Doing".
  - Redo: after a partial undo, of a Decide (the same words); two ⌘Z redone in reverse order; a new action ends the redos; a refused redo says "Not redone: …" and is dropped.
  - Not checked: Done or Not mine on a Later item, "reopened (was later)". A Later card offers only Put back, so the page never sends one.
  - On the phone layout ⌘Z undoes nothing. After a reload ⌘Z and ⇧⌘Z do nothing (a regression guard: the stack lives in memory, so it passes without the change too).
- **CB, code blocks** (20 checks; one item's thread, General, a shared doc):
  - An agent message with fenced blocks: rust is highlighted (keyword, string, number, comment, title); no language and an unknown one (`nosuchlang`) are plain monospace; `TS` is highlighted through hljs's alias lookup; every block keeps `white-space: pre`, scrolls sideways and has its own background, not the bubble's; the fence lines are not shown.
  - Inside code a URL is not a link; outside it still is. A pair of backticks is inline code, not highlighted; a lone backtick stays as typed. An unclosed fence runs to the end of the message.
  - A script tag and an `onerror` attribute, inside and outside a block, are shown as text and nothing runs. A regression guard: message text was always text, so it passes on the page before code blocks too.
  - The user's own message (typed and sent) and the same text from the agent render the same HTML.
  - That message's text has line height 1.5; a code block in it keeps `normal`.
  - The page's text (body, a message, a button) is Inter, the hub's bundled face loads (`document.fonts`: status `loaded`, `check('16px Inter')`), and inline code, a code block and a `.path-link` stay monospace.
  - The General row's preview: the words of a message with a block ("See this:"); a message that is all code shows its first non-empty line.
  - At 380 px a 300-character code line scrolls inside its block and the page does not scroll sideways.
  - A shared doc: the rust block keeps `language-rust` and is highlighted, a `bad.name` block has no class; inline code in a doc and in a message have the same font, size, colour, radius and padding.
  - Each token colour (comment, string, keyword, number, title, diff addition and deletion), in a message and in a doc, is at least 4.5:1 on what is behind it, and none is the red, the amber or the question blue.
  - Each `--tok-*` colour, read from the variables, is at least 4.5:1 on both code backgrounds, `--sub` (docs) and `--bg` (bubbles).
  - In the agent's bubble and the user's, a block's and inline code's background differ from the bubble's, with the default accent and again with the second test accent's tint (`#b79bff` at 17% over `--bg`, set on `--accent-tint` in the page and then removed).
- **TF, 24-hour clock times**: with Chrome's locale set to en-US (12-hour; the same time without the page's option shows PM) and New York's time zone, a card's deadline after noon shows 14:05 with no AM or PM, and one just after midnight 00:07, not 24:07 or 12:07.
- **DW, Decide without words** (focus-undo part C):
  - A question with a reply and then Decide on an empty box: its card from Waiting says "Decided in the app: <the reply>", and the thread's last message is the user's "Decided", with no words.
  - The agent closes it: its card from Recently closed says the same.
  - With no message of the user's in the thread, the card says just "Decided".
- **P, chat panes and paged history** (120 general messages, seeded with `sqlite3`, then a reload):
  - With General open, the page is no taller than the window.
  - The general pane opens at the newest message with one page (50) loaded.
  - Scrolling to the top loads the older pages, and the first message in view keeps its place. It reaches the oldest message, says "Start of the thread", and loads nothing more.
  - A new message while scrolled up does not move the pane and shows "New messages ↓"; the button scrolls down and hides. A new message at the bottom keeps the pane there.
  - A card with an 80-message thread: its pane is capped and opens at the newest message, and the card and its Done button stay on screen.
- **H, the card never scrolls** (a closed review with a long why, a receipt and 45 messages; an open question with every field at its longest and 45 messages; at 1100×900 and 1100×700):
  - `card.scrollTop` is 0. The head, the title, the reply box and the actions row are inside the window, and the thread pane is the one that scrolls (its content taller than it, at least 150px tall). A card that needs more than the space below the header (a short window) is checked once the page has scrolled the rest of the way; the check names how far.
  - After `card.scrollBy` and the wheel in the thread and the details, the card is still at 0 and everything is still on screen. The wheel over the head or the buttons may scroll the page, but the card stays at 0 with the head at its top.
  - General at both sizes: its thread pane scrolls, the General pane does not, its head and reply box are on screen, and the page is no taller than the window.
- **R, Recently closed and Reopen** (12 items closed by `mc item close`):
  - Recently closed is in the list column, under Up next and Later; the bottom section is gone. It lists the newest 5, newest first, with "Show all N" (N closed this week). Show all lists every one, and the button then reads "Show the latest 5".
  - Clicking a closed row opens its card with the receipt. The card offers Reopen, not as the primary button.
  - Reopen saves the item open at the top of its level (rank: the now and today items + 1). It is first under the Whenever header, gone from Recently closed, the card stays on it, and the reopen event waits in the inbox.
- **W, unread on closed items** (the bug where the old total stuck at 2):
  - An item closes, then the agent posts in its thread: its Recently closed row shows 1 and the title counts it; General's badge does not. Opening the closed card clears both.
  - Q-1's shape: an item closes, five more close after it, and the agent posts twice in its thread. It has no row, but since slice 12 the title counts every unread thread: a post in a shown closed row then makes the title 3, and reading that row makes it 2.
  - Show all puts its row on screen with 2, and the title counts it; back to the latest 5 it has no row and the title is still 2.
  - A reload (slice 19; it was "first load after the change", the per-device `seen:rows` marking, now retired): the counts come from the hub's marks. A stale `seen:<id>` set before the reload is removed and counts for nothing; the shown closed row keeps its 1 and the item past the shown 5 still counts (title 3); opening it from Show all clears it (title 1).
- **T, text left in the box:**
  - Done with text in the box saves the text as a Reply on the item before the done event, clears the draft, and the item is done. The same holds for Later.
  - While the Reply cannot be sent (requests to /events fail), no done is sent, the item stays open, and the text stays in the box and in `draft:`. Once requests go through, the Reply is saved and the Done follows.
- **L, list rows** (a question, a review and a to-do with a long title):
  - In a Next row the title is the first text, and bold. The id is there, smaller, and selectable.
  - No row in any list has a kind pill. Each row has its `kind-bar-<kind>` class and a 3–4 px left bar, in three different colours.
  - The row's `aria-label` and tooltip start with the kind. A long title stays on one line, cut, and is whole in the tooltip.
  - There's no legend line. Each kind filter chip has a left bar in its kind's colour, matching the rows' bars; All has none. A selected kind chip is filled with a tint, and its text is at 4.5:1 or more; so is the selected All chip's.
  - The Up next column is 380–460 px wide at 1100 px.
  - Recently closed rows: the title comes first, bold, with the kind bar and the kind in the label. Chat's own thread list, the screens nav and the Chat screen are gone.
- **M, the user's own order** (three `eventually` items, each put first, so the Eventually group is A, B, C at ranks r, r+1, r+2; A's card open):
  - Dragging C with the mouse to above A shows one drop line, above A, while C is held. On drop the order is C, A, B at once; the hub saves a rank event naming A (`before: A`; from r+2, to r, below A) and no level (the same group), and ranks C, A, B in a row. The card stays on A.
  - Alt+↓ in A's reply box, with a draft there, moves A down one at once and saves `after: B`. The draft stays and is not sent; the card stays on A.
  - With /events answered 409 by the check, Alt+↑ sends one move (`before: B`), the order goes back (the hub's /state, fetched again), the flash says "Not saved", and the card stays. Then Alt+↑ again moves A up one.
  - A plain click on a row still opens it.
- **NB, moves by neighbour** (new `eventually` items, each put first; all closed at the end). Every move names the row it goes above (`before`), or at the end of a group the row it goes below (`after`):
  - Straight after a Done (its answer in, the stream perhaps not), a mouse drag, Alt+↑ and Alt+↓ inside the group each land where the user put them, at the hub, naming the row below (drag, Alt+↑) or above (Alt+↓).
  - Past a header, each straight after a Done: Alt+↑ on the first Eventually row goes directly below the last Whenever row, with `level: whenever`; Alt+↓ brings it back above the first Eventually row, with `level: eventually`.
  - The level menu straight after a Done: the top of that level, `{level}` alone.
  - Done, then ⌘Z at once: back between its old neighbours (`before` the row that was below it).
  - With the To do filter on, a review between two to-dos is hidden; a drop above the lower to-do lands directly above it, below the hidden review.
  - With a Doing item ranked between two rows shown, a drop above the lower row lands directly above it, below the Doing item.
  - A neighbour closed (by `mc`) while the move is held on its way: the hub refuses it, the flash says "Not moved: <id> is no longer in the queue.", nothing is saved, and the page shows the hub's order from the refusal as soon as the note shows (sampled in the page every 5 ms), not after a later frame.
  - Two quick Alt+↓, the second as soon as the first's answer is in (before the next frame): the row's place, sampled in the page every 5 ms, never goes back up; both moves are saved and nothing says "Not saved".
- **V, the redesign:**
  - Images: each of `/img/avatar`, `/img/empty`, `/img/icon-192.png`, `/img/icon-512.png` and `/img/icon-maskable-512.png` answers 200 and decodes (`naturalWidth` > 0). The favicon is `/img/avatar`. The avatar is the configured face (284 px wide) and the empty picture the configured icon (600 px). On a card from the agent, the bar's face, General's avatar and the card's mark are all `/img/avatar`, loaded. The empty-queue state has `/img/empty` (240–280 px) and "Nothing waiting on you.".
  - Dark: `color-scheme` is dark, the page is #08161a and the card #0f2328.
  - Theme: `--accent` and `--focus` are the configured accent (default #3ee08f), and `--accent-tint` is the accent at 17% over #08161a, each channel rounded (#11382e for the default).
  - Contrast, computed in the page on a card, with the status detail shown, and on General with a kind filter selected: every visible text at 4.5:1 against what is behind it (3:1 if large), placeholders too; the rows' and chips' kind bars, the control borders (buttons, chips, inputs) and the focus, accent, amber, red and control colours at 3:1 on the page, card and sub-surface.
  - General: the list's first row, sticky, with the avatar. Selecting it replaces the card with the General thread. Every message from the agent there has its avatar; the user's have none. A row click puts the card back.
  - Status: one element, no pills. With Ada working and no adapter it reads "Adapter not connected · app channel off" in red, the face's ring red, and the detail lists all four parts with their tones ("App channel: off — start the agent's session"). With an adapter whose ping is answered (written to `channel_state` with `sqlite3`) it reads "Ada working · all connected", the ring the accent; then "Ada idle · all connected". When the adapter drops it names it, in red again. Focus shows the detail; blur hides it.
  - The list pane: with 40 rows at 1100×800 it scrolls and the page fits the window (the check names the notices above it). Scrolled to the bottom, General stays pinned at its top and the page has not moved. Every open item is listed: Up next is not capped.
- **Q, Pair phone** (the hub runs with `MC_PHONE_HOST` and `MC_TAILSCALE_LOGIN` set; the phone host is never reached):
  - The Mac page's top bar has Pair phone. Clicking it shows the QR as an image (a `data:image/svg+xml` URL that decodes), with "works once; N s left", and the store has one more phone pairing code.
  - New code makes another code and shows its QR. Escape closes the panel and drops the image; Close closes it too.
- **P, the phone layout** at 390×844 (mobile emulation; then back to 1100 px):
  - The list is the home screen: no card beside it, a slim bar without the name, the + button, Add closed; the chips in one row that scrolls sideways; rows at least 44 px tall; contrast holds on the list and on the card.
  - Opening a row far down the list pushes its card over the whole screen (a history entry), with ←, the kind, the id and the title clamped to two lines. A draft typed there survives the browser's back, which returns to the list at the same scroll position; the ← button does too.
  - Done opens the next item in rank order on the card screen. With `visualViewport.height` made 420 (the keyboard), the card is 420 px tall and its header, reply box, Reply and Done are all on screen.
  - ⋯ Move up moves the item one place with a `rank` event, the card staying. An item added at `now` shows as a strip on the card ("Marked now:"), which does not move. General opens as its own screen.
  - The face opens the status as a bottom sheet; a tap elsewhere closes it. + opens Add, focused.
  - After Back, D, Ctrl+Enter and Alt+↑ send nothing. A Done answered late (the request held 1.5 s) after Back and another card opened leaves that card on screen. A 503 on Done shows "Not saved" on the card screen. At a 260 px viewport the reply box and Done can be scrolled to inside the card. Back, widen, Forward, narrow: the card shows and one Back reaches the list. A title typed while Add was on its way stays, and Add stays open. Done pressed on the card scrolled to its bottom at 260 px, answered 503: "Not saved" is in view and the focus has not moved. Across the breakpoint, the list comes back at the place it was left.
- **LA, late answers on the Mac** (each /events request held 1.5 s): re-clicking the filter already chosen during Done still opens the next item; typing in Add during a late Done keeps the cursor there; re-clicking the same Later row during Put back leaves the card in the queue, so Alt+↑/↓ move it; a To do opened from its alert under the Questions filter (pinned), Done answered 1.5 s late (the answer held at the response stage) so the stream lands first, moves on to the next question; Ctrl+Shift+Enter typed in Add sends nothing and leaves the caret and the text in Add.
  - With the stream answering 403 ("token not for this address", then "not the user's tailnet identity") and 401, each reload shows the full-screen message for it; the 403s keep the token. With the token put back the page is live again and the message gone.
- **DV, shared docs** (two docs shared with `mc doc share`: a plan with a PNG, an SVG, a remote and a `..` image, raw HTML and a link to the notes; an item linking the plan; a thread and General naming the docs):
  - The share copies one image and skips three. A card's link opens the plan in the right-hand pane, over the card (hidden), the list still there, with no new tab. The PNG shows as a `data:image/png` URL that decodes; the SVG, the remote and the `..` image show their alt text only; the raw HTML is text and runs nothing; an allowed outside link has `target=_blank` and noopener.
  - D, N, G (no longer keys) and Ctrl+Enter send nothing and leave the doc and the card. The plan's link to the notes opens them; Esc goes back to the plan, Esc again to the card with the same id, draft and thread scroll. The thread's link and the browser's Back do the same. General's link opens the doc over General, and ← returns to General.
  - The Docs button lists both, newest first, with title, file name and when; a doc from the list, Esc back to the list, Back out to General.
  - The page's own allowlist, on HTML the hub would never send (`/docs/evil.md` answered by the check): event handlers, `id`, `class`, `style`, `script`, `iframe`, `svg` and `div` are gone (their text stays), nothing runs; `javascript:`, a host off the list and a `..` doc link are text, the plan link is the only link; another doc's image, an SVG name, a `data:` and a remote image show their alt; a list keeps `start="3"` and drops `start="1;x"`.
  - Enter on the card's link (the details unfolded first) and Esc: the focus is on that link again, though the card was redrawn. A doc whose fetch fails says "Could not reach" and shows once the fetch is answered (the 5 s retry). A doc kept on the page past its `expiresAt`, reopened while its fetch fails: "no longer shared", not the old text.
  - At 390×844: the doc is a full screen over the card, with a 44 px ←; Back returns to the card with its draft, then to the list. Docs list, a doc, ←, Back: the home list.
- **WT, Waiting** (three waiting items added with `mc item add`: a to-do past its `checkAt` with a two-line note, a review checked next week, a question; then one sent by `mc item wait`, and one question decided in the page):
  - The section sits between Later and Recently closed, folded, with its count. Waiting items are not in Up next and change neither the title nor the urgent count.
  - Unfolded, one list: the check due first, then the longest in its state (a decided question by its decision time), against the order computed from `mc export`. A row says the id, title, who it waits on and how long; past its check it says "check due" in amber. The kind filters cover it; search opens it on a match and hides it on none.
  - The waiting card has Reply, Done, Bring to queue and Not mine (no Later or Decide), says who it waits on and since when, and shows the agent's note with its line breaks. On the phone it fits at 390 px, Not mine and Reply share the second line (Not mine on the left, Reply at the right edge), and "not checked live" keeps the card's right padding.
  - Reply, Done (with the version shown), Bring to queue (the top of its level, under any `now` items; the card stays open) and Not mine each reach the inbox as events. `mc item wait` moves a row from Up next to Waiting live.
  - An urgent item alerted once, sent to wait and promoted at the top, banners and notifies again. Bring to queue on it: rank 1, no banner, no notification.
  - A waiting item added with no why and no urgency: its row and card show, the card without a why line. Brought back, it is still without one.
  - A decided question shows in Waiting with "on Ada" and "decided N min ago", not in Recently closed; its card has the decision, Reply and Reopen. Closed with a receipt, it moves to Recently closed.
  - With `MC_CHECK_SHOTS`, it saves `waiting-wide-card`, `waiting-wide-section`, `waiting-phone-section`, `waiting-phone-card` and `waiting-no-why-card`.
- **JK, ⌘J/⌘K across the sections** (two waiting items and one in Later added for it):
  - From the last Up next row ⌘J opens the first Later row, and ⌘K goes back. ⌘K from the first Waiting row opens the last Later row.
  - From General, ⌘J starts at the top and stops at every row shown, in display order (Doing, Up next, Later, Waiting, the latest Recently closed rows), to the last; the closed rows behind Show all are not stops. At the last row ⌘J stays; at the first ⌘K stays.
  - With Later empty (a search) and Waiting unfolded, the last Up next row goes to the first Waiting row. With Waiting folded, ⌘J skips it to Recently closed and nothing unfolds; a card opened from Waiting before it was folded is not a stop, so ⌘J goes to the top.
  - With the Questions filter, the stops are the rows shown, and every Up next and Waiting stop is a question.
  - The place on each Up next row is its place in the whole Up next list (no filter, no search): with a Later item ranked between two Up next items the places read 1..N with no gap, and Doing rows show none. Under the Questions filter each shown row keeps its unfiltered place.
- **PV, a picture from the agent** (slice 6: PNG charts drawn by the check, sent with `mc say --image`; 14 checks; an item whose thread has one, General with two in one message, another item with a picture moved back 8 days, one whose file was removed and one answered as JSON):
  - `mc say --image` stores one file in `uploads/`; a file that is not a picture, or no words, fails with exit 2 and nothing more is stored.
  - At 1440×900 the card's thread shows the picture under the agent's words as a thumbnail (a `data:image/png` URL, at most 240×180, the button snug around it), fetched with the bearer token. A click opens it full size (720 px) in the right-hand pane in place of the card, titled "Picture from Ada", "kept 7 days"; Esc returns to the card.
  - The picture past its 7 days and the removed one say "picture expired"; the old one is never fetched. A picture the check answers with 200 and JSON is not shown ("Picture could not load") and runs nothing. General shows the two pictures in their order, and stays at its newest message once they show; the second opens as "2 of 2", and Back returns to General.
  - At 390×844 the thumbnail shows in the card's thread; a tap opens the picture over the whole screen, fitted to the width; back returns to the card, then the list.
- **AT, the user's pictures and links in messages** (slice 6; 19 checks; pictures handed to the page as the paperclip's picker, a paste and a drop would):
  - Trailing punctuation: a single trailing backtick is left out of a link (a pair of backticks is inline code now, where nothing is a link).
  - A message from the agent with an `https://` URL ending a sentence, a `codex://` link, a local path, `http://`, `https://github.com@evil.example`, a markdown link and HTML: the https and codex URLs (and the URL inside the markdown link) are links showing the whole URL, the trailing `.` left out, `target=_blank` and `rel="noopener noreferrer"`; the rest is text, the local path included (a tab is not the Mac window), and the text is exactly the message.
  - A picked picture uploads at once with the token and shows as a thumbnail; a paste and a drop on the reply box attach too; a thumbnail can be removed; a drop elsewhere does nothing; a text file is refused by its type, a text file named `.png` by the hub ("by its content"), with Reply held until it is removed; a fifth picture is refused; Reply waits while an upload is held; the draft's pictures come back after a reload.
  - A Reply with two pictures and no words shows them in the thread and empties the box; `mc inbox read` has their full paths, files that exist, and an empty text. The user's picture opens as "Your picture". A General message carries a picture with its words.
  - A decision with a picture: the card's decision line ends "· 1 picture" (no thumbnail in the header), the "Decided" message carries the picture (the same name as the event's), the event with the words and one path. A quick answer sends no picture and leaves it in the box.
  - At 390×844 the paperclip is in reach and asks for the four picture types (the photo picker); a picture sent from the phone shows in the thread.
- **LV, the queue grouped by level** (slice 7; 23 checks; five items added without a position, two `today`, two `whenever`, one `eventually`, all titled "Zebra", and the list searched for them):
  - Each add lands at the top of its level. Under the search only the levels with rows shown have a header (Today, Whenever, Eventually). The user's own Add (the + field) lands first under Whenever and can be dragged.
  - The card's urgency label is a menu button; the menu lists the four levels with the current one checked. Choosing Now moves the item first under the Now header at once, saves one rank event `{level: "now"}` (with `levelFrom`, no position and no neighbour), marks it set by the user, labels the card "NOW: set by you", flashes "Moved … to Now", and raises no alert. Then the four headers show in order.
  - Eventually rows are the last group, with the dark stripe (`#717f83`, 3 px) and a lighter, thinner title than a whenever row. The place numbers run on across the headers.
  - A whenever row dragged to just under the Today header becomes `today` at that place (above the first today row), marked set by the user, as one rank event with the level and the row it goes above, no alert; its card says "TODAY: set by you". A row dropped above the first header takes the top group's level (now) and is first; the Eventually header goes when its group empties.
  - Alt+↑ on the first Whenever row moves it past the header to the last row of Today (a rank event with the level); Alt+↓ brings it back to the first row of Whenever.
  - At 390×844 the card's level menu has four 44 px buttons; setting a level there moves the item and marks it. The phone list shows the four headers, and its contrast holds.
- **KO, the open card stays open** (hotfix 2), with a draft, a picture and the caret mid-text in the box:
  - `mc queue rank`, then `mc item wait` with an input method composing at the caret, then `mc item close` on another card: each time the same card, the same reply box focused (no blur), the draft, the picture and the caret unchanged, the half-typed character kept where it was, and the new state's buttons (Done, Bring to queue, Not mine; Reopen).
  - A Reply sent after the wait is saved with its picture; Done from the page moves on to the next card. Pinned, ⌘J carries on from its row.
  - On the phone layout a withdraw leaves the card on screen with its draft, not the list.
  - With `MC_CHECK_SHOTS`, it saves `keep-open-wait-wide`.
- **PD, hold and drag on the phone** (16 checks; 390×844 with touch emulation on, `Input.dispatchTouchEvent`; 23 items titled "Yak", one `today`, the rest `whenever`, the list searched for them):
  - A tap opens the card. A finger moving 250 px before the hold scrolls the page and picks nothing up, even if it then stays down, still, past 400 ms.
  - A hold of 550 ms picks a row up: it lifts (`scale(1.03)`, a shadow) and calls `navigator.vibrate` once (stubbed to count). A `contextmenu` on it is prevented; the row is `user-select: none`.
  - While held: the other rows part to open a gap one row high (no line), no two rows overlap, the held row's background is opaque, it follows the finger, the page does not scroll, and the slide is 120 ms. Saves `phone-drag`.
  - Each drop lands between the rows the gap was between: inside its level (one rank event naming the row below the gap, or above it at the end of the group, and no level; the release opens no card; the Mac's flash), under the Today header (the gap opens under it and the held row's stripe turns amber first; saves `phone-drag-header`; the level and `levelFrom`, set by you, no alert), and at the very top (the gap under the top header). With `prefers-reduced-motion: reduce` there is no slide and it still lands at the gap.
  - A touchcancel, and a release over the General row (outside Up next), put the row back and send nothing.
  - The last row of the list, held at the bottom of the screen and moved to just under the sticky General row, scrolls the page until the list's top is in sight, then drops at the gap first under Whenever.
- **PT, the phone card's title follows the fold** (14 checks; titles of 4+ lines, 200 characters (with a long why), one that fits in 2 lines, and a closed one, all "Owl"):
  - The Mac (1100 wide) shows the whole title open and folded; the details' cap follows the head with the title in it, nothing overlapped.
  - The phone: an open item opens unfolded with the whole title at the top of the details (saves `phone-title-open`); the head and details take at most 45%; the reply box taking focus folds it to 2 lines; a title tap unfolds it (whole) and another folds it (2 lines; saves `phone-title-folded`); the chevron keeps the focus as the title moves.
  - A 200-character title, unfolded by the user's taps, the reply box focused, then the keyboard up (420 px): whole, the head row, the reply box and Reply on screen, and the details at the top with the title's first line showing (saves `phone-title-keyboard`); scrolling the details moves the title with them while the head row and the reply box stay; details the user scrolled before the keyboard came up stay where they were.
  - A title that fits in 2 lines has the same place, size and rule folded and unfolded. A closed item opens folded at 2 lines and a tap shows it whole. List rows stay one line with an ellipsis.
- **UF, the Unread filter** (slice 12; items titled "UF12", the list searched for them): the Unread chip counts the threads with unseen messages from the agent (General and an item closed 10 days ago included), and the title sums their messages. Under Unread only the unread rows show: the queue's, Waiting open, Recently closed with the old item (fetched with GET /items/:id); Later hidden; General pinned. The open card's row stays while it is read; ⌘J opens the next row shown and the card read before leaves; Done on the last queue row opens Waiting's. After a reload the old item is still counted in the title and listed. The phone: the chip shows, pressed, with its count; back from a card read under Unread its row is gone.
  - UF-gone: an unread item deleted from the store with sqlite3 under the page (404) is marked read on the page only (the hub cannot take a mark for it, and has none): no longer listed under Unread, and the Unread chip and the title stop counting it. Its messages and events are deleted afterwards, so the store stays whole.
- **RM, read marks kept by the hub** (slice 19; items titled "RM19"). A second device is a session the check pairs itself (`mc open --print`, then `POST /pair` from Node) and sends reads with. The page's reads (`POST /events` type `read`) are logged apart from the other requests (`readPosts`), and only `failReads` fails them, so no other case counts or fails them. A read on the other device clears this page's row and title with no reload. The open card's thread in the focused window is marked in the hub at its newest message, once. Unfocused, then hidden (`visibilityState` overridden): messages in the open card count and no mark is sent; back in front, one mark at the newest. An older mark from the other device leaves the stored one, and nothing counts again. A failed send keeps the row read on the page and is sent again; the hub then has it. A failed send whose window goes behind before the retry gets no retry, and the row counts 1 until it is back in front. A 408 (faked by the check, `fakeReads`) is sent again. Behind the docs viewer nothing is marked; once it closes the card's thread is. A message whose thread fetch fails (the page's `fetch` for that item failed by the check) is not marked; once the thread loads it is. A 409 for a read is sent once, not on every render, and sent again once the card is opened again. A 200 that stores an earlier time (a clock behind, faked) holds that time back while the card stays open, and it is sent again once the card is opened again. 55 new messages while the thread fetch fails, then only the fetch of the pages between failing (503): no mark past the hole, nothing past it shown, the row counts 20+; once the pages load, the thread is marked at the newest. A note in a done thread and in a waiting thread, never opened here, are listed under Unread with 1 each, and still after a reload.
- **SN, the message sound** (slice 12; a plain tab, so the page calls `window.__mcSoundProbe`, the window's stand-in, and a counting `__TAURI_INTERNALS__.invoke` proves `play_sound` is never called): a reload's first state sounds nothing (SN-reload); one message sounds once; a burst within 5 s once; a message in the thread on screen in the focused window nothing (the next elsewhere does); the user's own message nothing. SN-gap: the hub stopped (CDP's offline mode does not end an open stream to 127.0.0.1), two messages written to the store meanwhile, then a new hub on the same port and store: exactly one sound once the page is live again. SN-reload waits until the page has the last message before reloading, so the reloaded page's first state holds it.
- **VO, Voice** (slice 15; a plain tab, so the page speaks through `window.__mcSpeechProbe`, the stand-in, which records each text and lets the check end each speech; `document.hasFocus` is false for the block, the window behind): Voice is off after a load and a message has Play in its head line; Voice on reads nothing from before; a message from the agent in the open item thread is read by itself with no chirp, without its link and code block, inline code read as words, and shows Stop; two more are read one at a time in order, and Stop turns back to Play at the end; a message in another thread is not read and chirps; Stop on a message stops it and the one waiting is not read; Play reads an old message, and Play on another stops the first; typing in the reply box stops it, and a message that arrives meanwhile is not read until Play; Enter stops it and the sent message carries `voice: true`; the user's own message is not read by itself but Play reads it; opening General stops it, and a message in General is read; Voice off stops it, nothing is read by itself after, Play still reads, and a message sent then has no flag; Esc while reading (Voice on again, the focus in General's reply box) stops it and the waiting message is not read; with the level menu open while reading, the first Esc stops the voice and leaves the menu, the second closes it; with nothing reading, Esc closes the menu as before; the speed: a device with none saved shows 1.25×, and the button goes 1.5×, 2×, 1× and wraps to 1.25×; what the window's say would be given (the probe's `say`) has `[[` and `]]` taken out of the message, no prefix at 1× and `[[rate 206]]`, `[[rate 248]]`, `[[rate 330]]` above; a change of speed while a message is read does not restart it; with a stand-in `speechSynthesis` the utterance's rate is 1.5 at 1.5×; at 390 px the switch and the speed button are in the bar, 44 px tall, with no overflow; after the block, the speed (2×) survives a reload and Voice is off again.
- **GS, one selected row**: a Recently closed row opened, then General: only General is drawn as selected (the muted rows kept theirs before); from General, a Recently closed row: only it; an Up next row, then General: only General.
- **BN, the busy note** (slice 12; saves held with failing, delayed or late-refused requests to /events): ⌘Z while Done saves gives "Still saving the last action. Try again."; a second ⌘Z and Ctrl+Enter in the same save give no second note (the retry's own note stays); the save then ends "Done on <id> · <progress> · your next action was not taken, try again", in amber. A refused save shows only the refusal. Enter in a reply box kept from sending by another save gives the note, keeps the text and sends nothing. A plain click on a row while saving opens its card with no note; a 6 px mouse drag gives the note, sends no rank and opens nothing; a finger hold on the phone gives the note and picks nothing up.
- **FM, focus mode** (slice 18; 27 checks; items titled "FM", a block registered with `mc focus set` a few seconds ahead, the hub's own 1 s clock): no Focus chip before the block; at its start the chip shows and is on by itself, the start notice reads "Focus started: 2 items" with End and Dismiss, the strip "Focus until HH:MM · 2 of 2 left" with End, and the list holds only the block items. The notice does not come back after a reload, nor after the hub is stopped and started again mid-block. Quiet: an agent message on an item outside the block and a new item give no chirp, banner, notification or "+N new", under Focus and under All; the strip and its End show under All and under Unread with Recent; a message in a block thread chirps; a `now` item banners, notifies, and its thread chirps. The `now` card opened from its banner and closed with Done: the next card is the first block item; Done on it: the next block item, and the strip says 1 of 2. Add to focus and Remove from focus on a card change the block, and send the agent nothing. The end moved 4 s ahead, with another tab in front and the window not focused: the page follows the hub's end frame (chip gone, All pressed, ended by the clock), the end strip reads "While you focused: 2 new items, 3 messages" with Show and Dismiss, no sound is replayed, and the block has exactly one start and one end event. Show opens Unread under Recent; the end strip does not come back after a reload. A second block ended with the strip's End is over at once (ended by the user) and does not start again, after a reload either.
- **BK, coming back** (12 checks; 24 items titled "BK", the list searched for them and scrolled, a draft with the caret inside it): the stream is held silent and the page left (blurred, `visibilityState` overridden to hidden); an item and a message added meanwhile do not show, and a focus while hidden asks nothing. Back (a visibility change and a focus together): one `GET /state`, both show, and the open card, the draft, the caret, the focus and the scroll are as they were; left and back again at once, it asks again. Then the page's 45 s timer (only a timer of exactly 45 s) runs as 20 s: with the hub's 15 s heartbeats alone the stream stays; with nothing at all it is dropped at the limit and a new one brings the list up to date, everything kept; a new stream that is never answered is given up too.
- **5, damaged store:** after the bad-row fixture is written, the page's header warns that the store failed its integrity check.
- **A, a 503:** a Reply sent to the damaged store gets "Not saved". The box is unlocked, the draft stays, nothing is kept in `pending:`, and the page does not send it again.

To add a check, call `ok(name, condition, detail)` at the point you want to check. Use `run([...mc args], stdin)` to change the store as the agent would.
