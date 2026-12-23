#!/bin/sh
# An end-to-end check of the Mac window, with nothing on screen. It runs a scratch hub (its own
# state folder and a free port) and a debug build of the app in probe mode: the window stays
# hidden, there is no Dock icon or menu bar item, and notifications go to a file. It checks:
#
#   1. an item added at now raises exactly one notification ("Marked now."), while the
#      window is hidden, and only one even after more updates and a reload;
#   2. window.mcOpenItem(id), the way in for a notification click, opens that item's card and
#      it is STILL that card at 0, 0.5, 1, 2 and 5 s, with no page load in between;
#      the same with the window-shown events simulated (visibility, focus, resize), as
#      show_window fires them just before the app calls mcOpenItem;
#   3. mcOpenItem on a closed or unknown item leaves the card as it was, with no error;
#   4. a notification click that comes while the page is not ready opens its item once it is;
#   5. five reloads leave one stream open (in the app and at the hub);
#   6. the window cannot navigate away from the hub's page;
#   7. the scheme refuses everything but the page's own requests (/adapter*, /healthz, the
#      stream, pairing);
#   8. an item's link goes to the system by the page's rule, and other URLs are refused;
#   9. every file and image the page refers to (its HTML, script, styles and manifest) is
#      allowed through the scheme and loads;
#  10. a stream whose hub has not answered yet is already registered (a page load ends it),
#      and the page comes back with one stream once the hub does;
#  11. a stream the hub ends takes its page listeners with it: reconnects do not pile them up;
#  12. a notification click while the stream is reconnecting (the page's state may be stale)
#      is not taken then: it opens on the next connection's first state, in the same page when
#      the hub is back in time, and through "Hub down" when it is not;
#  13. the shared docs' routes come through the scheme (GET only) and a doc opens in the
#      window with its image;
#  14. a picture from the agent (mc say --image) comes through the scheme (GET only), shows in
#      the card's thread and opens full size in the window;
#  15. the user's picture: POST /uploads through the scheme; one picked in the reply box shows
#      as a thumbnail, can be removed, and a Reply with only a picture reaches the thread;
#  16. links in a message: https and codex go to the system through open_link by the message
#      rule (an item link keeps the allowlist); a local path goes to open_path, which opens a
#      markdown file in the text editor, a PNG in its viewer, a folder in Finder, shows a
#      .command file in Finder and never runs it, and says when a file is missing; http, a
#      user name in the URL and markdown link syntax stay text;
#  17. the settings file (MC_CONFIG, written here): the window and its tab take their title
#      from app_name and an item link's hosts from link_hosts (one of the defaults outside them is refused);
#  18. ⌘N opens Add with the cursor in its title, from the reply box (the draft stays); with
#      Add open it puts the cursor back in the title; Esc and adding put it back in the box; in
#      a doc it does nothing.
#  19. the menu bar is the default one with Edit's Undo and Redo the page's own (⌘Z, ⇧⌘Z):
#      Hide ⌘H, Quit ⌘Q, Close Window ⌘W and Minimize ⌘M are still there, and no item takes a
#      key the page uses; choosing Undo runs the page's undo once (a Done is undone), Redo
#      does it again; a ⌘Z keydown alone, in the window, runs nothing and is left to the menu.
#      With the cursor in a reply box both are the text's, and the Done stays done.
#  20. the sound for a message: a message from the agent makes the page call play_sound, which
#      (probe mode plays nothing) logs the settings' message_sound; "Sound for messages" in the
#      menu-bar menu turns it off ("sound off"), the prefs file keeps that across a restart of
#      the app, and turned on again with no message_sound it is the Mac's alert sound.
#  21. a remote hub (slice 16), a second scratch hub behind a TLS front: Add hub from copied
#      link refuses a link that is not one and asks before pairing (no pairs nothing); yes pairs
#      it as the Mac, keeps address, label and key only, and shows it; its page, stream and an
#      action work through the app; it cannot open local paths, opens only its own link hosts,
#      shows paths as text, cannot reach another hub's origin or the never-forwarded routes, and
#      cannot navigate away; the menu bar is the total; each hub's page has its own storage; the
#      open hubs and the one in front are kept across a restart; hub down and an unverified
#      certificate are said; Remove hub forgets it and its token. Slice 17: the hubs are tabs;
#      choosing an open one brings it forward with no reload; one behind another is showing;
#      closing one of two makes it quiet, the last only hides; the "+" offers the closed hubs
#      and Add hub; each tab carries its count; and with the windows shown off every screen
#      (real tabs, the bar showing), the hub in the tab behind chirps and notifies.
#
#   mac/check.sh            (from the repo, after `cargo build` of both crates)
#
# Needs target/debug/mc, mac/target/debug/mc-window and its example tls_front
# (`cargo build --manifest-path mac/Cargo.toml --bins --examples`). Never touches the live state
# or ports, or the app's own Keychain items (only the test-only service's).
set -eu

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(dirname "$here")"
mc="$repo/target/debug/mc"
app="$here/target/debug/mc-window"
[ -x "$mc" ] && [ -x "$app" ] || { echo "build both crates first (debug)"; exit 2; }

work="$(mktemp -d "${MC_CHECK_TMP:-${TMPDIR:-/tmp}}/mcw-check.XXXXXX")"
hub_pid=""
app_pid=""
hubb_pid=""
hubc_pid=""
frontc_pid=""
ckey=""
front_pid=""
other_pid=""
bkey=""
cleanup() {
    [ -n "$app_pid" ] && kill "$app_pid" 2>/dev/null || true
    for p in "$hubb_pid" "$front_pid" "$other_pid" "$hubc_pid" "$frontc_pid"; do [ -n "$p" ] && kill "$p" 2>/dev/null || true; done
    # The remote hub's token, if a failure left it: the test-only service's item, never the app's.
    [ -n "$bkey" ] && security delete-generic-password -s local.missioncontrol.window.test-only -a "$bkey" >/dev/null 2>&1 || true
    [ -n "$ckey" ] && security delete-generic-password -s local.missioncontrol.window.test-only -a "$ckey" >/dev/null 2>&1 || true
    [ -n "$hub_pid" ] && kill -CONT "$hub_pid" 2>/dev/null || true
    [ -n "$hub_pid" ] && kill "$hub_pid" 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT INT TERM

export MC_STATE_DIR="$work/state"
# The settings file, like the work copy's but with its own app name and link hosts (17). The
# hub and the app both read it; MC_STATE_DIR is over its (absent) state_dir.
export MC_CONFIG="$work/config.toml"
# The message sound (20): a short WAV, made here.
python3 -c 'import sys, wave; w = wave.open(sys.argv[1], "wb"); w.setnchannels(1); w.setsampwidth(2); w.setframerate(8000); w.writeframes(b"\0\0" * 800); w.close()' "$work/chirp.wav"
cat >"$MC_CONFIG" <<TOML
app_name = "Work Control"
agent_name = "Ada"
session = "ada"
face = "$repo/page/img/mark-192.png"
icon = "$repo/page/img/mark-512.png"
icon_maskable = "$repo/page/img/mark-maskable-512.png"
link_hosts = ["github.com", "example.org"]
message_sound = "$work/chirp.wav"
TOML
probe="$work/probe"
log="$probe/probe.log"
mkdir -p "$probe"
: >"$log"

fail() {
    echo "FAIL: $*"
    echo "--- probe.log"
    cat "$log"
    echo "--- app.log (last 40 lines)"
    tail -40 "$work/app.log" 2>/dev/null
    exit 1
}

# Waits up to $2 seconds for a line matching $1 in probe.log.
wait_for() {
    i=0
    while ! grep -q -- "$1" "$log"; do
        i=$((i + 1))
        [ "$i" -gt "$(($2 * 10))" ] && fail "no \"$1\" after $2 s"
        sleep 0.1
    done
}

# Waits up to $3 seconds for $2 lines matching $1.
wait_count() {
    i=0
    while [ "$(grep -c -- "$1" "$log")" -lt "$2" ]; do
        i=$((i + 1))
        [ "$i" -gt "$(($3 * 10))" ] && fail "fewer than $2 \"$1\" after $3 s"
        sleep 0.1
    done
}

# Runs JS in the page (the probe picks it up within 0.5 s).
page() {
    printf '%s\n' "$1" >"$probe/cmd.js.tmp"
    mv "$probe/cmd.js.tmp" "$probe/cmd.js"
}

report='(m) => window.__TAURI_INTERNALS__.invoke("probe", { text: m })'
card='(() => { const c = document.getElementById("card"); const s = c.querySelector(".card-id"); return c.dataset.item + "/" + (s ? s.textContent : "-"); })()'

"$mc" init >/dev/null
port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
echo '{"agents":[]}' >"$work/agents.json"
MC_PORT="$port" MC_AGENT_STATUS_CMD="cat $work/agents.json" "$mc" serve >"$work/hub.log" 2>&1 &
hub_pid=$!
i=0
until [ -S "$MC_STATE_DIR/hub.sock" ]; do
    i=$((i + 1))
    [ "$i" -gt 50 ] && fail "the hub did not start"
    sleep 0.1
done

add() {
    printf '%s' "$1" | "$mc" item add >/dev/null
}
add '{"kind":"do","title":"Current work","why":"what you are on","urgency":{"level":"whenever"}}'

MCW_PROBE_DIR="$probe" "$app" >"$work/app.log" 2>&1 &
app_pid=$!
wait_count "page load Finished" 1 20
# The page's alert marks live in WebKit's storage for the app, which outlasts this scratch
# store (whose ids start again at D-1): start from none, as on a first run.
page "localStorage.clear(); location.reload();"
wait_count "page load Finished" 2 10
# The page has its first state when the list has a row.
page "(function w() { if (document.querySelector('#list .row')) ($report)('ready ' + $card); else setTimeout(w, 100); })();"
wait_for "^ready D-1/D-1" 10

# WebKit's storage outlasts the scratch store, so the first load (before the clear above) can
# notify for an id an earlier run alerted at another time: the app's notification numbers count
# from here.
n0="$(grep -c '^notify ' "$log" || true)"
n1=$((n0 + 1))
n2=$((n0 + 2))
n3=$((n0 + 3))

# 1. One notification for the urgent arrival, with the window hidden.
add '{"kind":"question","title":"Approve the staging deploy?","why":"marked now","urgency":{"level":"now"},"ask":"Deploy now?","position":1}'
wait_for "notify $n1: Q-2 · Approve the staging deploy? | Marked now.$" 10
page "($report)('hidden ' + document.visibilityState);"
wait_for "^hidden hidden" 5
add '{"kind":"do","title":"Another update","why":"one more frame","urgency":{"level":"whenever"}}'
page "location.reload();"
wait_count "page load Finished" 3 10
page "(function w() { if (document.querySelector('#list .row')) ($report)('reloaded'); else setTimeout(w, 100); })();"
wait_for "^reloaded" 10
add '{"kind":"do","title":"After the reload","why":"one more frame","urgency":{"level":"whenever"}}'
sleep 2
[ "$(grep -c '^notify ' "$log")" = "$n1" ] || fail "expected exactly one notification"

# 2. mcOpenItem opens the card, and it stays. First another card is put on screen (D-1, as
# when the alert came), so the open has something to change.
page "Array.from(document.querySelectorAll('#list .row')).find((r) => r.querySelector('.row-id').textContent === 'D-1').click(); setTimeout(() => ($report)('on ' + $card), 300);"
wait_for "^on D-1/D-1" 5
loads_before="$(grep -c 'page load' "$log")"
page "($report)('before ' + $card); window.mcOpenItem('Q-2'); for (const d of [0, 500, 1000, 2000, 5000]) setTimeout(() => ($report)('at ' + d + ' ' + $card), d);"
wait_for "^at 5000 " 8
for d in 0 500 1000 2000 5000; do
    grep -q "^at $d Q-2/Q-2\$" "$log" || fail "card at $d ms is not Q-2: $(grep "^at $d " "$log")"
done
[ "$(grep -c 'page load' "$log")" = "$loads_before" ] || fail "the page loaded again after mcOpenItem"

# 2b. The same through the window-shown path, simulated in the hidden window: show_window makes
# the page visible and focused (visibilitychange, focus, a resize) and then the app calls
# mcOpenItem; a moment later the user's own focus settles (blur, focus). The card must still be
# the clicked item 5 s later.
page "Array.from(document.querySelectorAll('#list .row')).find((r) => r.querySelector('.row-id').textContent === 'D-1').click(); setTimeout(() => ($report)('shown-on ' + $card), 300);"
wait_for "^shown-on D-1/D-1" 5
loads_before="$(grep -c 'page load' "$log")"
page "Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' }); Object.defineProperty(document, 'hidden', { configurable: true, get: () => false }); document.hasFocus = () => true; document.dispatchEvent(new Event('visibilitychange')); window.dispatchEvent(new Event('focus')); window.dispatchEvent(new Event('resize')); window.mcOpenItem('Q-2'); setTimeout(() => { window.dispatchEvent(new Event('blur')); window.dispatchEvent(new Event('focus')); document.dispatchEvent(new Event('visibilitychange')); }, 700); for (const d of [0, 500, 1000, 2000, 5000]) setTimeout(() => ($report)('shown ' + d + ' ' + $card), d);"
wait_for "^shown 5000 " 8
for d in 0 500 1000 2000 5000; do
    grep -q "^shown $d Q-2/Q-2\$" "$log" || fail "shown path: card at $d ms is not Q-2: $(grep "^shown $d " "$log")"
done
[ "$(grep -c 'page load' "$log")" = "$loads_before" ] || fail "the page loaded again on the shown path"

# 3. A closed or unknown item: no change, no error.
printf '{"text":"yes"}' | "$mc" item decide Q-2 --via session >/dev/null
add '{"kind":"do","title":"Frame after the decision","why":"x","urgency":{"level":"whenever"}}'
sleep 1
page "window.__err = null; window.addEventListener('error', (e) => { window.__err = e.message; }); const was = $card; try { window.mcOpenItem('Q-2'); window.mcOpenItem('Z-999'); window.mcOpenItem(''); window.mcOpenItem(42); } catch (e) { window.__err = String(e); } setTimeout(() => ($report)('closed ' + was + ' -> ' + $card + ' error ' + window.__err), 1000);"
wait_for "^closed " 5
line="$(grep '^closed ' "$log")"
case "$line" in
*"error null") ;;
*) fail "mcOpenItem on a closed or unknown item: $line" ;;
esac
was="$(echo "$line" | sed 's/^closed \([^ ]*\) -> .*/\1/')"
now="$(echo "$line" | sed 's/^closed [^ ]* -> \([^ ]*\) .*/\1/')"
[ "$was" = "$now" ] || fail "mcOpenItem on a closed item moved the card: $line"

# 4. A notification click before the page is ready is kept until it is. Two more urgent
# arrivals: X (notification 2), then Y above it (notification 3, now the top of the queue).
add '{"kind":"question","title":"Second urgent","why":"x","urgency":{"level":"now"},"ask":"Ok?","position":1}'
wait_for "^notify $n2: " 10
x="$(sed -n "s/^notify $n2: \([A-Z]-[0-9]*\) .*/\1/p" "$log")"
add '{"kind":"question","title":"Third urgent, on top","why":"x","urgency":{"level":"now"},"ask":"Ok?","position":1}'
wait_for "^notify $n3: " 10
# The page goes away (a refused path: a bare error, no page script), the click comes, and the
# page comes back: it must open X, not the top item.
loads="$(grep -c 'page load Finished' "$log")"
page "location.href = 'mc://localhost/?away';"
wait_count "page load Finished" $((loads + 1)) 10
echo "$n2" >"$probe/click"
wait_for "notification Some($n2) clicked: Some(\"$x\")" 5
page "location.href = 'mc://localhost/';"
wait_count "page load Finished" $((loads + 2)) 10
page "(function w() { if (document.querySelector('#list .row')) setTimeout(() => ($report)('pending ' + $card), 1500); else setTimeout(w, 100); })();"
wait_for "^pending " 10
grep -q "^pending $x/$x\$" "$log" || fail "a click before the page was ready did not open $x: $(grep '^pending ' "$log")"
# Opened, the page has said so: nothing is left waiting.
page "window.__TAURI_INTERNALS__.invoke('take_pending_open').then((p) => ($report)('left pending ' + p));"
wait_for "^left pending " 5
grep -q "^left pending null\$" "$log" || fail "the opened item is still pending: $(grep '^left pending ' "$log")"

# 5. Reloads leave one stream: the app's own count, and the hub's open connections.
loads="$(grep -c 'page load Finished' "$log")"
for n in 1 2 3 4 5; do
    page "location.reload();"
    wait_count "page load Finished" $((loads + n)) 10
    sleep 0.3
done
sleep 2
page "window.__TAURI_INTERNALS__.invoke('probe_streams').then((n) => ($report)('streams ' + n));"
wait_for "^streams " 5
grep -q "^streams 1\$" "$log" || fail "after 5 reloads the app has $(grep '^streams ' "$log")"
# The hub's end: its sockets on hub.sock, less the listener (the stream, and at most one
# /state poll of the menu bar's in flight).
conns=$(($(lsof -nP -a -U -p "$hub_pid" 2>/dev/null | grep -c 'hub\.sock$') - 1))
[ "$conns" -le 2 ] || fail "after 5 reloads the hub holds $conns socket connections: $(lsof -nP -a -U -p "$hub_pid" 2>/dev/null)"

# 6. The window never leaves the hub's page.
page "location.href = 'https://example.com/';"
sleep 1.5
page "($report)('after navigation ' + location.href);"
wait_for "^after navigation " 5
grep -q "^after navigation mc://localhost/\$" "$log" || fail "navigated away: $(grep '^after navigation ' "$log")"
grep -q "page load .*example.com" "$log" && fail "a page from example.com loaded"

# 7. The scheme forwards only the page's own requests: the adapter, /healthz, the stream and
# pairing are refused before the socket.
page "Promise.all([['GET', '/adapter?session=ada'], ['POST', '/adapter/ack'], ['GET', '/healthz'], ['POST', '/stream'], ['GET', '/pair'], ['GET', '/state?x=1'], ['GET', '/state']].map(([m, p]) => fetch(p, { method: m }).then((r) => m + ' ' + p + ' ' + r.status, () => m + ' ' + p + ' failed'))).then((a) => ($report)('scheme ' + a.join(', ')));"
wait_for "^scheme " 5
grep -q "^scheme GET /adapter?session=ada 403, POST /adapter/ack 403, GET /healthz 403, POST /stream 403, GET /pair 403, GET /state?x=1 403, GET /state 200\$" "$log" ||
    fail "scheme: $(grep '^scheme ' "$log")"

# 8. An item's link opens outside the window, by the page's rule; anything else is refused.
add '{"kind":"do","title":"With a link","why":"x","urgency":{"level":"whenever"},"links":[{"label":"The PR","url":"https://github.com/example/repo/pull/1"}]}'
sleep 1
page "Array.from(document.querySelectorAll('#list .row')).find((r) => r.querySelector('.row-title').textContent === 'With a link').click(); setTimeout(() => { const a = document.querySelector('#card a.link'); if (a) a.click(); window.__TAURI_INTERNALS__.invoke('open_link', { url: 'file:///etc/passwd' }).then(() => ($report)('file link opened'), (e) => ($report)('file link refused: ' + e)); ($report)('after link ' + location.href); }, 500);"
wait_for "^file link " 5
grep -q "^open_link https://github.com/example/repo/pull/1\$" "$log" || fail "the item's link did not go to open_link"
grep -q "^file link refused" "$log" || fail "open_link took a file: URL"
grep -q "^after link mc://localhost/\$" "$log" || fail "the link moved the window: $(grep '^after link ' "$log")"

# 9. Everything the page refers to is allowed and loads: each /path in its HTML, script,
# styles and manifest that names a file (an extension) or a picture (/img/<name>), fetched
# through the scheme.
page "Promise.all(['/', '/app.js', '/app.css', '/manifest.webmanifest'].map((p) => fetch(p).then((r) => r.text()))).then((texts) => { const refs = new Set(['/app.js', '/app.css', '/manifest.webmanifest']); for (const t of texts) for (const m of t.matchAll(/[\"'(](\\/img\\/[a-z]+|\\/[A-Za-z0-9_\\/.-]+\\.(?:png|svg|jpg|jpeg|webp|gif|ico|css|js|webmanifest))[\"')]/g)) refs.add(m[1]); return Promise.all([...refs].map((p) => fetch(p).then((r) => (r.status === 200 && r.headers.get('content-type') ? '' : p + ' ' + r.status), () => p + ' failed'))).then((bad) => ($report)('assets ' + refs.size + ' [' + bad.filter(Boolean).join(', ') + '] ' + [...refs].filter((p) => p.startsWith('/img/')).sort().join(' '))); });"
wait_for "^assets " 5
grep -q "^assets [0-9]* \[\] /img/avatar /img/empty /img/icon-192.png /img/icon-512.png /img/icon-maskable-512.png\$" "$log" || fail "a page asset is refused or missing: $(grep '^assets ' "$log")"

# 13 (run here, before 10-12 restart the hub). Shared docs: the list, a doc and its image
# come through the scheme (GET only, no query); a card's doc link opens the doc in the window, its image shown (as a data: URL).
mkdir -p "$work/docsrc/img"
printf '%s' 'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEklEQVR4nGP4z8AARAwM/xkYAAzxAP+VNqqyAAAAAElFTkSuQmCC' | base64 -D >"$work/docsrc/img/chart.png"
printf '# The window plan\n\n![chart](img/chart.png)\n' >"$work/docsrc/plan.md"
"$mc" doc share "$work/docsrc/plan.md" >/dev/null || fail "mc doc share failed"
add '{"kind":"do","title":"Read the window plan","why":"x","urgency":{"level":"whenever"},"links":[{"label":"Plan","url":"/docs/plan.md"}]}'
sleep 1
page "fetch('/docs/plan.md').then((r) => r.json()).then((d) => { const src = (/src=\"([^\"]+)\"/.exec(d.html) || [])[1] || '/none'; return Promise.all([['GET', '/docs'], ['GET', '/docs/plan.md'], ['GET', src], ['POST', '/docs/plan.md'], ['GET', '/docs/plan.md?x=1']].map(([m, p]) => fetch(p, { method: m }).then((r) => m + ' ' + p.replace(src, 'IMG') + ' ' + r.status + (p === src ? ' ' + r.headers.get('content-type') : ''), () => m + ' ' + p + ' failed'))); }).then((a) => ($report)('docs scheme ' + a.join(', ')));"
wait_for "^docs scheme " 5
grep -q "^docs scheme GET /docs 200, GET /docs/plan.md 200, GET IMG 200 image/png, POST /docs/plan.md 403, GET /docs/plan.md?x=1 403\$" "$log" ||
    fail "docs through the scheme: $(grep '^docs scheme ' "$log")"
page "Array.from(document.querySelectorAll('#list .row')).find((r) => r.querySelector('.row-title').textContent === 'Read the window plan').click(); setTimeout(() => { const a = document.querySelector('#card a[data-doc-link=\"plan.md\"]'); if (a) a.click(); (function w(n) { const i = document.querySelector('#docs img.doc-img'); const t = document.querySelector('#docs .docs-title'); if ((i && i.src.startsWith('data:image/png;base64,') && i.naturalWidth === 2) || n > 50) ($report)('doc in window ' + (t ? t.textContent : '-') + ' ' + (i ? i.src.slice(0, 22) + ' ' + i.naturalWidth : 'no image') + ' ' + location.href); else setTimeout(() => w(n + 1), 100); })(0); }, 500);"
wait_for "^doc in window " 10
grep -q "^doc in window The window plan data:image/png;base64, 2 mc://localhost/\$" "$log" || fail "the doc in the window: $(grep '^doc in window ' "$log")"
page "history.back(); setTimeout(() => ($report)('doc closed ' + document.getElementById('docs').hidden + ' ' + $card), 500);"
wait_for "^doc closed " 5
grep -q "^doc closed true " "$log" || fail "Back did not close the doc: $(grep '^doc closed ' "$log")"

# 14 (also before 10-12). A picture from the agent (Ada here): /uploads/<name> through the scheme (GET only,
# no query; a name the hub would never make is refused by the window); the card's thread
# shows it as a data: URL, and a click opens it full size.
pic_item="$(printf '%s' '{"kind":"do","title":"Look at the window chart","why":"x","urgency":{"level":"whenever"}}' | "$mc" item add | python3 -c 'import json, sys; print(json.load(sys.stdin)["item"]["id"])')"
pic="$(printf '{"itemId":"%s","text":"The chart."}' "$pic_item" | "$mc" say --image "$work/docsrc/img/chart.png" | python3 -c 'import json, sys; print(json.load(sys.stdin)["message"]["images"][0])')"
case "$pic" in *.png) ;; *) fail "mc say --image gave no picture: $pic" ;; esac
sleep 1
page "Promise.all([['GET', '/uploads/$pic'], ['POST', '/uploads/$pic'], ['GET', '/uploads/$pic?x=1'], ['GET', '/uploads/0123456789abcdef0123456789abcdef.png'], ['GET', '/uploads/x.png']].map(([m, p]) => fetch(p, { method: m }).then((r) => m + ' ' + p.replace('$pic', 'PIC') + ' ' + r.status + (r.status === 200 ? ' ' + r.headers.get('content-type') : ''), () => m + ' ' + p + ' failed'))).then((a) => ($report)('pic scheme ' + a.join(', ')));"
wait_for "^pic scheme " 5
grep -q "^pic scheme GET /uploads/PIC 200 image/png, POST /uploads/PIC 403, GET /uploads/PIC?x=1 403, GET /uploads/0123456789abcdef0123456789abcdef.png 404, GET /uploads/x.png 403\$" "$log" ||
    fail "the picture through the scheme: $(grep '^pic scheme ' "$log")"
page "Array.from(document.querySelectorAll('#list .row')).find((r) => r.querySelector('.row-title').textContent === 'Look at the window chart').click(); (function w(n) { const i = document.querySelector('#card .msg-pic img'); if ((i && i.src.startsWith('data:image/png;base64,') && i.naturalWidth === 2) || n > 50) { if (i) i.closest('button').click(); setTimeout(() => { const f = document.querySelector('#docs img.pic-full'); const t = document.querySelector('#docs .docs-title'); ($report)('pic in window ' + (i ? i.src.slice(0, 22) : 'no thumbnail') + ' ' + (t ? t.textContent : '-') + ' ' + (f ? f.naturalWidth : 'no picture')); }, 500); } else setTimeout(() => w(n + 1), 100); })(0);"
wait_for "^pic in window " 10
grep -q "^pic in window data:image/png;base64, Picture from Ada 2\$" "$log" || fail "the picture in the window: $(grep '^pic in window ' "$log")"
page "history.back(); setTimeout(() => ($report)('pic closed ' + document.getElementById('docs').hidden + ' ' + $card), 500);"
wait_for "^pic closed " 5
grep -q "^pic closed true $pic_item/" "$log" || fail "Back did not close the picture: $(grep '^pic closed ' "$log")"

# 15 (also before 10-12). The user's picture: POST /uploads through the scheme (no query); a
# picture picked in the reply box uploads, shows as a thumbnail and can be removed; a Reply
# with only a picture reaches the thread, with the picture in it.
page "fetch('/uploads/$pic').then((r) => r.arrayBuffer()).then((b) => Promise.all([fetch('/uploads', { method: 'POST', body: b }).then((r) => r.json().then((j) => 'POST /uploads ' + r.status + ' ' + (/^[0-9a-f]{32}\\.png\$/.test(j.name || '') ? 'NAME' : JSON.stringify(j)))), fetch('/uploads?x=1', { method: 'POST', body: b }).then((r) => 'POST /uploads?x=1 ' + r.status), fetch('/uploads', { method: 'POST', body: 'not a picture' }).then((r) => r.json().then((j) => 'text ' + r.status + ' ' + j.error))])).then((a) => ($report)('upload scheme ' + a.join(', ')));"
wait_for "^upload scheme " 5
grep -q "^upload scheme POST /uploads 200 NAME, POST /uploads?x=1 403, text 400 picture refused: not a PNG, JPEG, GIF or WebP picture (by its content)\$" "$log" ||
    fail "uploads through the scheme: $(grep '^upload scheme ' "$log")"
pick="const pick = (n) => fetch('/uploads/$pic').then((r) => r.blob()).then((b) => { const dt = new DataTransfer(); for (let k = 0; k < n; k++) dt.items.add(new File([b], 'chart' + k + '.png', { type: 'image/png' })); const f = document.querySelector('#card .card-composer input[type=file]'); f.files = dt.files; f.dispatchEvent(new Event('change')); });"
page "{ $pick pick(2).then(() => (function w(n) { const t = document.querySelectorAll('#card .tray-pic:not(.is-up) img.tray-img'); if (t.length === 2 || n > 80) { document.querySelector('#card .tray-pic [data-action=remove-pic]').click(); setTimeout(() => ($report)('tray ' + t.length + ' then ' + document.querySelectorAll('#card .tray-pic').length + ' ' + (t[0] ? t[0].src.slice(0, 22) : '-')), 300); } else setTimeout(() => w(n + 1), 100); })(0)); }"
wait_for "^tray " 15
grep -q "^tray 2 then 1 data:image/png;base64,\$" "$log" || fail "the reply box's pictures: $(grep '^tray ' "$log")"
page "document.querySelector('#card .card-composer [data-action=reply]').click(); (function w(n) { const m = Array.from(document.querySelectorAll('#card .msg.from-user')).pop(); const i = m && m.querySelector('.msg-pic img'); if ((i && i.naturalWidth === 2) || n > 80) ($report)('sent picture ' + (i ? i.src.slice(0, 22) : 'none') + ' tray ' + document.querySelectorAll('#card .tray-pic').length + ' text ' + (m && m.querySelector('.msg-text') ? 'yes' : 'none')); else setTimeout(() => w(n + 1), 100); })(0);"
wait_for "^sent picture " 15
grep -q "^sent picture data:image/png;base64, tray 0 text none\$" "$log" || fail "a Reply with a picture: $(grep '^sent picture ' "$log")"

# 16 (also before 10-12). Links in a message. Files for each kind of path, one missing.
links="$work/links"
mkdir -p "$links/folder"
printf '# notes\n' >"$links/notes.md"
cp "$work/docsrc/img/chart.png" "$links/chart.png"
printf '%%PDF-1.4\n%%%%EOF\n' >"$links/spec.pdf"
printf '#!/bin/sh\ntouch %s\n' "$links/RAN" >"$links/run.command"
chmod +x "$links/run.command"
real="$(python3 -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$links")"
link_item="$(printf '%s' '{"kind":"do","title":"Links in the thread","why":"x","urgency":{"level":"whenever"}}' | "$mc" item add | python3 -c 'import json, sys; print(json.load(sys.stdin)["item"]["id"])')"
python3 -c 'import json, sys; print(json.dumps({"itemId": sys.argv[1], "text": "See https://example.com/a?b=1. Also (codex://threads/abc-123), %s/notes.md:12: %s/chart.png %s/spec.pdf %s/run.command %s/folder %s/missing.md and http://example.com plus https://github.com@evil.example and [label](https://example.org/x)." % ((sys.argv[2],) * 6)}))' "$link_item" "$links" | "$mc" say >/dev/null
sleep 1
page "Array.from(document.querySelectorAll('#list .row')).find((r) => r.querySelector('.row-title').textContent === 'Links in the thread').click(); (function w(n) { const m = Array.from(document.querySelectorAll('#card .msg.from-agent')).pop(); if ((m && m.querySelector('.path-link')) || n > 50) { const a = Array.from(m ? m.querySelectorAll('.msg-text a') : []); ($report)('msg links ' + a.map((x) => x.className + '=' + x.textContent).join(' | ')); a.forEach((x) => x.click()); setTimeout(() => ($report)('after msg links ' + location.href + ' flash ' + (document.getElementById('flash') || {}).textContent), 800); } else setTimeout(() => w(n + 1), 100); })(0);"
wait_for "^after msg links " 15
want="msg links msg-link=https://example.com/a?b=1 | msg-link=codex://threads/abc-123 | path-link=$links/notes.md:12 | path-link=$links/chart.png | path-link=$links/spec.pdf | path-link=$links/run.command | path-link=$links/folder | path-link=$links/missing.md | msg-link=https://example.org/x"
grep -qxF "$want" "$log" || fail "the message's links: $(grep '^msg links ' "$log")"
page "{ const a = Array.from(document.querySelectorAll('#card .msg.from-agent .path-link')).find((x) => x.textContent.endsWith('notes.md:12')); ($report)('path tail ' + (a && a.nextSibling ? JSON.stringify(a.nextSibling.textContent.slice(0, 2)) : 'none')); }"
wait_for "^path tail " 5
grep -qxF 'path tail ": "' "$log" || fail "the colon after a path's line number: $(grep '^path tail ' "$log")"
for line in "open_link https://example.com/a?b=1" "open_link codex://threads/abc-123" "open_link https://example.org/x" "open_path -t $real/notes.md" "open_path $real/chart.png" "open_path $real/spec.pdf" "open_path -R $real/run.command" "open_path $real/folder"; do
    grep -qxF "$line" "$log" || fail "no \"$line\""
done
grep -q "^after msg links mc://localhost/ flash .*Not opened: $links/missing.md · not found" "$log" || fail "a missing file: $(grep '^after msg links ' "$log")"
[ -e "$links/RAN" ] && fail "the .command file ran"
page "{ const i = window.__TAURI_INTERNALS__; Promise.all([i.invoke('open_link', { url: 'https://example.net/' }).then(() => 'item ok', (e) => 'item refused'), i.invoke('open_link', { url: 'https://user@example.net/', message: true }).then(() => 'user ok', () => 'user refused'), i.invoke('open_link', { url: 'http://example.net/', message: true }).then(() => 'http ok', () => 'http refused'), i.invoke('open_path', { path: 'relative/x.md' }).then(() => 'relative ok', (e) => 'relative ' + e)]).then((a) => ($report)('link rules ' + a.join(', '))); }"
wait_for "^link rules " 5
grep -qxF "link rules item refused, user refused, http refused, relative not a local path" "$log" || fail "the window's link rules: $(grep '^link rules ' "$log")"

# 17. The settings file: with one hub open the window's title is its app_name, and so is its
# tab's; an item link goes by link_hosts (example.org is in them; linear.app, a default, is not).
grep -qxF 'window title "Work Control"' "$log" || fail "the window's title: $(grep '^window title ' "$log")"
grep -qE '^tab localhost "Work Control( ● [0-9]+)?"$' "$log" || fail "the tab's title: $(grep '^tab localhost ' "$log")"
page "{ const i = window.__TAURI_INTERNALS__; Promise.all([i.invoke('open_link', { url: 'https://docs.example.org/a' }).then(() => 'example.org ok', () => 'example.org refused'), i.invoke('open_link', { url: 'https://linear.app/x' }).then(() => 'linear.app ok', () => 'linear.app refused')]).then((a) => ($report)('host rules ' + a.join(', '))); }"
wait_for "^host rules " 5
grep -qxF "host rules example.org ok, linear.app refused" "$log" || fail "the window's link hosts: $(grep '^host rules ' "$log")"
grep -qxF "open_link https://docs.example.org/a" "$log" || fail "the configured host's link did not go to open_link"

# 18. ⌘N is Add in the window: from the card's reply box (its draft stays), Add opens with the
# cursor in the title; ⌘N with Add open puts the cursor back in the title; Esc, and adding,
# put it back in the card's box. In a doc it does nothing. The + button's title names it.
cmdn="const cmdN = (t) => t.dispatchEvent(new KeyboardEvent('keydown', { key: 'n', code: 'KeyN', metaKey: true, bubbles: true, cancelable: true })); const box = () => document.querySelector('#card .card-composer textarea'); const where = () => { const a = document.activeElement; return a === box() ? 'box' : a && a.id ? a.id : a ? a.tagName : '-'; }; const adding = () => document.body.classList.contains('m-adding');"
page "{ $cmdn Array.from(document.querySelectorAll('#list .row')).find((r) => r.querySelector('.row-id').textContent === 'D-1').click(); setTimeout(() => { const b = box(); b.value = 'a draft'; b.dispatchEvent(new Event('input')); b.focus(); cmdN(b); setTimeout(() => { const r1 = where() + ' ' + adding() + ' ' + box().value; box().focus(); cmdN(box()); setTimeout(() => { const r2 = where() + ' ' + adding(); document.getElementById('add-title').dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true, cancelable: true })); setTimeout(() => { const r3 = where() + ' ' + adding() + ' ' + box().value; ($report)('cmd-n ' + r1 + ' | ' + r2 + ' | ' + r3 + ' | ' + document.getElementById('add-fab').title); }, 300); }, 300); }, 300); }, 500); }"
wait_for "^cmd-n " 5
grep -qxF "cmd-n add-title true a draft | add-title true | box false a draft | Add my own item (⌘N)" "$log" || fail "⌘N opens Add: $(grep '^cmd-n ' "$log")"
page "{ $cmdn cmdN(box()); setTimeout(() => { const t = document.getElementById('add-title'); t.value = 'Added with cmd N'; document.getElementById('add').requestSubmit(); (function w(n) { if (!adding() || n > 30) ($report)('cmd-n added ' + where() + ' ' + adding() + ' ' + box().value); else setTimeout(() => w(n + 1), 100); })(0); }, 300); }"
wait_for "^cmd-n added " 5
grep -qxF "cmd-n added box false a draft" "$log" || fail "after adding with ⌘N: $(grep '^cmd-n added ' "$log")"
"$mc" export | grep -q '"title": *"Added with cmd N"' || fail "⌘N's Add did not reach the hub"
page "{ $cmdn Array.from(document.querySelectorAll('#list .row')).find((r) => r.querySelector('.row-title').textContent === 'Read the window plan').click(); setTimeout(() => { document.querySelector('#card a[data-doc-link=\"plan.md\"]').click(); setTimeout(() => { const open = !document.getElementById('docs').hidden; cmdN(document.body); setTimeout(() => { ($report)('cmd-n in doc ' + open + ' ' + adding()); history.back(); }, 300); }, 500); }, 500); }"
wait_for "^cmd-n in doc " 5
grep -qxF "cmd-n in doc true false" "$log" || fail "⌘N in a doc: $(grep '^cmd-n in doc ' "$log")"
page "($report)('cmd-n draft cleanup'); const b = document.querySelector('#card .card-composer textarea'); if (b) { b.value = ''; b.dispatchEvent(new Event('input')); }"
wait_for "^cmd-n draft cleanup" 5

# 19. The menu bar (probe.log, written at start): the default menu, with Edit's Undo and Redo
# the page's own items, in their places. Predefined items keep the system's keys (Hide ⌘H,
# Quit ⌘Q, Close Window ⌘W, Minimize ⌘M); the only own items are Undo (⌘Z) and Redo (⇧⌘Z),
# so none takes ⌘J, ⌘K, ⌘G, ⌘F, ⌘R, ⌘N or ⌘↩ from the page.
grep -q '^menu [^:]*: predefined Hide ' "$log" || fail "no Hide (⌘H) in the app menu: $(grep '^menu ' "$log")"
grep -q '^menu [^:]*: predefined Quit ' "$log" || fail "no Quit (⌘Q) in the app menu: $(grep '^menu ' "$log")"
grep -qxF 'menu File: predefined Close Window' "$log" || fail "no Close Window (⌘W) in File: $(grep '^menu ' "$log")"
grep -qxF 'menu Window: predefined Minimize' "$log" || fail "no Minimize (⌘M) in Window: $(grep '^menu ' "$log")"
# The menus are built again when a hub's count changes (16.2): the last build is the menu now.
edit="$(grep '^menu Edit: ' "$log" | tail -7 | sed 's/^menu Edit: //' | tr '\n' '|')"
[ "$edit" = "own mc-undo Undo CmdOrCtrl+Z|own mc-redo Redo CmdOrCtrl+Shift+Z|predefined |predefined Cut|predefined Copy|predefined Paste|predefined Select All|" ] || fail "the Edit menu: $edit"
[ "$(grep '^menu [^:]*: own ' "$log" | sort -u | wc -l | tr -d ' ')" -eq 2 ] || fail "own menu items besides Undo and Redo: $(grep '^menu [^:]*: own ' "$log")"
grep -q '^menu [^:]*: other' "$log" && fail "an item that is neither predefined nor own: $(grep '^menu ' "$log")"
# A Done in the page, then: a ⌘Z keydown alone runs nothing (the window leaves it to the
# menu, so it is not prevented); choosing Undo runs mcUndo once and the Done is undone; Redo
# does it again.
uid="$(printf '%s' '{"kind":"do","title":"Undone by the menu","why":"menu check","urgency":{"level":"today"}}' | "$mc" item add | python3 -c 'import json, sys; print(json.load(sys.stdin)["item"]["id"])')"
state_of() { "$mc" item show "$1" | python3 -c 'import json, sys; print(json.load(sys.stdin)["item"]["state"])'; }
wait_state() {
    i=0
    while [ "$(state_of "$1")" != "$2" ]; do
        i=$((i + 1))
        [ "$i" -gt 50 ] && fail "$1 is $(state_of "$1"), not $2: $3"
        sleep 0.1
    done
}
choose() {
    printf '%s\n' "$1" >"$probe/menu.tmp"
    mv "$probe/menu.tmp" "$probe/menu"
}
page "(function w(n) { const r = Array.from(document.querySelectorAll('#list .row')).find((r) => r.querySelector('.row-id').textContent === '$uid'); if (!r) { if (n < 50) setTimeout(() => w(n + 1), 100); return; } r.click(); setTimeout(() => { document.querySelector('#card [data-action=done]').click(); ($report)('menu done clicked'); }, 500); })(0);"
wait_for "^menu done clicked" 10
wait_state "$uid" done "the page's Done"
page "{ const z = new KeyboardEvent('keydown', { key: 'z', code: 'KeyZ', metaKey: true, bubbles: true, cancelable: true }); const sz = new KeyboardEvent('keydown', { key: 'z', code: 'KeyZ', metaKey: true, shiftKey: true, bubbles: true, cancelable: true }); document.body.dispatchEvent(z); document.body.dispatchEvent(sz); setTimeout(() => ($report)('menu keydown prevented ' + z.defaultPrevented + ' ' + sz.defaultPrevented), 1000); }"
wait_for "^menu keydown prevented " 5
grep -qxF "menu keydown prevented false false" "$log" || fail "⌘Z's keydown in the window: $(grep '^menu keydown prevented ' "$log")"
[ "$(state_of "$uid")" = done ] || fail "a ⌘Z keydown alone undid the Done in the window"
page "{ const o = window.mcUndo; window.__mu = 0; window.mcUndo = () => { window.__mu++; return o(); }; ($report)('menu counter ' + typeof o); }"
wait_for "^menu counter " 5
grep -qxF "menu counter function" "$log" || fail "the page has no mcUndo: $(grep '^menu counter ' "$log")"
page "document.activeElement.blur(); ($report)('menu focus out');"
wait_for "^menu focus out" 5
choose mc-undo
wait_state "$uid" open "the menu's Undo"
sleep 1
page "($report)('menu undo ran ' + window.__mu + ' ' + document.getElementById('flash').innerText.trim());"
wait_for "^menu undo ran " 5
grep -qxF "menu undo ran 1 Undid Done on $uid" "$log" || fail "the menu's Undo: $(grep '^menu undo ran ' "$log")"
choose mc-redo
wait_state "$uid" done "the menu's Redo"
sleep 1
page "($report)('menu redo ' + document.getElementById('flash').innerText.trim());"
wait_for "^menu redo " 5
grep -qxF "menu redo Redid Done on $uid" "$log" || fail "the menu's Redo: $(grep '^menu redo ' "$log")"
# With the cursor in a reply box the menu's Undo and Redo are the text's: the words go and come
# back, and the Done stays done, also when Undo is chosen again with the box already empty.
page "{ const t = document.querySelector('#card .card-composer textarea'); t.blur(); t.focus(); ($report)('menu text typed ' + document.execCommand('insertText', false, 'typed words') + ' ' + t.value + '|' + (document.activeElement === t)); }"
wait_for "^menu text typed " 5
grep -qxF "menu text typed true typed words|true" "$log" || fail "typing in the box: $(grep '^menu text typed ' "$log")"
box_is() {
    page "(function w(n) { const v = document.querySelector('#card .card-composer textarea').value; if (v === '$2' || n > 30) ($report)('menu text $1 [' + v + ']'); else setTimeout(() => w(n + 1), 100); })(0);"
    wait_for "^menu text $1 " 6
    grep -qxF "menu text $1 [$2]" "$log" || fail "the box after $1: $(grep "^menu text $1 " "$log")"
}
choose mc-undo
box_is undo ""
choose mc-undo
sleep 1.5
[ "$(state_of "$uid")" = done ] || fail "the menu's Undo in an emptied box undid the Done"
choose mc-redo
box_is redo "typed words"
choose mc-undo
box_is again ""
[ "$(state_of "$uid")" = done ] || fail "the menu's text undo reached the queue"

# 10. A stream asked for while the hub is not answering (stopped: it accepts, never replies)
# is registered at once, so a page load ends it; once the hub answers the page has one stream.
# (A reload would not do here: its own GET / waits on the stopped hub.)
kill -STOP "$hub_pid"
page "const i = window.__TAURI_INTERNALS__; const cb = i.transformCallback(() => {}); i.invoke('stream_open', { onFrame: '__CHANNEL__:' + cb }).then((r) => ($report)('stalled opened ' + r.id), (e) => ($report)('stalled ended ' + e)); setTimeout(() => i.invoke('probe_streams').then((n) => ($report)('while stalled ' + n)), 700);"
wait_for "^while stalled " 5
grep -q "^while stalled 2\$" "$log" || { kill -CONT "$hub_pid"; fail "a stream waiting on the hub is not registered: $(grep '^while stalled ' "$log")"; }
# A page load ends it while the hub is still stopped (the refused path loads without the hub).
loads="$(grep -c 'page load Finished' "$log")"
page "location.href = 'mc://localhost/?away';"
wait_count "page load Finished" $((loads + 1)) 5
page "window.__TAURI_INTERNALS__.invoke('probe_streams').then((n) => ($report)('after the page went ' + n));"
wait_for "^after the page went " 5
grep -q "^after the page went 0\$" "$log" || { kill -CONT "$hub_pid"; fail "a stream waiting on the stopped hub outlived its page: $(grep '^after the page went ' "$log")"; }
grep -q "^stalled opened " "$log" && { kill -CONT "$hub_pid"; fail "the stalled stream opened for a page that had gone"; }
kill -CONT "$hub_pid"
page "location.href = 'mc://localhost/';"
wait_count "page load Finished" $((loads + 2)) 20
page "(function w() { if (document.querySelector('#list .row')) ($report)('ready again'); else setTimeout(w, 100); })();"
wait_for "^ready again" 20
sleep 1
page "window.__TAURI_INTERNALS__.invoke('probe_streams').then((n) => ($report)('streams after stall ' + n));"
wait_for "^streams after stall " 5
grep -q "^streams after stall 1\$" "$log" || fail "after the stall the app has $(grep '^streams after stall ' "$log")"

# 11. The hub restarts: the stream ends (EOF), the page reconnects, and the ended stream's
# pagehide listener is gone (one added for the new stream, one removed for the old).
page "window.__ph = { add: 0, rm: 0 }; const a = window.addEventListener, r = window.removeEventListener; window.addEventListener = function (t, ...x) { if (t === 'pagehide') window.__ph.add++; return a.call(this, t, ...x); }; window.removeEventListener = function (t, ...x) { if (t === 'pagehide') window.__ph.rm++; return r.call(this, t, ...x); }; ($report)('listeners watched');"
wait_for "^listeners watched" 5
kill "$hub_pid"
wait "$hub_pid" 2>/dev/null || true
MC_PORT="$port" MC_AGENT_STATUS_CMD="cat $work/agents.json" "$mc" serve >>"$work/hub.log" 2>&1 &
hub_pid=$!
sleep 4
page "window.__TAURI_INTERNALS__.invoke('probe_streams').then((n) => ($report)('after restart ' + n + ' streams, pagehide +' + window.__ph.add + ' -' + window.__ph.rm));"
wait_for "^after restart " 5
grep -q "^after restart 1 streams, pagehide +1 -1\$" "$log" || fail "after a hub restart: $(grep '^after restart ' "$log")"

# 12a. The hub restarts quickly: the click for X during the reconnect's backoff opens X on the
# new connection's first state, in the same page (no reload). Y is on screen before.
y="$(sed -n "s/^notify $n3: \([A-Z]-[0-9]*\) .*/\1/p" "$log")"
page "Array.from(document.querySelectorAll('#list .row')).find((r) => r.querySelector('.row-id').textContent === '$y').click(); setTimeout(() => ($report)('before quick restart ' + $card), 500);"
wait_for "^before quick restart " 5
grep -q "^before quick restart $y/$y\$" "$log" || fail "could not put $y on screen: $(grep '^before quick restart ' "$log")"
loads="$(grep -c 'page load Started' "$log")"
kill "$hub_pid"
wait "$hub_pid" 2>/dev/null || true
sleep 0.2
echo "$n2" >"$probe/click"
MC_PORT="$port" MC_AGENT_STATUS_CMD="cat $work/agents.json" "$mc" serve >>"$work/hub.log" 2>&1 &
hub_pid=$!
wait_count "notification Some($n2) clicked: Some(\"$x\")" 2 5
sleep 3
[ "$(grep -c 'page load Started' "$log")" -eq "$loads" ] || fail "the quick restart reloaded the page (the case 12a needs the same page)"
page "($report)('after quick restart ' + $card);"
wait_for "^after quick restart " 5
grep -q "^after quick restart $x/$x\$" "$log" || fail "a click during the reconnect was not opened on the new connection: $(grep '^after quick restart ' "$log")"

# 12b. The hub goes away: the stream ends and the page is reconnecting on its old state when the
# click for X comes. It must stay pending through the failed reconnect ("Hub down") and open X
# once the hub is back (the page's default card is the top item, not X).
kill "$hub_pid"
wait "$hub_pid" 2>/dev/null || true
sleep 0.3
echo "$n2" >"$probe/click"
wait_count "notification Some($n2) clicked: Some(\"$x\")" 3 5
sleep 3
MC_PORT="$port" MC_AGENT_STATUS_CMD="cat $work/agents.json" "$mc" serve >>"$work/hub.log" 2>&1 &
hub_pid=$!
i=0
until grep -q "^back after the stall .*" "$log"; do
    i=$((i + 1))
    [ "$i" -gt 20 ] && fail "the page did not come back after the hub restarted"
    page "(function w() { if (document.querySelector('#list .row')) setTimeout(() => ($report)('back after the stall ' + $card), 1500); else setTimeout(w, 100); })();"
    sleep 1
done
first="$(grep '^back after the stall ' "$log" | head -1)"
[ "$first" = "back after the stall $x/$x" ] || fail "a click while reconnecting was lost: $first"
page "window.__TAURI_INTERNALS__.invoke('take_pending_open').then((p) => ($report)('left after the stall ' + p));"
wait_for "^left after the stall " 5
grep -q "^left after the stall null\$" "$log" || fail "the click is still pending after it opened: $(grep '^left after the stall ' "$log")"

# 20. The sound for a message. The window is hidden, so no thread is watched: a message from the
# agent makes the page call play_sound, which logs the settings' file. The menu's "Sound for
# messages" turns it off, the prefs file (in the probe folder) keeps that across a restart, and
# on again with no message_sound in the settings it is the Mac's alert sound.
# A reload first: the page's 5 s between sounds starts again, and its first state is silent.
loads="$(grep -c 'page load Finished' "$log")"
page "location.reload();"
wait_count "page load Finished" $((loads + 1)) 10
page "(function w() { if (document.querySelector('#list .row')) ($report)('sound ready'); else setTimeout(w, 100); })();"
wait_for "^sound ready" 10
files="$(grep -c "^sound file $work/chirp.wav\$" "$log" || true)"
snd_item="$(printf '%s' '{"kind":"do","title":"A thread for the sound","why":"x","urgency":{"level":"whenever"}}' | "$mc" item add | python3 -c 'import json, sys; print(json.load(sys.stdin)["item"]["id"])')"
printf '{"itemId":"%s","text":"A message for the sound."}' "$snd_item" | "$mc" say >/dev/null
wait_count "^sound file $work/chirp.wav\$" $((files + 1)) 10
choose mc-sound
wait_for "^sound for messages off\$" 5
page "window.__TAURI_INTERNALS__.invoke('play_sound').then(() => ($report)('sound asked off'));"
wait_for "^sound asked off" 5
grep -qx "sound off" "$log" || fail "the switch off: $(grep '^sound ' "$log")"
grep -qxF '{"sound":false}' "$probe/prefs.json" || fail "the prefs file: $(cat "$probe/prefs.json" 2>&1)"
kill "$app_pid"
wait "$app_pid" 2>/dev/null || true
grep -v '^message_sound' "$MC_CONFIG" >"$work/config-beep.toml"
loads="$(grep -c 'page load Finished' "$log")"
MC_CONFIG="$work/config-beep.toml" MCW_PROBE_DIR="$probe" "$app" >>"$work/app.log" 2>&1 &
app_pid=$!
wait_count "page load Finished" $((loads + 1)) 20
page "window.__TAURI_INTERNALS__.invoke('play_sound').then(() => ($report)('sound asked restarted'));"
wait_for "^sound asked restarted" 5
[ "$(grep -cx 'sound off' "$log")" = 2 ] || fail "after a restart the sound is not still off: $(grep '^sound ' "$log")"
choose mc-sound
wait_for "^sound for messages on\$" 5
page "window.__TAURI_INTERNALS__.invoke('play_sound').then(() => ($report)('sound asked on'));"
wait_for "^sound asked on" 5
grep -qx "sound beep" "$log" || fail "on with no message_sound: $(grep '^sound ' "$log")"

# 21. A remote hub (slice 16). A second scratch hub (B) with phone access set up for the
# tailnet name hub-a.test.ts.net, behind a TLS front that stands in for `tailscale serve`
# (examples/tls_front: a test certificate from a test CA made here, the tailnet login added).
# The app trusts only that CA and connects that name to the front (MCW_TEST_CA,
# MCW_TEST_CONNECT: debug builds in probe mode only). Its token goes to the Keychain under the
# test-only service, and Remove hub deletes it.
front="$here/target/debug/examples/tls_front"
[ -x "$front" ] || fail "build the TLS front first: cargo build --example tls_front"
ossl=/usr/bin/openssl
mkcert() { # $1 name, $2 CA name (made once), $3 host
    [ -f "$work/$2.pem" ] || "$ossl" req -x509 -newkey rsa:2048 -nodes -keyout "$work/$2.key" -out "$work/$2.pem" -days 2 -subj "/CN=$2" -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign" >/dev/null 2>&1
    "$ossl" req -newkey rsa:2048 -nodes -keyout "$work/$1.key" -out "$work/$1.csr" -subj "/CN=$3" >/dev/null 2>&1
    printf 'subjectAltName=DNS:%s\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' "$3" >"$work/$1.ext"
    "$ossl" x509 -req -in "$work/$1.csr" -CA "$work/$2.pem" -CAkey "$work/$2.key" -CAcreateserial -out "$work/$1.pem" -days 2 -extfile "$work/$1.ext" >/dev/null 2>&1
}
mkcert srv testca hub-a.test.ts.net
mkcert other otherca hub-a.test.ts.net
mkcert srvc testca hub-c.test.ts.net
free_port() { python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'; }
bport="$(free_port)"
bphone="$(free_port)"
fport="$(free_port)"
oport="$(free_port)"
cport="$(free_port)"
cphone="$(free_port)"
cfport="$(free_port)"
cat >"$work/config-b.toml" <<TOML
app_name = "Remote Control"
agent_name = "Bo"
session = "bo"
link_hosts = ["example.net"]
phone_host = "hub-a.test.ts.net"
tailscale_login = "tester@example.com"
TOML
mcb() { MC_STATE_DIR="$work/state-b" MC_CONFIG="$work/config-b.toml" "$mc" "$@"; }
mcb init >/dev/null
# A second remote hub (C), for storage kept apart between remote hubs.
sed -e 's/^app_name = .*/app_name = "Third Control"/' -e 's/hub-a\.test/hub-c.test/' "$work/config-b.toml" >"$work/config-c.toml"
mcc() { MC_STATE_DIR="$work/state-c" MC_CONFIG="$work/config-c.toml" "$mc" "$@"; }
mcc init >/dev/null
MC_STATE_DIR="$work/state-c" MC_CONFIG="$work/config-c.toml" MC_PORT="$cport" MC_PHONE_PORT="$cphone" MC_AGENT_STATUS_CMD="cat $work/agents.json" "$mc" serve >"$work/hub-c.log" 2>&1 &
hubc_pid=$!
"$front" "127.0.0.1:$cfport" "$work/srvc.pem" "$work/srvc.key" tester@example.com "127.0.0.1:$cphone" >"$work/front-c.log" 2>&1 &
frontc_pid=$!
MC_STATE_DIR="$work/state-b" MC_CONFIG="$work/config-b.toml" MC_PORT="$bport" MC_PHONE_PORT="$bphone" MC_AGENT_STATUS_CMD="cat $work/agents.json" "$mc" serve >"$work/hub-b.log" 2>&1 &
hubb_pid=$!
"$front" "127.0.0.1:$fport" "$work/srv.pem" "$work/srv.key" tester@example.com "127.0.0.1:$bphone" >"$work/front.log" 2>&1 &
front_pid=$!
"$front" "127.0.0.1:$oport" "$work/other.pem" "$work/other.key" tester@example.com "127.0.0.1:$bphone" >"$work/front-other.log" 2>&1 &
other_pid=$!
i=0
until grep -q '^listening' "$work/front.log" && grep -q '^listening' "$work/front-other.log" && grep -q '^listening' "$work/front-c.log" && [ -S "$work/state-b/hub.sock" ] && [ -S "$work/state-c/hub.sock" ]; do
    i=$((i + 1))
    [ "$i" -gt 100 ] && fail "hub B or the TLS front did not start: $(cat "$work/hub-b.log" "$work/front.log")"
    sleep 0.1
done
printf '%s' '{"kind":"question","title":"Remote urgent question","why":"on hub B","urgency":{"level":"now"},"ask":"Go?","position":1}' | mcb item add >/dev/null
bkey="$(python3 -c 'import sys
h = 0xcbf29ce484222325
for b in sys.argv[1].encode():
    h ^= b
    h = (h * 0x100000001b3) % (1 << 64)
print("h%016x" % h)' hub-a.test.ts.net)"
ckey="$(python3 -c 'import sys
h = 0xcbf29ce484222325
for b in sys.argv[1].encode():
    h ^= b
    h = (h * 0x100000001b3) % (1 << 64)
print("h%016x" % h)' hub-c.test.ts.net)"
macos="" # the macOS major version the app is told it runs on (the seam), if set
restart_app() { # the app again, hub A's front at $1 (hub C's is fixed); $2 pages load (one each open hub)
    kill "$app_pid"
    wait "$app_pid" 2>/dev/null || true
    loads="$(grep -c 'page load Finished' "$log")"
    MCW_PROBE_OFFSCREEN="$offscreen" MCW_TEST_MACOS="$macos" MCW_TEST_CA="$work/testca.pem" MCW_TEST_CONNECT="hub-a.test.ts.net=127.0.0.1:$1,hub-c.test.ts.net=127.0.0.1:$cfport" MCW_PROBE_DIR="$probe" "$app" >>"$work/app.log" 2>&1 &
    app_pid=$!
    wait_count "page load Finished" $((loads + ${2:-1})) 20
}
offscreen=""
front_is() { # the hub in front, as hubs.json keeps it
    [ "$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["main"])' "$probe/hubs.json")" = "$1" ]
}
open_is() { # the open hubs, as open.json keeps them (keys, space-separated, in order)
    [ "$(python3 -c 'import json, sys; print(" ".join(json.load(open(sys.argv[1]))["open"]))' "$probe/open.json")" = "$1" ]
}
come_forward() { # chooses the open hub $1 in the menu: it comes forward, and nothing loads again
    starts="$(grep -c 'page load Started' "$log")"
    fwd="$(grep -c "^hub forward $1\$" "$log" || true)"
    choose "hub:$1"
    wait_count "^hub forward $1\$" $((fwd + 1)) 5
    sleep 0.5
    [ "$(grep -c 'page load Started' "$log")" = "$starts" ] || fail "choosing the open hub $1 loaded a page"
    front_is "$1" || fail "after choosing $1 the hub in front is $(cat "$probe/hubs.json")"
}
restart_app "$fport"
# The local count alone, before the remote hub is added.
sleep 3
local_urgent="$(grep '^menu bar ' "$log" | tail -1 | tr -cd '0-9')"
local_urgent="${local_urgent:-0}"

# 21a. The clipboard is not trusted: not a pairing link, nothing is asked or sent.
printf '%s' "https://evil.example.com/#pair=0123456789abcdef0123456789abcdef" >"$probe/clipboard"
choose hub-add
wait_for "^tell The clipboard does not hold a pairing link" 10
grep -q '^ask ' "$log" && fail "asked for a link that is not a pairing link"
# A pairing link, but the user says no: nothing is paired.
link="$(mcb pair --mac 2>/dev/null | python3 -c 'import json, sys; print(json.load(sys.stdin)["url"])')"
case "$link" in "https://hub-a.test.ts.net/#pair="*) ;; *) fail "mc pair --mac: $link" ;; esac
printf '%s\n' "$link" >"$probe/clipboard"
echo no >"$probe/answer"
choose hub-add
wait_for "^ask Pair with the hub at hub-a.test.ts.net?" 10
sleep 2
grep -q '^hub added' "$log" && fail "paired after the user said no"
[ "$(mcb auth list | python3 -c 'import json, sys; print(len(json.load(sys.stdin)["sessions"]))')" = 0 ] || fail "a session on hub B after no"
# Yes: paired, kept, and opened as a tab in front (the local hub stays open behind it).
echo yes >"$probe/answer"
choose hub-add
wait_for "^hub added $bkey hub-a.test.ts.net Remote Control\$" 15
wait_for "^hub chosen $bkey\$" 5
wait_for "page load Finished mc://$bkey/" 10
mcb auth list | python3 -c '
import json, sys
s = json.load(sys.stdin)["sessions"]
assert len(s) == 1 and s[0]["client"] == "phone" and s[0]["label"] == "Mac", s' || fail "hub B's session for the app: $(mcb auth list)"
# The list holds address, label and key only; no token anywhere in the app's files or logs.
python3 -c '
import json, sys
l = json.load(open(sys.argv[1]))
assert l == {"main": sys.argv[2], "remotes": [{"key": sys.argv[2], "host": "hub-a.test.ts.net", "label": "Remote Control"}]}, l' "$probe/hubs.json" "$bkey" || fail "hubs.json: $(cat "$probe/hubs.json")"
if grep -Eq '[0-9a-f]{64}' "$probe/hubs.json" "$log" "$work/app.log"; then fail "something token-shaped in the app's files or logs"; fi

# 21b. The remote page works through the app: its rows, its live stream, an action (recorded
# on hub B as the Mac's).
page "(function w(n) { const r = Array.from(document.querySelectorAll('#list .row')).find((r) => r.textContent.includes('Remote urgent question')); if (r) ($report)('remote ready ' + location.host + ' ' + document.title); else if (n < 100) setTimeout(() => w(n + 1), 100); else ($report)('remote not ready ' + document.body.innerText.slice(0, 200)); })(0);"
wait_for "^remote ready $bkey " 15
grep -q "^remote ready $bkey .*Remote Control" "$log" || fail "the remote page's title: $(grep '^remote ready' "$log")"
bitem="$(printf '%s' '{"kind":"do","title":"Arrived over the stream","why":"live","urgency":{"level":"whenever"}}' | mcb item add | python3 -c 'import json, sys; print(json.load(sys.stdin)["item"]["id"])')"
page "(function w(n) { if (Array.from(document.querySelectorAll('#list .row')).some((r) => r.textContent.includes('Arrived over the stream'))) ($report)('remote live'); else if (n < 100) setTimeout(() => w(n + 1), 100); })(0);"
wait_for "^remote live" 15
page "fetch('/events', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ id: crypto.randomUUID(), type: 'message', itemId: '$bitem', payload: { text: 'From the app' } }) }).then((r) => ($report)('remote event ' + r.status));"
wait_for "^remote event " 10
grep -qE "^remote event 20[01]\$" "$log" || fail "an action on the remote hub: $(grep '^remote event ' "$log")"
mcb item show "$bitem" | python3 -c '
import json, sys
v = json.load(sys.stdin)
d = [e.get("device") for e in v["events"] if e["type"] == "message"]
assert d == ["mac"], d' || fail "the action's device on hub B: $(mcb item show "$bitem")"

# 21c. What the remote page may not do (decided by its webview's hub, not by the page).
page "const i = window.__TAURI_INTERNALS__; i.invoke('open_path', { path: '/etc/hosts' }).then(() => ($report)('rp opened'), (e) => ($report)('rp refused ' + e));"
wait_for "^rp " 5
grep -q "^rp refused " "$log" || fail "a remote page opened a local path: $(grep '^rp ' "$log")"
for u in "https://example.net/ok" "https://www.example.net/also" "https://github.com/acme" "https://example.com/msg" "codex://threads/abc" "http://example.net/x"; do
    page "window.__TAURI_INTERNALS__.invoke('open_link', { url: '$u', message: true }).then(() => ($report)('rl ok $u'), () => ($report)('rl refused $u'));"
    wait_for "^rl [a-z]* $u\$" 5
done
for u in "https://example.net/ok" "https://www.example.net/also"; do
    grep -qxF "rl ok $u" "$log" && grep -qxF "open_link $u" "$log" || fail "a link on hub B's list was refused: $u"
done
for u in "https://github.com/acme" "https://example.com/msg" "codex://threads/abc" "http://example.net/x"; do
    grep -qxF "rl refused $u" "$log" || fail "a remote page opened $u"
done
# A local path in a remote hub's message stays text.
printf '{"itemId":"%s","text":"See /etc/hosts and ~/notes/plan.md here."}' "$bitem" | mcb say >/dev/null
page "(function w(n) { const r = Array.from(document.querySelectorAll('#list .row')).find((r) => r.textContent.includes('Arrived over the stream')); r.click(); setTimeout(function v(m) { const t = document.getElementById('card').innerText; if (t.includes('/etc/hosts')) ($report)('rpath links ' + document.querySelectorAll('#card .path-link').length); else if (m < 50) setTimeout(() => v(m + 1), 100); }, 300); })(0);"
wait_for "^rpath links " 10
grep -qx "rpath links 0" "$log" || fail "a remote hub's path became a link: $(grep '^rpath links ' "$log")"
# Requests for another hub's origin, or for routes the page never makes, go nowhere.
local_msgs() { "$mc" item show D-1 | python3 -c 'import json, sys; print(sum(1 for e in json.load(sys.stdin)["events"] if e["type"] == "message"))'; }
before_msgs="$(local_msgs)"
page "Promise.all([fetch('mc://localhost/events', { method: 'POST', mode: 'no-cors', headers: { 'Content-Type': 'text/plain' }, body: JSON.stringify({ id: crypto.randomUUID(), type: 'message', itemId: 'D-1', payload: { text: 'from the remote page' } }) }).catch(() => 0), fetch('/healthz').then((r) => r.status), fetch('/adapter').then((r) => r.status), fetch('/pair', { method: 'POST', body: '{}' }).then((r) => r.status), fetch('/stream', { method: 'POST', body: '{}' }).then((r) => r.status)]).then((x) => ($report)('rq ' + x.slice(1).join(' ')));"
wait_for "^rq " 10
grep -qx "rq 403 403 403 403" "$log" || fail "the remote page's other requests: $(grep '^rq ' "$log")"
# WebKit may not send it at all; if it does, the app refuses it. Either way the local hub saves
# nothing.
sleep 1
[ "$(local_msgs)" = "$before_msgs" ] || fail "a remote page's request reached the local hub"
if grep -q 'POST "/events"' "$work/app.log"; then
    grep -q 'refused POST "/events": not this webview.s hub' "$work/app.log" || fail "a request for the local hub's origin was not refused: $(grep '/events' "$work/app.log")"
fi
# It cannot navigate to another hub's page.
loads="$(grep -c 'page load Started' "$log")"
page "location.href = 'mc://localhost/';"
sleep 2
[ "$(grep -c 'page load Started' "$log")" -eq "$loads" ] || fail "the remote page navigated to the local hub's page"

# 21d. The menu-bar count is the total, the remote hub's urgent item included.
want=$((local_urgent + 1))
i=0
until [ "$(grep '^menu bar ' "$log" | tail -1 | tr -cd '0-9')" = "$want" ]; do
    i=$((i + 1))
    [ "$i" -gt 250 ] && fail "the menu bar is not the total $want: $(grep '^menu bar ' "$log" | tail -3)"
    sleep 0.1
done

# 21e. Choosing hubs (slice 17: each open hub is a tab, and choosing one brings it forward with
# no rebuild): each page has its own origin and storage; the local one keeps its own.
# A remote hub's data store outlasts the run (it is WebKit's, by the hub's key): the key
# checked is this run's own.
run="$$-$(date +%s)"
open_is "localhost $bkey" || fail "the open hubs after adding B: $(cat "$probe/open.json")"
come_forward localhost
page "localStorage.setItem('mcw-hub-check-$run', 'local'); ($report)('rs set ' + location.host);"
wait_for "^rs set localhost" 5
sleep 0.5
# Each entry carries its hub's count after its label (16.2), so the tick is matched around it.
# Both hubs are open, so both are ticked.
ticks="$(grep '^menu Window: check hub:' "$log" | tail -2 | sed -E 's/ (Work|Remote) Control( +[0-9!–]+)? (on|off)$/ \1 Control \3/' | tr '\n' '|')"
[ "$ticks" = "menu Window: check hub:localhost Work Control on|menu Window: check hub:$bkey Remote Control on|" ] || fail "the Window menu's ticks: $ticks"
come_forward "$bkey"
page "($report)('rs remote ' + location.host + ' ' + localStorage.getItem('mcw-hub-check-$run'));"
wait_for "^rs remote " 5
grep -qx "rs remote $bkey null" "$log" || fail "the remote page shares the local page's storage: $(grep '^rs remote ' "$log")"
page "localStorage.setItem('mcw-hub-check-$run', 'b'); ($report)('rs set-b ' + location.host);"
wait_for "^rs set-b $bkey" 5
# A second remote hub cannot read the first one's storage.
link_c="$(mcc pair --mac 2>/dev/null | python3 -c 'import json, sys; print(json.load(sys.stdin)["url"])')"
printf '%s\n' "$link_c" >"$probe/clipboard"
echo yes >"$probe/answer"
loads="$(grep -c 'page load Finished' "$log")"
choose hub-add
wait_for "^hub added $ckey hub-c.test.ts.net Third Control\$" 15
wait_count "page load Finished" $((loads + 1)) 10
grep 'page load Finished' "$log" | tail -1 | grep -q "mc://$ckey/\$" || fail "hub C loaded $(grep 'page load Finished' "$log" | tail -1)"
page "($report)('rs hub-c ' + location.host + ' ' + localStorage.getItem('mcw-hub-check-$run'));"
wait_for "^rs hub-c " 5
grep -qx "rs hub-c $ckey null" "$log" || fail "one remote hub's page reads another's storage: $(grep '^rs hub-c ' "$log")"
# The switches leave the local page's storage as it was, and hub B keeps its own.
come_forward localhost
page "($report)('rs local-again ' + location.host + ' ' + localStorage.getItem('mcw-hub-check-$run'));"
wait_for "^rs local-again " 5
grep -qx "rs local-again localhost local" "$log" || fail "the local page's storage after the switches: $(grep '^rs local-again ' "$log")"
come_forward "$bkey"
page "($report)('rs b-again ' + location.host + ' ' + localStorage.getItem('mcw-hub-check-$run'));"
wait_for "^rs b-again " 5
grep -qx "rs b-again $bkey b" "$log" || fail "hub B's storage after the switches: $(grep '^rs b-again ' "$log")"
choose "hub-remove:$ckey"
wait_for "^hub removed $ckey token true\$" 5
wait_for "^hub closed $ckey\$" 5
kill "$hubc_pid" "$frontc_pid" 2>/dev/null || true
open_is "localhost $bkey" || fail "the open hubs after removing C: $(cat "$probe/open.json")"
# The open hubs come back after a restart, as tabs, with the one in front kept.
restart_app "$fport" 2
front_is "$bkey" || fail "after a restart the hub in front is $(cat "$probe/hubs.json")"
for h in localhost "$bkey"; do
    grep 'page load Finished' "$log" | tail -2 | grep -q "mc://$h/" || fail "after a restart $h did not open: $(grep 'page load Finished' "$log" | tail -2)"
done

# 21f. Hub down, and a certificate that does not verify: the window says so and names it.
kill "$front_pid"
wait "$front_pid" 2>/dev/null || true
page "location.reload();"
sleep 3
page "($report)('rdown ' + document.body.innerText.replace(/\s+/g, ' '));"
wait_for "^rdown " 5
grep -q "^rdown Hub down The Remote Control hub is not answering" "$log" || fail "remote hub down: $(grep '^rdown ' "$log")"
restart_app "$oport" 2
page "($report)('rbadcert ' + document.body.innerText.replace(/\s+/g, ' '));"
wait_for "^rbadcert " 5
grep -q "^rbadcert Hub not verified The connection to hub-a.test.ts.net did not verify" "$log" || fail "a certificate from another CA: $(grep '^rbadcert ' "$log")"

# 21h. A Mac that cannot give a remote hub's page a data store of its own (before macOS 14,
# by the seam): remote hubs are refused and said so, never shown on the shared store.
# Hub B's front again (21f stopped it).
: >"$work/front.log"
"$front" "127.0.0.1:$fport" "$work/srv.pem" "$work/srv.key" tester@example.com "127.0.0.1:$bphone" >"$work/front.log" 2>&1 &
front_pid=$!
i=0
until grep -q '^listening' "$work/front.log"; do
    i=$((i + 1))
    [ "$i" -gt 100 ] && fail "hub B's front did not start again: $(cat "$work/front.log")"
    sleep 0.1
done
macos=13
restart_app "$fport"
macos=""
wait_for "^hub refused $bkey\$" 5
wait_for "^tell Remote hubs need macOS 14 or later" 5
grep 'page load Finished' "$log" | tail -1 | grep -q "mc://localhost/\$" || fail "with no store of its own the window showed $(grep 'page load Finished' "$log" | tail -1)"
front_is localhost || fail "with B refused the hub in front is $(cat "$probe/hubs.json")"
refused="$(grep -c "^hub refused $bkey\$" "$log")"
choose "hub:$bkey"
wait_count "^hub refused $bkey\$" $((refused + 1)) 5
tells="$(grep -c '^tell Remote hubs need macOS 14' "$log")"
choose hub-add
wait_count "^tell Remote hubs need macOS 14" $((tells + 1)) 5
restart_app "$fport"
loads="$(grep -c 'page load Finished' "$log")"
choose "hub:$bkey"
wait_count "page load Finished" $((loads + 1)) 10
grep 'page load Finished' "$log" | tail -1 | grep -q "mc://$bkey/\$" || fail "hub B after the refusals: $(grep 'page load Finished' "$log" | tail -1)"

# 21i. Telling the hubs apart (16.2, as tabs in slice 17): each hub's count in the menu and on
# its tab; a hub behind another is showing (its sound and its notification, which names its
# hub with two); closing one of two tabs makes its hub quiet and leaves it in the list, the
# last one only hides; the tab bar's "+" offers the closed hubs and Add hub.
open_is "localhost $bkey" || fail "the open hubs: $(cat "$probe/open.json")"
wait_for "^menu Window: check hub:$bkey Remote Control  1!* on\$" 20
wait_for "^tab $bkey \"Remote Control ● 1\"\$" 10
local_page() { # JS in the local hub's tab
    printf 'hub-localhost\n%s\n' "$1" >"$probe/wcmd.tmp"
    mv "$probe/wcmd.tmp" "$probe/wcmd"
}
front_is "$bkey" || fail "the hub in front: $(cat "$probe/hubs.json")"
local_page "(function w() { if (document.querySelector('#list .row')) ($report)('behind ready ' + location.host); else setTimeout(w, 100); })();"
wait_for "^behind ready localhost\$" 10
# Behind hub B, the local hub is showing: its sound is not dropped, and its notification names
# its hub (two hubs).
drops="$(grep -c '^sound dropped' "$log" || true)"
local_page "window.__TAURI_INTERNALS__.invoke('play_sound').then(() => ($report)('behind sound asked'));"
wait_for "^behind sound asked" 5
[ "$(grep -c '^sound dropped' "$log" || true)" = "$drops" ] || fail "the sound of the hub behind was dropped"
add '{"kind":"question","title":"Asked behind","why":"marked now","urgency":{"level":"now"},"ask":"Go?","position":1}'
wait_for "^notify [0-9]*: Q-[0-9]* · Asked behind | Marked now · Work Control\$" 10
front_is "$bkey" || fail "a notification moved the hub in front: $(cat "$probe/hubs.json")"
# Closing the local hub's tab (one of two): it is quiet, still in the list, no longer open.
printf 'hub-localhost' >"$probe/close"
wait_for "^hub closed localhost\$" 5
open_is "$bkey" || fail "the open hubs after closing one: $(cat "$probe/open.json")"
# One hub open: the window takes its name.
grep '^window title ' "$log" | tail -1 | grep -qxF 'window title "Remote Control"' || fail "the title with hub B alone: $(grep '^window title ' "$log" | tail -1)"
notes="$(grep -c '^notify ' "$log")"
add '{"kind":"question","title":"Asked with its tab closed","why":"marked now","urgency":{"level":"now"},"ask":"Go?","position":1}'
sleep 3
[ "$(grep -c '^notify ' "$log")" = "$notes" ] || fail "a quiet hub notified: $(grep '^notify ' "$log" | tail -1)"
wait_for "^menu Window: check hub:localhost Work Control .*off\$" 5
# The "+": the closed local hub, then Add hub.
touch "$probe/plus"
wait_for "^plus menu: hub:localhost | hub-add\$" 5
# Closing the last one only hides it: its hub goes on showing.
printf '%s' "hub-$bkey" >"$probe/close"
touch "$probe/tabs"
wait_for "^tabs end\$" 5
grep -q "^hub closed $bkey\$" "$log" && fail "the last hub window was closed, not hidden"
grep -qx "tabs $bkey group 1 title \"Remote Control ● 1\" bar false visible false" "$log" || fail "the last hub window: $(grep '^tabs ' "$log" | tail -2)"
open_is "$bkey" || fail "the open hubs after closing the last: $(cat "$probe/open.json")"
# Chosen again, the closed local hub opens as a tab.
loads="$(grep -c 'page load Finished' "$log")"
choose "hub:localhost"
wait_for "^hub opened localhost\$" 5
wait_count "page load Finished" $((loads + 1)) 10
open_is "$bkey localhost" || fail "the open hubs after reopening: $(cat "$probe/open.json")"
# Two open: the local hub's name.
grep '^window title ' "$log" | tail -1 | grep -qxF 'window title "Work Control"' || fail "the title with two hubs: $(grep '^window title ' "$log" | tail -1)"

# 21j. Real tabs (slice 17, ruling 3): the windows shown off every screen (a probe seam), so the
# hubs are in one tab group with the bar showing and one tab behind the other. The hub behind
# gets a message from the agent and an urgent item: its chirp plays and its notification is
# posted. CHECK_SOAK_SECONDS (unset: none) waits that long first, the tab behind all the while.
# Then a tab torn out shows its bar (it can be dragged back), and with one hub left it hides.
offscreen=1
restart_app "$fport" 2
offscreen=""
come_forward "$bkey"
touch "$probe/tabs"
wait_count "^tabs end\$" 2 5
# The tab bar has its "+" (AppKit's new-tab button, in the selected tab's window: hub B's).
grep -qx "newtab $bkey true" "$log" || fail "no + on the tab bar: $(grep '^newtab ' "$log" | tail -2)"
for h in localhost "$bkey"; do
    grep -qE "^tabs $h group 2 title \"[A-Za-z ]+( ● [0-9]+)?\" bar true visible true\$" "$log" || fail "the tabs: $(grep '^tabs ' "$log" | tail -3)"
done
local_page "(function w() { if (document.querySelector('#list .row')) ($report)('tab behind ' + location.host + ' ' + document.visibilityState); else setTimeout(w, 100); })();"
wait_for "^tab behind localhost " 10
grep -qx "tab behind localhost hidden" "$log" || fail "the local hub's tab is not behind: $(grep '^tab behind ' "$log")"
sleep "${CHECK_SOAK_SECONDS:-0}"
files="$(grep -c "^sound file $work/chirp.wav\$" "$log" || true)"
printf '{"itemId":"%s","text":"A message for the tab behind."}' "$snd_item" | "$mc" say >/dev/null
wait_count "^sound file $work/chirp.wav\$" $((files + 1)) 10
add '{"kind":"question","title":"Asked in the tab behind","why":"marked now","urgency":{"level":"now"},"ask":"Go?","position":1}'
wait_for "^notify [0-9]*: Q-[0-9]* · Asked in the tab behind | Marked now · Work Control\$" 10
local_page "($report)('still behind ' + document.visibilityState);"
wait_for "^still behind " 5
grep -qx "still behind hidden" "$log" || fail "the local hub's tab came forward: $(grep '^still behind ' "$log")"
# A tab torn out (as the tab's own menu does) keeps its page and shows its tab bar while two
# hubs are open, so it can be dragged back onto the other's; with one hub open the bar hides.
local_page "if (!window.__tear) window.__tear = Math.random().toString(36).slice(2, 8); ($report)('tear id ' + window.__tear);"
wait_for "^tear id " 5
tear_id="$(grep '^tear id ' "$log" | tail -1)"
printf 'hub-localhost' >"$probe/tear"
wait_for "^tore out hub-localhost\$" 5
sleep 3
ends="$(grep -c '^tabs end$' "$log")"
touch "$probe/tabs"
wait_count "^tabs end\$" $((ends + 1)) 5
for h in localhost "$bkey"; do
    grep '^tabs ' "$log" | tail -3 | grep -qE "^tabs $h group 1 title .* bar true visible true\$" || fail "after the tear-out: $(grep '^tabs ' "$log" | tail -3)"
done
local_page "($report)('tear id ' + window.__tear);"
wait_count "^tear id " 2 5
[ "$(grep '^tear id ' "$log" | tail -1)" = "$tear_id" ] || fail "the torn-out tab's page changed: $(grep '^tear id ' "$log")"
closed="$(grep -c '^hub closed localhost$' "$log")"
printf 'hub-localhost' >"$probe/close"
wait_count "^hub closed localhost\$" $((closed + 1)) 5
sleep 3
ends="$(grep -c '^tabs end$' "$log")"
touch "$probe/tabs"
wait_count "^tabs end\$" $((ends + 1)) 5
grep '^tabs ' "$log" | tail -2 | grep -qE "^tabs $bkey group 1 title .* bar false visible true\$" || fail "one hub open, its bar: $(grep '^tabs ' "$log" | tail -2)"

# 21g. Remove hub: asked, then the hub, its tab and its token are gone and the local hub is in
# front.
echo yes >"$probe/answer"
opened="$(grep -c '^hub opened localhost$' "$log")"
choose "hub-remove:$bkey"
wait_for "^ask Remove Remote Control (hub-a.test.ts.net)?" 5
wait_for "^hub removed $bkey token true\$" 5
wait_for "^hub closed $bkey\$" 5
# With no hub left open, the local hub's opens.
wait_count "^hub opened localhost\$" $((opened + 1)) 10
open_is localhost || fail "the open hubs after Remove: $(cat "$probe/open.json")"
python3 -c '
import json, sys
l = json.load(open(sys.argv[1]))
assert l == {"main": "localhost", "remotes": []}, l' "$probe/hubs.json" || fail "hubs.json after Remove: $(cat "$probe/hubs.json")"
kill "$other_pid" "$hubb_pid" 2>/dev/null || true

echo "PASS mac window check: one notification while hidden; mcOpenItem holds Q-2 at 0/0.5/1/2/5 s, hidden and with the window-shown events; closed and unknown items change nothing; a click before the page is ready is kept; 5 reloads leave 1 stream; no navigation away; only the page's requests reach the hub; links open outside, by the rule; every page asset is allowed; docs and their images come through, GET only, and open in the window; a picture from the agent comes through, GET only, shows in the thread and opens full size; the user's picture uploads through the scheme, shows in the box, can be removed and sends alone; message links and local paths open by their rules and nothing runs; a stream waiting on a stalled hub is registered and ends with its page; an ended stream leaves no listener; a click while reconnecting survives Hub down; the window's title is its hub's name alone and the local app_name with two, its tab's is its hub's name, and item links go by link_hosts; ⌘N opens Add, its focus comes back to the box, and in a doc it does nothing; the menu bar keeps ⌘H/⌘Q/⌘W/⌘M, its Undo and Redo are the page's and take no page key, Undo runs the page's undo once and Redo again, and a ⌘Z keydown alone is left to the menu; a message from the agent plays the settings' sound, the menu's switch turns it off, the prefs keep that across a restart, and on again with no sound set it is the alert sound; a remote hub behind a TLS front: the clipboard is not trusted and pairing is asked first, the hub keeps no token on disk and its session acts as the Mac, its page, stream and actions work, it cannot open paths, reach other origins or routes, or leave its page, it opens only its own link hosts, the menu bar is the total, its storage is its own (apart from the local page's and another remote hub's, the local page's kept across the switches), the chosen hub survives a restart, down and unverified are said, before macOS 14 remote hubs are refused, each hub's count is in the menu, the hubs are tabs (choosing an open one brings it forward with no reload, the open ones come back after a restart, one behind another is showing and its notification names it, closing one of two makes it quiet, the last one hides, the + offers the closed hubs and Add hub, each tab carries its count), a hub in a real background tab chirps and notifies, and Remove forgets it, its tab and its token"
