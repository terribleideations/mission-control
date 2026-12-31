// The Mission Control page. Plain JS, no framework, no build step.
//
// It only renders what the hub sends (GET /state shape, src/view.rs) and never validates.
// All item text goes through textContent; nothing from the hub is ever parsed as HTML.
//
// Layout of this file, so later steps can add to it:
//   dom       element helpers
//   api       the token and every request to the hub
//   pairing   the #pair= fragment
//   phone     the Mac page's "Pair phone" (a one-time QR for the phone)
//   live      the /stream reader, with reconnect and backoff
//   view      what to show: filter, current card, local placement of a changed item
//   threads   thread contents (GET /items/:id, GET /general), drafts, unread marks
//   alerts    the interruption banner and notification, and the quiet "+N new" count
//   focus     focus mode (slice 18): the Focus chip, the strip, and what goes quiet
//   actions   user actions (POST /events) and presence (POST /presence)
//   render    one function per region of the page; render() redraws all of them
//   narrow    the phone layout (760 px or less): the list and the card as two screens
//
// The reply boxes are built once per thread and never rebuilt by a redraw, so live updates
// cannot touch what the user is typing.
'use strict';

(function () {
  // ---------------------------------------------------------------------------------------
  // dom

  // What the hub filled into index.html from the settings: the names and the link hosts.
  function meta(name) {
    const m = document.querySelector('meta[name="' + name + '"]');
    return m ? m.getAttribute('content') || '' : '';
  }
  const AGENT = meta('mc-agent-name') || 'Chief of Staff';
  const APP_NAME = meta('mc-app-name') || 'Mission Control';

  function el(tag, opts, children) {
    const node = document.createElement(tag);
    if (opts) {
      if (opts.cls) node.className = opts.cls;
      if (opts.text !== undefined && opts.text !== null) node.textContent = String(opts.text);
      if (opts.title) node.title = opts.title;
      if (opts.attrs) {
        for (const k of Object.keys(opts.attrs)) node.setAttribute(k, opts.attrs[k]);
      }
      if (opts.on) {
        for (const k of Object.keys(opts.on)) node.addEventListener(k, opts.on[k]);
      }
    }
    for (const c of children || []) {
      if (c === null || c === undefined || c === false) continue;
      node.appendChild(typeof c === 'string' ? document.createTextNode(c) : c);
    }
    return node;
  }

  function byId(id) {
    return document.getElementById(id);
  }

  function clear(node) {
    while (node.firstChild) node.removeChild(node.firstChild);
  }

  // ---------------------------------------------------------------------------------------
  // api

  const TOKEN_KEY = 'mc.token';

  const api = {
    token() {
      try {
        return localStorage.getItem(TOKEN_KEY);
      } catch (e) {
        return null;
      }
    },
    setToken(t) {
      localStorage.setItem(TOKEN_KEY, t);
    },
    forget() {
      try {
        localStorage.removeItem(TOKEN_KEY);
      } catch (e) {
        /* storage unavailable */
      }
    },
    headers(extra) {
      const h = Object.assign({}, extra || {});
      const t = api.token();
      if (t && !inWindow()) h.Authorization = 'Bearer ' + t;
      return h;
    },
    // A page that can act: paired, or in the Mac window (no token: the hub's socket is the
    // credential).
    paired() {
      return inWindow() || !!api.token();
    },
    async pair(code) {
      const res = await fetch('/pair', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ code: code, label: onPhoneHost() ? 'Phone' : 'Mac browser' }),
        cache: 'no-store',
        credentials: 'omit',
        // Same-origin, so the browser sends the page's real Origin (never "null").
        referrerPolicy: 'same-origin',
      });
      if (!res.ok) return false;
      const body = await res.json();
      if (!body || typeof body.token !== 'string') return false;
      api.setToken(body.token);
      return true;
    },
    // A POST, so the browser always sends Origin (the hub requires it on the live stream).
    stream(signal) {
      if (inWindow()) return windowStream(signal);
      return fetch('/stream', {
        method: 'POST',
        headers: api.headers({ Accept: 'text/event-stream', 'Content-Type': 'application/json' }),
        body: '{}',
        cache: 'no-store',
        credentials: 'omit',
        // Same-origin, so the browser sends the page's real Origin (never "null").
        referrerPolicy: 'same-origin',
        signal: signal,
      });
    },
    // GET a JSON body. Resolves to {status, body}; rejects only when the hub cannot be reached.
    async get(path) {
      const res = await fetch(path, {
        method: 'GET',
        headers: api.headers({ Accept: 'application/json' }),
        cache: 'no-store',
        credentials: 'omit',
        // Same-origin, like every hub request.
        referrerPolicy: 'same-origin',
      });
      let data = null;
      try {
        data = await res.json();
      } catch (e) {
        data = null;
      }
      return { status: res.status, body: data || {} };
    },
    // POST a JSON body. Resolves to {status, body}; rejects only when the hub cannot be reached.
    async post(path, body) {
      const res = await fetch(path, {
        method: 'POST',
        headers: api.headers({ 'Content-Type': 'application/json' }),
        body: JSON.stringify(body),
        cache: 'no-store',
        credentials: 'omit',
        // Same-origin, so the browser sends the page's real Origin (never "null").
        referrerPolicy: 'same-origin',
      });
      let data = null;
      try {
        data = await res.json();
      } catch (e) {
        data = null;
      }
      return { status: res.status, body: data || {} };
    },
  };

  // ---------------------------------------------------------------------------------------
  // app state

  // Recently closed shows the newest this many; "Show all N" lists the rest of the week.
  const CLOSED_SHOWN = 5;

  // A pointer click on a button is being handled (see bindStatic).
  const clicking = { now: false };

  const app = {
    state: null, // the last /state body
    filter: 'all',
    sort: 'priority', // 'priority' (the sections) or 'recent' (one list, newest message first)
    selectedId: null, // the card the user tapped, if any
    focus: null, // {id, reason}: a card shown outside the queue (deferred, or refused)
    laterFor: null, // the item whose Later choices are open
    busy: false, // an action is on its way to the hub
    stateSeq: 0, // the seq of the /state body shown: an older one (a move's answer after a newer frame) is dropped
    flash: null, // the last action's line, e.g. "Done on D-3 · delivered"; eventId tracks its state
    conn: 'connecting', // connecting | live | reconnecting | unpaired | forbidden
    forbidden: null, // why the hub refused this device (403), while conn is 'forbidden'
    notice: null,
    screen: 'next', // next | chat
    threads: {}, // thread key (item id, or 'general') -> messages, oldest first
    answered: {}, // item id -> the item as this page's last action's answer had it (takeState)
    extra: {}, // items opened from Chat that /state does not carry (closed over a week ago)
    alerts: [], // ids alerted by the store and not yet dismissed on this device
    known: null, // queue ids this page has already seen (null until the first state)
    fresh: [], // ids that arrived quietly since the user last looked: "+N new"
    more: {}, // thread key -> whether the hub has older messages than the ones loaded
    waitingOpen: false, // the Waiting section is unfolded (folded until opened; a search with matches opens it)
    closedAll: false, // Recently closed lists the whole week (else the newest CLOSED_SHOWN)
    seen: {}, // item id -> the contentRev of the question as the user has seen it (decide sends it)
    sending: {}, // thread key -> the text of a reply or decision on its way to the hub
    opened: 0, // counts the user's changes of view (a card opened, General, a filter, Back), so a slow openThread never overrides a later choice
    // What is on screen (screenKey) and its opening: the number moves each time that changes,
    // so a late answer can tell whether the user is still where its action started.
    viewKey: null,
    opening: 0,
    inflight: null, // {id, opening, closed}: a state action on the card on screen, on its way
    adopt: null, // the screen key the stream moved to because that action closed its item
    saidShown: null, // the flash last scrolled into view on the card screen
    moving: null, // {id, before | after, level}: the user's move on its way to the hub, shown already
    openAsked: null, // Mac window: an item to open (a notification click) before the first state
    // Narrow layout only (see "narrow"):
    mobile: 'list', // list | card: which of the two screens is on show
    listScroll: 0, // where the list was when a card was opened, restored on Back
    menuFor: null, // the item whose ⋯ menu is open
    levelFor: null, // the item whose level menu (the card's urgency label) is open
    adding: false, // the + button opened the Add field
    query: '', // the search box, lower-cased and trimmed: matches title, id and why
    sheet: false, // the face opened the status detail as a sheet
    liveCount: 0, // how many times the connection has become live (setConn)
    unreadHold: null, // Unread: the open card, listed while it is read (see listed)
    busyNoted: false, // "Still saving the last action" was said during this save (busyNote)
    focusAuto: null, // the block whose start turned the Focus chip on, on this load
    focusNotice: null, // the block whose start notice is up (shown once per block per device)
    focusEnded: null, // the block whose end strip is up (shown once per block per device)
  };

  // ---------------------------------------------------------------------------------------
  // pairing

  async function pairFromFragment() {
    const m = /^#pair=([0-9a-f]{32})$/.exec(location.hash);
    if (!location.hash) return;
    // The code must not stay in the address bar or the history.
    history.replaceState(null, '', location.pathname + location.search);
    if (!m) return;
    let ok = false;
    try {
      ok = await api.pair(m[1]);
    } catch (e) {
      ok = false;
    }
    if (!ok) {
      app.notice = onPhoneHost()
        ? 'That pairing code did not work (it lasts a minute and works once). Make a new one on the Mac: Pair phone.'
        : 'That pairing link did not work (it lasts a minute and works once). Run mc open again.';
    }
  }

  // The phone reaches the hub over HTTPS through tailscale serve; the Mac's page is plain HTTP
  // on 127.0.0.1.
  function onPhoneHost() {
    return location.protocol === 'https:';
  }

  // The Mac window (slice 4) loads the page through its own scheme, mc:, and forwards every
  // request to the hub's Unix socket: no token is sent or needed.
  function inWindow() {
    return location.protocol === 'mc:';
  }

  // The local hub's page in the Mac window (mc://localhost/). A remote hub's page in the window
  // (mc://<key>/, slice 16) is another Mac's: its local paths are not this Mac's, so they stay
  // text (the window app refuses to open them anyway).
  function localWindow() {
    return inWindow() && location.host === 'localhost';
  }

  // In the window the live stream cannot come through the scheme (its answers are buffered):
  // the window's stream_open command opens it on the socket and pushes its text over an IPC
  // channel, here turned back into a Response with a readable body, as fetch would give.
  // Channel messages carry an index and may arrive out of order; they are put back in order.
  function windowStream(signal) {
    const ipc = window.__TAURI_INTERNALS__;
    const enc = new TextEncoder();
    const held = new Map();
    let next = 0;
    let ctl = null;
    let closed = false;
    let id = null;
    const body = new ReadableStream({
      start(c) {
        ctl = c;
      },
      cancel() {
        stop();
      },
    });
    const cb = ipc.transformCallback((m) => {
      held.set(m.index, m);
      while (held.has(next)) {
        const x = held.get(next);
        held.delete(next);
        next += 1;
        if (closed) continue;
        if (x.end) {
          closed = true;
          ctl.close();
          ipc.unregisterCallback(cb);
          forget();
        } else {
          ctl.enqueue(enc.encode(x.message));
        }
      }
    });
    // Stopped (aborted, cancelled, or the page going away) before stream_open answered: the
    // stream is closed as soon as its id comes.
    let stopped = false;
    // Ended (by the hub, a refusal, or a stop): its listeners go, so reconnects never pile
    // them up.
    function forget() {
      window.removeEventListener('pagehide', stop);
      if (signal) signal.removeEventListener('abort', stop);
    }
    function stop() {
      stopped = true;
      forget();
      if (id !== null) ipc.invoke('stream_close', { id: id }).catch(() => {});
      if (!closed) {
        closed = true;
        try {
          ctl.close();
        } catch (e) {
          /* already closed */
        }
      }
      ipc.unregisterCallback(cb);
    }
    if (signal) signal.addEventListener('abort', stop);
    // A reload or navigation ends this document's stream (the app also ends it on the next
    // page load).
    window.addEventListener('pagehide', stop);
    return ipc.invoke('stream_open', { onFrame: '__CHANNEL__:' + cb }).then(
      (r) => {
        id = r.id;
        if (stopped) ipc.invoke('stream_close', { id: id }).catch(() => {});
        return new Response(body, { status: r.status });
      },
      (e) => {
        ipc.unregisterCallback(cb);
        forget();
        throw e;
      }
    );
  }

  // The Mac window's notification click: the app keeps the item until the page says it has
  // opened it (take, then ack), so a click while the page was loading, the hub was down, or
  // the page went away mid-way still opens it. It is opened (and acked) only on a live
  // stream's fresh state: while reconnecting it stays with the app, and the next connection's
  // first state takes it (see live.frame).
  function takePendingOpen() {
    const ipc = window.__TAURI_INTERNALS__;
    ipc.invoke('take_pending_open')
      .then((id) => {
        if (id && alerts.fromApp(id)) return ipc.invoke('ack_pending_open', { item: id });
        return null;
      })
      .catch(() => {});
  }

  // ---------------------------------------------------------------------------------------
  // phone

  // GET /pair/phone-qr mints a one-time phone code (60 s) and returns its URL as an SVG QR.
  // The SVG is shown through a data: URL in an <img>, never put into the page as markup.
  const phone = {
    timer: null,
    available() {
      return !onPhoneHost() && !inWindow() && !!api.token() && !locked() && !!app.state && app.state.phone === true;
    },
    async open() {
      const img = byId('pair-phone-qr');
      const text = byId('pair-phone-text');
      phone.stop();
      byId('pair-phone').hidden = false;
      img.hidden = true;
      img.removeAttribute('src');
      text.textContent = 'Making a code…';
      let res = null;
      try {
        res = await fetch('/pair/phone-qr', {
          method: 'GET',
          headers: api.headers({ Accept: 'image/svg+xml' }),
          cache: 'no-store',
          credentials: 'omit',
          referrerPolicy: 'same-origin',
        });
      } catch (e) {
        res = null;
      }
      if (byId('pair-phone').hidden) return;
      if (!res) {
        text.textContent = 'The hub could not be reached.';
        return;
      }
      if (res.status === 401) {
        phone.close();
        unpaired();
        return;
      }
      if (res.status === 404) {
        text.textContent = 'Phone access is not set up on the hub (MC_PHONE_HOST and MC_TAILSCALE_LOGIN).';
        return;
      }
      if (!res.ok) {
        text.textContent = 'No code: the hub answered ' + res.status + '.';
        return;
      }
      const svg = await res.text();
      let until = Date.parse(res.headers.get('X-Pair-Expires-At') || '');
      if (Number.isNaN(until)) until = Date.now() + 60000;
      img.src = 'data:image/svg+xml;base64,' + btoa(svg);
      img.hidden = false;
      phone.tick(until);
      phone.timer = setInterval(() => phone.tick(until), 1000);
    },
    tick(until) {
      const left = Math.round((until - Date.now()) / 1000);
      const text = byId('pair-phone-text');
      if (!(left > 0)) {
        phone.stop();
        byId('pair-phone-qr').hidden = true;
        byId('pair-phone-qr').removeAttribute('src');
        text.textContent = 'That code has expired. Make a new one.';
        return;
      }
      text.textContent = "Scan it with the phone's camera, on the tailnet. It works once; " + left + ' s left.';
    },
    stop() {
      if (phone.timer) clearInterval(phone.timer);
      phone.timer = null;
    },
    close() {
      phone.stop();
      byId('pair-phone').hidden = true;
      byId('pair-phone-qr').removeAttribute('src');
    },
  };

  function unpaired() {
    api.forget();
    setConn('unpaired');
  }

  // The hub refused this device (403): a token of the other kind (a phone's on the Mac, or the
  // Mac's on the phone host), or a request not from the user's own tailnet login. Nothing is
  // forgotten: pairing again replaces the token. `res` is a fetch Response or {status, body}.
  async function refused(res) {
    let why = '';
    try {
      const body = typeof res.json === 'function' ? await res.json() : res.body;
      why = (body && body.error) || '';
    } catch (e) {
      why = '';
    }
    app.forbidden = why;
    setConn('forbidden');
  }

  // Not paired or refused: nothing can be sent until the user pairs again.
  function locked() {
    return app.conn === 'unpaired' || app.conn === 'forbidden';
  }

  // ---------------------------------------------------------------------------------------
  // live

  // The hub sends a heartbeat every 15 s. With nothing at all for three of them, the connection
  // is taken as dead: dropped, and opened again (its first frame is the whole state).
  const SILENCE_MS = 45000;

  const live = {
    backoff: 1000,
    silence: 0, // the timer that drops a silent stream
    // Starts the silence over: the request was just sent, or something just arrived.
    heard(ctl) {
      clearTimeout(live.silence);
      live.silence = setTimeout(() => ctl.abort(), SILENCE_MS);
    },
    async run() {
      for (;;) {
        if (!api.paired()) {
          setConn('unpaired');
          return;
        }
        const ctl = new AbortController();
        let res;
        live.heard(ctl);
        try {
          res = await api.stream(ctl.signal);
        } catch (e) {
          res = null;
        }
        clearTimeout(live.silence);
        if (res && res.status === 401) {
          unpaired();
          return;
        }
        if (res && res.status === 403) {
          await refused(res);
          return;
        }
        if (res && res.ok && res.body) {
          try {
            await live.read(res.body, ctl);
          } catch (e) {
            /* dropped, or silent too long: reconnect below */
          }
          clearTimeout(live.silence);
        }
        if (locked()) return;
        setConn('reconnecting');
        await sleep(live.backoff);
        live.backoff = Math.min(live.backoff * 2, 30000);
      }
    },
    async read(body, ctl) {
      const reader = body.getReader();
      const decoder = new TextDecoder();
      let buf = '';
      for (;;) {
        live.heard(ctl);
        const { value, done } = await reader.read();
        if (done) return;
        buf += decoder.decode(value, { stream: true });
        let cut;
        while ((cut = buf.indexOf('\n\n')) >= 0) {
          const frame = buf.slice(0, cut);
          buf = buf.slice(cut + 2);
          live.frame(frame);
        }
      }
    },
    frame(frame) {
      let event = 'message';
      const data = [];
      for (const line of frame.split('\n')) {
        if (line.startsWith(':')) continue;
        if (line.startsWith('event:')) event = line.slice(6).trim();
        else if (line.startsWith('data:')) data.push(line.slice(5).replace(/^ /, ''));
      }
      if (event === 'state' && data.length) {
        // The first state of this connection (after connecting, or reconnecting).
        const fresh = app.conn !== 'live';
        live.backoff = 1000;
        takeState(JSON.parse(data.join('\n')), () => {
          app.conn = 'live';
          if (fresh) pageVersion.check();
        });
        if (app.openAsked) {
          const id = app.openAsked;
          app.openAsked = null;
          // In the window the app still holds it: takePendingOpen below opens and acks it.
          if (!inWindow()) alerts.fromApp(id);
        }
        // Mac window: a notification click that came while this page had no live state (loading,
        // or reconnecting): opened now, on this connection's first state.
        if (fresh && inWindow()) takePendingOpen();
        threads.refresh();
        if (!live.resumed) {
          live.resumed = true;
          resumePending();
        }
      }
    },
  };

  // A new /state from the hub: from the stream, or with the answer to a move. The page never
  // goes back in time: a body with a lower `seq` than the one shown (a move's answer that
  // arrives after a newer frame) is dropped. The user's move still on its way is laid over it.
  // `then` runs either way (the stream marks itself live there).
  function takeState(next, then) {
    if (next.seq && app.stateSeq && next.seq < app.stateSeq) {
      if (then) then();
      return;
    }
    if (next.seq) app.stateSeq = next.seq;
    const before = visible();
    app.state = next;
    // A frame read before an action of this page's was saved can arrive after its answer (the
    // poller's read and the save race; only a move's answer has a seq). Every state change
    // bumps contentRev, so a frame showing the item at a lower one is older than the answer:
    // the item stays as the answer had it. Once a frame has caught up, it is forgotten.
    for (const id of Object.keys(app.answered)) {
      const a = app.answered[id];
      const f = inState(id);
      if (f && f.contentRev < a.contentRev) placeItem(a);
      else delete app.answered[id];
    }
    if (app.moving) applyMove(app.state, app.moving);
    if (then) then();
    // The open card moves on only for this page's own action (Done, Later, Not mine, Decide):
    // then the next one opens, by the same rule as always. A change from anywhere else
    // (the agent's wait, promote, close, withdraw, decide or rank; another device) leaves it
    // open in its new state, pinned as a card opened from Waiting or Later is: the thread,
    // the draft, the pictures, the focus and the caret stay (the reply box is the same
    // element, never redrawn for the same item).
    const f = app.inflight;
    const mine = (id) => !!f && f.id === id && f.opening === app.opening;
    // A card pinned on screen (opened from an alert, Later or Recently closed) that this
    // page's own action has just closed: unpinned, and on to the next as for any card.
    const pinned = app.focus && findItem(app.focus.id);
    if (pinned && mine(pinned.id) && !f.closed && CLOSED.includes(pinned.state)) {
      app.focus = null;
      if (f.rows) unreadMoveOn(pinned.id, f.rows, before);
      else app.selectedId = nextAfter(pinned.id, before);
      app.adopt = screenKey();
    } else if (app.selectedId && !app.focus && !visible().some((x) => x.id === app.selectedId)) {
      const left = app.selectedId;
      const shown = paneShown() && app.screen === 'next' && byId('card').dataset.item === left;
      // Under Unread, this page's own action moves on through the rows shown before it.
      if (mine(left) && f.rows) unreadMoveOn(left, f.rows, before);
      else app.selectedId = nextAfter(app.selectedId, before);
      // This page's own action on that card, saved: still the same opening.
      if (mine(left)) app.adopt = screenKey();
      // Not this page's doing, and the card is on screen: it stays, pinned.
      else if (shown && findItem(left)) app.focus = { id: left, reason: null };
    }
    focusMode.take();
    sound.take(next);
    alerts.update();
    render();
    unreadMissing.load();
  }

  // Under Unread, after this page's own action took the open card's item out of its place
  // (Done, Later, Not mine, Decide): the next of the rows shown before the action (`rows`,
  // shownRows then), opened pinned if it is not in the queue. With no row after it, the path
  // the other filters take (nextAfter, as under Questions).
  function unreadMoveOn(id, rows, before) {
    const at = rows.findIndex((r) => r.it.id === id);
    const next = at < 0 ? null : rows.slice(at + 1).map((r) => findItem(r.it.id)).find((x) => !!x && x.id !== id);
    app.focus = null;
    app.selectedId = nextAfter(id, before);
    if (!next) {
      app.unreadHold = app.selectedId;
      return;
    }
    app.unreadHold = next.id;
    if (visible().some((x) => x.id === next.id)) app.selectedId = next.id;
    else app.focus = { id: next.id, reason: null };
  }

  function sleep(ms) {
    return new Promise((r) => setTimeout(r, ms));
  }

  function setConn(c) {
    // Each time the page is live again: what failed while it was not is asked for again.
    if (c === 'live' && app.conn !== 'live') app.liveCount++;
    app.conn = c;
    render();
  }

  // ---------------------------------------------------------------------------------------
  // view

  const KIND = {
    question: { short: 'Q', long: 'Question', filter: 'Questions' },
    review: { short: 'REV', long: 'Review', filter: 'Reviews' },
    do: { short: 'DO', long: 'To do', filter: 'To do' },
  };

  const CLOSED = ['decided', 'done', 'dropped', 'withdrawn'];

  // Search: every word typed must appear in the title, the id or the summary (why).
  function matches(it) {
    if (!app.query) return true;
    const hay = ((it.title || '') + ' ' + (it.id || '') + ' ' + (it.why || '')).toLowerCase();
    return app.query.split(/\s+/).every((w) => hay.includes(w));
  }

  // Unread (slice 12): an item whose thread holds messages from the agent this device has not
  // seen, or the card open from the list (app.unreadHold), so its row stays while it is read.
  // Search still applies.
  function listed(it) {
    return matches(it) && (unreadCount(it.id) > 0 || it.id === app.unreadHold);
  }

  // The sort (Priority or Recent), beside the filter chips. Recent is one flat list of every
  // row the filter shows (recentRows), newest message first, each row with that message's
  // time; no headers, no Add, and no reordering (drag, Alt+↑/↓, the phone's Move up/down).
  // Like the filter it is not kept across a reload.
  function recentView() {
    return app.sort === 'recent';
  }

  // A row's time under Recent: its thread's newest message from anyone (lastAt), or '' for an
  // item with no messages.
  function recentAt(id) {
    const t = summary(id);
    return (t && t.lastAt) || '';
  }

  // Under Recent: "2026-12-08 19:04", local time, 24-hour. Every row the same, today's too.
  function recentWhen(at) {
    const d = new Date(at);
    const p = (n) => String(n).padStart(2, '0');
    return d.getFullYear() + '-' + p(d.getMonth() + 1) + '-' + p(d.getDate()) + ' ' + p(d.getHours()) + ':' + p(d.getMinutes());
  }

  // Every row the filter shows, as one list: Doing, Up next, Later, Waiting (folded or not) and
  // the closed rows (this week's, all of them; under Unread the older unread ones too), each by
  // the filter (a kind filter too, unlike the sections' Later and closed), newest
  // message first, ties by id; items with no messages after them, in that priority order.
  // `sec` says which section's row it is drawn as; pinned as in shownRows.
  function recentRows() {
    const s = app.state;
    if (!s) return [];
    const rows = visible()
      .filter((x) => x.state === 'doing')
      .concat(visible().filter((x) => x.state !== 'doing'))
      .map((it) => ({ it: it, pinned: false, sec: 'queue' }))
      .concat(
        // A kind filter narrows every row here, Later and closed too: a flat list has no
        // heading to say why other kinds would show.
        s.deferred.filter(inFilter).map((it) => ({ it: it, pinned: true, sec: 'later' })),
        (s.waiting || []).filter(inFilter).map((it) => ({ it: it, pinned: true, sec: 'waiting' })),
        closedPool().filter(inFilter).map((it) => ({ it: it, pinned: true, sec: 'closed' }))
      );
    const key = new Map(rows.map((r, i) => [r.it.id, { at: recentAt(r.it.id), i: i }]));
    return rows.sort((a, b) => {
      const ka = key.get(a.it.id);
      const kb = key.get(b.it.id);
      if (!ka.at || !kb.at) return ka.at ? -1 : kb.at ? 1 : ka.i - kb.i;
      if (ka.at !== kb.at) return ka.at < kb.at ? 1 : -1;
      return a.it.id < b.it.id ? -1 : a.it.id > b.it.id ? 1 : 0;
    });
  }

  // The time a row shows under Recent, as a muted span on its second line, and for its label.
  function recentSpan(it) {
    const at = recentView() ? recentAt(it.id) : '';
    return at ? el('span', { cls: 'line-when recent-when', text: recentWhen(at) }) : null;
  }

  function recentWords(it) {
    const at = recentView() ? recentAt(it.id) : '';
    return at ? ', ' + recentWhen(at) : '';
  }

  function inFilter(it) {
    if (app.filter === 'unread') return listed(it);
    if (app.filter === 'focus') return focusMode.has(it.id) && matches(it);
    return (app.filter === 'all' || it.kind === app.filter) && matches(it);
  }

  // Later and Recently closed follow search only (not the kind filters); under Unread, the
  // unread rows.
  function inSection(it) {
    if (app.filter === 'focus') return inFilter(it);
    return app.filter === 'unread' ? listed(it) : matches(it);
  }

  // Queue items in the current filter, rank order kept.
  function visible() {
    return app.state ? app.state.queue.filter(inFilter) : [];
  }

  // The item as /state has it (the queue, Later, Waiting, Recently closed), else null.
  function inState(id) {
    const s = app.state;
    if (!s || !id) return null;
    for (const list of [s.queue, s.deferred, s.waiting || [], s.recentlyClosed]) {
      const it = list.find((x) => x.id === id);
      if (it) return it;
    }
    return null;
  }

  function findItem(id) {
    if (!app.state || !id) return null;
    return inState(id) || app.extra[id] || null;
  }

  // The card shown large: a focused card (deferred or refused), else the one the user tapped,
  // else the item in doing, else the top one.
  function current() {
    if (app.focus) {
      const f = findItem(app.focus.id);
      if (f) return f;
    }
    const items = visible();
    if (app.selectedId) {
      const sel = items.find((it) => it.id === app.selectedId);
      if (sel) return sel;
    }
    return items.find((it) => it.state === 'doing') || items[0] || null;
  }

  // The card to open after `id` left the queue: the one that was after it in `before` (the
  // visible list when it was still there), else the new last one, else none.
  function nextAfter(id, before) {
    const index = before.findIndex((x) => x.id === id);
    const after = visible();
    const next = after[Math.min(Math.max(index, 0), after.length - 1)];
    return next ? next.id : null;
  }

  // A waiting item's check is due once its checkAt day has come (as the hub says "due").
  function checkDue(it) {
    return !!it.checkAt && Date.parse(it.checkAt) <= Date.now();
  }

  // Since when an item has been in its state, for the Waiting order: waitingSince, or a
  // decided question's decision time.
  function waitingSince(it) {
    if (it.state === 'decided') return (it.decision && it.decision.at) || it.closedAt || '';
    return it.waitingSince || '';
  }

  // Waiting order, as the hub sorts it, one list: checks due first (earliest check first), then
  // the longest in their state, waiting items and decided questions alike.
  function waitingOrder(a, b) {
    const key = (x) => (x.state === 'waiting' && checkDue(x) ? ['0', x.checkAt] : ['1', '']).concat(waitingSince(x), x.id);
    const ka = key(a);
    const kb = key(b);
    for (let i = 0; i < ka.length; i++) if (ka[i] !== kb[i]) return ka[i] < kb[i] ? -1 : 1;
    return 0;
  }

  // The levels in queue order (slice 7): Up next is grouped by level, each group under a
  // header, and an item moves between groups only by changing its level.
  const LEVELS = ['now', 'today', 'whenever', 'eventually'];
  const LEVEL_NAME = { now: 'Now', today: 'Today', whenever: 'Whenever', eventually: 'Eventually' };

  function levelOrder(level) {
    const i = LEVELS.indexOf(level);
    return i < 0 ? LEVELS.length : i;
  }

  // Queue order: level, then rank (as the hub sorts).
  function queueOrder(a, b) {
    const l = levelOrder(a.urgency.level) - levelOrder(b.urgency.level);
    if (l) return l;
    if (a.rank !== b.rank) return a.rank - b.rank;
    return a.id < b.id ? -1 : 1;
  }

  // What the urgency label says after the level: "set by you" for a level the user set, in
  // place of the agent's reason.
  function levelNote(it) {
    if (it.urgency.setBy === 'user') return 'set by you';
    return it.urgency.reason || '';
  }

  // Puts a changed item where its state says, at once. The next stream event confirms it.
  function placeItem(item) {
    const s = app.state;
    if (!s || !item) return;
    const others = (list) => list.filter((x) => x.id !== item.id);
    s.queue = others(s.queue);
    s.deferred = others(s.deferred);
    s.waiting = others(s.waiting || []);
    s.recentlyClosed = others(s.recentlyClosed);
    if (item.state === 'open' || item.state === 'doing') {
      s.queue.push(item);
      s.queue.sort(queueOrder);
    } else if (item.state === 'deferred') {
      s.deferred.push(item);
      s.deferred.sort((a, b) => (a.deferUntil < b.deferUntil ? -1 : 1));
    } else if (item.state === 'waiting' || item.state === 'decided') {
      // A decided question waits on the agent: in Waiting, not Recently closed.
      s.waiting.push(item);
      s.waiting.sort(waitingOrder);
    } else if (CLOSED.includes(item.state)) {
      s.recentlyClosed.unshift(item);
    }
    const q = s.queue;
    s.header = {
      open: q.length,
      urgent: q.filter((x) => x.urgency.level === 'now').length,
      questions: q.filter((x) => x.kind === 'question').length,
      reviews: q.filter((x) => x.kind === 'review').length,
      todo: q.filter((x) => x.kind === 'do').length,
      doing: q.filter((x) => x.state === 'doing').length,
    };
  }

  function minutesSince(ts) {
    return Math.max(0, Math.floor((Date.now() - Date.parse(ts)) / 60000));
  }

  function agoText(ts) {
    const m = minutesSince(ts);
    if (m < 60) return m + ' min ago';
    const h = Math.floor(m / 60);
    if (h < 48) return h + ' h ago';
    return Math.floor(h / 24) + ' days ago';
  }

  function when(ts) {
    const d = new Date(ts);
    // 24-hour clock times, whatever the locale (h23: 00:07, never 24:07 or 12:07 AM).
    return d.toLocaleString(undefined, {
      hourCycle: 'h23',
      weekday: 'short',
      day: 'numeric',
      month: 'short',
      hour: '2-digit',
      minute: '2-digit',
    });
  }

  // The settings' link hosts, as the hub put them in the page (index.html's mc-link-hosts).
  const LINK_HOSTS = meta('mc-link-hosts').split(' ').filter(Boolean);

  // Only the link forms the hub allows (validated in the binary) become hrefs: an https host
  // on the list or a subdomain of one, codex, or a shared doc. The hub has checked a card's
  // links already; a doc's are checked here once more.
  function safeHref(url) {
    if (typeof url !== 'string') return null;
    // The hub accepts a host in any case (hosts are case-insensitive).
    const m = /^https:\/\/([a-z0-9.-]+)([/?#]|$)/i.exec(url);
    if (m) {
      const host = m[1].toLowerCase();
      const ok = !host.split('.').includes('') && LINK_HOSTS.some((h) => host === h || host.endsWith('.' + h));
      return ok ? url : null;
    }
    if (/^codex:\/\/[!-~]+$/.test(url)) return url;
    if (/^\/docs\/[A-Za-z0-9._-]+\.md$/.test(url)) return url;
    return null;
  }

  // ---------------------------------------------------------------------------------------
  // threads

  const GENERAL = 'general';

  function stored(key) {
    try {
      return localStorage.getItem(key);
    } catch (e) {
      return null;
    }
  }

  function store(key, value) {
    try {
      if (value) localStorage.setItem(key, value);
      else localStorage.removeItem(key);
    } catch (e) {
      /* storage unavailable: drafts and unread marks last only this visit */
    }
  }

  // A thread is fetched a page at a time (GET /general or /items/:id, `limit` and `before`;
  // each page answers `more`). app.threads[key] holds every message loaded so far, oldest
  // first; app.more[key] says whether older ones exist on the hub.
  function threadPath(key, before, limit) {
    const q = [];
    if (before) q.push('before=' + encodeURIComponent(before));
    if (limit) q.push('limit=' + limit);
    return (key === GENERAL ? '/general' : '/items/' + encodeURIComponent(key)) + (q.length ? '?' + q.join('&') : '');
  }

  const threads = {
    loading: {},
    again: {},
    loadingOlder: {},
    // Fetches the newest page of one thread (an item's, or the general one) and merges it by
    // message id into what is loaded: older pages stay, recent messages get their new
    // delivery state, new ones are added at the end. Then redraws.
    async load(key) {
      if (threads.loading[key]) {
        threads.again[key] = true;
        return;
      }
      threads.loading[key] = true;
      try {
        const res = await api.get(threadPath(key));
        if (res.status === 401) {
          unpaired();
          return;
        }
        if (res.status === 403) {
          await refused(res);
          return;
        }
        if (res.status === 200) {
          const page = res.body.thread || [];
          const have = app.threads[key];
          if (!have) {
            app.threads[key] = page;
            app.more[key] = !!res.body.more;
          } else {
            app.threads[key] = await threads.merge(key, have, page, !!res.body.more);
          }
          if (key !== GENERAL && res.body.item) app.extra[key] = res.body.item;
        }
      } catch (e) {
        /* the next state frame tries again */
      } finally {
        threads.loading[key] = false;
      }
      if (threads.again[key]) {
        threads.again[key] = false;
        threads.load(key);
        return;
      }
      render();
    },
    // `page` is the newest page. If it does not reach what is loaded (more new messages came
    // than a page holds), the pages in between are fetched first, so no hole opens; if they
    // cannot be, nothing is merged.
    async merge(key, have, page, more) {
      const known = new Set(have.map((m) => m.id));
      let fill = page;
      let gapMore = more;
      for (let i = 0; i < 20 && fill.length && gapMore && !fill.some((m) => known.has(m.id)); i++) {
        const res = await api.get(threadPath(key, fill[0].id, 200));
        if (res.status !== 200) break;
        fill = (res.body.thread || []).concat(fill);
        gapMore = !!res.body.more;
      }
      // The pages between could not all be fetched: what is loaded stays as it was, so no
      // message past the hole shows, or is marked read, before the hole is filled. The next
      // frame tries again.
      if (fill.length && gapMore && !fill.some((m) => known.has(m.id))) return have;
      const fresh = new Map(fill.map((m) => [m.id, m]));
      const out = have.map((m) => fresh.get(m.id) || m);
      for (const m of fill) if (!known.has(m.id)) out.push(m);
      return out;
    },
    // Loads the page before the oldest loaded message, once at a time per thread, until the
    // hub says there is no more.
    async older(key) {
      const have = app.threads[key];
      if (threads.loadingOlder[key] || !app.more[key] || !have || !have.length) return;
      threads.loadingOlder[key] = true;
      fillPane(key);
      try {
        const res = await api.get(threadPath(key, have[0].id));
        if (res.status === 401) {
          unpaired();
          return;
        }
        if (res.status === 403) {
          await refused(res);
          return;
        }
        if (res.status === 200) {
          const now = app.threads[key] || [];
          const known = new Set(now.map((m) => m.id));
          app.threads[key] = (res.body.thread || []).filter((m) => !known.has(m.id)).concat(now);
          app.more[key] = !!res.body.more;
        }
      } catch (e) {
        /* tried again on the next scroll to the top */
      } finally {
        threads.loadingOlder[key] = false;
      }
      render();
    },
    // The threads on screen: the open card's, and the general one on the Chat screen.
    refresh() {
      const cur = current();
      if (cur) threads.load(cur.id);
      if (app.screen === 'chat') threads.load(GENERAL);
    },
  };

  // A thread's key is its item id, or GENERAL for the general thread (itemId null in /state).
  function summary(key) {
    const all = (app.state && app.state.threads) || [];
    const itemId = key === GENERAL ? null : key;
    return all.find((t) => t.itemId === itemId) || null;
  }

  // Unread (slice 19): the agent's messages after the thread's read mark, which the hub keeps,
  // one per thread, for every device (`readAt` in /state). /state carries the times of each
  // thread's newest UNREAD_WINDOW messages from the agent, so a count stops there ("20+").
  const UNREAD_WINDOW = 20;

  // Read marks. A thread on screen in the focused window is marked read up to the newest
  // message the page had on screen, through POST /events type `read`; the hub keeps the later
  // of its mark and the one sent, never later than its now. `sent` holds what this page sent
  // (or keeps for a thread the hub no longer has) that /state may not show yet, so a count
  // never flickers back. A send the hub could not take (unreachable, a 5xx or a 408) is sent
  // again after a pause, but only if the thread is still on screen in
  // the focused window; a refusal (401, 403, 409, 400) is not, and what was sent is forgotten.
  // On 200 the page counts from the mark the hub stored.
  const READ_RETRY_MS = [1000, 2000, 5000, 10000, 30000];
  const reads = {
    sent: {}, // key -> the time sent or kept
    flight: {}, // key -> the time on its way
    tries: {}, // key -> sends in a row the hub could not take
    timer: {}, // key -> the pending resend
    // key -> {at, readAt}: a time not to send again (or any earlier one), with the thread's
    // readAt then. Set when the hub refused it (a 409 or 400) or stored an earlier mark (its
    // clock behind). Cleared when the thread is opened again (readFor), or when a frame shows a
    // later readAt than then.
    held: {},
    onScreen: null, // the thread markShown last found on screen
    // The thread's mark: the later of the hub's and this page's.
    mark(key, t) {
      const hub = (t && t.readAt) || '';
      const mine = reads.sent[key] || '';
      return hub > mine ? hub : mine;
    },
    // Marks `key` read up to `at` if that is later than its mark.
    send(key, at) {
      const t = summary(key);
      const h = reads.held[key];
      if (h && t && (t.readAt || '') > h.readAt) delete reads.held[key];
      if (!at || at <= reads.mark(key, t) || (reads.held[key] && at <= reads.held[key].at)) return;
      // Not paired or refused: nothing is sent, and nothing is kept, so it is sent once paired.
      if (!api.paired() || locked()) return;
      reads.sent[key] = at;
      reads.post(key);
    },
    // Holds `at` back for `key` (see held).
    hold(key, at) {
      const t = summary(key);
      reads.held[key] = { at: at, readAt: (t && t.readAt) || '' };
    },
    // markShown found `key` on screen: a thread opened again may send what was held back.
    shown(key) {
      if (key !== reads.onScreen) delete reads.held[key];
      reads.onScreen = key;
    },
    // Forgets what this page sent for `key`.
    drop(key) {
      delete reads.sent[key];
      delete reads.tries[key];
    },
    // Keeps a mark on this page only (a thread the hub no longer has).
    keep(key, at) {
      if (at && at > (reads.sent[key] || '')) reads.sent[key] = at;
    },
    post(key) {
      const at = reads.sent[key];
      if (!at || reads.flight[key] || reads.timer[key]) return;
      reads.flight[key] = at;
      const body = { id: newEventId(), type: 'read', payload: { at: at } };
      if (key !== GENERAL) body.itemId = key;
      const again = () => {
        const n = reads.tries[key] || 0;
        reads.tries[key] = n + 1;
        reads.timer[key] = setTimeout(() => {
          delete reads.timer[key];
          // Sent again only if it is still read now: paired, and the thread on screen in the
          // focused window. Otherwise nothing is kept, so the count shows what the hub has, and
          // the thread is marked when it is next on screen.
          if (!api.paired() || locked() || !reading(key)) {
            reads.drop(key);
            return render();
          }
          reads.post(key);
        }, READ_RETRY_MS[Math.min(n, READ_RETRY_MS.length - 1)]);
      };
      api.post('/events', body).then(
        (res) => {
          delete reads.flight[key];
          if (res.status >= 500 || res.status === 408) return again();
          if (res.status !== 200) {
            // A refusal: nothing is kept, so the count is the hub's, and this time is not sent
            // again (each render would, while the thread stays on screen).
            reads.drop(key);
            reads.hold(key, at);
            if (res.status === 401) return unpaired();
            if (res.status === 403) return refused(res);
            return render();
          }
          delete reads.tries[key];
          // A later time came while this one was on its way: send that.
          if (reads.sent[key] > at) return reads.post(key);
          // The mark as the hub stored it (it may be clamped to its now, or later from another
          // device): the page counts from that, not from what it sent.
          const stored = res.body && res.body.read && res.body.read.at;
          if (stored && stored !== at) {
            if (stored < at) reads.hold(key, at);
            reads.sent[key] = stored;
            render();
          }
        },
        () => {
          delete reads.flight[key];
          again();
        }
      );
    },
  };

  function unreadCount(key) {
    const t = summary(key);
    return t ? unreadIn(t, key) : 0;
  }

  // Thread summary `t`'s unread count (its key given).
  function unreadIn(t, key) {
    const since = reads.mark(key, t);
    return (t.agentAts || []).filter((at) => at > since).length;
  }

  // Every thread with messages from the agent this device has not seen, General included, from
  // state.threads alone: [{key, n}]. The Unread chip counts the threads; the title sums n.
  function unreadThreads() {
    const out = [];
    for (const t of (app.state && app.state.threads) || []) {
      const key = t.itemId === null ? GENERAL : t.itemId;
      const n = unreadIn(t, key);
      if (n) out.push({ key: key, n: n });
    }
    return out;
  }

  function countText(n, capped) {
    return n + (capped ? '+' : '');
  }

  // A row's badge: how many messages the agent wrote in its thread since this device last
  // showed it. Null when none.
  function unreadBadge(key) {
    const n = unreadCount(key);
    if (!n) return null;
    return el('span', { cls: 'unread-count', text: countText(n, n >= UNREAD_WINDOW), title: 'New from ' + AGENT });
  }

  function unreadWords(key) {
    const n = unreadCount(key);
    return n ? ', ' + countText(n, n >= UNREAD_WINDOW) + ' new from ' + AGENT : '';
  }

  // Marks a thread read up to the newest message its loaded thread shows, never the summary's
  // lastAt: a frame can announce a message whose thread fetch then fails, and that message was
  // never on screen. (The fetch can also show a message before any frame carries it.)
  function markSeen(key) {
    reads.send(key, newestShown(key));
  }

  // The newest message in an item's loaded thread, or ''.
  function newestShown(key) {
    return (app.threads[key] || []).reduce((m, x) => (x.at > m ? x.at : m), '');
  }

  // A thread is seen while it is on screen in the focused window: the general thread on Chat,
  // an item's thread while its card is open on Next.
  function watching() {
    return document.visibilityState === 'visible' && document.hasFocus();
  }

  // The per-device marks before slice 19 (seen:<key>, seen:base, seen:rows) are retired:
  // removed once on load, and never written again.
  function dropDeviceMarks() {
    try {
      const old = [];
      for (let i = 0; i < localStorage.length; i++) {
        const k = localStorage.key(i);
        if (k && k.startsWith('seen:')) old.push(k);
      }
      for (const k of old) localStorage.removeItem(k);
    } catch (e) {
      /* storage unavailable */
    }
  }

  // The thread on screen, or null: General on Chat, the open card's on Next. None while a doc
  // or a full-size picture covers the pane (docView), or on the narrow list.
  function threadOnScreen() {
    if (!app.state || !paneShown() || docView.isOpen()) return null;
    if (app.screen === 'chat') return GENERAL;
    const cur = app.screen === 'next' ? current() : null;
    return cur ? cur.id : null;
  }

  // Whether `key` is read now: on screen, in the focused window.
  function reading(key) {
    return watching() && threadOnScreen() === key;
  }

  function markShown() {
    if (!app.state) return;
    const key = threadOnScreen();
    reads.shown(key);
    if (!key || !watching()) return;
    // Under Unread the card being read keeps its row until another opens.
    if (key !== GENERAL && app.filter === 'unread') app.unreadHold = key;
    markSeen(key);
  }

  // The sound for a message from the agent (slice 12), in the Mac window only: after each new
  // /state, a message from the agent newer than any this page has had sounds once, unless it
  // is in the thread on screen in the focused window. At most one sound per SOUND_GAP_MS,
  // counted from the first. The newest time had is kept in memory only: a reload starts
  // silent (its first state sets it), while a reconnect keeps it, so the first state after
  // the gap sounds once for what came meanwhile. The window's play_sound plays it (or not:
  // its menu's "Sound for messages" switch, unknown to the page).
  const SOUND_GAP_MS = 5000;
  const sound = {
    last: null, // the newest agentAt this page has had
    playedAt: 0,
    take(state) {
      let newest = sound.last;
      let fresh = false;
      const shown = sound.onScreen();
      for (const t of state.threads || []) {
        const at = (t.agentAts || [])[0];
        if (!at) continue;
        const key = t.itemId === null ? GENERAL : t.itemId;
        // A message Voice reads aloud plays no chirp (slice 15).
        // During a focus block, only its items, General and `now` items sound (focusMode.loud).
        if (sound.last !== null && at > sound.last && key !== shown && !voice.reads(key) && focusMode.loud(key)) fresh = true;
        if (newest === null || at > newest) newest = at;
      }
      const first = sound.last === null;
      sound.last = newest;
      if (first || !fresh) return;
      const now = Date.now();
      if (now - sound.playedAt < SOUND_GAP_MS) return;
      sound.playedAt = now;
      sound.play();
    },
    // The thread the user is reading now: on screen in the focused window. Else null.
    onScreen() {
      if (!watching() || !paneShown()) return null;
      if (app.screen === 'chat') return GENERAL;
      const card = byId('card');
      return !card.hidden && card.dataset.item ? card.dataset.item : null;
    },
    play() {
      if (inWindow()) {
        window.__TAURI_INTERNALS__.invoke('play_sound').catch(() => {});
      } else if (typeof window.__mcSoundProbe === 'function') {
        // The browser check's stand-in for the window (scripts/browser-check).
        window.__mcSoundProbe();
      }
    },
  };

  // Voice (slice 15): reading messages aloud.
  // - The header's Voice switch belongs to this device and this load (memory only: off after
  //   every load). Pressing it is also the tap a browser needs before it will speak.
  // - With it on, a message from the agent that arrives in the thread open here (General or an
  //   item, the window in front or not) is read by itself: newer than the newest message from
  //   the agent the page knew when Voice went on or the thread opened, so neither history nor
  //   older pages are. One at a time, in the order they came. One that arrives while the
  //   thread's reply box holds unsent text is not read: it waits for Play.
  // - Every message has Play, in any thread, Voice on or off; it is Stop while that message is
  //   read. Stop is at once, on: Stop, typing in a reply box, sending, opening another thread,
  //   Voice off, and Play on another message.
  // - What is spoken: spokenText. The engine: speech.
  // A Stop also drops the messages waiting to be read next; they wait for Play. (The design's
  // choice; false keeps them, and the next is read after a Stop.)
  const VOICE_STOP_DROPS_QUEUE = true;

  // The words of a message, for reading aloud: outside code blocks, with links (https, codex,
  // /docs/ and local paths) left out and inline code read as words. Pictures are not text.
  function spokenText(text) {
    const words = messageParts(text).filter((p) => !p.code).map((p) => p.text).join('\n');
    const lines = words.split('\n').map((line) =>
      line
        .split(/(\s+)/)
        .map((tok) => {
          if (/^\s*$/.test(tok)) return tok;
          const u = URL_START.exec(tok);
          if (u) {
            const start = u.index + u[1].length;
            return tok.slice(0, start) + tok.slice(start + trimTail(tok.slice(start)).length);
          }
          const d = /\/docs\/[A-Za-z0-9._-]+?\.md/.exec(tok);
          if (d) return tok.slice(0, d.index) + tok.slice(d.index + d[0].length);
          const lead = /^[(\["'<`]*/.exec(tok)[0].length;
          const path = trimTail(tok.slice(lead));
          if (localPathOk(path)) return tok.slice(0, lead) + tok.slice(lead + path.length);
          return tok;
        })
        .join('')
        .replace(/`/g, '')
        .replace(/[ \t]+/g, ' ')
        .trim()
    );
    return lines.filter((l) => /[A-Za-z0-9]/.test(l)).join('\n');
  }

  // The voice, chosen in one place: the Mac window's say (its speak call ends when the speech
  // does), the browser check's stand-in, or the browser's own speech synthesis with the
  // device's default voice. speak(text) settles when the speech ends or is stopped.
  // The speed (signed off at the user's request): 1×, 1.25×, 1.5× or 2×, the header's button
  // moving to the next and wrapping. Kept per device (voice:rate), unlike Voice itself; a device
  // with none saved reads at 1.25×. Read when a message starts, so a change applies from the
  // next one.
  const VOICE_RATES = [1, 1.25, 1.5, 2];
  const VOICE_RATE_DEFAULT = 1.25;
  // say's own words per minute at 1× (the system voice), for its [[rate N]] command.
  const SAY_WPM = 165;
  const speech = {
    rate() {
      const r = Number(stored('voice:rate'));
      return VOICE_RATES.includes(r) ? r : VOICE_RATE_DEFAULT;
    },
    nextRate() {
      const i = VOICE_RATES.indexOf(speech.rate());
      store('voice:rate', String(VOICE_RATES[(i + 1) % VOICE_RATES.length]));
      voice.paint();
    },
    // The text the window's say is given: any [[ or ]] in the message taken out (say reads
    // [[...]] as its own commands), and above 1× the page's one command, [[rate N]], first.
    forSay(text, rate) {
      const plain = text.replace(/\[\[|\]\]/g, '');
      return rate === 1 ? plain : '[[rate ' + Math.round(SAY_WPM * rate) + ']] ' + plain;
    },
    engine() {
      if (inWindow()) return 'window';
      if (window.__mcSpeechProbe) return 'probe';
      return 'speechSynthesis' in window ? 'browser' : null;
    },
    speak(text) {
      const e = speech.engine();
      const rate = speech.rate();
      if (e === 'window') return window.__TAURI_INTERNALS__.invoke('speak', { text: speech.forSay(text, rate) }).catch(() => false);
      // The browser check's stand-in for the voice (scripts/browser-check): the text, the rate,
      // and what the window's say would be given.
      if (e === 'probe') return Promise.resolve(window.__mcSpeechProbe.speak(text, { rate: rate, say: speech.forSay(text, rate) })).catch(() => false);
      if (e !== 'browser') return Promise.resolve(false);
      return new Promise((done) => {
        const u = new SpeechSynthesisUtterance(text);
        u.rate = rate;
        u.onend = () => done(true);
        u.onerror = () => done(false);
        window.speechSynthesis.speak(u);
      });
    },
    stop() {
      const e = speech.engine();
      if (e === 'window') window.__TAURI_INTERNALS__.invoke('stop_speaking').catch(() => {});
      else if (e === 'probe') window.__mcSpeechProbe.stop();
      else if (e === 'browser') window.speechSynthesis.cancel();
    },
    // Inside the tap on Voice: a browser that speaks only after a tap (the phone's) is let.
    prime() {
      if (speech.engine() === 'browser') window.speechSynthesis.speak(new SpeechSynthesisUtterance(''));
    },
  };

  const voice = {
    on: false,
    key: null, // the thread open here (null: none), followed for opening another thread
    base: '', // with Voice on: the newest message from the agent known in it; newer ones are read
    queue: [], // ids of messages to read next, in the order they came
    now: null, // { id, key, token }: the message being read
    token: 0,
    // The thread open on this device, in front or not.
    openKey() {
      const k = screenKey();
      if (k === 'chat') return GENERAL;
      return k.startsWith('card:') && k.length > 5 ? k.slice(5) : null;
    },
    // The thread's reply box holds unsent text.
    held(key) {
      const c = composers[key];
      return !!(c ? c.ta.value : stored('draft:' + key) || '').trim();
    },
    // A new message from the agent in this thread is read aloud now (so it plays no chirp).
    reads(key) {
      return voice.on && key === voice.openKey() && !voice.held(key);
    },
    newestKnown(key) {
      const t = summary(key);
      let n = (t && (t.agentAts || [])[0]) || '';
      for (const m of app.threads[key] || []) if (m.from !== 'user' && m.at > n) n = m.at;
      return n;
    },
    toggle() {
      voice.on = !voice.on;
      if (voice.on) {
        speech.prime();
        // Read from now on: what the open thread has is history. A message being read stays.
        voice.key = voice.openKey();
        voice.base = voice.key === null ? '' : voice.newestKnown(voice.key);
      } else voice.stop();
      voice.sync();
    },
    // After each render: another thread open stops the voice; with Voice on, the agent's new
    // messages in the open thread are read, or wait for Play while the box holds text.
    sync() {
      const k = voice.openKey();
      if (k !== voice.key) {
        if (voice.key !== null || voice.now) voice.stop();
        voice.queue = [];
        voice.key = k;
        voice.base = k === null ? '' : voice.newestKnown(k);
      }
      if (voice.on && k !== null) {
        const fresh = (app.threads[k] || []).filter((m) => m.from !== 'user' && m.at > voice.base);
        fresh.sort((a, b) => (a.at < b.at ? -1 : a.at > b.at ? 1 : 0));
        for (const m of fresh) {
          voice.base = m.at > voice.base ? m.at : voice.base;
          if (!voice.held(k) && spokenText(m.text)) voice.queue.push(m.id);
        }
        voice.next();
      }
      voice.paint();
    },
    next() {
      if (voice.now || !voice.queue.length || voice.key === null) return;
      voice.play(voice.key, voice.queue.shift());
    },
    play(key, id) {
      const m = (app.threads[key] || []).find((x) => x.id === id);
      const text = m ? spokenText(m.text) : '';
      if (!text) return voice.next();
      if (voice.now) speech.stop();
      const token = ++voice.token;
      voice.now = { id: id, key: key, token: token };
      voice.paint();
      speech.speak(text).then(() => {
        if (!voice.now || voice.now.token !== token) return;
        voice.now = null;
        voice.paint();
        voice.next();
      });
    },
    // Play or Stop on a message.
    press(key, id) {
      if (voice.now && voice.now.id === id) return voice.stop();
      if (VOICE_STOP_DROPS_QUEUE) voice.queue = [];
      voice.play(key, id);
    },
    // Stops the voice at once.
    stop() {
      if (VOICE_STOP_DROPS_QUEUE) voice.queue = [];
      if (voice.now) {
        voice.now = null;
        speech.stop();
      }
      voice.paint();
      if (!VOICE_STOP_DROPS_QUEUE) voice.next();
    },
    paint() {
      const b = byId('voice-btn');
      b.setAttribute('aria-pressed', voice.on ? 'true' : 'false');
      const rb = byId('voice-rate');
      rb.textContent = speech.rate() + '×';
      rb.setAttribute('aria-label', 'Reading speed ' + speech.rate() + ' times; press for the next');
      for (const p of document.querySelectorAll('.msg-play')) {
        const reading = !!voice.now && p.dataset.play === voice.now.id;
        p.textContent = reading ? 'Stop' : 'Play';
        p.setAttribute('aria-label', (reading ? 'Stop reading' : 'Read aloud') + ' this message');
        p.classList.toggle('is-reading', reading);
      }
    },
  };

  // Under Unread: a closed item older than Recently closed has its thread in /state but not its
  // item. Each unread one is fetched (GET /items/:id) into app.extra, so it has a row; one the
  // hub no longer has (404) is marked seen at its newest message from the agent. Asked when the
  // filter turns on and on each new state while it is on; the chip never waits for it.
  const unreadMissing = {
    flight: new Set(), // item ids being fetched
    load() {
      if (app.filter !== 'unread' || !app.state) return;
      for (const t of app.state.threads || []) {
        const id = t.itemId;
        if (id === null || inState(id) || app.extra[id] || unreadMissing.flight.has(id) || !unreadIn(t, id)) continue;
        unreadMissing.flight.add(id);
        api.get('/items/' + encodeURIComponent(id) + '?limit=1').then(
          (res) => {
            unreadMissing.flight.delete(id);
            if (res.status === 401) return unpaired();
            if (res.status === 200 && res.body.item) app.extra[id] = res.body.item;
            else if (res.status === 404) {
              const now = summary(id);
              reads.keep(id, now && (now.agentAts || [])[0]);
            } else return;
            render();
          },
          () => unreadMissing.flight.delete(id)
        );
      }
    },
  };

  // The General row's badge (General only) and preview, and the window title: the total across
  // every unread thread (unreadThreads, as the Unread chip counts them, old closed items
  // included). Each item row carries its own count.
  function renderUnread() {
    let total = 0;
    let capped = false;
    for (const { n } of unreadThreads()) {
      total += n;
      if (n >= UNREAD_WINDOW) capped = true;
    }
    const n = unreadCount(GENERAL);
    const badge = byId('general-unread');
    badge.textContent = n ? countText(n, n >= UNREAD_WINDOW) : '';
    badge.hidden = !n;
    badge.title = n ? 'New from ' + AGENT : '';
    const last = app.state && app.state.general;
    const preview = last ? (last.from === 'user' ? 'You: ' : '') + messagePreview(last.text) : 'No messages yet.';
    byId('general-preview').textContent = preview;
    byId('general-row').setAttribute(
      'aria-label',
      'General thread' + (n ? ', ' + countText(n, n >= UNREAD_WINDOW) + ' new from ' + AGENT : '') + '. ' + preview
    );
    const urgent = app.state ? app.state.header.urgent : 0;
    document.title =
      (total ? '(' + countText(total, capped) + ') ' : '') + APP_NAME + (urgent ? ' · ' + urgent + ' urgent' : '');
  }

  // ---------------------------------------------------------------------------------------
  // Attaching pictures (slice 6): ⌘V, a drop on the reply box, or the paperclip (the file
  // picker on the Mac, the photo picker on the phone). Each picture uploads at once (POST
  // /uploads, the raw file; the hub checks its content and names it) and shows as a thumbnail
  // with its progress and a remove button. The names of those uploaded are kept with the draft
  // (localStorage pics:<key>), so a reload keeps them. Reply waits until the uploads finish.
  // A refused picture says why. A sent picture leaves the box with the text that went with it.

  const PIC_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp'];

  const attach = {
    seq: 0,
    // The box's pictures: [{id, name, status: 'up' | 'ok' | 'err', pct, why, url, w, h}].
    list(c) {
      if (!c.pics) {
        let kept = [];
        try {
          kept = JSON.parse(stored('pics:' + c.key) || '[]');
        } catch (e) {
          kept = [];
        }
        c.pics = (Array.isArray(kept) ? kept : [])
          .filter((n) => typeof n === 'string' && PIC_NAME.test(n))
          .slice(0, PIC_PER_MESSAGE)
          .map((n) => ({ id: ++attach.seq, name: n, status: 'ok', pct: 100 }));
      }
      return c.pics;
    },
    keep(c) {
      const names = attach.list(c).filter((p) => p.status === 'ok' && p.name).map((p) => p.name);
      store('pics:' + c.key, names.length ? JSON.stringify(names) : '');
    },
    ready(c) {
      return attach.list(c).filter((p) => p.status === 'ok' && p.name).map((p) => p.name);
    },
    uploading(c) {
      return attach.list(c).some((p) => p.status === 'up');
    },
    failed(c) {
      return attach.list(c).some((p) => p.status === 'err');
    },
    // The thread's box is built once; these are its parts for pictures.
    setup(c) {
      c.tray = el('div', { cls: 'pic-tray', attrs: { 'aria-label': 'Pictures to send' } });
      c.tray.hidden = true;
      c.file = el('input', {
        cls: 'pic-input',
        attrs: { type: 'file', accept: PIC_TYPES.join(','), multiple: '', tabindex: '-1', 'aria-hidden': 'true' },
        on: {
          change: () => {
            const files = Array.from(c.file.files || []);
            c.file.value = '';
            attach.add(c, files);
          },
        },
      });
      c.file.hidden = true;
      c.clip = el('button', {
        cls: 'btn clip',
        title: 'Attach a picture',
        attrs: { type: 'button', 'data-action': 'attach', 'aria-label': 'Attach a picture' },
        on: { click: () => c.file.click() },
      }, [attach.clipIcon()]);
      c.ta.addEventListener('paste', (e) => {
        const files = attach.filesOf(e.clipboardData);
        if (!files.length) return;
        e.preventDefault();
        attach.add(c, files);
      });
    },
    clipIcon() {
      const NS = 'http://www.w3.org/2000/svg';
      const svg = document.createElementNS(NS, 'svg');
      svg.setAttribute('viewBox', '0 0 24 24');
      svg.setAttribute('width', '18');
      svg.setAttribute('height', '18');
      svg.setAttribute('aria-hidden', 'true');
      svg.setAttribute('class', 'clip-icon');
      const path = document.createElementNS(NS, 'path');
      path.setAttribute('d', 'M21 11.5l-8.6 8.6a5.5 5.5 0 0 1-7.8-7.8l8.6-8.6a3.7 3.7 0 0 1 5.2 5.2l-8.6 8.6a1.8 1.8 0 0 1-2.6-2.6l7.9-7.9');
      svg.appendChild(path);
      return svg;
    },
    // The files a paste or a drop carries.
    filesOf(dt) {
      if (!dt) return [];
      const out = [];
      for (const f of Array.from(dt.files || [])) out.push(f);
      if (!out.length && dt.items) {
        for (const i of Array.from(dt.items)) {
          if (i.kind === 'file') {
            const f = i.getAsFile();
            if (f) out.push(f);
          }
        }
      }
      return out;
    },
    // A drop on the reply box attaches; a drop anywhere else does nothing (the page never
    // navigates to a dropped file: see bindStatic).
    dropTarget(c) {
      const has = (e) => !!e.dataTransfer && Array.from(e.dataTransfer.types || []).includes('Files');
      c.box.addEventListener('dragover', (e) => {
        if (!has(e)) return;
        e.preventDefault();
        e.dataTransfer.dropEffect = c.clip.disabled ? 'none' : 'copy';
        c.box.classList.add('drop-on');
      });
      c.box.addEventListener('dragleave', (e) => {
        if (!c.box.contains(e.relatedTarget)) c.box.classList.remove('drop-on');
      });
      c.box.addEventListener('drop', (e) => {
        c.box.classList.remove('drop-on');
        if (!has(e)) return;
        e.preventDefault();
        e.stopPropagation();
        if (!c.clip.disabled) attach.add(c, attach.filesOf(e.dataTransfer));
      });
    },
    // Says, under the box, why a picture was not attached.
    refuse(c, why) {
      c.hint.textContent = 'Not attached: ' + why;
      c.hint.hidden = false;
      clearTimeout(c.hintTimer);
      c.hintTimer = setTimeout(() => {
        c.hint.hidden = true;
      }, 6000);
    },
    add(c, files) {
      const list = attach.list(c);
      for (const f of files) {
        if (list.length >= PIC_PER_MESSAGE) {
          attach.refuse(c, 'at most ' + PIC_PER_MESSAGE + ' pictures in one message');
          break;
        }
        if (f.type && !PIC_TYPES.includes(f.type)) {
          attach.refuse(c, (f.name || 'that file') + ' is not a PNG, JPEG, GIF or WebP picture');
          continue;
        }
        if (f.size > PIC_MAX) {
          attach.refuse(c, (f.name || 'that picture') + ' is over 10 MB');
          continue;
        }
        if (!f.size) {
          attach.refuse(c, (f.name || 'that file') + ' is empty');
          continue;
        }
        const p = { id: ++attach.seq, name: null, status: 'up', pct: 0, why: null, url: null };
        list.push(p);
        attach.preview(c, p, f);
        attach.upload(c, p, f);
      }
      render();
    },
    // The thumbnail from the file itself, while it uploads (a data: URL: the page's content
    // policy allows no other).
    preview(c, p, f) {
      const r = new FileReader();
      r.onload = async () => {
        const url = typeof r.result === 'string' && /^data:image\/(png|jpeg|gif|webp);base64,/.test(r.result) ? r.result : null;
        const size = url ? await decodedSize(url) : null;
        if (size) {
          p.url = url;
          p.w = size.w;
          p.h = size.h;
          render();
        }
      };
      r.readAsDataURL(f);
    },
    async upload(c, p, f) {
      let res = null;
      try {
        res = await attach.post(f, (pct) => {
          p.pct = pct;
          attach.draw(c);
        });
      } catch (e) {
        res = null;
      }
      if (!attach.list(c).includes(p)) return; // removed meanwhile
      const name = res && res.status === 200 && res.body && typeof res.body.name === 'string' && PIC_NAME.test(res.body.name) ? res.body.name : null;
      if (name) {
        p.name = name;
        p.status = 'ok';
        p.pct = 100;
        // Shown in the thread as soon as it is sent, without fetching it back.
        if (p.url && p.w) pictures.cache.set(name, { status: 'ok', url: p.url, w: p.w, h: p.h });
        attach.keep(c);
      } else {
        p.status = 'err';
        p.why = res && res.body && typeof res.body.error === 'string' ? res.body.error.replace(/^picture refused: /, '') : res ? 'HTTP ' + res.status : 'could not reach the hub';
        if (res && res.status === 401) unpaired();
      }
      render();
    },
    // POST /uploads with the file as the body: through XHR in a tab (its progress), through
    // fetch in the Mac window (the window's scheme), with the page's credentials either way.
    // The window gets the bytes, not the file: WebKit hands a custom scheme no body for a Blob.
    async post(f, progress) {
      if (inWindow()) {
        const bytes = await f.arrayBuffer();
        return fetch('/uploads', {
          method: 'POST',
          headers: api.headers({ 'Content-Type': f.type || 'application/octet-stream' }),
          body: bytes,
          cache: 'no-store',
          credentials: 'omit',
          referrerPolicy: 'same-origin',
        }).then(async (res) => {
          let data = null;
          try {
            data = await res.json();
          } catch (e) {
            data = null;
          }
          return { status: res.status, body: data || {} };
        });
      }
      return new Promise((ok, fail) => {
        const x = new XMLHttpRequest();
        x.open('POST', '/uploads');
        const h = api.headers({ 'Content-Type': f.type || 'application/octet-stream' });
        for (const k of Object.keys(h)) x.setRequestHeader(k, h[k]);
        x.withCredentials = false;
        x.upload.onprogress = (e) => {
          if (e.lengthComputable && e.total) progress(Math.min(99, Math.round((e.loaded / e.total) * 100)));
        };
        x.onload = () => {
          let data = null;
          try {
            data = JSON.parse(x.responseText);
          } catch (e) {
            data = null;
          }
          ok({ status: x.status, body: data || {} });
        };
        x.onerror = () => fail(new Error('network'));
        x.send(f);
      });
    },
    remove(c, p) {
      if (app.sending[c.key] !== undefined) return;
      c.pics = attach.list(c).filter((x) => x !== p);
      attach.keep(c);
      render();
    },
    // The pictures a saved message carried leave the box.
    sent(key, names) {
      const c = composers[key];
      if (c) {
        c.pics = attach.list(c).filter((p) => !(p.name && names.includes(p.name)));
        attach.keep(c);
        attach.draw(c);
      } else if (names.length) {
        let kept = [];
        try {
          kept = JSON.parse(stored('pics:' + key) || '[]');
        } catch (e) {
          kept = [];
        }
        const rest = (Array.isArray(kept) ? kept : []).filter((n) => !names.includes(n));
        store('pics:' + key, rest.length ? JSON.stringify(rest) : '');
      }
    },
    // The tray: one thumbnail per picture, redrawn only when what it shows changes.
    draw(c) {
      const list = attach.list(c);
      const locked = app.sending[c.key] !== undefined;
      const sig = list.map((p) => [p.id, p.status, p.status === 'up' ? p.pct : '', p.url ? 1 : 0, p.name && !p.url ? pictures.shown(pictures.want(p.name)) : '', locked ? 1 : 0, p.why || ''].join(':')).join('|');
      if (c.traySig === sig) return;
      c.traySig = sig;
      clear(c.tray);
      c.tray.hidden = !list.length;
      list.forEach((p, i) => {
        let pic = null;
        let note = null;
        let url = p.url;
        if (!url && p.name) {
          const k = pictures.want(p.name);
          const st = pictures.shown(k);
          if (st === 'ok') url = k.url;
          else if (st === 'gone') note = 'expired';
          else if (st === 'bad') note = 'cannot show';
        }
        if (url) pic = el('img', { cls: 'tray-img', attrs: { src: url, alt: '' } });
        const label = 'Picture ' + (i + 1) + ' of ' + list.length;
        const state =
          p.status === 'up'
            ? el('span', { cls: 'tray-progress', text: p.pct ? p.pct + '%' : 'Uploading…' })
            : p.status === 'err'
              ? el('span', { cls: 'tray-error', text: p.why || 'failed' })
              : note
                ? el('span', { cls: 'tray-error', text: note })
                : null;
        c.tray.appendChild(
          el('div', { cls: 'tray-pic' + (p.status === 'err' || note ? ' is-bad' : '') + (p.status === 'up' ? ' is-up' : ''), attrs: { 'data-tray': String(p.id), 'data-pic': p.name || '' } }, [
            pic || el('span', { cls: 'tray-blank' }),
            state,
            el('button', {
              cls: 'tray-remove',
              text: '×',
              title: 'Remove',
              attrs: Object.assign({ type: 'button', 'aria-label': 'Remove ' + label.toLowerCase(), 'data-action': 'remove-pic' }, locked ? { disabled: '' } : {}),
              on: { click: () => attach.remove(c, p) },
            }),
          ])
        );
      });
    },
  };

  // One reply box per thread, built once: a redraw moves nothing and resets nothing in it.
  // The draft is kept in localStorage (draft:<key>) exactly as typed, trailing spaces and all.
  // While a send is on its way the box is read-only and says so; when the hub saves it, only
  // the text that was sent leaves the box.
  const composers = {};

  function composer(key) {
    let c = composers[key];
    if (!c) {
      const ta = el('textarea', { cls: 'reply', attrs: { rows: '3', 'aria-label': 'Reply' } });
      ta.value = stored('draft:' + key) || '';
      ta.addEventListener('input', () => {
        voice.stop();
        store('draft:' + key, ta.value);
        keepDraftRev(key, ta.value);
      });
      if (key !== GENERAL) {
        ta.addEventListener('focus', () => fold.composerFocus(key));
        // Put there by the page (focusComposer), the box folds the card when the user goes to
        // type: the first keystroke or press in it. On the phone the page's focus never folds.
        const going = () => {
          if (!ta.quietFocus) return;
          ta.quietFocus = false;
          if (!narrow()) fold.composerFocus(key);
        };
        ta.addEventListener('input', going);
        ta.addEventListener('pointerdown', going);
        ta.addEventListener('blur', () => { ta.quietFocus = false; });
      }
      c = { key: key, ta: ta };
      attach.setup(c);
      c.reply = el('button', {
        cls: 'btn',
        text: 'Reply',
        attrs: { type: 'button', 'data-action': 'reply', title: 'Reply (↩)' },
        on: { click: () => send(c, 'message') },
      });
      showKey(c.reply, '↩');
      c.decide = el('button', {
        cls: 'btn primary',
        text: 'Decide',
        attrs: { type: 'button', 'data-action': 'decide', title: 'Decide (⌘↩)' },
        on: { click: () => send(c, 'decide') },
      });
      showKey(c.decide, '⌘↩');
      c.status = el('span', { cls: 'sending-note muted', attrs: { 'aria-live': 'polite' } });
      // Said for a moment when ⌘↩ finds nothing to decide with (finalShortcut).
      c.hint = el('p', { cls: 'decide-hint', attrs: { role: 'status' } });
      c.hint.hidden = true;
      // One line under the box: the card's actions on the left (Decide first on a question),
      // Reply on the right. renderCard fills c.lead; General's stays empty.
      c.lead = el('span', { cls: 'lead-actions' });
      // The quiet actions after the card's spacer (Later, Not mine) go with Reply, so on a
      // narrow card they wrap together: quiet on the left, Reply on the right.
      c.tail = el('span', { cls: 'tail-actions' });
      c.box = el('div', { cls: 'composer' }, [
        c.tray,
        ta,
        el('div', { cls: 'actions' }, [
          c.lead,
          c.status,
          el('span', { cls: 'reply-group' }, [c.tail, el('span', { cls: 'spacer' }), c.clip, c.file, c.reply]),
        ]),
        c.hint,
      ]);
      attach.dropTarget(c);
      composers[key] = c;
    }
    const it = key === GENERAL ? null : findItem(key);
    const canDecide = !!it && it.kind === 'question' && (it.state === 'open' || it.state === 'doing');
    const sending = app.sending[key] !== undefined;
    c.decide.hidden = !canDecide;
    const off = app.busy || !app.state || locked();
    // Reply waits until the pictures are up (or a failed one is removed).
    const waiting = attach.uploading(c);
    const failed = attach.failed(c);
    c.reply.disabled = off || sending || waiting || failed;
    c.decide.disabled = off || sending || waiting || failed;
    c.clip.disabled = sending || locked() || !app.state;
    c.ta.readOnly = sending;
    c.box.classList.toggle('is-sending', sending);
    c.status.textContent = sending ? 'Sending…' : waiting ? 'Uploading pictures…' : failed ? 'Remove the picture that failed' : '';
    attach.draw(c);
    c.ta.placeholder = key === GENERAL ? 'Message ' + AGENT + '…' : canDecide ? 'Reply or decide…' : 'Reply…';
    return c.box;
  }

  // Takes the text that was sent out of a thread's box and its saved draft. Anything typed
  // after it stays.
  // `pics`: the pictures that went with it, taken out of the box too.
  function clearSent(key, sent, pics) {
    const c = composers[key];
    const now = c ? c.ta.value : stored('draft:' + key) || '';
    const rest = now.startsWith(sent) ? now.slice(sent.length) : now;
    if (c) c.ta.value = rest;
    store('draft:' + key, rest);
    if (!rest) store('rev:' + key, '');
    attach.sent(key, pics || []);
  }

  // Reply sends a message; Decide sends a decision with the words exactly as typed. Either
  // carries the box's pictures; a Reply may be pictures alone. Decide on a blank box sends no
  // words (its pictures, if any): the user's latest messages in the thread are the decision.
  async function send(c, type) {
    const text = c.ta.value;
    const pics = attach.ready(c);
    if (app.sending[c.key] !== undefined || attach.uploading(c) || attach.failed(c)) return;
    const blank = !text.trim();
    if (blank && type !== 'decide' && !pics.length) return;
    const it = c.key === GENERAL ? null : findItem(c.key);
    if (c.key !== GENERAL && !it) return;
    // The reader's own message: the thread follows it to the bottom.
    if (panes[c.key]) toBottom(panes[c.key]);
    const wordless = blank && type === 'decide';
    const payload = wordless ? {} : { text: text };
    if (pics.length) payload.images = pics;
    await act(type, it, payload, { draft: c.key, sent: wordless ? '' : text, refocus: true });
  }

  // Puts the cursor back in the reply box of the card on screen (after Reply or Done). The page
  // moving the cursor is not the user going to type: the card does not fold for it.
  function focusComposer() {
    const ta = (app.screen === 'chat' ? byId('general') : byId('card')).querySelector('.card-composer textarea');
    if (!ta || ta.readOnly) return;
    if (document.activeElement === ta) return;
    fold.quiet = true;
    try { ta.focus(); } finally { fold.quiet = false; }
    ta.quietFocus = document.activeElement === ta;
  }

  // Where the focus goes after the user's own open, click or action (never after a pushed update
  // or a redraw): into the reply box on screen, quietly (focusComposer), so typing goes there and
  // Space never presses a button again; a closed card's box too (slice 12: a Reply there is
  // the usual next step). With no box to type in (no card) nothing has the focus: whatever had it, a clicked button included,
  // lets go. Not on the phone layout, where the focus would bring up the keyboard unasked.
  // While something the user opened is still open (Later's choices, a menu, Add, the status
  // sheet, a doc, pairing) it keeps the focus; it comes here when that closes.
  // `opened`: the user opened a card or General, which takes the focus from wherever it is.
  // Otherwise (after a click or an action) a text field the user is in (search, Add) keeps it.
  function landFocus(opened) {
    if (narrow() || somethingOpen()) return;
    const a = document.activeElement;
    const field = !!a && (a.tagName === 'INPUT' || a.tagName === 'TEXTAREA' || a.isContentEditable);
    if (!opened && field && !a.classList.contains('reply')) return;
    const pane = app.screen === 'chat' ? byId('general') : byId('card');
    const ta = pane.hidden ? null : pane.querySelector('.card-composer textarea');
    if (ta && !ta.readOnly) {
      if (a !== ta) focusComposer();
      return;
    }
    if (a && a !== document.body) a.blur();
  }

  function somethingOpen() {
    return !!(app.laterFor || app.menuFor || app.levelFor || app.adding || app.sheet || docView.isOpen() || !byId('pair-phone').hidden);
  }

  // Done on the card on screen, if it offers Done (questions close with Decide instead). Not
  // while General is in the card's place: the card is hidden then.
  function doneShortcut() {
    if (!cardOnScreen()) return false;
    const b = byId('card').querySelector('.card-composer button[data-action="done"]:not([disabled])');
    if (b) b.click();
    return !!b;
  }

  // The card's final action, for ⌘/Ctrl+Enter. On an open question it is Decide, with the
  // reply box's text as the decision and its pictures; with a blank box it decides with no
  // words (the user's latest messages are the decision). On any other card it is Done
  // (doneShortcut). On General, nothing. Returns whether the key was used.
  function finalShortcut() {
    if (!cardOnScreen()) return false;
    if (app.busy) {
      busyNote();
      return true;
    }
    const it = findItem(byId('card').dataset.item);
    const c = it ? composers[it.id] : null;
    if (!c || it.kind !== 'question' || c.decide.hidden) return doneShortcut();
    if (c.decide.disabled) return true;
    send(c, 'decide');
    return true;
  }

  // Keyboard (slice 6, the keys known from Slack):
  // - Enter in a reply box sends it, with its pictures; Shift+Enter is a new line. On the phone
  //   layout (narrow) Enter stays a new line and the button sends. Enter while an input method
  //   is composing is the input method's.
  // - ⌘/Ctrl+Enter outside a text field or in the card's own box is the card's final action
  //   (finalShortcut): Decide with the box's words and pictures on an open question, Done on
  //   any other card, nothing on General. ⌘⇧↩ does nothing.
  // - No key without ⌘ is a page key (Esc, which closes things, aside): every shortcut uses ⌘.
  //   Opening a card puts the cursor in its reply box (landFocus), so a letter typed right
  //   after ⌘J or ⌘G is always text. Search is ⌘F; Add is the + button, and ⌘N in the window.
  function onKey(e) {
    if (e.isComposing || e.keyCode === 229 || e.repeat) return;
    const mod = e.metaKey || e.ctrlKey;
    const t = e.target;
    const typing = t && (t.tagName === 'TEXTAREA' || t.tagName === 'INPUT' || t.isContentEditable);
    // Esc while the voice is reading (slice 15) stops it, as Stop does, and does nothing else,
    // from anywhere, a reply box or a doc included; the next Esc does what it always does.
    if (e.key === 'Escape' && !mod && !e.altKey && !e.shiftKey && voice.now) {
      e.preventDefault();
      voice.stop();
      return;
    }
    // ⌘Z undoes this window's last action and ⇧⌘Z redoes the last undo, but in a text field
    // (a reply box, search, Add's title) they are the text's: the key is left to the browser. In
    // the window the Edit menu's Undo and Redo own the keys and call mcUndo and mcRedo
    // (menuUndo, the same rule), so the keydown leaves them to the menu: nothing runs twice.
    if (mod && !e.altKey && (e.key === 'z' || e.key === 'Z')) {
      if (location.protocol === 'mc:' || isField(document.activeElement)) return;
      if (undoKey(e.shiftKey)) {
        e.preventDefault();
        return;
      }
    }
    if (docView.isOpen() && docKey(e, mod, typing)) return;
    // ⌘J / ⌘K: the next or previous row shown, across the sections. ⌘G: General. ⌘R: reload (the window app
    // has no reload of its own). All work from anywhere, a text box included.
    if (mod && !e.altKey && !e.shiftKey) {
      const k = e.key.toLowerCase();
      if (k === 'j' || k === 'k') {
        e.preventDefault();
        stepCard(k === 'j' ? 1 : -1);
        return;
      }
      if (k === 'g') {
        e.preventDefault();
        showScreen('chat');
        return;
      }
      if (k === 'r' && location.protocol === 'mc:') {
        e.preventDefault();
        location.reload();
        return;
      }
      // ⌘N: Add, in the window only (in a browser it stays the browser's), from anywhere, a
      // reply box included (its draft stays). Add already open: the cursor goes to its title.
      if (k === 'n' && location.protocol === 'mc:') {
        e.preventDefault();
        if (app.adding) byId('add-title').focus();
        else openAdd();
        return;
      }
    }
    // The card's keys work outside any text field, or in the card's own reply box; typed in
    // Add, a filter or General's box they are that field's, never the card's.
    if (e.key === 'Enter' && mod && !e.shiftKey && !e.altKey) {
      if ((!typing || inCardBox(t)) && finalShortcut()) e.preventDefault();
      return;
    }
    // Alt+↑ / Alt+↓ moves the card on screen one place, from its reply box too.
    if (e.altKey && !mod && !e.shiftKey && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
      if ((!typing || inCardBox(t)) && moveShortcut(e.key === 'ArrowUp' ? -1 : 1)) e.preventDefault();
      return;
    }
    if (e.key === 'Escape' && (app.sheet || app.adding || app.menuFor || app.levelFor || app.laterFor)) {
      e.preventDefault();
      app.sheet = false;
      app.adding = false;
      app.menuFor = null;
      app.levelFor = null;
      app.laterFor = null;
      render();
      landFocus(true);
      return;
    }
    if (e.key === 'Escape' && !byId('pair-phone').hidden) {
      e.preventDefault();
      phone.close();
      return;
    }
    if (e.key === 'Escape' && drag.on && drag.on.live) {
      e.preventDefault();
      drag.end(null, true);
      return;
    }
    // Enter sends (send does nothing for an empty box without pictures, or while one uploads).
    if (e.key === 'Enter' && !mod && !e.altKey && !e.shiftKey && typing && t.classList.contains('reply') && !narrow()) {
      const c = Object.values(composers).find((x) => x.ta === t);
      if (c) {
        e.preventDefault();
        if (!c.reply.disabled) send(c, 'message');
        // Disabled only because another save is running: say so; the text stays.
        else if (app.busy && app.sending[c.key] === undefined && !attach.uploading(c) && !attach.failed(c) && (c.ta.value.trim() || attach.ready(c).length)) busyNote();
      }
      return;
    }
    if (e.key === 'Escape' && t && t.id === 'search') {
      e.preventDefault();
      setQuery('');
      t.blur();
      landFocus(true);
      return;
    }
    if (mod && !e.altKey && !e.shiftKey && (e.key === 'f' || e.key === 'F')) {
      e.preventDefault();
      focusSearch();
      return;
    }
  }

  function isField(t) {
    return !!t && (t.tagName === 'TEXTAREA' || t.tagName === 'INPUT' || !!t.isContentEditable);
  }

  // The window's Edit menu, by key or by click: the menu has the keys there, so the page runs
  // the text's undo itself.
  function menuUndo(redo) {
    if (isField(document.activeElement)) document.execCommand(redo ? 'redo' : 'undo');
    else undoKey(redo);
  }

  // ⌘Z (redo false) or ⇧⌘Z (redo true) on the queue. Not on the phone layout, where the keys
  // stay the system's: false.
  function undoKey(redo) {
    if (narrow()) return false;
    if (redo) undo.redo();
    else undo.undo();
    return true;
  }

  // A doc on screen: the card's keys (Done, Decide, moves, the next card, General, Add) do nothing,
  // and Esc is Back (after what Esc closes first: the sheet, Add, a menu, pairing, the search
  // box's text). True when the key is used up here.
  function docKey(e, mod, typing) {
    const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    if (mod && !e.altKey && !e.shiftKey && (k === 'j' || k === 'k' || k === 'g' || k === 'n')) return true;
    if (k === 'Enter' && mod) return true;
    if (e.altKey && (k === 'ArrowUp' || k === 'ArrowDown')) return true;
    if (k === 'Escape' && !typing && !app.sheet && !app.adding && !app.menuFor && !app.levelFor && byId('pair-phone').hidden && !drag.on) {
      e.preventDefault();
      docView.back();
      return true;
    }
    return false;
  }

  function focusSearch() {
    if (narrow() && app.mobile === 'card') narrowView.back();
    const s = byId('search');
    s.focus();
    s.select();
  }

  // `typed`: the box already holds the text (an input event), so only the filter follows it.
  function setQuery(text, typed) {
    if (!typed) byId('search').value = text;
    app.query = text.trim().toLowerCase();
    render();
  }

  function openAdd() {
    app.adding = true;
    render();
    byId('add-title').focus();
  }

  // Puts `box` in `slot` only if it is not there already.
  function mount(slot, box) {
    if (slot.firstChild !== box || slot.childNodes.length !== 1) {
      clear(slot);
      slot.appendChild(box);
    }
  }

  const DELIVERY = {
    saved: 'saved',
    delivered: 'delivered',
    answered: 'answered',
    closed: 'handled',
    unknown: 'outcome unknown',
  };

  // The note the agent left on an unknown outcome, by event id.
  function unknownNote(eventId) {
    const u = ((app.state && app.state.unknown) || []).find((x) => x.eventId === eventId);
    return u ? u.note : null;
  }

  function messageNode(m, key) {
    const mine = m.from === 'user';
    const words = !!spokenText(m.text);
    return el('div', { cls: 'msg ' + (mine ? 'from-user' : 'from-agent'), attrs: { 'data-msg': m.id } }, [
      mine ? null : el('img', { cls: 'avatar', attrs: { src: '/img/avatar', width: '26', height: '26', alt: '' } }),
      el('div', { cls: 'bubble' }, [
      el('div', { cls: 'msg-head' }, [
        el('span', { cls: 'msg-from', text: mine ? 'You' : AGENT }),
        m.relayedFrom ? el('span', { cls: 'muted', text: 'from ' + m.relayedFrom }) : null,
        el('span', { cls: 'muted', text: when(m.at) }),
        // Voice (slice 15): Play on every message with words to read; Stop while it is read.
        words
          ? el('button', {
              cls: 'msg-play',
              text: voice.now && voice.now.id === m.id ? 'Stop' : 'Play',
              // data-play, not data-msg: [data-msg] marks the message nodes themselves.
              attrs: { type: 'button', 'data-play': m.id, 'aria-label': 'Read aloud this message' },
              on: { click: () => voice.press(key, m.id) },
            })
          : null,
        mine && m.delivery
          ? el('span', { cls: 'delivery delivery-' + m.delivery, text: DELIVERY[m.delivery] || m.delivery })
          : null,
      ]),
      m.text ? el('div', { cls: 'msg-text' }, messageBody(m.text)) : null,
      messagePictures(m),
      mine && m.delivery === 'unknown'
        ? el('p', { cls: 'unknown' }, [
            el('strong', { text: 'Outcome unknown' }),
            unknownNote(m.eventId) ? el('span', { text: ': ' + unknownNote(m.eventId) }) : null,
          ])
        : null,
      ]),
    ]);
  }

  // What a message node shows that can change: redrawn only when this changes.
  function messageSig(m) {
    return [m.delivery || '', m.delivery === 'unknown' ? unknownNote(m.eventId) || '' : '', m.text, pictures.sig(m)].join('\u0000');
  }

  // ---------------------------------------------------------------------------------------
  // Pictures in messages (slice 6). A message's `images` are names in the hub's uploads/,
  // fetched with the page's credentials and shown as data: URLs after a type and size check,
  // as a doc's images are. A picture past its 7 days (by the message's time on this device's
  // clock, or a 404 from the hub) says "picture expired". A click opens it full size in the
  // docs pane, with Back as for a doc.

  const PIC_NAME = /^[0-9a-f]{32}\.(?:png|jpg|gif|webp)$/;
  const PIC_MAX = 10 * 1024 * 1024;
  const PIC_PER_MESSAGE = 4;
  const PIC_TTL_MS = 7 * 24 * 3600 * 1000;
  const PIC_RETRY_MS = 5000;

  const pictures = {
    // name -> {status: 'busy' | 'ok' | 'gone' | 'bad' | 'failed', url, w, h, failedAt}
    cache: new Map(),
    // The message's picture names the page will show: well formed, at most four.
    names(m) {
      return (Array.isArray(m && m.images) ? m.images : []).filter((n) => typeof n === 'string' && PIC_NAME.test(n)).slice(0, PIC_PER_MESSAGE);
    },
    // Whether a picture sent at `at` is past its 7 days by this device's clock.
    expiredAt(at) {
      const t = Date.parse(at);
      return Number.isFinite(t) && Date.now() > t + PIC_TTL_MS;
    },
    // The picture's status, asking the hub for it when there is none yet, or when the last
    // fetch failed (once the connection is live again, or 5 s later).
    want(name) {
      const c = pictures.cache.get(name);
      if (c && c.status !== 'failed') return c;
      if (c && c.failedAt === app.liveCount && Date.now() - c.failedTime < PIC_RETRY_MS) return c;
      const next = { status: 'busy', url: null, failedAt: null, failedTime: 0, was: c ? c.status : null };
      pictures.cache.set(name, next);
      fetchImage('/uploads/' + name, PIC_MAX).then(async (r) => {
        if (pictures.cache.get(name) !== next) return;
        // Decoded before it is shown, so the thumbnail has its size from the start and a
        // thread kept at its newest message stays there.
        const size = r.url ? await decodedSize(r.url) : null;
        if (pictures.cache.get(name) !== next) return;
        if (size) pictures.cache.set(name, { status: 'ok', url: r.url, w: size.w, h: size.h });
        else if (r.url) pictures.cache.set(name, { status: 'bad', url: null });
        else if (r.status === 404) pictures.cache.set(name, { status: 'gone', url: null });
        else {
          pictures.cache.set(name, { status: 'failed', url: null, failedAt: app.liveCount, failedTime: Date.now() });
          setTimeout(render, PIC_RETRY_MS + 50);
        }
        render();
      });
      return next;
    },
    // What a message's pictures show; part of messageSig, so the message is redrawn when it moves.
    sig(m) {
      const names = pictures.names(m);
      if (!names.length) return '';
      if (pictures.expiredAt(m.at)) return 'expired';
      return names.map((n) => n + ':' + pictures.shown(pictures.want(n))).join(',');
    },
    // A failed fetch that is being tried again still shows as failed, not as loading.
    shown(c) {
      return c.status === 'busy' && c.was === 'failed' ? 'failed' : c.status;
    },
  };

  // A data: URL's picture size once decoded; null if it does not decode.
  async function decodedSize(url) {
    try {
      const img = new Image();
      img.src = url;
      await img.decode();
      return img.naturalWidth > 0 && img.naturalHeight > 0 ? { w: img.naturalWidth, h: img.naturalHeight } : null;
    } catch (e) {
      return null;
    }
  }

  // A thumbnail's box: the picture within 240 x 180, never enlarged.
  const THUMB_W = 240;
  const THUMB_H = 180;
  function thumbSize(c) {
    const k = Math.min(1, THUMB_W / c.w, THUMB_H / c.h);
    return { w: Math.max(1, Math.round(c.w * k)), h: Math.max(1, Math.round(c.h * k)) };
  }

  function messagePictures(m) {
    const names = pictures.names(m);
    if (!names.length) return null;
    if (pictures.expiredAt(m.at)) return el('div', { cls: 'msg-pics' }, [el('span', { cls: 'pic-note pic-gone', text: 'picture expired' })]);
    const from = m.from === 'user' ? 'user' : 'agent';
    return el(
      'div',
      { cls: 'msg-pics' },
      names.map((name, i) => {
        const c = pictures.want(name);
        const st = pictures.shown(c);
        const label = names.length > 1 ? 'Picture ' + (i + 1) + ' of ' + names.length : 'Picture';
        if (st === 'gone') return el('span', { cls: 'pic-note pic-gone', text: 'picture expired', attrs: { 'data-pic': name } });
        if (st === 'bad') return el('span', { cls: 'pic-note', text: 'picture could not be shown', attrs: { 'data-pic': name } });
        if (st !== 'ok') return el('span', { cls: 'pic-note pic-wait', text: st === 'failed' ? 'picture could not load' : 'Loading picture…', attrs: { 'data-pic': name } });
        const box = thumbSize(c);
        return el(
          'button',
          {
            cls: 'msg-pic',
            title: label + ': open full size',
            attrs: { type: 'button', 'data-pic': name, 'aria-label': label + ', open full size' },
            on: { click: () => docView.open({ kind: 'picture', name: name, at: m.at, from: from, n: i + 1, of: names.length }) },
          },
          [el('img', { cls: 'pic-thumb', attrs: { src: c.url, alt: '', width: String(box.w), height: String(box.h) } })]
        );
      })
    );
  }

  // One scroll pane per thread, built once, like the reply boxes: a redraw updates its
  // messages in place (by id), so the reader's place is kept.
  //   - It opens at the newest message, and stays at the bottom while the reader is there
  //     (within a few px). A reader who scrolled up is not moved: new messages show a
  //     "New messages ↓" button instead.
  //   - Reaching the top loads the page before; the message the reader was looking at stays
  //     exactly where it was.
  const panes = {};
  const AT_BOTTOM_PX = 4;
  const NEAR_TOP_PX = 40;

  function pane(key) {
    let p = panes[key];
    if (!p) {
      const scroll = el('div', { cls: 'thread-pane', attrs: { 'data-thread': key } });
      const top = el('p', { cls: 'muted thread-top' });
      const list = el('div', { cls: 'thread' });
      scroll.appendChild(top);
      scroll.appendChild(list);
      const btn = el('button', { cls: 'new-below', text: 'New messages ↓', attrs: { type: 'button' } });
      btn.hidden = true;
      const wrap = el('div', { cls: 'pane-wrap' }, [scroll, btn]);
      p = { key: key, wrap: wrap, scroll: scroll, top: top, list: list, btn: btn, stick: true, nodes: new Map() };
      btn.addEventListener('click', () => toBottom(p));
      scroll.addEventListener(
        'scroll',
        () => {
          p.stick = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight <= AT_BOTTOM_PX;
          if (p.stick) btn.hidden = true;
          if (scroll.scrollTop <= NEAR_TOP_PX) threads.older(key);
        },
        { passive: true }
      );
      panes[key] = p;
    }
    fillPane(key);
    return p.wrap;
  }

  function toBottom(p) {
    p.stick = true;
    p.scroll.scrollTop = p.scroll.scrollHeight;
    p.btn.hidden = true;
  }

  function fillPane(key) {
    const p = panes[key];
    if (!p) return;
    const msgs = app.threads[key];
    const s = p.scroll;
    // The reader's anchor: the first message at least partly in view, and where it is. Taken
    // before anything above it changes, the line at the top included.
    let anchor = null;
    let anchorAt = 0;
    for (const n of p.list.children) {
      if (n.offsetTop + n.offsetHeight > s.scrollTop) {
        anchor = n.dataset.msg;
        anchorAt = n.offsetTop - s.scrollTop;
        break;
      }
    }
    p.top.textContent = !msgs
      ? 'Loading the thread…'
      : !msgs.length
        ? 'No messages yet.'
        : threads.loadingOlder[key]
          ? 'Loading earlier messages…'
          : app.more[key]
            ? ''
            : 'Start of the thread';
    p.top.hidden = !p.top.textContent;
    if (!msgs) return;
    const lastBefore = p.list.lastElementChild ? p.list.lastElementChild.dataset.msg : null;
    const first = p.nodes.size === 0;
    const seen = new Set();
    let i = 0;
    for (const m of msgs) {
      seen.add(m.id);
      const sig = messageSig(m);
      let rec = p.nodes.get(m.id);
      if (!rec) {
        rec = { node: messageNode(m, key), sig: sig };
        p.nodes.set(m.id, rec);
      } else if (rec.sig !== sig) {
        const n = messageNode(m, key);
        rec.node.replaceWith(n);
        rec.node = n;
        rec.sig = sig;
      }
      const here = p.list.children[i];
      if (here !== rec.node) p.list.insertBefore(rec.node, here || null);
      i++;
    }
    for (const [id, rec] of p.nodes) {
      if (!seen.has(id)) {
        rec.node.remove();
        p.nodes.delete(id);
      }
    }
    const lastIndex = lastBefore === null ? -1 : msgs.findIndex((m) => m.id === lastBefore);
    const added = lastIndex >= 0 && lastIndex < msgs.length - 1;
    if (first || p.stick) {
      s.scrollTop = s.scrollHeight;
    } else if (anchor && p.nodes.has(anchor)) {
      s.scrollTop = p.nodes.get(anchor).node.offsetTop - anchorAt;
    }
    if (added && !p.stick && !first) p.btn.hidden = false;
  }

  // Opens an item's thread (from Chat, or an unknown-outcome link): its card, wherever the
  // item is. Always fetched, so an item /state no longer lists comes with its warning.
  // If the user opened another card while the fetch was on its way, that choice stands.
  async function openThread(id) {
    app.screen = 'next';
    const asked = app.opened;
    await threads.load(id);
    if (app.opened !== asked) return;
    const inQueue = visible().some((x) => x.id === id);
    openCard(id, !inQueue);
  }

  // ---------------------------------------------------------------------------------------
  // alerts

  // The Mac window posts its own notifications (see alerts.notify), and macOS asks the user
  // about them itself, the first time: nothing to ask here.
  function notificationPermission() {
    if (inWindow()) return 'granted';
    return 'Notification' in window ? Notification.permission : 'denied';
  }

  const alerts = {
    asked: false,
    bannered: new Set(), // id@alertedAt given the banner on this visit
    waiting: new Map(), // id -> item: alerted while notification permission is not decided yet
    // Called on every state frame. An item the store alerted (alertedAt) that this device has
    // not shown yet (localStorage alerted:<id>) gets the banner at once, and one notification.
    // It is marked shown only once the notification permission is settled (granted: the
    // notification went; denied or unsupported: there is none to send), so an alert that came
    // before the user answered the permission prompt still notifies after they allow it.
    // Every other new arrival only counts toward "+N new". Nothing here moves the current card.
    update() {
      const s = app.state;
      if (!s) return;
      const open = s.queue;
      // The first time this device sees the store, what was alerted before is not news.
      const first = !stored('alerts.seeded');
      for (const it of open) {
        if (!it.alertedAt || stored('alerted:' + it.id) === it.alertedAt) continue;
        if (first) {
          store('alerted:' + it.id, it.alertedAt);
          continue;
        }
        // Keyed by the alert's time: an item alerted again (returned from Waiting) banners again.
        if (!alerts.bannered.has(it.id + '@' + it.alertedAt)) {
          alerts.bannered.add(it.id + '@' + it.alertedAt);
          if (!app.alerts.includes(it.id)) app.alerts.push(it.id);
        }
        alerts.notify(it);
      }
      if (first) store('alerts.seeded', '1');
      // A deferred or waiting item coming back is not new: it was known while away. (One
      // the agent returns with an alert says so with its banner.)
      const away = s.deferred.concat(s.waiting || []);
      if (app.known === null) {
        app.known = new Set(open.concat(away).map((it) => it.id));
      } else {
        for (const it of open) {
          if (app.known.has(it.id)) continue;
          app.known.add(it.id);
          // During a focus block nothing outside it counts toward "+N new".
          if (!it.alertedAt && !app.fresh.includes(it.id) && focusMode.loud(it.id)) app.fresh.push(it.id);
        }
        for (const it of away) app.known.add(it.id);
      }
      // Banners and counts only for what is still in the queue.
      const ids = new Set(open.map((it) => it.id));
      app.alerts = app.alerts.filter((id) => ids.has(id));
      app.fresh = app.fresh.filter((id) => ids.has(id));
    },
    notify(it) {
      // No notifications on the phone (Telegram carries urgent items): the banner only.
      const perm = onPhoneHost() ? 'denied' : notificationPermission();
      if (perm === 'default') {
        alerts.waiting.set(it.id, it);
        return;
      }
      alerts.waiting.delete(it.id);
      store('alerted:' + it.id, it.alertedAt);
      if (perm !== 'granted') return;
      // The Mac window: the app posts the notification (the same rule decided it, here), and a
      // click on it comes back through window.mcOpenItem.
      if (inWindow()) {
        window.__TAURI_INTERNALS__.invoke('notify', { itemId: it.id, title: it.title, alertedAt: it.alertedAt }).catch(() => {});
        return;
      }
      try {
        const n = new Notification(it.id + ' · ' + it.title, {
          body: 'Marked now.',
          tag: 'mc-alert-' + it.id,
        });
        n.onclick = () => {
          window.focus();
          alerts.open(it.id);
        };
      } catch (e) {
        /* notifications unavailable here */
      }
    },
    // Asks for notification permission once, on the user's first click (never on load).
    ask() {
      if (alerts.asked || onPhoneHost()) return;
      alerts.asked = true;
      if (notificationPermission() === 'default') {
        Notification.requestPermission()
          .catch(() => {})
          .then(() => alerts.settle());
      }
    },
    // The permission was answered: the alerts that waited for it notify now (if allowed and
    // still in the queue) and are marked shown.
    settle() {
      const open = new Set(((app.state && app.state.queue) || []).map((x) => x.id));
      for (const it of Array.from(alerts.waiting.values())) {
        if (open.has(it.id)) alerts.notify(it);
        else alerts.waiting.delete(it.id);
      }
    },
    dismiss(id) {
      app.alerts = app.alerts.filter((x) => x !== id);
      render();
    },
    open(id) {
      app.alerts = app.alerts.filter((x) => x !== id);
      app.screen = 'next';
      const inView = visible().some((x) => x.id === id);
      openCard(id, !inView);
    },
    // The Mac window's way in, window.mcOpenItem (a click on its notification): an item still in
    // the queue opens as from the banner's Open; a closed or unknown one leaves the list on
    // screen, with no error. Before the first state, the item waits for it.
    // True once it is handled (opened, or left as the list for an item no longer open);
    // false while the page has no live state (none yet, or the stream is reconnecting and the
    // state may be stale): it is opened when a fresh state comes.
    fromApp(id) {
      if (typeof id !== 'string' || !id) return false;
      if (!app.state || app.conn !== 'live') {
        app.openAsked = id;
        return false;
      }
      if (app.state.queue.some((x) => x.id === id)) {
        alerts.open(id);
        return true;
      }
      app.alerts = app.alerts.filter((x) => x !== id);
      if (narrow()) narrowView.toList();
      render();
      return true;
    },
  };

  // ---------------------------------------------------------------------------------------
  // focus (slice 18)
  //
  // The agent registers a block of time and its items; /state carries the block while it is
  // on, and the last one that ran for 12 hours after it ended (with `quiet`, the end strip's
  // counts). The page changes only on the hub's frames: the hub pushes one at the start and at
  // the end, so no timer here decides that a block is on. The Mac only: the phone shows the
  // full list, as before.
  // - While a block is on: the Focus chip, on by itself (once per load); the start notice
  //   ("Focus started: 3 items", End), once per block per device; the strip ("Focus until
  //   11:30 · 2 of 3 left", End); the card's add and drop.
  // - Quiet: outside the block no chirp and no "+N new", under any chip. Block threads,
  //   General and `now` items sound as usual; a `now` alert banners and notifies as always
  //   (alerts are only ever `now`), and Voice is untouched.
  // - When it ends: the strip "While you focused: 4 new items, 6 messages", Show (Unread
  //   under Recent) and Dismiss, once per block per device. Nothing is replayed.
  const focusMode = {
    // The block /state carries, on the Mac. Null on the phone.
    block() {
      if (onPhoneHost() || !app.state) return null;
      return app.state.focus || null;
    },
    on() {
      const b = focusMode.block();
      return b && b.state === 'on' ? b : null;
    },
    has(id) {
      const b = focusMode.on();
      return !!b && b.items.includes(id);
    },
    // Whether a thread or a new item may sound or count as new: always with no block on;
    // during one, its items, General and `now` items.
    loud(key) {
      const b = focusMode.on();
      if (!b || key === GENERAL || b.items.includes(key)) return true;
      const it = findItem(key);
      return !!it && !!it.urgency && it.urgency.level === 'now';
    },
    // The block's items still in Doing or Up next.
    left(b) {
      const q = app.state ? app.state.queue : [];
      return b.items.filter((id) => q.some((x) => x.id === id)).length;
    },
    // A new state: the chip, the start notice and the end strip follow the block it carries.
    take() {
      const b = focusMode.block();
      const on = b && b.state === 'on' ? b : null;
      if (on && app.focusAuto !== on.id) {
        app.focusAuto = on.id;
        if (!stored('focus.started:' + on.id)) {
          store('focus.started:' + on.id, '1');
          app.focusNotice = on.id;
        }
        if (app.filter !== 'focus') {
          app.opened++;
          app.filter = 'focus';
          app.selectedId = null;
          app.focus = null;
          app.laterFor = null;
          app.unreadHold = null;
        }
      }
      if (!on) {
        app.focusNotice = null;
        if (app.filter === 'focus') {
          app.filter = 'all';
          app.unreadHold = null;
        }
      }
      if (b && b.state !== 'on' && b.quiet && !stored('focus.ended:' + b.id)) {
        store('focus.ended:' + b.id, '1');
        app.focusEnded = b.id;
      }
      if (!b || b.id !== app.focusEnded) app.focusEnded = null;
    },
    // A focus action through POST /events: End ({end}), or the card's add and drop. The
    // stream's next frame shows what it did; a failure says so in the flash.
    async send(body, what) {
      if (app.busy) return busyNote();
      app.busy = true;
      let res = null;
      try {
        res = await api.post('/events', Object.assign({ id: newEventId(), type: 'focus' }, body));
      } catch (e) {
        res = null;
      }
      app.busy = false;
      if (!res || res.status !== 200) {
        const why = res ? res.body.reason || res.body.error || 'HTTP ' + res.status : 'the hub could not be reached';
        app.flash = { text: 'Not saved: ' + what + ' · ' + why, tone: 'error' };
      } else if (body.payload.end) {
        app.focusNotice = null;
      }
      render();
    },
    end(b) {
      return focusMode.send({ payload: { end: b.id } }, 'End focus');
    },
    add(it, b) {
      return focusMode.send({ itemId: it.id, payload: { add: b.id } }, 'Add to focus');
    },
    drop(it, b) {
      return focusMode.send({ itemId: it.id, payload: { drop: b.id } }, 'Remove from focus');
    },
    show() {
      app.focusEnded = null;
      app.opened++;
      app.filter = 'unread';
      app.sort = 'recent';
      app.selectedId = null;
      app.focus = null;
      app.laterFor = null;
      app.unreadHold = null;
      render();
      unreadMissing.load();
    },
    dismiss() {
      app.focusEnded = null;
      render();
    },
  };

  // A block's end as a 24-hour clock time ("11:30").
  function clockTime(ts) {
    return new Date(ts).toLocaleTimeString(undefined, { hourCycle: 'h23', hour: '2-digit', minute: '2-digit' });
  }

  function plural(n, one, many) {
    return n + ' ' + (n === 1 ? one : many);
  }

  // ---------------------------------------------------------------------------------------
  // actions

  const ACTION_LABEL = {
    start: 'Start',
    putback: 'Put back',
    done: 'Done',
    later: 'Later',
    drop: 'Not mine',
    add: 'Added',
    message: 'Reply',
    decide: 'Decide',
    rank: 'Move',
    reopen: 'Reopen',
    bring: 'Bring to queue',
  };

  // The actions that change an item's state: each carries the contentRev the user saw.
  const STATE_ACTIONS = ['start', 'putback', 'done', 'later', 'drop', 'reopen', 'bring', 'rank'];

  // The three Later choices, in local time.
  const LATER_CHOICES = [
    {
      label: 'In 1 hour',
      at() {
        return new Date(Date.now() + 3600 * 1000);
      },
    },
    {
      label: 'Tomorrow 09:00',
      at() {
        const d = new Date();
        d.setDate(d.getDate() + 1);
        d.setHours(9, 0, 0, 0);
        return d;
      },
    },
    {
      label: 'Next Monday 09:00',
      at() {
        const d = new Date();
        d.setDate(d.getDate() + (((1 - d.getDay() + 7) % 7) || 7));
        d.setHours(9, 0, 0, 0);
        return d;
      },
    },
  ];

  function newEventId() {
    if (window.crypto && crypto.randomUUID) return crypto.randomUUID();
    // Same shape from getRandomValues, for browsers without randomUUID.
    const b = crypto.getRandomValues(new Uint8Array(16));
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    const h = Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
    return h.slice(0, 8) + '-' + h.slice(8, 12) + '-' + h.slice(12, 16) + '-' + h.slice(16, 20) + '-' + h.slice(20);
  }

  // The question's content revision as the user has seen it on this page: set when its card
  // is first shown, and moved on only when the user says they have reviewed a change. A
  // decision carries it, so the hub refuses a decision on wording the user never saw.
  // A decision draft keeps the revision it was written against across a reload
  // (localStorage rev:<id>, kept while the draft is not empty).
  function seenRev(it) {
    if (app.seen[it.id] === undefined) {
      const kept = parseInt(stored('rev:' + it.id) || '', 10);
      app.seen[it.id] = Number.isInteger(kept) ? kept : it.contentRev;
    }
    return app.seen[it.id];
  }

  // Called as a question's draft changes: the revision is kept while there is a draft.
  function keepDraftRev(key, text) {
    const it = key === GENERAL ? null : findItem(key);
    if (!it || it.kind !== 'question') return;
    if (!text) store('rev:' + key, '');
    else if (!stored('rev:' + key)) store('rev:' + key, String(seenRev(it)));
  }

  function changedSinceSeen(it) {
    return it.kind === 'question' && !CLOSED.includes(it.state) && app.seen[it.id] !== undefined && app.seen[it.id] !== it.contentRev;
  }

  // Sends one action. The page changes at once from the answer; the stream confirms it.
  // When the answer is lost (no response, or a server error), whether it was saved is unknown:
  // the page sends the very same event (same id, same payload) again until the hub answers. The
  // hub saves an event id once, so a retry can never become a second action.
  // The event is kept in localStorage (pending:<id>) until the hub gives a definite answer, so
  // a reload sends the same event again rather than losing it or making a new one.
  // opts: {draft, sent} for a reply box (only `sent` leaves the box once saved), {body} to
  // resend a kept event. Returns true when the action was saved.
  // opts.refocus: put the cursor back in the box of the card on screen afterwards, if the user
  // is still where the action started and has not put the focus anywhere else meanwhile. An
  // action the user started with a click does the same (landFocus), on the card it ends on.
  async function act(type, it, payload, opts) {
    opts = opts || {};
    if (app.busy) {
      // The page's own calls (a resend, an undo's or a redo's steps) say nothing.
      if (!opts.body && !opts.undoing && !opts.redo) busyNote();
      return false;
    }
    // Where the action starts, taken before the draft goes as a Reply (replyFirst): leaving
    // and coming back while that is on its way counts as leaving. See stillHere.
    const view = {
      click: clicking.now,
      opening: app.opening,
      here: !!it && cardOnScreen() && !!current() && current().id === it.id,
      closed: !!it && CLOSED.includes((findItem(it.id) || it).state),
    };
    const ok = await actSend(type, it, payload, opts, view);
    if ((opts.refocus || view.click) && app.opening === view.opening && focusUnmoved()) {
      if (narrow()) {
        if (opts.refocus) focusComposer();
      } else landFocus(false);
    }
    return ok;
  }

  // Nothing but the page itself has taken the focus since `had` had it.
  // Nothing has taken the focus but the page itself: it is on the body, or still in the reply
  // box (or its buttons) of the pane on screen. Never Add, a filter, or another box.
  function focusUnmoved() {
    const a = document.activeElement;
    if (!a || a === document.body) return true;
    const pane = app.screen === 'chat' ? byId('general') : byId('card');
    return pane.contains(a) && !!a.closest('.card-composer');
  }

  // A key typed in the reply box of the card on screen (not Add, a filter or General's box).
  function inCardBox(t) {
    return !!t && t.classList.contains('reply') && byId('card').contains(t);
  }

  // A late answer changes what is on screen (the selection, the focus) only while the card on
  // screen is still the one the action came from, in the same opening (app.opening), and
  // only for an item that is still open (unless the action was on a closed one: Reopen).
  // Otherwise it changes the data only.
  function stillHere(view, item) {
    if (!view.here || app.opening !== view.opening) return false;
    return !item || view.closed || !CLOSED.includes(item.state) || item.state === undefined;
  }

  // ---------------------------------------------------------------------------------------
  // ⌘Z and ⇧⌘Z (focus-undo part B; the Mac page and window). A stack, for this window and
  // until a reload, of every action it sent but a move (drags, Alt+↑/↓ and level changes are
  // not in it: ⌘Z passes over them). ⌘Z takes the newest: an undoable action is undone
  // (the first step names it in `payload.undoes`, which the hub checks against the item's
  // state instead of seenVersion), its card opens and a note says what happened; anything
  // else is a named stop, dropped, so the next ⌘Z goes on to the one before. Never skipped
  // silently. ⇧⌘Z sends again, as a new ordinary action, what the last ⌘Z undid.
  const undo = {
    done: [], // {type, itemId, eventId, payload (as sent), event (as saved), was}
    redone: [], // the entries the ⌘Z presses undid, newest last
    running: false,
    STOPS: {
      message: 'A sent message can\'t be undone',
      add: 'Add can\'t be undone',
      reopen: 'Reopen can\'t be undone',
      bring: 'Bring to queue can\'t be undone',
    },
    // Where the item was: its state, level and Later time, and for an item in the queue the
    // rows directly above and below it in its group, the neighbours ⌘Z puts it back between.
    snapshot(x) {
      const level = x.urgency ? x.urgency.level : null;
      const group = app.state && canMove(x) && level ? groupRows(app.state, level) : [];
      const at = group.findIndex((y) => y.id === x.id);
      return {
        state: x.state,
        level: level,
        until: x.deferUntil || null,
        above: at > 0 ? group[at - 1].id : null,
        below: at >= 0 && at + 1 < group.length ? group[at + 1].id : null,
      };
    },
    record(type, body, event, was) {
      undo.done.push({ type: type, itemId: (event && event.itemId) || body.itemId || null, eventId: body.id, payload: body.payload || {}, event: event || null, was: was });
    },
    // Whether the note has the Undo button: it is an undoable action's own, and that action is
    // the one ⌘Z would take. Not on the phone layout.
    offered(fl) {
      const e = undo.done[undo.done.length - 1];
      return !!fl && !!e && !undo.STOPS[e.type] && fl.eventId === e.eventId && !narrow();
    },
    // The action's name in a note: "Undid Done on D-12".
    what(e, verb) {
      return verb + ' ' + ACTION_LABEL[e.type] + ' on ' + e.itemId;
    },
    show(id, text, tone) {
      if (id && findItem(id)) {
        app.screen = 'next';
        openCard(id, !visible().some((x) => x.id === id));
        // Out of the reply box, or the next ⌘Z or ⇧⌘Z would be the box's.
        if (document.activeElement) document.activeElement.blur();
      }
      // A ⌘Z or another action asked for while it ran was not taken: an ended undo says so.
      const missed = tone === 'ok' && app.busyNoted;
      app.flash = missed ? { text: text, tone: 'warn', missed: true } : { text: text, tone: tone };
      render();
    },
    async undo() {
      if (app.busy || undo.running) {
        busyNote();
        return;
      }
      app.busyNoted = false;
      const e = undo.done.pop();
      if (!e) return;
      if (undo.STOPS[e.type]) {
        undo.show(null, undo.STOPS[e.type], 'warn');
        return;
      }
      undo.running = true;
      try {
        const r = await undo.back(e);
        if (r.undone) undo.redone.push(e);
        undo.show(e.itemId, r.note, r.tone);
      } finally {
        undo.running = false;
      }
    },
    // One step of an undo or a redo: `act` with its answer kept.
    async step(type, it, payload, opts) {
      const result = {};
      const ok = await act(type, it, payload, Object.assign({ result: result }, opts));
      return { ok: ok, status: result.status, body: result.body || {} };
    },
    // Undoes `e`. {undone, note, tone}.
    async back(e) {
      const id = e.itemId;
      const it = findItem(id) || { id: id, contentRev: 1 };
      const was = e.was || {};
      const first = { undoes: e.eventId };
      const quiet = { undoing: true, seenVersion: it.contentRev || 1 };
      let r;
      if (['done', 'drop', 'decide'].includes(e.type)) {
        r = await undo.step('reopen', it, first, quiet);
      } else if (e.type === 'later' || e.type === 'start') {
        r = await undo.step('putback', it, first, quiet);
      } else if (e.type === 'putback') {
        r = was.state === 'deferred' && was.until ? await undo.step('later', it, Object.assign({ until: was.until }, first), quiet) : await undo.step('start', it, first, quiet);
      } else {
        return { undone: false, note: 'Nothing to undo', tone: 'warn' };
      }
      if (!r.ok) {
        const note = r.status === 409 && r.body.changed ? id + ' changed since; not undone' : 'Not undone: ' + (r.body.reason || r.body.error || 'the hub did not answer');
        return { undone: false, note: note, tone: 'error' };
      }
      const decided = e.type === 'decide';
      const lead = decided ? 'Reopened ' + id : undo.what(e, 'Undid');
      const tail = decided ? '. Your decision had already been sent.' : '';
      // Done or Not mine on an item that was waiting or deferred: back to the queue only.
      if (!decided && (was.state === 'waiting' || was.state === 'deferred') && ['done', 'drop'].includes(e.type)) {
        return { undone: true, note: lead + ': reopened (was ' + (was.state === 'waiting' ? 'waiting' : 'later') + ')', tone: 'ok' };
      }
      if (['done', 'drop'].includes(e.type) && was.state === 'doing') {
        const s = await undo.step('start', findItem(id) || it, {}, { undoing: true });
        if (!s.ok) return { undone: true, note: lead + ', but it is in Up next, not back in Doing', tone: 'warn' };
        return { undone: true, note: lead, tone: 'ok' };
      }
      // Back between its old neighbours: directly above the one below it, else directly below
      // the one above. Both refused (gone, or in another level now): it stays at the top of its
      // level, where the reopen put it.
      if (['done', 'drop', 'decide'].includes(e.type) && (was.below || was.above)) {
        const back = (to) => moveTo(findItem(id), Object.assign(to, { level: was.level }), { undoing: true });
        let ok = was.below ? await back({ before: was.below }) : false;
        if (!ok && was.above) ok = await back({ after: was.above });
        const after = findItem(id);
        if (!ok && after) {
          const where = 'at the top of ' + LEVEL_NAME[after.urgency.level] + ', not back in its place';
          return { undone: true, note: decided ? lead + ' ' + where + tail : lead + ', but it is ' + where, tone: 'warn' };
        }
      }
      return { undone: true, note: lead + tail, tone: 'ok' };
    },
    // ⇧⌘Z: the last undone action again, as a new ordinary action on the item as it is now.
    async redo() {
      if (app.busy || undo.running) {
        busyNote();
        return;
      }
      app.busyNoted = false;
      const e = undo.redone.pop();
      if (!e) return;
      undo.running = true;
      try {
        const it = findItem(e.itemId);
        let r;
        if (!it) {
          r = { ok: false, body: { reason: e.itemId + ' is not on the page' } };
        } else {
          const payload = Object.assign({}, e.payload);
          r = await undo.step(e.type, it, payload, { redo: true, seenVersion: it.contentRev });
        }
        if (r.ok) undo.show(e.itemId, undo.what(e, 'Redid'), 'ok');
        else undo.show(e.itemId, 'Not redone: ' + (r.body.reason || r.body.error || 'the hub did not answer'), 'error');
      } finally {
        undo.running = false;
      }
    },
  };

  async function actSend(type, it, payload, opts, view) {
    // Text left in the item's reply box goes first, as a Reply, so a note typed before Done
    // (or Later, Not mine, Start, Put back, Reopen) is never left behind. If it is not saved,
    // the action is not sent either: both stay as they are.
    // A move leaves the draft where it is: it changes only the item's place.
    // An undo or redo leaves the box as it is (focus-undo part B).
    if (STATE_ACTIONS.includes(type) && type !== 'rank' && it && !opts.body && !opts.undoing && !opts.redo && !(await replyFirst(it))) return false;
    const before = visible();
    // Under Unread the next card comes from the rows shown now (unreadMoveOn).
    const rows = app.filter === 'unread' ? shownRows() : null;
    // The item as the page had it, for ⌘Z: where it was and in what state.
    const was = it ? undo.snapshot(findItem(it.id) || it) : null;
    let body = opts.body;
    if (!body) {
      body = { id: newEventId(), type: type, payload: payload || {} };
      if (type === 'message' || type === 'decide') {
        // Sending stops the voice; with Voice on the agent is told to answer for the ear.
        voice.stop();
        if (voice.on) body.payload = Object.assign({}, body.payload, { voice: true });
      }
      if (it) body.itemId = it.id;
      // Decide binds to the question as the user read it; a state action to the item as shown.
      if (type === 'decide') body.seenVersion = seenRev(it);
      else if (STATE_ACTIONS.includes(type)) body.seenVersion = it.contentRev;
      // A redo takes the contentRev the page has now; an undo is checked by its state.
      if (opts.seenVersion != null) body.seenVersion = opts.seenVersion;
    }
    const keep = 'pending:' + body.id;
    store(keep, JSON.stringify({ body: body, draft: opts.draft || null, sent: opts.sent || null }));
    if (opts.draft) app.sending[opts.draft] = opts.sent;
    const label =
      type === 'add'
        ? 'Add'
        : type === 'rank'
          ? 'Moved ' + body.itemId
          : ACTION_LABEL[type] + ' on ' + (body.itemId || 'general');
    app.busy = true;
    // A new save: "Still saving" may be said once for it (busyNote). An undo's own steps are
    // one save for this purpose.
    if (!undo.running) app.busyNoted = false;
    app.laterFor = null;
    // While it is on its way, the stream closing this item (this action, saved) moves the card
    // to the next one within the same opening: see live.frame.
    app.inflight = view.here && type !== 'message' && type !== 'rank' ? { id: it.id, opening: view.opening, closed: view.closed, rows: rows } : null;
    render();
    let res = null;
    for (let tries = 0; ; tries++) {
      try {
        res = await api.post('/events', body);
      } catch (e) {
        res = null;
      }
      // A 503 is definite too: the store refuses changes, and a retry would only apply the
      // old instruction later, after a repair, without the user asking again.
      if (res && (res.status < 500 || res.status === 503)) break;
      app.flash = { text: label + ' · unknown, retrying', tone: 'warn' };
      render();
      await sleep(Math.min(1000 * Math.pow(2, Math.min(tries, 4)), 15000));
      if (locked()) break;
    }
    app.busy = false;
    app.inflight = null;
    if (opts.draft) delete app.sending[opts.draft];
    // Unpaired or refused (this device, not the action), or the hub never answered: nothing
    // definite yet. The event stays kept and goes again after pairing or a reload. (503 is
    // definite: the store refused it.)
    if (!res || res.status === 401 || res.status === 403 || (res.status >= 500 && res.status !== 503)) {
      if (res && res.status === 401) unpaired();
      if (res && res.status === 403) await refused(res);
      render();
      return false;
    }
    store(keep, '');
    if (opts.result) {
      opts.result.status = res.status;
      opts.result.body = res.body;
    }
    if (res.status === 200) {
      const item = res.body.item;
      // ⌘Z keeps each action this window sent (not a move, a resend after a reload, nor an
      // undo's own steps); any new one but a redo ends what ⇧⌘Z could redo.
      if (type !== 'rank' && !opts.body && !opts.undoing) {
        undo.record(type, body, res.body.event, was);
        if (!opts.redo) undo.redone = [];
      }
      if (opts.draft) {
        clearSent(opts.draft, opts.sent, (body.payload && body.payload.images) || []);
        threads.load(opts.draft);
      }
      // A message never changes the item, and the card it was sent from stays open. (A move
      // takes the hub's order from its answer, in moveTo; the other actions are placed below,
      // once judged where the user is.)
      // A move to where the item already is: nothing saved, and nothing to say.
      if (res.body.unchanged) {
        if (app.flash && app.flash.text === label + ' · unknown, retrying') app.flash = null;
        render();
        return true;
      }
      // The user's own new item is not news to them, nor an alert: an item the user brought
      // back (Bring to queue, Reopen) never banners for their own move.
      if (item && app.known) app.known.add(item.id);
      if (item && item.alertedAt) store('alerted:' + item.id, item.alertedAt);
      // "Moved D-12 to Today" for a new level, else "Moved D-12 to 3": the place the hub gave it.
      const moved = type === 'rank' && res.body.event ? res.body.event.payload || {} : null;
      const name =
        type === 'add'
          ? 'Added ' + (item ? item.id : '')
          : moved
            ? label + ' to ' + (moved.levelFrom ? LEVEL_NAME[moved.level] : moved.to)
            : label;
      // An action asked for while this one was saving was not taken: the note says so.
      app.flash = app.busyNoted ? { text: name, tone: 'warn', eventId: body.id, missed: true } : { text: name, tone: 'ok', eventId: body.id };
      // A message or a move leaves the card on screen as it is.
      const stays = type === 'message' || type === 'rank';
      // Judged on the item as the page had it before this answer.
      const sameView = stillHere(view, item ? findItem(item.id) || item : null);
      if (item && !stays) {
        placeItem(item);
        app.answered[item.id] = item;
      }
      if (!stays && sameView) app.focus = null;
      if (item && sameView && !stays) {
        // Still in the queue: it stays open. Gone: open the next one in this filter (under
        // Unread, the next row shown). The answer's own move keeps the opening.
        if (visible().some((x) => x.id === item.id)) app.selectedId = item.id;
        else if (rows) unreadMoveOn(item.id, rows, before);
        else app.selectedId = nextAfter(item.id, before);
        app.adopt = screenKey();
      }
      render();
      return true;
    } else if (res.status === 409) {
      // A refused move only goes back (the caller restores the order); the card stays.
      if (res.body.item && type !== 'rank') {
        const here = stillHere(view, findItem(res.body.item.id) || res.body.item) && !CLOSED.includes(res.body.item.state);
        placeItem(res.body.item);
        // The question changed since the user saw it: the draft stays in the box, and the card
        // says to review it before deciding.
        if (res.body.changed) app.seen[res.body.item.id] = body.seenVersion;
        // A changed question says so on its card; anything else shows the reason. Only if the
        // user is still on that card: otherwise the view is left alone.
        const notice = res.body.changed && res.body.item.kind === 'question';
        if (here) app.focus = { id: res.body.item.id, reason: notice ? null : res.body.reason };
      }
      // A move whose neighbour is gone, or in another level now: the hub's reason.
      const gone = type === 'rank' && / is no longer in /.test(res.body.reason || '');
      app.flash = gone ? { text: 'Not moved: ' + res.body.reason + '.', tone: 'error' } : { text: 'Not saved: ' + (res.body.reason || 'the item changed'), tone: 'error' };
    } else {
      app.flash = { text: 'Not saved: ' + (res.body.error || 'HTTP ' + res.status), tone: 'error' };
    }
    render();
    return false;
  }

  // Sends the text in an item's reply box as a Reply, on the usual path (kept while in doubt,
  // and only the sent text leaves the draft). True when there was nothing to send or it was
  // saved.
  async function replyFirst(it) {
    const c = composers[it.id];
    if (!c) return true;
    if (app.sending[it.id] !== undefined) return false;
    // Pictures still uploading (or failed) hold the action back, as they hold Reply.
    if (attach.uploading(c) || attach.failed(c)) {
      app.flash = { text: 'Not sent: ' + (attach.failed(c) ? 'remove the picture that failed first' : 'the pictures are still uploading'), tone: 'warn' };
      render();
      return false;
    }
    const text = c.ta.value;
    const pics = attach.ready(c);
    if (!text.trim() && !pics.length) return true;
    if (panes[it.id]) toBottom(panes[it.id]);
    const payload = { text: text };
    if (pics.length) payload.images = pics;
    return act('message', it, payload, { draft: it.id, sent: text });
  }

  // After a reload: sends again every event this device kept and never heard back about,
  // each with its own id, so the hub saves it at most once.
  async function resumePending() {
    const kept = [];
    try {
      for (let i = 0; i < localStorage.length; i++) {
        const k = localStorage.key(i);
        if (k && k.startsWith('pending:')) kept.push(k);
      }
    } catch (e) {
      return;
    }
    for (const k of kept) {
      let p = null;
      try {
        p = JSON.parse(stored(k));
      } catch (e) {
        p = null;
      }
      if (!p || !p.body || typeof p.body.id !== 'string' || 'pending:' + p.body.id !== k) {
        store(k, '');
        continue;
      }
      const it = p.body.itemId ? findItem(p.body.itemId) || { id: p.body.itemId } : null;
      await act(p.body.type, it, p.body.payload, { body: p.body, draft: p.draft, sent: p.sent });
    }
  }

  // Presence: the last time the user did anything here, sent at most every 30 s while the
  // user is active.
  // sentActive: the activity time the hub last heard. The first activity after none is sent
  // at once, so the hub never thinks the user away while they are here.
  const presence = { lastActive: 0, lastSentAt: 0, sentActive: 0 };

  function noteActivity() {
    presence.lastActive = Date.now();
    sendPresence();
  }

  // Only the time of the last activity goes to the hub (at most every 30 s): it says when the
  // user is away, and the agent then sends alerts on Telegram. The open card is not reported:
  // the alert rule does not depend on it.
  function sendPresence() {
    if (!app.state || !api.paired() || locked()) return;
    const fresh = presence.lastActive > presence.sentActive;
    const due = fresh && (presence.sentActive === 0 || Date.now() - presence.lastSentAt >= 30000);
    if (!due) return;
    presence.lastSentAt = Date.now();
    presence.sentActive = presence.lastActive;
    api.post('/presence', { activeAt: new Date(presence.lastActive).toISOString() }).catch(() => {
      presence.sentActive = 0; // try again on the next activity
    });
  }

  // ---------------------------------------------------------------------------------------
  // the user's own order: drag in Up next, or Alt+↑ / Alt+↓ on the open card

  // A move names the item's new neighbour, as the user sees it: `before` (the row it goes
  // directly above) or `after` (directly below), and `level` when it changes the item's level;
  // the level menu names the level alone (the top of it). The hub judges the neighbour as it
  // stands when the move arrives, so the page's own numbers never decide the place.
  function canMove(it) {
    return !!it && (it.state === 'open' || it.state === 'doing');
  }

  // The rows of `level` the hub counts as neighbours (open or doing), in queue order.
  function groupRows(s, level) {
    return s.queue.filter((x) => canMove(x) && x.urgency.level === level).sort(queueOrder);
  }

  // The move as the hub makes it: `m.id` takes `m.level` (set by the user) when given, then
  // goes directly above `m.before`, directly below `m.after`, or with neither to the top of
  // its level; the rest keep their order, ranks 1..n. A neighbour that is not in that level
  // any more changes nothing here: the hub refuses the move.
  function applyMove(s, m) {
    const all = s.queue.concat(s.deferred);
    const it = all.find((x) => x.id === m.id);
    if (!it) return;
    const level = m.level || it.urgency.level;
    const next = m.before || m.after;
    const other = next && groupRows(s, level).find((x) => x.id === next);
    if (next && !other) return;
    if (level !== it.urgency.level) it.urgency = { level: level, setBy: 'user' };
    const others = all.filter((x) => x.id !== it.id).sort(queueOrder);
    let at;
    if (other) {
      at = others.indexOf(other) + (m.after ? 1 : 0);
    } else {
      const lv = levelOrder(level);
      at = others.filter((x) => levelOrder(x.urgency.level) < lv).length;
    }
    others.splice(at, 0, it);
    others.forEach((x, i) => (x.rank = i + 1));
    s.queue.sort(queueOrder);
  }

  // Moves `it` at once, as the hub will, then sends the move: `to` is {before | after,
  // level?} or {level}. The card on screen stays the one it was. The answer, saved, unchanged
  // or refused, brings the hub's order (`state`), taken as a stream frame is. Not saved: the
  // move is dropped and the order is the hub's.
  async function moveTo(it, to, opts) {
    const s = app.state;
    // The state may have been replaced since the row was drawn: move the item as it is now.
    it = it && findItem(it.id);
    if (s && app.busy && canMove(it) && !(opts && opts.undoing)) busyNote();
    if (!s || app.busy || !canMove(it)) return false;
    const m = { id: it.id };
    if (to.before) m.before = to.before;
    else if (to.after) m.after = to.after;
    if (to.level && to.level !== it.urgency.level) m.level = to.level;
    if (!m.before && !m.after && !m.level) return false;
    const cur = current();
    if (cur && !app.focus) app.selectedId = cur.id;
    // A state pushed while the move is on its way (saved before it) would show the old order:
    // the move is laid over each one until the hub answers.
    app.moving = m;
    applyMove(s, m);
    const payload = {};
    for (const k of ['before', 'after', 'level']) if (m[k]) payload[k] = m[k];
    const result = {};
    const ok = await act('rank', it, payload, Object.assign({ result: result }, opts));
    app.moving = null;
    const fresh = result.body && result.body.state;
    // An answer older than the state shown (a frame came while the move was on its way, with
    // the move laid over it): the shown order may still have the move, so ask the hub again.
    // The page never takes the older one.
    if (fresh && fresh.seq && app.stateSeq && fresh.seq < app.stateSeq) await reloadState();
    else if (fresh) takeState(fresh);
    else if (!ok) await reloadState();
    return ok;
  }


  // The hub's /state now, through the same path as the stream's: a move whose answer has no
  // state (not a 200 or 409 from the hub: a rejected body, or no answer), and coming back to
  // the page (comeBack).
  async function reloadState() {
    try {
      const r = await api.get('/state');
      if (r.status === 200 && r.body) takeState(r.body);
    } catch (e) {
      // The stream brings the next one.
    }
  }

  // Coming back to the page asks the hub for the state again: a stream that died while the page
  // was away may not have shown it yet. Becoming visible and getting focus often come together:
  // one request for both, unless the page was left in between.
  const comeBack = {
    at: -Infinity,
    left() {
      comeBack.at = -Infinity;
    },
    async back() {
      const now = performance.now();
      // Before the first state the stream brings it.
      if (!app.state || locked() || document.visibilityState !== 'visible' || now - comeBack.at < 1000) return;
      comeBack.at = now;
      await reloadState();
      threads.refresh();
    },
  };

  // The row `it` would go next to, one place up (step -1) or down (step 1) among the rows the
  // user sees, as a function to run, or null where there is none. Inside its group, up is
  // directly above the row above and down directly below the row below. Past a header the
  // item takes that group's level: up, below the last row of the group above; down, above
  // the first row of the group below.
  function stepMove(it, step) {
    if (!canMove(it) || app.focus) return null;
    const rows = visible().filter(canMove);
    const at = rows.findIndex((x) => x.id === it.id);
    const other = at < 0 ? null : rows[at + step];
    if (!other) return null;
    const level = other.urgency.level;
    if (level === it.urgency.level) return () => moveTo(it, step < 0 ? { before: other.id } : { after: other.id });
    return () => moveTo(it, step < 0 ? { after: other.id, level: level } : { before: other.id, level: level });
  }

  // Alt+↑ / Alt+↓ (and the phone card's Move up / Move down): one place up or down among the
  // rows the user sees.
  function moveShortcut(step) {
    if (!cardOnScreen() || app.focus || recentView()) return false;
    const it = current();
    if (!canMove(it)) return false;
    const run = stepMove(it, step);
    if (run) run();
    return true;
  }

  // Dragging a row in Up next, with a mouse or a finger. With a mouse the drag starts after a
  // few pixels, so a click still opens the card. With a finger (the phone) a press held
  // HOLD_MS without moving picks the row up; moving more than HOLD_PX first is a scroll, and a
  // short tap still opens the card. With a mouse a line shows where the row will land; with a
  // finger the other rows part to open a gap there. Escape (a mouse), a touchcancel, or a release outside Up next (a finger) puts it back and sends nothing. While a
  // row is held the list is not redrawn under it. The drop is the same for both (drag.drop).
  // The box that scrolls `node`: the nearest scrolling parent (the list pane on a wide
  // window), else the page (the phone).
  function scrollerOf(node) {
    for (let p = node.parentElement; p && p !== document.body; p = p.parentElement) {
      const o = getComputedStyle(p).overflowY;
      if ((o === 'auto' || o === 'scroll') && p.scrollHeight > p.clientHeight) return p;
    }
    return document.scrollingElement || document.documentElement;
  }

  // How far a row is slid by the gap right now (mid-slide included): its place without the gap
  // is its box less this.
  function slidBy(li) {
    const t = getComputedStyle(li).transform;
    return t && t !== 'none' ? new DOMMatrixReadOnly(t).m42 : 0;
  }

  const DRAG_PX = 5;
  const HOLD_MS = 400;
  const HOLD_PX = 10;
  // Held near the top or bottom of the list's visible part, the list scrolls, faster nearer
  // the edge (px per frame at the edge).
  const EDGE_PX = 60;
  const EDGE_SPEED = 18;
  const drag = {
    on: null, // {it, li, x, y, id, touch, live, slot, targets, ...}
    start(e, it, li) {
      if (drag.on || e.button !== 0 || e.pointerType === 'touch' || !canMove(it)) return;
      drag.on = { it: it, li: li, x: e.clientX, y: e.clientY, id: e.pointerId, live: false, slot: -1, targets: [] };
    },
    move(e) {
      const d = drag.on;
      if (!d || d.touch || e.pointerId !== d.id || d.blocked) return;
      if (!d.live) {
        if (Math.abs(e.clientY - d.y) < DRAG_PX && Math.abs(e.clientX - d.x) < DRAG_PX) return;
        // A drag while the last action saves: not taken, and said.
        if (app.busy) {
          d.blocked = true;
          busyNote();
          return;
        }
        drag.lift(d, 'dragging');
        try {
          d.li.setPointerCapture(e.pointerId);
        } catch (err) {
          // capture is a nicety: document listeners still follow the pointer
        }
      }
      e.preventDefault();
      drag.aim(d, e.clientY);
    },
    // The row is held: from here the list is not redrawn until the drop.
    lift(d, cls) {
      d.live = true;
      // The list may have been redrawn since the press: hold the row as it is drawn now.
      const rows = Array.from(byId('upnext').children);
      d.li = rows.find((li) => li.dataset.item === d.it.id) || d.li;
      // Rows and the level headers between them: a drop lands under one header.
      d.targets = rows.filter((li) => li !== d.li && (li.dataset.rank || li.dataset.head));
      d.cls = cls;
      d.li.classList.add(cls);
      const sel = window.getSelection && window.getSelection();
      if (sel) sel.removeAllRanges();
      byId('upnext').classList.add('drag-on');
    },
    // The slot under `y` (a viewport y): before the first target whose middle is below it.
    // With a finger the rows are measured where they sit without the gap (the slide taken off,
    // as far as it has gone), and the gap shows the slot; the drop is that slot, so it lands where the gap is.
    aim(d, y) {
      let slot = d.targets.findIndex((li) => {
        const r = li.getBoundingClientRect();
        return y < r.top - (d.touch ? slidBy(li) : 0) + r.height / 2;
      });
      if (slot < 0) slot = d.targets.length;
      if (!d.touch) {
        drag.show(drag.drop(d, slot) ? slot : -1);
        return;
      }
      // Above the top header is under it (the drop is the same): the gap opens under it.
      if (slot === 0 && d.targets[0] && d.targets[0].dataset.head) slot = 1;
      drag.gap(d, slot);
    },
    // A finger's drag: the rows from `slot` on slide down one row's height (app.css, 120 ms),
    // opening the gap where the row will land; the held row's stripe takes that place's level.
    gap(d, slot) {
      if (slot === d.slot) return;
      d.slot = slot;
      d.targets.forEach((li, i) => {
        li.style.transform = i >= slot ? 'translateY(' + d.h + 'px)' : '';
      });
      const level = drag.levelAt(d, slot) || d.it.urgency.level;
      const row = d.li.querySelector('.row');
      if (row) for (const l of LEVELS) row.classList.toggle('urg-row-' + l, l === level);
    },
    // The level a row dropped in `slot` takes: the group the slot is under; above every
    // header (the very top), the top group's.
    levelAt(d, slot) {
      const t = d.targets;
      const head = (li) => li.dataset.head || li.dataset.level;
      return t[slot - 1] ? head(t[slot - 1]) : t[slot] ? head(t[slot]) : null;
    },
    // --- a finger
    touchStart(e, it, li) {
      if (drag.on || e.touches.length !== 1 || !canMove(it)) return;
      const t = e.touches[0];
      const d = { it: it, li: li, x: t.clientX, y: t.clientY, lastX: t.clientX, lastY: t.clientY, id: t.identifier, touch: true, live: false, slot: -1, targets: [] };
      d.timer = setTimeout(() => drag.pickUp(d), HOLD_MS);
      drag.on = d;
    },
    pickUp(d) {
      if (drag.on !== d) return;
      if (app.busy || !canMove(d.it)) {
        drag.on = null;
        if (app.busy) busyNote();
        return;
      }
      drag.lift(d, 'lifted');
      // The held row's slot closes (the list keeps its height), and the gap opens in its place
      // at once; from then on the rows slide.
      const list = byId('upnext');
      const next = d.li.nextElementSibling;
      d.h = Math.round(next ? next.getBoundingClientRect().top - d.li.getBoundingClientRect().top : d.li.offsetHeight);
      d.level = d.it.urgency.level;
      d.li.style.marginBottom = -d.h + 'px';
      list.style.paddingBottom = d.h + 'px';
      list.classList.add('touch-drag');
      d.scroller = scrollerOf(byId('upnext'));
      d.scroll0 = d.scroller.scrollTop;
      // The lift is the signal; a buzz too where the browser allows it (not on the iPhone).
      try {
        if (navigator.vibrate) navigator.vibrate(15);
      } catch (err) {
        // no vibration here
      }
      drag.follow(d);
      drag.aim(d, d.lastY);
      d.raf = requestAnimationFrame(() => {
        if (drag.on === d) list.classList.add('gap-anim');
        drag.tick(d);
      });
    },
    touchOf(e, d) {
      for (const t of e.changedTouches) if (t.identifier === d.id) return t;
      return null;
    },
    touchMove(e) {
      const d = drag.on;
      if (!d || !d.touch) return;
      const t = drag.touchOf(e, d);
      if (!t) return;
      d.lastX = t.clientX;
      d.lastY = t.clientY;
      if (!d.live) {
        // Moved before the hold: a scroll (or a swipe); the hold is off.
        if (Math.abs(t.clientX - d.x) > HOLD_PX || Math.abs(t.clientY - d.y) > HOLD_PX) {
          clearTimeout(d.timer);
          drag.on = null;
        }
        return;
      }
      // Held: the list does not scroll under the finger.
      if (e.cancelable) e.preventDefault();
      drag.follow(d);
      drag.aim(d, t.clientY);
    },
    touchEnd(e, cancel) {
      const d = drag.on;
      if (!d || !d.touch) return;
      const t = drag.touchOf(e, d);
      if (!t) return;
      clearTimeout(d.timer);
      if (!d.live) {
        // A tap: the click that follows opens the card.
        drag.on = null;
        return;
      }
      // The release is not a tap on the row.
      if (e.cancelable) e.preventDefault();
      const r = byId('upnext').getBoundingClientRect();
      const outside = t.clientX < r.left || t.clientX > r.right || t.clientY < r.top || t.clientY > r.bottom;
      drag.end(null, cancel || outside);
    },
    // The lifted row stays under the finger, the list's scroll included.
    follow(d) {
      const dy = d.lastY - d.y + (d.scroller.scrollTop - d.scroll0);
      d.li.style.transform = 'translateY(' + Math.round(dy) + 'px) scale(1.03)';
    },
    // Each frame while held: near an edge of the list's visible part, scroll that way.
    tick(d) {
      if (drag.on !== d || !d.live) return;
      const v = drag.edgeSpeed(d);
      if (v) {
        const before = d.scroller.scrollTop;
        d.scroller.scrollTop = before + v;
        if (d.scroller.scrollTop !== before) {
          drag.follow(d);
          drag.aim(d, d.lastY);
        }
      }
      d.raf = requestAnimationFrame(() => drag.tick(d));
    },
    edgeSpeed(d) {
      const list = byId('upnext').getBoundingClientRect();
      const box = d.scroller === document.scrollingElement ? { top: 0, bottom: window.innerHeight } : d.scroller.getBoundingClientRect();
      // The sticky General row covers the top of the list on the phone.
      const g = document.querySelector('.general-row');
      const gb = g && g.offsetParent ? g.getBoundingClientRect().bottom : 0;
      const top = Math.max(list.top, box.top, gb);
      const bottom = Math.min(list.bottom, box.bottom);
      const y = d.lastY;
      // Only toward rows that are out of sight.
      if (list.top < top - 1 && y < top + EDGE_PX) return -Math.ceil(EDGE_SPEED * Math.min(1, (top + EDGE_PX - y) / EDGE_PX));
      if (list.bottom > bottom + 1 && y > bottom - EDGE_PX) return Math.ceil(EDGE_SPEED * Math.min(1, (y - (bottom - EDGE_PX)) / EDGE_PX));
      return 0;
    },
    // Where the row lands in `slot` (before targets[slot]): {before | after, level}, or null
    // where it is already. The level is the group the slot is under; above every header (the
    // very top), the top group's. The neighbour is the group's row just below the slot, or at
    // the end of the group the row just above it; whatever a filter hides or a Doing item
    // ranked between them, the hub puts the item directly next to it.
    drop(d, slot) {
      const t = d.targets;
      const level = drag.levelAt(d, slot);
      if (!level) return null;
      const id = d.it.id;
      const row = (li) => li && li.dataset.item && li.dataset.level === level;
      // The group's rows as shown, and where the held row and the slot fall among them.
      const below = t.slice(slot).find((li) => row(li) && li.dataset.item !== id);
      const above = t
        .slice(0, slot)
        .reverse()
        .find((li) => row(li) && li.dataset.item !== id);
      const same = level === d.it.urgency.level;
      // The held row's own neighbours in its group, as shown (the targets leave it out).
      const shown = visible().filter((x) => canMove(x) && x.state !== 'doing' && x.urgency.level === d.it.urgency.level);
      const at = shown.findIndex((x) => x.id === id);
      const was = { above: at > 0 ? shown[at - 1].id : null, below: at >= 0 && at + 1 < shown.length ? shown[at + 1].id : null };
      if (below) {
        if (same && was.below === below.dataset.item) return null;
        return { before: below.dataset.item, level: level };
      }
      if (above) {
        if (same && !was.below && was.above === above.dataset.item) return null;
        return { after: above.dataset.item, level: level };
      }
      // The group holds only the held row (or none): the level alone.
      return same ? null : { level: level };
    },
    show(slot) {
      const d = drag.on;
      if (slot === d.slot) return;
      d.slot = slot;
      for (const li of d.targets) li.classList.remove('drop-before', 'drop-after');
      if (slot < 0) return;
      // Just above a header, the line is drawn under the row before it: the group it joins.
      const t = d.targets;
      if (slot < t.length && !(t[slot].dataset.head && slot > 0)) t[slot].classList.add('drop-before');
      else t[slot - 1].classList.add('drop-after');
    },
    end(e, cancel) {
      const d = drag.on;
      // A finger's drag ends with its touch events, not with the pointer events beside them.
      if (!d || (e && (d.touch || (e.pointerId !== undefined && e.pointerId !== d.id)))) return;
      drag.on = null;
      clearTimeout(d.timer);
      // A drag that was not taken (busyNote): its release opens nothing either.
      if (d.blocked) {
        drag.swallow = true;
        setTimeout(() => (drag.swallow = false), 0);
        return;
      }
      if (!d.live) return;
      if (d.raf) cancelAnimationFrame(d.raf);
      const to = !cancel && d.slot >= 0 ? drag.drop(d, d.slot) : null;
      d.li.classList.remove(d.cls);
      d.li.style.transform = '';
      d.li.style.marginBottom = '';
      const list = byId('upnext');
      list.classList.remove('drag-on', 'touch-drag', 'gap-anim');
      list.style.paddingBottom = '';
      for (const li of d.targets) {
        li.classList.remove('drop-before', 'drop-after');
        li.style.transform = '';
      }
      const row = d.touch && d.li.querySelector('.row');
      if (row) for (const l of LEVELS) row.classList.toggle('urg-row-' + l, l === d.level);
      // The click that ends a drag is not a tap on the row.
      drag.swallow = true;
      setTimeout(() => (drag.swallow = false), d.touch ? 400 : 0);
      if (to) moveTo(d.it, to);
      else render();
    },
    swallow: false,
  };

  // ---------------------------------------------------------------------------------------
  // narrow

  // At 760 px or less the page is two screens (TDD section 8, "On the phone"): the list, and
  // the card (or General) over the whole screen. Opening one pushes a history entry, so the
  // back button and the browser's back gesture both return to the list where it was. Drafts
  // are the reply boxes' own (one per thread, kept), so nothing is lost on the way.
  const NARROW = window.matchMedia('(max-width: 760px)');

  function narrow() {
    return NARROW.matches;
  }

  // The card or General is on screen: always on a wide window; on a narrow one once opened.
  function paneShown() {
    return !narrow() || app.mobile === 'card';
  }

  // An item's card is on screen, so its actions (and their keys) can reach it. On the
  // narrow list there is no current item.
  function cardOnScreen() {
    return app.screen === 'next' && paneShown();
  }

  // What is on screen: the narrow list, General, or an item's card (by id).
  function screenKey() {
    if (!paneShown()) return 'list';
    if (app.screen === 'chat') return 'chat';
    const c = current();
    return 'card:' + (c ? c.id : '');
  }

  // A new opening whenever what is on screen changes: another card (whoever moved it), General,
  // the list. Re-clicking the row on screen, or the filter already chosen, changes nothing.
  // The one exception: the stream moving on from an item this page's own action closed
  // (app.adopt) keeps the opening, as the answer itself would have.
  function syncOpening() {
    const k = screenKey();
    if (k !== app.viewKey) {
      if (!(app.adopt && app.adopt === k)) app.opening++;
      app.viewKey = k;
    }
    app.adopt = null;
  }

  const narrowView = {
    open() {
      app.menuFor = null;
      if (!narrow() || app.mobile === 'card') return;
      app.listScroll = window.scrollY;
      app.mobile = 'card';
      app.adding = false;
      app.sheet = false;
      // Already on a card entry (after Forward across the breakpoint): reuse it, so one Back
      // still reaches the list.
      if (history.state && history.state.mc === 'card') history.replaceState({ mc: 'card' }, '');
      else history.pushState({ mc: 'card' }, '');
    },
    back() {
      if (history.state && history.state.mc === 'card') history.back();
      else narrowView.toList();
    },
    toList() {
      if (app.mobile !== 'card') return;
      app.opened++;
      app.mobile = 'list';
      // Under Unread the card read leaves the list once the user is back on it.
      app.unreadHold = null;
      app.menuFor = null;
      const a = document.activeElement;
      if (a && a !== document.body && (byId('card').contains(a) || byId('general').contains(a))) a.blur();
      render();
      window.scrollTo(0, app.listScroll);
    },
    // Back (or Forward) through the entries this page pushed.
    popstate(e) {
      const toCard = !!(e.state && e.state.mc === 'card');
      if (!toCard) {
        narrowView.toList();
      } else if (app.mobile !== 'card') {
        // At any width: the entry says the card screen, so the next Back goes to the list. The
        // list's place is saved only when the list is what is being left (a narrow window).
        if (narrow()) app.listScroll = window.scrollY;
        app.mobile = 'card';
        render();
      }
    },
    // The visible viewport (it shrinks when the keyboard opens), for app.css: the card screen
    // is exactly that tall, so the reply box and the buttons stay above the keyboard.
    track(refit) {
      const vv = window.visualViewport;
      if (!vv) return;
      const root = document.documentElement.style;
      const set = () => {
        root.setProperty('--vv-h', vv.height + 'px');
        root.setProperty('--vv-top', vv.offsetTop + 'px');
        refit();
      };
      vv.addEventListener('resize', set);
      vv.addEventListener('scroll', set);
      set();
    },
  };

  // ---------------------------------------------------------------------------------------
  // docs: the files the agent shared (mc doc share), read-only (TDD section 8, "Docs")
  //
  // A doc opens in the card's place: the right-hand pane on a wide window, a screen of its own
  // over everything on the phone. The card (or General, or the list) under it is only hidden,
  // never redrawn away, so its draft, scroll and focus are there on the way back. Each step
  // (the Docs list, a doc, a doc linked from a doc) is a history entry: Back, the browser's
  // Back, Esc and the phone's back all go one step back, and from the first step to where the
  // docs were opened. The doc's HTML is the hub's (escaped and allowlisted there) and is
  // rebuilt here once more, tag by tag, from the same allowlist: nothing else reaches the page.

  // The hub's doc names (validate::is_doc_name).
  function isDocName(s) {
    return typeof s === 'string' && /^(?!\.)(?!.*\.\.)[A-Za-z0-9._-]{1,125}\.md$/.test(s);
  }

  // The doc a link points at ("/docs/<name>"), or null.
  function docOfHref(href) {
    const m = /^\/docs\/([^/]+)$/.exec(typeof href === 'string' ? href : '');
    return m && isDocName(m[1]) ? m[1] : null;
  }

  // A link to a shared doc: it opens in the viewer, never in a new tab.
  function docLinkEl(name, cls, text, title) {
    const stop = (e) => e.preventDefault();
    return el('a', {
      cls: cls,
      text: text,
      title: title,
      attrs: { href: '/docs/' + name, 'data-doc-link': name },
      on: {
        click: (e) => {
          e.preventDefault();
          docView.open({ kind: 'doc', name: name });
        },
        auxclick: stop,
      },
    });
  }

  // Any other allowed link (https on the allowlist, codex; a message's https or codex link): a
  // new tab that is not told where it came from, or in the Mac window the system's handler (the
  // window opens no new windows), which checks it again by the same rule (`message`: the
  // message rule, else an item's allowlist).
  function outLinkEl(href, cls, text, title, message) {
    const a = el('a', { cls: cls, text: text, title: title, attrs: { href: href, target: '_blank', rel: 'noopener noreferrer', referrerpolicy: 'no-referrer' } });
    if (inWindow()) {
      a.addEventListener('click', (e) => {
        e.preventDefault();
        window.__TAURI_INTERNALS__.invoke('open_link', { url: href, message: !!message }).catch(() => {});
      });
    }
    return a;
  }

  // Links in a message (slice 6), made from text nodes and link elements, never from HTML; the
  // message is shown as written, every character of it:
  // - `https://` with a plain ASCII host (letters, digits, dots, dashes; a port allowed) and no
  //   user name, and `codex://`: links showing the whole URL. `http://` and markdown link
  //   syntax are not read. (mac/src/route.rs message_link_allowed is the same rule.)
  // - In the Mac window only, on the local hub's page, a local path: it starts with `/` or `~/`, has at least two parts
  //   and no spaces; a `:123` line number at the end is shown and left to the window app. A
  //   click hands it to the app (open_path), which decides what opening it means and never runs
  //   anything. In a browser tab or on the phone it stays text.
  // - Trailing punctuation is left out of the link (trimTail). `/docs/<name>.md` is matched before all
  //   of this (linkedText) and is a link everywhere.
  const URL_START = /(^|[^A-Za-z0-9])(https:\/\/|codex:\/\/)/i;
  function messageUrlOk(u) {
    if (u.length > 2048 || !/^[!-~]+$/.test(u) || u.includes('\\')) return false;
    if (/^codex:\/\/./.test(u)) return true;
    const m = /^https:\/\/([^/?#]*)/i.exec(u);
    if (!m) return false;
    const hp = /^([A-Za-z0-9.-]+)(?::(\d{1,5}))?$/.exec(m[1]);
    return !!hp && !hp[1].split('.').includes('');
  }
  function localPathOk(p) {
    if (p.length > 4096 || !/^(\/|~\/)/.test(p) || /[\u0000-\u001f\u007f]/.test(p) || p.includes('://')) return false;
    const bare = p.replace(/:\d+$/, '');
    const parts = bare.split('/').filter((x) => x !== '');
    return parts.length >= 2 && !parts.some((x) => x === '.' || x === '..');
  }
  // What ends a sentence, not a link (as GitHub's autolinker): trailing : , . ; ! ? ' " ` * > ]
  // go, again and again; a trailing ) goes only when it has no ( to close in the link, so
  // https://en.wikipedia.org/wiki/A_(b) keeps it. A path's :12 stays; a bare trailing : goes.
  // What goes stays in the message as text after the link.
  function trimTail(s) {
    for (;;) {
      const t = s.replace(/[:,.;!?'"`*>\]]+$/, '');
      if (t.endsWith(')') && (t.match(/\)/g) || []).length > (t.match(/\(/g) || []).length) {
        s = t.slice(0, -1);
        continue;
      }
      if (t === s) return s;
      s = t;
    }
  }
  function pathLinkEl(path) {
    return el('a', {
      cls: 'path-link',
      text: path,
      title: 'Open on this Mac',
      attrs: { href: '#', 'data-path': path },
      on: {
        click: (e) => {
          e.preventDefault();
          window.__TAURI_INTERNALS__.invoke('open_path', { path: path }).catch((err) => {
            app.flash = { text: 'Not opened: ' + path + ' · ' + (typeof err === 'string' ? err : 'could not open it'), tone: 'error' };
            render();
          });
        },
      },
    });
  }
  function messageLinks(text) {
    const out = [];
    const paths = localWindow();
    const re = /\S+/g;
    let at = 0;
    let m;
    while ((m = re.exec(text))) {
      const tok = m[0];
      let start = -1;
      let link = null;
      const u = URL_START.exec(tok);
      if (u) {
        start = u.index + u[1].length;
        const href = trimTail(tok.slice(start));
        if (messageUrlOk(href)) link = outLinkEl(href, 'msg-link', href, null, true);
      } else if (paths) {
        const lead = /^[(\["'<`]*/.exec(tok)[0].length;
        const p = trimTail(tok.slice(lead));
        if (localPathOk(p)) {
          start = lead;
          link = pathLinkEl(p);
        }
      }
      if (!link) continue;
      const from = m.index + start;
      if (from > at) out.push(text.slice(at, from));
      out.push(link);
      at = from + link.textContent.length;
    }
    if (at < text.length) out.push(text.slice(at));
    return out;
  }

  // A message's text: each "/docs/<name>.md" in it a link to that doc, then the message links
  // above in the text between. The rest stays text.
  function linkedText(text) {
    const s = typeof text === 'string' ? text : '';
    const out = [];
    const re = /\/docs\/([A-Za-z0-9._-]+?\.md)(?![A-Za-z0-9_-]|\.[A-Za-z0-9_-])/g;
    let at = 0;
    let m;
    while ((m = re.exec(s))) {
      const prev = m.index > 0 ? s[m.index - 1] : '';
      if (/[A-Za-z0-9_.:/-]/.test(prev) || !isDocName(m[1])) continue;
      if (m.index > at) out.push(...messageLinks(s.slice(at, m.index)));
      out.push(docLinkEl(m[1], 'doc-link', m[0], 'Open ' + m[1]));
      at = m.index + m[0].length;
    }
    if (at < s.length) out.push(...messageLinks(s.slice(at)));
    return out;
  }

  // Code in a message (code blocks): the stored text is untouched; only the page reads it.
  // - A line of ``` (up to 3 spaces before it, optionally a language after it, no other
  //   backtick on the line) opens a code block; a line of ``` alone closes it. With no
  //   closing line the block runs to the end of the message.
  // - A language hljs knows (hljs.getLanguage, lower-cased, so its aliases work) is
  //   highlighted; none, or one it doesn't know, is plain monospace. Never auto-detected.
  // - Outside blocks, a pair of single backticks on one line is inline code, not highlighted.
  //   A lone backtick stays as typed.
  // - Nothing inside code is a link; the rest is linkedText. Built with DOM calls and text
  //   nodes; the one HTML string the page sets is hljs's own output, on the <code>, from text given here.
  const FENCE_OPEN = /^ {0,3}```([^`]*)$/;
  const FENCE_CLOSE = /^ {0,3}```\s*$/;
  function messageParts(text) {
    const s = typeof text === 'string' ? text : '';
    const parts = [];
    let words = [];
    let code = null;
    const flush = () => {
      if (words.length) parts.push({ code: false, text: words.join('\n') });
      words = [];
    };
    for (const line of s.split('\n')) {
      if (code) {
        if (FENCE_CLOSE.test(line)) {
          parts.push(code);
          code = null;
        } else code.lines.push(line);
        continue;
      }
      const m = FENCE_OPEN.exec(line);
      if (m) {
        flush();
        code = { code: true, lang: (m[1].trim().split(/\s+/)[0] || '').toLowerCase(), lines: [] };
      } else words.push(line);
    }
    if (code) parts.push(code);
    flush();
    return parts;
  }
  // The language's name as hljs knows it, or null.
  function codeLanguage(lang) {
    const name = typeof lang === 'string' ? lang.toLowerCase() : '';
    return name && window.hljs && window.hljs.getLanguage(name) ? name : null;
  }
  // `code`'s text, highlighted as `lang` when hljs knows it, else as plain text.
  function fillCode(code, text, lang) {
    const name = codeLanguage(lang);
    if (name) {
      try {
        code.innerHTML = window.hljs.highlight(text, { language: name, ignoreIllegals: true }).value;
        return;
      } catch (e) {
        // Plain text below.
      }
    }
    code.textContent = text;
  }
  function codeBlockEl(text, lang) {
    const code = document.createElement('code');
    fillCode(code, text, lang);
    return el('pre', { cls: 'code-block' }, [code]);
  }
  // Text outside blocks: inline code between a pair of single backticks on one line, links in
  // the rest.
  const INLINE_CODE = /(^|[^`])`([^`\n]+)`(?!`)/g;
  function inlineParts(text) {
    const out = [];
    let at = 0;
    let m;
    INLINE_CODE.lastIndex = 0;
    while ((m = INLINE_CODE.exec(text))) {
      const start = m.index + m[1].length;
      if (start > at) out.push(...linkedText(text.slice(at, start)));
      out.push(el('code', { cls: 'inline-code', text: m[2] }));
      at = start + m[2].length + 2;
      INLINE_CODE.lastIndex = at;
    }
    if (at < text.length) out.push(...linkedText(text.slice(at)));
    return out;
  }
  function messageBody(text) {
    return messageParts(text).map((p) => (p.code ? codeBlockEl(p.lines.join('\n'), p.lang) : el('span', { cls: 'msg-words' }, inlineParts(p.text))));
  }
  // A message on one line, for a row: its words, never a fence line; a message that is only
  // code shows its code's first non-empty line.
  function messagePreview(text) {
    const parts = messageParts(text);
    const words = parts.filter((p) => !p.code).map((p) => p.text).join(' ').replace(/\s+/g, ' ').trim();
    if (words) return words;
    for (const p of parts) {
      const first = p.code ? p.lines.find((l) => l.trim()) : null;
      if (first) return first.trim();
    }
    return '';
  }

  // docs::ALLOWED_TAGS, less a and img (their own rules below): no attributes but ol's start
  // and code's language class (docs::code_language's pattern).
  const DOC_TAGS = new Set(['p', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'blockquote', 'pre', 'code', 'ul', 'ol', 'li', 'table', 'thead', 'tbody', 'tr', 'th', 'td', 'em', 'strong', 'del', 'hr', 'br']);
  const DOC_IMG = /^\/docs\/([^/]+)\/img\/([0-9a-f]{16}-\d{1,6}\.(?:png|jpg|jpeg|gif|webp))$/;
  const DOC_IMG_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp'];
  const DOC_IMG_MAX = 5 * 1024 * 1024;
  const DOC_DEPTH_MAX = 64;
  const DOC_CODE_CLASS = /^language-([a-z0-9_+#-]{1,32})$/;

  // The hub's HTML, parsed inert (DOMParser runs nothing and loads nothing) and copied node by
  // node: allowed tags as new elements, text as text, anything else as its text only.
  function docText(html, name) {
    const box = el('div', { cls: 'doc-text' });
    const parsed = new DOMParser().parseFromString(typeof html === 'string' ? html : '', 'text/html');
    copyDocNodes(parsed.body, box, name, 0);
    return box;
  }

  function copyDocNodes(from, to, name, depth) {
    for (const n of Array.from(from.childNodes)) {
      if (n.nodeType === 3) {
        to.appendChild(document.createTextNode(n.nodeValue));
        continue;
      }
      if (n.nodeType !== 1) continue;
      const tag = n.tagName.toLowerCase();
      if (depth >= DOC_DEPTH_MAX) {
        to.appendChild(document.createTextNode(n.textContent));
      } else if (tag === 'img') {
        to.appendChild(docImage(n, name));
      } else if (tag === 'a') {
        to.appendChild(docAnchor(n, name, depth));
      } else if (DOC_TAGS.has(tag)) {
        const node = document.createElement(tag);
        const start = tag === 'ol' ? n.getAttribute('start') : null;
        if (start && /^\d{1,9}$/.test(start)) node.setAttribute('start', start);
        // A fenced block's code: its one language class, highlighted if hljs knows it.
        const lang = tag === 'code' && n.parentNode && n.parentNode.nodeName === 'PRE' ? DOC_CODE_CLASS.exec(n.getAttribute('class') || '') : null;
        if (lang) {
          node.className = 'language-' + lang[1];
          fillCode(node, n.textContent, lang[1]);
        } else copyDocNodes(n, node, name, depth + 1);
        to.appendChild(node);
      } else {
        copyDocNodes(n, to, name, depth + 1);
      }
    }
  }

  // A link in a doc: another doc opens in the viewer; an allowed link as on a card; anything
  // else is its text.
  function docAnchor(n, name, depth) {
    const href = safeHref(n.getAttribute('href'));
    const target = docOfHref(href);
    const a = target ? docLinkEl(target, 'doc-link') : href ? outLinkEl(href, 'doc-out') : el('span');
    copyDocNodes(n, a, name, depth + 1);
    return a;
  }

  // An image: only the doc's own copies (/docs/<this doc>/img/<n>.<ext>), fetched with the
  // page's credentials and shown as a data: URL (img-src allows 'self' and data:; a plain src
  // would carry no token). Anything else, or a failed fetch, shows the alt text.
  function docImage(n, name) {
    const alt = n.getAttribute('alt') || '';
    const src = n.getAttribute('src') || '';
    const fallback = () => el('span', { cls: 'doc-img-alt', text: '[' + alt + ']' });
    const m = DOC_IMG.exec(src);
    if (!m || m[1] !== name) return fallback();
    const img = el('img', { cls: 'doc-img', attrs: { alt: alt, 'data-doc-img': m[2] } });
    loadDocImage(src).then((url) => {
      if (url) img.src = url;
      else if (img.parentNode) img.replaceWith(fallback());
    });
    return img;
  }

  async function loadDocImage(src) {
    return (await fetchImage(src, DOC_IMG_MAX)).url;
  }

  // An image from the hub (a doc's, a message's picture), as a data: URL: the answer must be
  // 200 with one of the four image types and at most `max` bytes. `status` is the HTTP status
  // (0: no answer); `url` is null unless it passed.
  async function fetchImage(src, max) {
    let status = 0;
    try {
      const res = await fetch(src, {
        method: 'GET',
        headers: api.headers({ Accept: DOC_IMG_TYPES.join(', ') }),
        cache: 'no-store',
        credentials: 'omit',
        referrerPolicy: 'same-origin',
      });
      status = res.status;
      if (!res.ok) return { status: status, url: null };
      const type = (res.headers.get('Content-Type') || '').split(';')[0].trim().toLowerCase();
      if (!DOC_IMG_TYPES.includes(type)) return { status: status, url: null };
      const blob = await res.blob();
      if (blob.size > max) return { status: status, url: null };
      const url = await new Promise((ok, fail) => {
        const r = new FileReader();
        r.onload = () => ok(r.result);
        r.onerror = () => fail(r.error);
        r.readAsDataURL(new Blob([blob], { type: type }));
      });
      return { status: status, url: typeof url === 'string' && url.startsWith('data:' + type + ';base64,') ? url : null };
    } catch (e) {
      return { status: status, url: null };
    }
  }

  const docView = {
    stack: [], // the steps, oldest first: {kind: 'list'} or {kind: 'doc', name}
    gen: 0, // moves when something else takes the pane: the old entries are then stale
    under: null, // history.state when the docs were opened (the card's entry, or the list's)
    returnFocus: null, // what had focus then, given it back on the way out
    listScroll: 0, // the Docs list's place, kept while a doc from it is open
    cache: {}, // 'list' or 'doc:<name>' -> {status, body, sig, stale, busy}
    stateSig: null, // /state's docs (count, newest) when the cache was last marked stale
    shown: null, // what the pane holds (step and data), so a redraw does not rebuild it
    retryTimer: null,
    isOpen() {
      return docView.stack.length > 0;
    },
    top() {
      return docView.stack[docView.stack.length - 1] || null;
    },
    ours(s) {
      return !!(s && s.mc === 'doc' && s.gen === docView.gen);
    },
    key(step) {
      return step.kind === 'list' ? 'list' : step.kind === 'picture' ? 'pic:' + step.name : 'doc:' + step.name;
    },
    // A step as kept (and as read back from history): only its own fields, checked; null if
    // it is not one.
    step(x) {
      if (!x) return null;
      if (x.kind === 'list') return { kind: 'list' };
      if (x.kind === 'doc' && isDocName(x.name)) return { kind: 'doc', name: x.name };
      if (x.kind === 'picture' && typeof x.name === 'string' && PIC_NAME.test(x.name)) {
        const n = Number.isInteger(x.n) && x.n >= 1 && x.n <= PIC_PER_MESSAGE ? x.n : 1;
        const of = Number.isInteger(x.of) && x.of >= n && x.of <= PIC_PER_MESSAGE ? x.of : n;
        return { kind: 'picture', name: x.name, at: typeof x.at === 'string' ? x.at : '', from: x.from === 'user' ? 'user' : 'agent', n: n, of: of };
      }
      return null;
    },
    open(step) {
      const t = docView.top();
      if (t && t.kind === step.kind && t.name === step.name) return;
      if (!t) {
        docView.under = history.state;
        docView.returnFocus = focusMark(document.activeElement);
        app.menuFor = null;
        app.sheet = false;
        app.adding = false;
      } else if (t.kind === 'list') {
        const body = byId('docs').querySelector('.docs-body');
        docView.listScroll = body ? body.scrollTop : 0;
      }
      const c = docView.cache[docView.key(step)];
      if (c) c.stale = true;
      const s = docView.step(step);
      if (!s) return;
      docView.stack.push(s);
      history.pushState({ mc: 'doc', gen: docView.gen, stack: docView.stack.slice() }, '');
      docView.show();
    },
    // One step back: through the history entry this page pushed, if it is the one on top.
    back() {
      if (docView.ours(history.state)) {
        history.back();
        return;
      }
      docView.stack.pop();
      if (docView.isOpen()) docView.show();
      else docView.closed();
    },
    toggleList() {
      const t = docView.top();
      if (t && t.kind === 'list' && docView.stack.length === 1) docView.back();
      else docView.open({ kind: 'list' });
    },
    // Something else takes the pane (a card, General): the docs close without a Back. Their
    // history entry becomes the one they covered; the entries under it are stale (skipped).
    dismiss() {
      if (!docView.isOpen()) return;
      if (docView.ours(history.state)) history.replaceState(docView.under, '');
      docView.gen++;
      docView.stack = [];
      docView.returnFocus = null;
      docView.shown = null;
    },
    closed() {
      docView.stack = [];
      docView.shown = null;
      render();
      const f = docView.returnFocus;
      docView.returnFocus = null;
      focusBack(f);
    },
    show() {
      render();
      const h = byId('docs').querySelector('.docs-title');
      if (h) h.focus({ preventScroll: true });
    },
    // True when the entry was the docs' own (handled here); false lets narrowView have it.
    popstate(e) {
      const s = e.state;
      if (s && s.mc === 'doc') {
        if (s.gen !== docView.gen || !Array.isArray(s.stack)) {
          // An entry from docs closed by something else: step over it.
          history.back();
          return true;
        }
        const was = docView.top();
        const stack = s.stack.map(docView.step).filter((x) => x);
        if (!stack.length) return true;
        docView.stack = stack;
        const now = docView.top();
        const backToList = was && was.kind === 'doc' && now.kind === 'list';
        docView.show();
        if (backToList) {
          const body = byId('docs').querySelector('.docs-body');
          if (body) body.scrollTop = docView.listScroll;
        }
        return true;
      }
      if (docView.isOpen()) docView.closed();
      return false;
    },
    // Asks the hub for the step's data when it has none, or when /state's docs moved (a share,
    // a re-share, an expiry) since it came. Shown data stays until the answer replaces it.
    need(step) {
      const sig = JSON.stringify((app.state && app.state.docs) || null);
      if (sig !== docView.stateSig) {
        docView.stateSig = sig;
        for (const k of Object.keys(docView.cache)) docView.cache[k].stale = true;
      }
      if (step.kind === 'picture') {
        pictures.want(step.name);
        return;
      }
      const k = docView.key(step);
      const c = docView.cache[k];
      // A failed fetch is tried again once the connection is live again, or by the retry timer
      // (retry), which clears failedAt.
      const retry = c && c.failed && c.failedAt !== app.liveCount;
      if (c && (c.busy || (!c.stale && !retry))) return;
      if (c) c.busy = true;
      else docView.cache[k] = { status: 0, body: null, sig: '', stale: true, busy: true };
      const path = step.kind === 'list' ? '/docs' : '/docs/' + step.name;
      const failed = () => {
        const c2 = docView.cache[k];
        c2.busy = false;
        c2.stale = false;
        c2.failed = true;
        c2.failedAt = app.liveCount;
        if (docView.isOpen()) render();
      };
      api.get(path).then(
        (r) => {
          // The hub (or the window's way to it) down is a failed fetch, not an answer.
          if (r.status === 0 || r.status >= 500) return failed();
          docView.cache[k] = { status: r.status, body: r.body, sig: r.status + ':' + JSON.stringify(r.body), stale: false, busy: false };
          if (docView.isOpen()) render();
        },
        failed
      );
    },
    // While a step whose fetch failed is on screen, it is tried again every 5 s.
    retry(k) {
      if (docView.retryTimer) return;
      docView.retryTimer = setTimeout(() => {
        docView.retryTimer = null;
        const c = docView.cache[k];
        const t = docView.top();
        if (!c || !c.failed || !t || docView.key(t) !== k) return;
        c.failedAt = -1;
        render();
      }, DOC_RETRY_MS);
    },
  };

  const DOC_RETRY_MS = 5000;

  // Whether a doc (or a list entry) is past its expiresAt by this device's clock: a copy kept
  // here is not shown after that, even when the hub cannot be asked.
  function docExpired(d) {
    return !!d && typeof d.expiresAt === 'string' && Date.parse(d.expiresAt) <= Date.now();
  }

  // What had focus when the docs opened, so it can be given back. A link in a card or a thread
  // is redrawn while the doc is open: it is found again by the doc it names (and its message).
  function focusMark(a) {
    if (!a || a === document.body) return null;
    const root = a.closest ? a.closest('#card, #general, #list') : null;
    const msg = a.closest ? a.closest('[data-msg]') : null;
    return {
      el: a,
      link: (a.dataset && a.dataset.docLink) || null,
      pic: (a.dataset && a.dataset.pic) || null,
      root: root ? root.id : null,
      msg: msg ? msg.dataset.msg : null,
    };
  }

  function focusBack(m) {
    if (!m) return;
    let node = m.el && m.el.isConnected ? m.el : null;
    if (!node && m.link && m.root && byId(m.root)) {
      const root = byId(m.root);
      const sel = '[data-doc-link="' + CSS.escape(m.link) + '"]';
      node = (m.msg && root.querySelector('[data-msg="' + CSS.escape(m.msg) + '"] ' + sel)) || root.querySelector(sel);
    }
    if (!node && m.pic && m.root && byId(m.root)) {
      const root = byId(m.root);
      const sel = 'button[data-pic="' + CSS.escape(m.pic) + '"]';
      node = (m.msg && root.querySelector('[data-msg="' + CSS.escape(m.msg) + '"] ' + sel)) || root.querySelector(sel);
    }
    if (node && typeof node.focus === 'function') node.focus({ preventScroll: true });
  }

  function docsBack() {
    return el('button', {
      cls: 'back docs-back',
      text: '←',
      attrs: { type: 'button', 'aria-label': 'Back', title: 'Back (Esc)', 'data-action': 'doc-back' },
      on: { click: () => docView.back() },
    });
  }

  function docsHead(title, sub, mark) {
    return el('div', { cls: 'docs-head' }, [
      docsBack(),
      mark ? el('span', { cls: 'doc-mark', text: 'DOC' }) : null,
      el('div', { cls: 'docs-titles' }, [
        el('h2', { cls: 'docs-title', text: title, title: title, attrs: { tabindex: '-1' } }),
        sub ? el('p', { cls: 'docs-sub', text: sub }) : null,
      ]),
    ]);
  }

  function docsWaiting(c, what) {
    if (c && c.failed && !c.sig) return el('p', { cls: 'doc-note', text: 'Could not reach the hub. Trying again…' });
    if (!c || (c.busy && !c.sig)) return el('p', { cls: 'doc-note', text: 'Loading…' });
    return el('p', { cls: 'doc-note', text: 'Could not load ' + what + '.' });
  }

  function docsListView(c) {
    const head = docsHead('Shared docs', 'Newest first. Each is kept 7 days after ' + AGENT + ' last shared it.', false);
    if (!c || c.status !== 200) return [head, docsWaiting(c, 'the docs')];
    const docs = (Array.isArray(c.body.docs) ? c.body.docs : []).filter((d) => d && isDocName(d.name) && !docExpired(d));
    if (!docs.length) return [head, el('p', { cls: 'doc-note', text: 'No shared docs.' })];
    const ul = el('ul', { cls: 'doc-list' });
    for (const d of docs) {
      const title = typeof d.title === 'string' && d.title ? d.title : d.name;
      ul.appendChild(
        el('li', null, [
          el(
            'button',
            {
              cls: 'doc-row',
              title: title,
              attrs: { type: 'button', 'data-doc': d.name },
              on: { click: () => docView.open({ kind: 'doc', name: d.name }) },
            },
            [
              el('span', { cls: 'doc-row-title', text: title }),
              el('span', { cls: 'doc-row-meta' }, [
                el('span', { cls: 'doc-file', text: d.name }),
                d.sharedAt ? el('span', { text: 'shared ' + when(d.sharedAt) }) : null,
              ]),
            ]
          ),
        ])
      );
    }
    return [head, ul];
  }

  function docOneView(name, c) {
    if (c && (c.status === 404 || (c.status === 200 && docExpired(c.body)))) {
      return [docsHead(name, null, true), el('p', { cls: 'doc-note', text: 'This doc is no longer shared.' })];
    }
    if (!c || c.status !== 200 || typeof c.body.html !== 'string') {
      return [docsHead(name, null, true), docsWaiting(c, 'this doc')];
    }
    const d = c.body;
    const title = typeof d.title === 'string' && d.title ? d.title : name;
    const sub = name + (d.sharedAt ? ' · shared ' + when(d.sharedAt) : '');
    return [docsHead(title, sub, true), docText(d.html, name)];
  }

  // One picture at full size: fitted to the pane's width (never enlarged); a click shows it at
  // its own pixel size, scrolling, and another fits it again.
  function pictureView(t, c, expired) {
    const title = t.from === 'user' ? 'Your picture' : 'Picture from ' + AGENT;
    const sub = (t.of > 1 ? t.n + ' of ' + t.of + ' · ' : '') + (t.at ? 'sent ' + when(t.at) + ' · ' : '') + 'kept 7 days';
    const head = docsHead(title, sub, false);
    const st = pictures.shown(c);
    if (expired || st === 'gone') return [head, el('p', { cls: 'doc-note pic-gone', text: 'picture expired' })];
    if (st === 'failed') return [head, el('p', { cls: 'doc-note', text: 'Could not reach the hub. Trying again…' })];
    if (st === 'bad') return [head, el('p', { cls: 'doc-note', text: 'This picture could not be shown.' })];
    if (st !== 'ok') return [head, el('p', { cls: 'doc-note', text: 'Loading…' })];
    const img = el('img', {
      cls: 'pic-full',
      title: 'Click for actual size',
      attrs: { src: c.url, alt: title + (t.of > 1 ? ', ' + t.n + ' of ' + t.of : ''), width: String(c.w), height: String(c.h) },
    });
    img.addEventListener('click', () => {
      const actual = img.classList.toggle('actual');
      img.title = actual ? 'Click to fit' : 'Click for actual size';
    });
    return [head, el('div', { cls: 'pic-box' }, [img])];
  }

  // The docs pane. Its head and body are rebuilt only when the step or its data changes; the
  // strips (an alert, the stuck banner: the phone's banners are out of sight under it) follow
  // every render.
  function renderDocs() {
    const pane = byId('docs');
    const open = docView.isOpen();
    pane.hidden = !open;
    document.body.classList.toggle('doc-open', open);
    const t = docView.top();
    byId('docs-btn').setAttribute('aria-expanded', String(!!(t && t.kind === 'list')));
    if (!open) {
      if (docView.shown !== null) {
        clear(pane);
        docView.shown = null;
      }
      return;
    }
    let strips = pane.querySelector(':scope > .docs-strips');
    let head = pane.querySelector(':scope > .docs-headbox');
    let body = pane.querySelector(':scope > .docs-body');
    if (!strips || !head || !body) {
      clear(pane);
      head = el('div', { cls: 'docs-headbox' });
      strips = el('div', { cls: 'docs-strips phone-only' });
      body = el('div', { cls: 'docs-body' });
      pane.appendChild(head);
      pane.appendChild(strips);
      pane.appendChild(body);
      docView.shown = null;
    }
    clear(strips);
    const stuck = (app.state && app.state.stuck) || [];
    if (stuck.length) {
      strips.appendChild(
        el('div', {
          cls: 'banner docs-banner',
          text: AGENT + ' has not picked up: ' + stuck.map((e) => (e.itemId || 'general') + ' ' + e.type).join(', ') + '.',
        })
      );
    }
    const strip = alertStrip(null);
    if (strip) strips.appendChild(strip);
    strips.hidden = !strips.firstChild;
    docView.need(t);
    const pic = t.kind === 'picture' ? pictures.want(t.name) : null;
    const c = pic ? null : docView.cache[docView.key(t)];
    if (c && c.failed) docView.retry(docView.key(t));
    // What expired since the data came is part of what is shown (render runs every 30 s).
    const gone = pic
      ? Number(pictures.expiredAt(t.at))
      : c && c.status === 200
        ? t.kind === 'list'
          ? (c.body.docs || []).filter(docExpired).length
          : Number(docExpired(c.body))
        : 0;
    const key = docView.key(t) + '|' + gone + '|' + (pic ? pictures.shown(pic) : c ? c.status + ':' + (c.sig || (c.failed ? 'failed' : 'busy')) : '');
    if (key === docView.shown) return;
    const same = docView.shown && docView.shown.split('|')[0] === docView.key(t);
    const keep = same ? body.scrollTop : 0;
    const focused = head.contains(document.activeElement);
    docView.shown = key;
    const parts = pic ? pictureView(t, pic, !!gone) : t.kind === 'list' ? docsListView(c) : docOneView(t.name, c);
    clear(head);
    clear(body);
    head.appendChild(parts[0]);
    for (const p of parts.slice(1)) body.appendChild(p);
    body.scrollTop = keep;
    if (focused) {
      const h = head.querySelector('.docs-title');
      if (h) h.focus({ preventScroll: true });
    }
  }

  // ---------------------------------------------------------------------------------------
  // render

  function render() {
    syncOpening();
    markShown();
    renderHeader();
    renderUnread();
    renderDegraded();
    renderUnknowns();
    renderNotice();
    renderFlash();
    renderBanner();
    renderAlert();
    renderFocus();
    renderPanes();
    renderFilters();
    renderAdd();
    renderList();
    renderCard();
    renderDeferred();
    renderWaiting();
    renderClosed();
    renderGeneral();
    renderDocs();
    renderNarrow();
    renderGate();
    byId('pair-phone-btn').hidden = !phone.available();
    if (!phone.available() && !byId('pair-phone').hidden) phone.close();
    fitToViewport();
    voice.sync();
    sendPresence();
  }

  // The narrow layout's state, as classes on the body (app.css does the rest): the card
  // screen, the Add field opened by +, and the status sheet opened by the face.
  function renderNarrow() {
    const b = document.body.classList;
    b.toggle('m-card', app.mobile === 'card');
    b.toggle('m-adding', app.adding);
    b.toggle('m-sheet', app.sheet);
    byId('face-btn').setAttribute('aria-expanded', String(app.sheet));
    byId('add-fab').setAttribute('aria-expanded', String(app.adding));
  }

  // A full-screen message when this device cannot be served: refused (403: a token of the
  // other kind, or not the user's tailnet login), or not paired on the phone (or a narrow
  // window). A wide Mac window says "not paired" in its notice line instead.
  function renderGate() {
    let title = null;
    let words = '';
    if (app.conn === 'forbidden') {
      const login = /tailnet/.test(app.forbidden || '');
      title = login ? 'Not this account' : 'Not paired for this address';
      words = login
        ? APP_NAME + " opens only for its owner's Tailscale login. Switch Tailscale to the account the Mac is on, then reload."
        : onPhoneHost()
          ? 'This browser holds a pairing made for the Mac. Pair from the Mac: Pair phone.'
          : "This browser holds a phone's pairing. Run mc open in a terminal on this Mac.";
    } else if (app.conn === 'unpaired' && (onPhoneHost() || narrow())) {
      title = 'Not paired';
      words =
        app.notice ||
        (onPhoneHost() ? 'Pair from the Mac: Pair phone, then scan the code with this phone.' : 'Run mc open in a terminal on this Mac.');
    }
    byId('gate').hidden = !title;
    document.body.classList.toggle('gated', !!title);
    byId('gate-title').textContent = title || '';
    byId('gate-text').textContent = words;
  }

  // The list and the right-hand pane (the card, or General) fill the window below what is
  // above them, so the page never grows with the queue or a conversation: each scrolls on its
  // own. Never less than the card needs (head and title, a little of the details, 160px of
  // thread, the reply box and the buttons): on a short window the page then scrolls a little.
  // A narrow window: the list flows, and the card is a screen of its own (narrowView).
  function fitToViewport() {
    const layout = document.querySelector('.layout');
    const isNarrow = narrow();
    const pane = app.screen === 'chat' ? byId('general') : byId('card');
    const cs = getComputedStyle(pane);
    const frame =
      parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom) + parseFloat(cs.borderTopWidth) + parseFloat(cs.borderBottomWidth);
    const part = (sel) => {
      const n = pane.querySelector(':scope > ' + sel);
      return n ? n.offsetHeight : 0;
    };
    const least = Math.ceil(
      frame + part('.card-top') + part('.general-head') + (app.screen === 'chat' ? 0 : 48) + 160 + part('.card-composer') + part('.card-foot')
    );
    if (isNarrow) {
      // Two screens: the card fills the visible viewport (app.css, from --vv-h).
      layout.style.height = '';
      for (const p of [byId('card'), byId('general')]) p.style.maxHeight = '';
    } else {
      const top = layout.getBoundingClientRect().top + window.scrollY;
      const pad = parseFloat(getComputedStyle(document.querySelector('.page')).paddingBottom) || 0;
      layout.style.height = Math.max(320, least, Math.floor(window.innerHeight - top - pad)) + 'px';
      for (const p of [byId('card'), byId('general')]) p.style.maxHeight = '';
    }
    // The card's head and details together take at most 45% of it (app.css .card-main): the
    // details' cap is that less the head. Measured once the card has its height.
    const cardEl = byId('card');
    const top = cardEl.querySelector(':scope > .card-top');
    if (cardEl.clientHeight) cardEl.style.setProperty('--card-h', cardEl.clientHeight + 'px');
    cardEl.style.setProperty('--card-top-h', (top ? top.offsetHeight : 0) + 'px');
    for (const key of Object.keys(panes)) {
      const p = panes[key];
      if (p.stick && p.wrap.isConnected) p.scroll.scrollTop = p.scroll.scrollHeight;
    }
  }

  // The right-hand pane: the card on Next, the General thread in its place on General.
  function renderPanes() {
    const general = app.screen === 'chat';
    byId('card').hidden = general;
    byId('general').hidden = !general;
    const row = byId('general-row');
    row.classList.toggle('current', general);
    row.setAttribute('aria-pressed', String(general));
  }

  function setPart(node, text, tone) {
    node.querySelector('.label').textContent = text;
    node.dataset.tone = tone;
  }

  // The four parts of the connection, each ok, warn or bad, with its words.
  function statusParts() {
    const s = app.state;
    const g = s && s.agent;
    const gState = g && g.state ? g.state : 'unknown';
    const c = s && s.channel;
    const adapter = c ? (c.adapter ? 'connected' : 'not connected') : 'unknown';
    const chan = c && c.state ? c.state : 'unknown';
    const conn = { connecting: 'connecting', live: 'live', reconnecting: 'reconnecting…', unpaired: 'not paired', forbidden: 'refused' }[app.conn];
    return {
      agent: {
        text: AGENT + ': ' + gState,
        tone: gState === 'working' || gState === 'idle' ? 'ok' : gState === 'down' ? 'bad' : 'warn',
        problem: AGENT + ' ' + gState,
      },
      adapter: {
        text: 'Adapter: ' + adapter,
        tone: adapter === 'connected' ? 'ok' : adapter === 'not connected' ? 'bad' : 'warn',
        problem: 'adapter ' + adapter,
      },
      channel: {
        text: 'App channel: ' + chan + (chan === 'off' ? ' — start ' + AGENT + '\'s session' : ''),
        tone: chan === 'working' ? 'ok' : chan === 'off' ? 'bad' : 'warn',
        problem: 'app channel ' + chan,
      },
      conn: {
        text: 'Page: ' + conn,
        tone: app.conn === 'live' ? 'ok' : locked() ? 'bad' : 'warn',
        problem: 'page ' + conn,
      },
    };
  }

  // The bar: the counts, and one status element in place of four pills. All well: "<agent>
  // working · all connected". Otherwise its ring goes amber or red and it names what is wrong;
  // hover or focus shows all four.
  function renderHeader() {
    const s = app.state;
    if (s) {
      const h = s.header;
      byId('counts').textContent =
        h.open + ' open · ' + h.urgent + ' urgent · ' + h.questions +
        (h.questions === 1 ? ' question' : ' questions');
    }
    const parts = statusParts();
    for (const k of Object.keys(parts)) setPart(byId(k), parts[k].text, parts[k].tone);
    const bad = Object.values(parts).filter((p) => p.tone !== 'ok');
    const tone = bad.some((p) => p.tone === 'bad') ? 'bad' : bad.length ? 'warn' : 'ok';
    let text;
    if (!bad.length) {
      const g = s.agent.state;
      text = AGENT + ' ' + g + ' · all connected';
    } else {
      const words = bad.map((p) => p.problem);
      text = words[0].charAt(0).toUpperCase() + words[0].slice(1) + (words.length > 1 ? ' · ' + words.slice(1).join(' · ') : '');
    }
    const st = byId('status');
    st.dataset.tone = tone;
    byId('status-text').textContent = text;
    st.setAttribute('aria-label', 'Status: ' + text);
    byId('brand-face').dataset.tone = tone;
  }

  // The hub found the store damaged: it refuses every change until it is repaired.
  function renderDegraded() {
    const d = byId('degraded');
    const why = app.state && app.state.degraded;
    d.hidden = !why;
    d.textContent = why
      ? 'The store failed its integrity check, so nothing can be saved: ' + why + ' Run mc check in a terminal.'
      : '';
  }

  // Every outcome the agent could not check, wherever its item is, with a link to each.
  function renderUnknowns() {
    const box = byId('unknowns');
    clear(box);
    const list = (app.state && app.state.unknown) || [];
    box.hidden = list.length === 0;
    if (!list.length) return;
    box.appendChild(
      el('span', { cls: 'unknowns-count', text: list.length + (list.length === 1 ? ' outcome unknown:' : ' outcomes unknown:') })
    );
    for (const u of list) {
      const general = !u.itemId;
      box.appendChild(
        el('button', {
          cls: 'btn link',
          text: general ? 'General' : u.itemId,
          title: u.note || 'Outcome unknown',
          attrs: { type: 'button', 'data-unknown': u.itemId || 'general' },
          on: { click: () => (general ? openChat() : openThread(u.itemId)) },
        })
      );
    }
  }

  function openChat() {
    app.opened++;
    app.screen = 'chat';
    narrowView.open();
    render();
    threads.refresh();
  }

  function renderNotice() {
    const n = byId('notice');
    let text = app.notice;
    if (app.conn === 'unpaired') text = 'Not paired — run mc open in a terminal on this Mac.';
    n.hidden = !text;
    n.textContent = text || '';
  }

  // An action's progress: saved → delivered → started → its outcome.
  function eventProgress(id) {
    const evs = (app.state && app.state.events) || [];
    const ev = evs.find((e) => e.id === id);
    if (!ev) return 'saved';
    if (ev.status === 'closed') return ev.outcome ? ev.outcome.kind : 'closed';
    if (ev.stuck) return ev.status + ', stuck';
    return { new: 'saved', delivered: 'delivered', started: 'started' }[ev.status] || ev.status;
  }

  function flashText(fl) {
    const t = fl.eventId ? fl.text + ' · ' + eventProgress(fl.eventId) : fl.text;
    return fl.missed ? t + ' · your next action was not taken, try again' : t;
  }

  // An action asked for while the last one is still saving (slice 12): it is not taken, and
  // the note says so, once per save. The save's own note, when it ends, says it again
  // (flashText, missed).
  function busyNote() {
    if (app.busyNoted) return;
    app.busyNoted = true;
    app.flash = { text: 'Still saving the last action. Try again.', tone: 'warn' };
    render();
  }

  function renderFlash() {
    const f = byId('flash');
    const fl = app.flash;
    f.hidden = !fl;
    f.textContent = fl ? flashText(fl) : '';
    f.dataset.tone = fl ? fl.tone : '';
    byId('flash-undo').hidden = !undo.offered(fl);
  }

  // Puts the flash line in `box` and, the first time each flash shows, scrolls it into view
  // inside the card (a short viewport can have it scrolled away), without moving the focus.
  function showSaid(box, line) {
    box.hidden = !line;
    if (!line) return;
    box.appendChild(line);
    if (app.flash !== app.saidShown && box.getClientRects().length) {
      app.saidShown = app.flash;
      line.scrollIntoView({ block: 'nearest' });
    }
  }

  // The flash line on the card and General screens (narrow layout, where #flash is out of
  // sight): only what needs the user, "Not saved" and "unknown, retrying".
  function flashStrip() {
    const fl = app.flash;
    if (!fl || fl.tone === 'ok') return null;
    return el('div', { cls: 'card-flash flash phone-only', text: flashText(fl), attrs: { role: 'status', 'data-tone': fl.tone } });
  }

  // Events sent three times and never started, named by item id.
  // The interruption banner: each alerted item, with a button that opens it.
  function renderAlert() {
    const box = byId('alert');
    clear(box);
    const items = app.alerts.map(findItem).filter((x) => x);
    const on = focusMode.on();
    const notice = on && app.focusNotice === on.id ? on : null;
    box.hidden = items.length === 0 && !notice;
    if (notice) {
      box.appendChild(
        el('div', { cls: 'alert-line focus-notice' }, [
          el('span', { cls: 'alert-label', text: 'Focus started:' }),
          el('span', { cls: 'alert-title', text: notice.items.length ? plural(notice.items.length, 'item', 'items') : 'no items' }),
          el('button', {
            cls: 'btn primary',
            text: 'End',
            attrs: { type: 'button', 'data-focus-end': notice.id },
            on: { click: () => focusMode.end(notice) },
          }),
          el('button', {
            cls: 'btn',
            text: 'Dismiss',
            attrs: { type: 'button', 'data-focus-dismiss': notice.id },
            on: {
              click: () => {
                app.focusNotice = null;
                render();
              },
            },
          }),
        ])
      );
    }
    for (const it of items) {
      box.appendChild(
        el('div', { cls: 'alert-line' }, [
          el('span', { cls: 'alert-label', text: 'Marked now:' }),
          el('span', { cls: 'row-id', text: it.id }),
          el('span', { cls: 'alert-title', text: it.title }),
          el('button', {
            cls: 'btn primary',
            text: 'Open',
            attrs: { type: 'button', 'data-alert-open': it.id },
            on: { click: () => alerts.open(it.id) },
          }),
          el('button', {
            cls: 'btn',
            text: 'Dismiss',
            attrs: { type: 'button' },
            on: { click: () => alerts.dismiss(it.id) },
          }),
        ])
      );
    }
  }

  // The focus strip above the list: the block on, with End; or, once per block per device,
  // what came in while it was on, with Show and Dismiss.
  function renderFocus() {
    const box = byId('focus-strip');
    clear(box);
    const b = focusMode.block();
    const on = focusMode.on();
    const ended = b && !on && app.focusEnded === b.id && b.quiet ? b : null;
    box.hidden = !on && !ended;
    if (on) {
      const n = on.items.length;
      const words = 'Focus until ' + clockTime(on.end) + ' · ' + (n ? focusMode.left(on) + ' of ' + n + ' left' : 'no items');
      box.appendChild(el('span', { cls: 'focus-text', text: words }));
      box.appendChild(
        el('button', {
          cls: 'btn',
          text: 'End',
          attrs: { type: 'button', 'data-focus-end': on.id },
          on: { click: () => focusMode.end(on) },
        })
      );
    } else if (ended) {
      const q = ended.quiet;
      const words = q.items || q.messages ? plural(q.items, 'new item', 'new items') + ', ' + plural(q.messages, 'message', 'messages') : 'nothing new';
      box.appendChild(el('span', { cls: 'focus-text', text: 'While you focused: ' + words }));
      box.appendChild(
        el('button', { cls: 'btn', text: 'Show', attrs: { type: 'button', 'data-focus-show': ended.id }, on: { click: focusMode.show } })
      );
      box.appendChild(
        el('button', { cls: 'btn', text: 'Dismiss', attrs: { type: 'button', 'data-focus-dismiss': ended.id }, on: { click: focusMode.dismiss } })
      );
    }
  }

  function renderBanner() {
    const b = byId('banner');
    const stuck = (app.state && app.state.stuck) || [];
    b.hidden = stuck.length === 0;
    if (!stuck.length) {
      b.textContent = '';
      return;
    }
    const names = stuck.map((e) => (e.itemId || 'general') + ' ' + e.type);
    b.textContent =
      AGENT + ' has not picked up: ' + names.join(', ') + '. They will be sent again when the channel reconnects.';
  }

  function renderFilters() {
    for (const b of byId('sorts').querySelectorAll('button')) b.setAttribute('aria-pressed', String(app.sort === b.dataset.sort));
    const q = app.state ? app.state.queue : [];
    for (const b of byId('filters').querySelectorAll('button')) {
      const f = b.dataset.filter;
      b.setAttribute('aria-pressed', String(app.filter === f));
      // Focus: only while a block is on, with the number of its items in Doing and Up next.
      if (f === 'focus') {
        const on = focusMode.on();
        b.hidden = !on;
        b.textContent = on ? 'Focus ' + focusMode.left(on) : 'Focus';
        continue;
      }
      // Unread: the number of threads with unseen messages from the agent, shown above 0 only.
      if (f === 'unread') {
        const c = b.querySelector('.chip-count');
        const u = unreadThreads().length;
        c.textContent = u ? String(u) : '';
        c.hidden = !u;
        continue;
      }
      const n = f === 'all' ? q.length : q.filter((it) => it.kind === f).length;
      const name = f === 'all' ? 'All' : KIND[f].filter;
      b.textContent = name + ' ' + n;
    }
  }

  function renderAdd() {
    const input = byId('add-title');
    const off = !app.state || locked();
    if (off) input.setAttribute('disabled', '');
    else input.removeAttribute('disabled');
  }

  function urgencyMark(it) {
    return el('span', {
      cls: 'urg urg-' + it.urgency.level,
      title: it.urgency.level + (levelNote(it) ? ': ' + levelNote(it) : ''),
    });
  }

  // List rows lead with the title. The kind is the colour of the row's left stripe (the kind
  // filters above the list lead with a dot in the same colour), and is said in words in the row's label and tooltip, so it
  // never rests on colour alone. The id stays, small, for matching Telegram messages.
  function kindClass(kind) {
    return kind ? ' kind-bar kind-bar-' + kind : '';
  }

  // A row's accessible name: the kind, the title, the id, and what its tags say.
  function rowLabel(kind, title, id, tags) {
    const words = [(kind ? KIND[kind].long + ': ' : '') + (title || ''), id];
    for (const t of tags) if (t) words.push(t.textContent);
    return words.join(', ');
  }

  function rowTip(kind, title) {
    return (kind ? KIND[kind].long + ': ' : '') + (title || '');
  }

  function openCard(id, focus) {
    docView.dismiss();
    app.opened++;
    // Under Unread the card opened keeps its row while it is read; the one before lets go.
    app.unreadHold = id;
    app.screen = 'next';
    narrowView.open();
    app.fresh = app.fresh.filter((x) => x !== id);
    app.selectedId = focus ? app.selectedId : id;
    app.focus = focus ? { id: id, reason: null } : null;
    app.laterFor = null;
    render();
    landFocus(true);
  }

  function row(it, cur, place) {
    const tags = [
      it.state === 'doing' ? el('span', { cls: 'tag tag-doing', text: 'doing' }) : null,
      blockerOf(it) ? el('span', { cls: 'tag tag-blocked', text: 'blocked' }) : null,
      it.attention === 'outcome-unknown' ? el('span', { cls: 'tag tag-unknown', text: 'outcome unknown' }) : null,
      it.attention === 'needs-terminal' ? el('span', { cls: 'tag tag-blocked', text: 'terminal OK' }) : null,
      app.fresh.includes(it.id) ? el('span', { cls: 'tag tag-new', text: 'new' }) : null,
    ];
    const btn = el(
      'button',
      {
        cls:
          'row' + kindClass(it.kind) + ' urg-row-' + it.urgency.level + (cur && cur.id === it.id ? ' current' : '') + (it.state === 'doing' ? ' is-doing' : ''),
        attrs: {
          type: 'button',
          'aria-label': rowLabel(it.kind, it.title, it.id, tags) + (it.urgency.level === 'whenever' ? '' : ', ' + it.urgency.level) + recentWords(it) + unreadWords(it.id),
          title: rowTip(it.kind, it.title),
        },
        on: {
          click: () => {
            if (!drag.swallow) openCard(it.id, false);
          },
        },
      },
      [
        // Doing rows have no place in Up next.
        el('span', { cls: 'rank', text: it.state === 'doing' ? '' : place }),
        el('span', { cls: 'row-main' }, [
          el('span', { cls: 'row-title', text: it.title }),
          el('span', { cls: 'row-meta' }, [el('span', { cls: 'row-id', text: it.id })].concat(tags, [recentSpan(it)])),
        ]),
        unreadBadge(it.id),
        urgencyMark(it),
      ]
    );
    const li = el('li', null, [btn]);
    if (canMove(it) && it.state !== 'doing' && !recentView()) {
      li.dataset.rank = String(it.rank);
      li.dataset.level = it.urgency.level;
      li.dataset.item = it.id;
      li.classList.add('movable');
      btn.addEventListener('pointerdown', (e) => drag.start(e, it, li));
      // On the row itself, so they still arrive if a redraw takes the row away mid-hold.
      btn.addEventListener('touchstart', (e) => drag.touchStart(e, it, li), { passive: true });
      btn.addEventListener('touchmove', drag.touchMove, { passive: false });
      btn.addEventListener('touchend', (e) => drag.touchEnd(e, false), { passive: false });
      btn.addEventListener('touchcancel', (e) => drag.touchEnd(e, true));
      // No system long-press menu on a row.
      btn.addEventListener('contextmenu', (e) => {
        if (drag.on && drag.on.touch) e.preventDefault();
      });
    }
    return li;
  }

  function levelHead(level) {
    const li = el('li', { cls: 'level-head level-head-' + level }, [el('span', { text: LEVEL_NAME[level] || level })]);
    li.dataset.head = level;
    return li;
  }

  function renderList() {
    // A row held by the pointer stays where it is; the drop redraws.
    if (drag.on && drag.on.live) return;
    const items = visible();
    // On General no item row is the current one: the General row is.
    const cur = app.screen === 'next' ? current() : null;
    const doing = byId('doing');
    const upnext = byId('upnext');
    clear(doing);
    clear(upnext);
    // The place shown is the row's place in the whole Up next list (no filter, no search),
    // not the stored rank: Later and Doing items hold ranks in the queue order too. Under a
    // filter a row keeps its number, so the numbers may skip; they run on across headers.
    const places = new Map();
    for (const it of app.state ? app.state.queue : []) {
      if (it.state !== 'doing') places.set(it.id, places.size + 1);
    }
    if (recentView()) {
      // One flat list, newest first: each row as its own section draws it, no headers.
      const flat = recentRows();
      for (const r of flat) {
        const it = r.it;
        if (r.sec === 'queue') upnext.appendChild(row(it, cur, places.get(it.id)));
        else if (r.sec === 'later') upnext.appendChild(laterLi(it));
        else if (r.sec === 'waiting') upnext.appendChild(waitingLi(it));
        else upnext.appendChild(closedLi(it));
      }
      // No Add and no "+N new" here (both under Priority); the title shows only while ⌘N's
      // Add is open.
      byId('upnext-title').hidden = !app.adding;
      byId('fresh').hidden = true;
      byId('empty').hidden = !app.state || flat.length > 0 || !!app.query;
      return;
    }
    // A header above each level's rows (slice 7); a level with no rows shown has none.
    let group = null;
    for (const it of items) {
      if (it.state === 'doing') {
        doing.appendChild(row(it, cur, places.get(it.id)));
        continue;
      }
      if (it.urgency.level !== group) {
        group = it.urgency.level;
        upnext.appendChild(levelHead(group));
      }
      upnext.appendChild(row(it, cur, places.get(it.id)));
    }
    // The title stays while Add is open or there is nothing to search: it holds the +.
    byId('upnext-title').hidden = upnext.childElementCount === 0 && !!app.query && !app.adding;
    const fresh = byId('fresh');
    fresh.hidden = app.fresh.length === 0;
    fresh.textContent = '+' + app.fresh.length + ' new';
    byId('empty').hidden = !app.state || items.length > 0 || !!app.query;
  }

  // The open item whose `blocks` names this one, if any.
  function blockerOf(it) {
    const q = (app.state && app.state.queue) || [];
    return q.find((x) => x.blocks === it.id) || null;
  }

  // Opens the blocking item. It is in the queue, but the filter may hide it: then the filter
  // goes to All, so the card opens with its place in the list.
  function openBlocker(id) {
    if (!visible().some((x) => x.id === id)) app.filter = 'all';
    app.screen = 'next';
    openCard(id, false);
  }

  // Blocked, outcome unknown, or waiting on a terminal OK: said on the card, never silent.
  function attentionLines(it) {
    const out = [];
    const b = blockerOf(it);
    if (b) {
      out.push(
        el('p', { cls: 'blocked' }, [
          el('span', { text: b.terminal ? 'Waiting on your terminal OK' : 'Blocked by ' + b.id }),
          el('button', {
            cls: 'btn link',
            text: 'Open ' + b.id,
            attrs: { type: 'button', 'data-open-blocker': b.id },
            on: { click: () => openBlocker(b.id) },
          }),
        ])
      );
    }
    if (it.attention === 'needs-terminal' && !(b && b.terminal)) {
      out.push(el('p', { cls: 'blocked', text: 'Waiting on your terminal OK' + (it.attentionNote ? ': ' + it.attentionNote : '') }));
    }
    if (it.attention === 'outcome-unknown') {
      out.push(
        el('p', { cls: 'unknown' }, [
          el('strong', { text: 'Outcome unknown' }),
          it.attentionNote ? el('span', { text: ': ' + it.attentionNote }) : null,
          el('span', { cls: 'muted', text: ' Check with the links below.' }),
        ])
      );
    }
    return out;
  }

  function copyButton(text, what) {
    const b = el('button', { cls: 'btn copy', text: 'Copy', attrs: { type: 'button', 'aria-label': 'Copy ' + what } });
    b.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(text);
        b.textContent = 'Copied';
      } catch (e) {
        b.textContent = 'Copy failed';
      }
      setTimeout(() => {
        b.textContent = 'Copy';
      }, 2000);
    });
    return b;
  }

  // "Needs you in the terminal": the session, the command that opens it, and the sentence.
  function terminalBox(t) {
    return el('div', { cls: 'terminal' }, [
      el('p', { cls: 'terminal-head', text: 'Needs you in the terminal' }),
      el('p', null, [el('span', { cls: 'muted', text: 'Session: ' }), t.session]),
      el('div', { cls: 'terminal-line' }, [el('code', { text: t.command }), copyButton(t.command, 'command')]),
      el('p', { cls: 'muted', text: 'Then type exactly:' }),
      el('div', { cls: 'terminal-line' }, [el('code', { text: t.sentence }), copyButton(t.sentence, 'sentence')]),
    ]);
  }

  // A card's links. A shared doc opens in the viewer; the rest open as outLinkEl says.
  function linkButtons(it) {
    const box = el('div', { cls: 'links' });
    for (const l of it.links || []) {
      const href = safeHref(l.url);
      if (!href) continue;
      const doc = docOfHref(href);
      box.appendChild(doc ? docLinkEl(doc, 'btn link', l.label, l.url) : outLinkEl(href, 'btn link', l.label, l.url));
    }
    return box;
  }

  function checkedLive(it) {
    if (!it.verifiedAt) return el('span', { cls: 'checked stale', text: 'not checked live' });
    const stale = minutesSince(it.verifiedAt) >= 60;
    return el('span', {
      cls: 'checked' + (stale ? ' stale' : ''),
      text: 'checked live ' + agoText(it.verifiedAt),
      title: when(it.verifiedAt),
    });
  }

  // A button for an action. `run` null: shown disabled (a later step wires it).
  // A button's key, shown on it (hidden on the phone layout, which has no keyboard; left out of
  // its accessible name: the title says it).
  function showKey(b, keys) {
    b.appendChild(el('span', { cls: 'kbd', text: keys, attrs: { 'aria-hidden': 'true' } }));
    return b;
  }

  function actionButton(label, name, run, primary, title) {
    const attrs = { type: 'button', 'data-action': name };
    if (title) attrs.title = title;
    if (!run || app.busy) attrs.disabled = '';
    return el('button', {
      cls: 'btn' + (primary ? ' primary' : ''),
      text: label,
      attrs: attrs,
      on: run ? { click: run } : null,
    });
  }

  function quiet(b) {
    b.classList.add('quiet');
    return b;
  }

  // The actions a card offers, by kind and state (TDD section 8), and while a focus block is
  // on, at the end, Add to focus or Remove from focus (not on a closed item).
  function cardActions(it) {
    const list = stateActions(it);
    const on = focusMode.on();
    if (!on || CLOSED.includes(it.state)) return list;
    const inBlock = on.items.includes(it.id);
    return list.concat([
      quiet(
        inBlock
          ? actionButton('Remove from focus', 'focus-drop', () => focusMode.drop(it, on))
          : actionButton('Add to focus', 'focus-add', () => focusMode.add(it, on))
      ),
    ]);
  }

  function stateActions(it) {
    const go = (type, payload) => () => act(type, it, payload);
    if (it.state === 'deferred') {
      return [actionButton('Put back', 'putback', go('putback'), true)];
    }
    // Waiting (on someone else): Reply is in the box above. Done closes it; Bring to queue
    // puts it first in Up next; Not mine drops it. Each reaches the agent as an event.
    if (it.state === 'waiting') {
      return [
        showKey(actionButton('Done', 'done', () => act('done', it, undefined, { refocus: !narrow() }), true, 'Done (⌘↩)'), '⌘↩'),
        actionButton('Bring to queue', 'bring', go('bring')),
        el('span', { cls: 'spacer' }),
        quiet(actionButton('Not mine', 'drop', go('drop'))),
      ];
    }
    // A closed item can be reopened: back to open, first in the queue. Not primary, no key.
    if (CLOSED.includes(it.state)) return [actionButton('Reopen', 'reopen', go('reopen'))];
    const left = [];
    if (it.kind === 'question') {
      // Reply and Decide are in the reply box above.
      if (it.state === 'doing') left.push(actionButton('Put back', 'putback', go('putback')));
    } else {
      if (it.state === 'doing') left.push(actionButton('Put back', 'putback', go('putback')));
      else if (it.kind === 'do') left.push(actionButton('Start', 'start', go('start')));
      // The cursor goes back to the box, but not on a narrow window: focus there would bring
      // up the phone's keyboard unasked.
      left.push(showKey(actionButton('Done', 'done', () => act('done', it, undefined, { refocus: !narrow() }), true, 'Done (⌘↩)'), '⌘↩'));
    }
    const toggleLater = () => {
      app.laterFor = app.laterFor === it.id ? null : it.id;
      render();
    };
    return left.concat([
      el('span', { cls: 'spacer' }),
      quiet(actionButton('Later', 'later', toggleLater)),
      quiet(actionButton('Not mine', 'drop', go('drop'))),
    ]);
  }

  function laterChoices(it) {
    return el(
      'div',
      { cls: 'later-choices' },
      [el('span', { cls: 'muted', text: 'Back in the queue:' })].concat(
        LATER_CHOICES.map((c) =>
          actionButton(c.label, 'later', () => act('later', it, { until: c.at().toISOString() }))
        )
      )
    );
  }

  const cardBody = {
    question(it) {
      const parts = [el('p', { cls: 'ask', text: it.ask })];
      if (it.recommendation) {
        parts.push(el('p', { cls: 'rec' }, [el('span', { cls: 'rec-label', text: AGENT + ': ' }), it.recommendation]));
      }
      if (it.unlocks) parts.push(el('p', { cls: 'muted', text: 'Unlocks: ' + it.unlocks }));
      if (it.options && it.options.length) {
        const opts = el('div', { cls: 'options' });
        const open = it.state === 'open' || it.state === 'doing';
        for (const o of it.options) {
          // A quick answer decides with the option; its label is never sent.
          opts.appendChild(
            actionButton(o.label, 'option', open ? () => act('decide', it, { optionId: o.id }) : null)
          );
        }
        parts.push(opts);
      }
      return parts;
    },
    review() {
      return [];
    },
    do() {
      return [];
    },
  };

  // The card: its content and thread (redrawn), the reply box (kept), and the actions (redrawn).
  function renderCard() {
    const card = byId('card');
    // The card never scrolls as a whole: its head and title stay put, the details below them
    // scroll only when they alone outgrow the space, and the thread pane takes the rest.
    let top = card.querySelector(':scope > .card-top');
    let main = card.querySelector(':scope > .card-main');
    let thread = card.querySelector(':scope > .card-thread');
    let said = card.querySelector(':scope > .card-said');
    let slot = card.querySelector(':scope > .card-composer');
    let foot = card.querySelector(':scope > .card-foot');
    if (!top || !main || !thread || !said || !slot || !foot) {
      clear(card);
      top = el('div', { cls: 'card-top' });
      main = el('div', { cls: 'card-main', attrs: { id: 'card-main' } });
      thread = el('div', { cls: 'card-thread' });
      said = el('div', { cls: 'card-said phone-only' });
      slot = el('div', { cls: 'card-composer' });
      foot = el('div', { cls: 'card-foot' });
      card.appendChild(top);
      card.appendChild(main);
      card.appendChild(thread);
      card.appendChild(said);
      card.appendChild(slot);
      card.appendChild(foot);
    }
    // The chevron is rebuilt with the head: a redraw (a new state) keeps it focused.
    const active = document.activeElement;
    const foldFocused = !!active && !!active.classList && active.classList.contains('card-fold') && card.contains(active);
    // The details are rebuilt below: a redraw of the same item keeps where they were scrolled
    // (left to the browser, the rebuild lost it: it clamps or anchors to new content).
    const was = card.dataset.item;
    const keepMain = main.scrollTop;
    clear(top);
    clear(main);
    clear(said);
    clear(foot);
    const it = current();
    if (!it) {
      clear(thread);
      clear(slot);
      card.dataset.item = '';
      top.appendChild(el('div', { cls: 'card-head phone-only' }, [backButton()]));
      top.appendChild(el('p', { cls: 'empty', text: app.state ? 'Nothing to show.' : 'Loading…' }));
      clear(said);
      showSaid(said, flashStrip());
      return;
    }
    if (card.dataset.item !== it.id) {
      card.dataset.item = it.id;
      threads.load(it.id);
    }
    // The card on screen stays put: an item ranked above it later does not replace it.
    if (!app.focus && !app.selectedId) app.selectedId = it.id;
    const level = it.urgency.level;
    if (app.menuFor && app.menuFor !== it.id) app.menuFor = null;
    if (app.levelFor && (app.levelFor !== it.id || !canMove(it) || app.focus)) app.levelFor = null;
    top.appendChild(
      el('div', { cls: 'card-head' }, [
        backButton(),
        it.addedBy === 'chief-of-staff'
          ? el('img', {
              cls: 'asked-by',
              title: 'From ' + AGENT,
              attrs: { src: '/img/avatar', width: '28', height: '28', alt: 'From ' + AGENT },
            })
          : null,
        el('span', { cls: 'kind-badge kind-' + it.kind, text: KIND[it.kind].long }),
        // Waiting, the urgency is not the user's to act on: it counts nowhere, so it is not shown.
        it.state === 'waiting' ? null : urgencyLabel(it),
        it.state !== 'open' ? el('span', { cls: 'tag tag-' + it.state, text: it.state }) : null,
        el('span', { cls: 'card-id', text: it.id }),
        canMove(it) && !recentView() ? menuButton(it) : null,
      ])
    );
    if (app.levelFor === it.id) top.appendChild(levelMenu(it));
    if (app.menuFor === it.id && canMove(it) && !recentView()) top.appendChild(cardMenu(it));
    if (app.focus && app.focus.id === it.id && app.focus.reason) {
      top.appendChild(el('p', { cls: 'refused', text: 'Not saved: ' + app.focus.reason + '. This is the item as it is now.' }));
    }
    if (it.kind === 'question') seenRev(it);
    if (changedSinceSeen(it)) {
      top.appendChild(
        el('p', { cls: 'changed' }, [
          el('span', { text: 'The question changed, review before deciding.' }),
          el('button', {
            cls: 'btn link',
            text: 'I have reviewed it',
            attrs: { type: 'button', 'data-reviewed': it.id },
            on: {
              click: () => {
                app.seen[it.id] = it.contentRev;
                if (stored('rev:' + it.id)) store('rev:' + it.id, String(it.contentRev));
                render();
              },
            },
          }),
        ])
      );
    }
    // The title row: a click on it (or its chevron) folds the details away.
    top.appendChild(
      el(
        'div',
        {
          cls: 'card-title-row',
          on: {
            click: (e) => {
              if (!e.target.closest('.card-fold')) fold.toggle(it);
            },
          },
        },
        [
          el('h2', { cls: 'card-title', text: it.title, title: it.title }),
          el('button', {
            cls: 'card-fold',
            // Built in its final state: set later, the chevron would turn (app.css transition) on every redraw.
            attrs: {
              type: 'button',
              'aria-controls': 'card-main',
              'data-action': 'fold',
              'aria-expanded': String(!fold.folded(it)),
              'aria-label': fold.folded(it) ? 'Show the details' : 'Hide the details',
            },
            on: { click: () => fold.toggle(it) },
          }, [el('span', { cls: 'chev', attrs: { 'aria-hidden': 'true' } })]),
        ]
      )
    );
    const strip = alertStrip(it.id);
    if (strip) top.appendChild(strip);
    // "Not saved" goes just above the reply box, next to the buttons that caused it.
    showSaid(said, flashStrip());
    // A waiting item the agent added without a why (and brought back so) has no why line.
    if (it.why) main.appendChild(el('p', { cls: 'why', text: it.why }));
    if (it.state === 'waiting') {
      main.appendChild(
        el('p', { cls: 'waiting-on' }, [
          el('span', { cls: 'muted', text: 'Waiting on: ' }),
          el('span', { text: it.waitingOn }),
          it.waitingSince ? el('span', { cls: 'muted', text: ' · since ' + when(it.waitingSince) + ' (' + agoText(it.waitingSince) + ')' }) : null,
        ])
      );
      if (it.checkAt) {
        main.appendChild(
          el('p', { cls: 'muted' }, [
            el('span', { text: 'Check: ' + when(it.checkAt) }),
            checkDue(it) ? el('span', { cls: 'tag tag-due', text: 'check due' }) : null,
          ])
        );
      }
    }
    if (it.state === 'decided' && it.decision) {
      main.appendChild(el('p', { cls: 'waiting-on muted', text: 'Waiting on ' + AGENT + ' · decided ' + agoText(it.decision.at) }));
    }
    // The agent's working note, on any item: free text, line breaks kept.
    if (it.note) {
      main.appendChild(el('div', { cls: 'note' }, [el('span', { cls: 'note-label', text: AGENT + "'s note" }), el('p', { cls: 'note-text', text: it.note })]));
    }
    if (it.state === 'deferred' && it.deferUntil) {
      main.appendChild(el('p', { cls: 'muted', text: 'Later: back ' + when(it.deferUntil) }));
    }
    if (it.deadline) main.appendChild(el('p', { cls: 'muted', text: 'Deadline: ' + when(it.deadline) }));
    for (const p of attentionLines(it)) main.appendChild(p);
    main.appendChild(el('div', { cls: 'card-meta' }, [linkButtons(it), checkedLive(it)]));
    if (it.terminal) main.appendChild(terminalBox(it.terminal));
    main.appendChild(el('hr'));
    for (const p of cardBody[it.kind](it)) main.appendChild(p);
    if (it.decision) {
      main.appendChild(decisionLine(it));
    }
    if (it.receipt) main.appendChild(el('p', { cls: 'receipt', text: 'Receipt: ' + it.receipt }));
    mount(thread, pane(it.id));
    mount(slot, composer(it.id));
    const c = composers[it.id];
    clear(c.lead);
    clear(c.tail);
    c.lead.appendChild(c.decide);
    let quietSide = false;
    for (const b of cardActions(it)) {
      if (b.classList.contains('spacer')) quietSide = true;
      else (quietSide ? c.tail : c.lead).appendChild(b);
    }
    if (app.laterFor === it.id) foot.appendChild(laterChoices(it));
    if (it.kind === 'question' && (it.state === 'open' || it.state === 'doing')) {
      foot.appendChild(el('p', { cls: 'hint', text: narrow() ? 'Reply keeps discussing. Decide closes it with your words.' : 'Reply ↩ keeps discussing. Decide ⌘↩ closes it with your words.' }));
    }
    fold.apply(it);
    if (was === it.id && keepMain) main.scrollTop = keepMain;
    if (foldFocused) {
      const b = card.querySelector('.card-fold');
      if (b) b.focus({ preventScroll: true });
    }
  }

  // The card can fold its details (why, links, the question, the recommendation, the options,
  // the receipt) away under the title, so the thread keeps its room (app.css .card.folded), at
  // every width. Folded by default for a closed item, open for
  // one still open (its options stay in reach); the user putting the cursor in the reply box
  // folds it; when the page put the cursor there (focusComposer), the first keystroke or press in
  // the box does (not on the phone); a tap on
  // the title row or the chevron wins for that item for the rest of the page's life.
  const fold = {
    by: {}, // item id -> { folded, manual }
    quiet: false, // the page itself is putting the cursor in the box (focusComposer)
    folded(it) {
      const f = fold.by[it.id];
      return f ? f.folded : CLOSED.includes(it.state);
    },
    toggle(it) {
      fold.by[it.id] = { folded: !fold.folded(it), manual: true };
      fold.apply(it);
    },
    // The reply box took focus (the keyboard is coming up): fold, unless the user chose.
    composerFocus(id) {
      const it = findItem(id);
      const f = fold.by[id];
      if (!it || fold.quiet || (f && f.manual)) return;
      fold.by[id] = { folded: true, manual: false };
      fold.apply(it);
    },
    // On the phone the title follows the fold. Folded, it stays in the head, at most 2 lines
    // (app.css). Open, it is shown whole: the title row (and what follows it in the head) moves
    // into a wrapper at the top of the details, so a long title scrolls with them under the head
    // row and the reply box keeps its place. The rule moves with it, so a short title looks the
    // same both ways. On a wide window it never moves.
    placeTitle(card, down) {
      const top = card.querySelector(':scope > .card-top');
      const main = card.querySelector(':scope > .card-main');
      const lead = main && main.querySelector(':scope > .card-lead');
      if (!top || !main || down === !!lead) return;
      const a = document.activeElement;
      if (down) {
        const row = top.querySelector(':scope > .card-title-row');
        if (!row) return;
        const moving = [];
        for (let n = row; n; n = n.nextSibling) moving.push(n);
        const wrap = el('div', { cls: 'card-lead' });
        for (const n of moving) wrap.appendChild(n);
        main.insertBefore(wrap, main.firstChild);
      } else {
        while (lead.firstChild) top.appendChild(lead.firstChild);
        lead.remove();
      }
      card.classList.toggle('title-down', down);
      // Moving a focused node blurs it: the chevron keeps the focus.
      if (a && a !== document.activeElement && card.contains(a)) a.focus({ preventScroll: true });
    },
    apply(it) {
      const card = byId('card');
      if (card.dataset.item !== it.id) return;
      const folded = fold.folded(it);
      card.classList.toggle('folded', folded);
      fold.placeTitle(card, narrow() && !folded);
      const b = card.querySelector('.card-fold');
      if (b) {
        b.setAttribute('aria-expanded', String(!folded));
        b.setAttribute('aria-label', folded ? 'Show the details' : 'Hide the details');
      }
      fitToViewport();
    },
  };

  // The narrow layout's card header: back to the list.
  function backButton() {
    return el('button', {
      cls: 'back phone-only',
      text: '←',
      attrs: { type: 'button', 'aria-label': 'Back to the list', 'data-action': 'back' },
      on: { click: () => narrowView.back() },
    });
  }

  // The ⋯ menu (narrow layout, where there is no drag): Move up and Move down, the same move
  // as Alt+↑ / Alt+↓.
  function menuButton(it) {
    return el('button', {
      cls: 'menu-btn phone-only',
      text: '⋯',
      attrs: {
        type: 'button',
        'aria-label': 'More',
        'aria-haspopup': 'menu',
        'aria-expanded': String(app.menuFor === it.id),
        'data-action': 'menu',
      },
      on: {
        click: () => {
          app.menuFor = app.menuFor === it.id ? null : it.id;
          render();
        },
      },
    });
  }

  // The card's urgency label: the level and the agent's reason, or "set by you". For an item
  // in Doing or Up next it opens the level menu (slice 7), on the Mac and the phone.
  function urgencyLabel(it) {
    const level = it.urgency.level;
    const note = levelNote(it);
    const text = level.toUpperCase() + (note ? ': ' + note : '');
    const cls = 'urgency urgency-' + level + (it.urgency.setBy === 'user' ? ' set-by-user' : '');
    if (!canMove(it) || app.focus) return el('span', { cls: cls, text: text });
    return el('button', {
      cls: cls + ' level-btn',
      text: text,
      attrs: {
        type: 'button',
        title: 'Set the level',
        'aria-label': 'Level: ' + level + (note ? ', ' + note : '') + '. Set the level',
        'aria-haspopup': 'menu',
        'aria-expanded': String(app.levelFor === it.id),
        'data-action': 'level',
      },
      on: {
        click: () => {
          app.levelFor = app.levelFor === it.id ? null : it.id;
          render();
        },
      },
    });
  }

  // The four levels. Choosing another moves the item to the top of that level's group, marked
  // as set by the user; the agent receives it as a rank event with the level.
  function levelMenu(it) {
    return el(
      'div',
      { cls: 'level-menu', attrs: { role: 'menu', 'aria-label': 'Level' } },
      LEVELS.map((l) =>
        el('button', {
          cls: 'btn level-choice level-choice-' + l + (l === it.urgency.level ? ' on' : ''),
          text: LEVEL_NAME[l],
          attrs: { type: 'button', role: 'menuitemradio', 'aria-checked': String(l === it.urgency.level), 'data-level': l },
          on: {
            click: () => {
              app.levelFor = null;
              render();
              if (l !== it.urgency.level) moveTo(it, { level: l });
            },
          },
        })
      )
    );
  }

  function cardMenu(it) {
    const step = (n) => {
      const run = stepMove(it, n);
      if (!run) return null;
      return () => {
        app.menuFor = null;
        render();
        run();
      };
    };
    return el('div', { cls: 'card-menu phone-only', attrs: { role: 'menu' } }, [
      actionButton('Move up', 'move-up', step(-1)),
      actionButton('Move down', 'move-down', step(1)),
    ]);
  }

  // The interruption, as a slim strip under the card's header (narrow layout; the banner above
  // the list is out of sight there): the newest alert, and how many there are. The card on
  // screen stays: Open is the user's choice.
  function alertStrip(curId) {
    const items = app.alerts.map(findItem).filter((x) => x && x.id !== curId);
    if (!items.length) return null;
    const it = items[items.length - 1];
    return el('div', { cls: 'card-alert phone-only', attrs: { role: 'status' } }, [
      el('span', { cls: 'alert-label', text: items.length > 1 ? items.length + ' marked now:' : 'Marked now:' }),
      el('span', { cls: 'row-id', text: it.id }),
      el('span', { cls: 'alert-title', text: it.title }),
      el('button', {
        cls: 'btn link',
        text: 'Open',
        attrs: { type: 'button', 'data-strip-open': it.id },
        on: { click: () => alerts.open(it.id) },
      }),
    ]);
  }

  // Later and Recently closed use the same row as Up next, muted (app.css .row.quiet): the
  // lead slot is a hollow ring (Later) or a check or dash (Closed), and the time ends the
  // meta line. They open the card in focus; dragging stays Up next only.
  function quietRow(it, opts) {
    // On General no item row is the current one: the General row is (as in renderList).
    const cur = app.screen === 'next' ? current() : null;
    return el(
      'button',
      {
        cls: 'row quiet ' + opts.cls + kindClass(it.kind) + (cur && cur.id === it.id ? ' current' : ''),
        attrs: Object.assign(
          { type: 'button', 'aria-label': opts.label + recentWords(it) + unreadWords(it.id), title: rowTip(it.kind, it.title) },
          opts.attrs || {}
        ),
        on: { click: () => openCard(it.id, true) },
      },
      [
        el('span', { cls: 'rank' }, [opts.lead]),
        el('span', { cls: 'row-main' }, [
          el('span', { cls: 'row-title', text: it.title }),
          el(
            'span',
            { cls: 'row-meta' },
            [el('span', { cls: 'row-id', text: it.id })].concat(opts.tags, [
              opts.when ? el('span', { cls: 'line-when', text: opts.when }) : null,
              recentSpan(it),
            ])
          ),
        ]),
        unreadBadge(it.id),
      ]
    );
  }

  function renderDeferred() {
    const ul = byId('deferred');
    clear(ul);
    const items = app.state ? app.state.deferred.filter(inSection) : [];
    // Searching, or under Unread, a section with no match hides, title and all.
    const off = (!!app.query || app.filter === 'unread' || app.filter === 'focus') && !items.length;
    ul.hidden = off;
    byId('later-title').hidden = off;
    if (recentView()) {
      ul.hidden = true;
      byId('later-title').hidden = true;
      return;
    }
    if (!items.length) ul.appendChild(el('li', { cls: 'muted', text: 'Nothing deferred.' }));
    for (const it of items) ul.appendChild(laterLi(it));
  }

  function laterLi(it) {
    const until = 'until ' + when(it.deferUntil);
    return el('li', null, [
      quietRow(it, {
        cls: 'is-later',
        label: rowLabel(it.kind, it.title, it.id, []) + ', ' + until,
        lead: el('span', { cls: 'ring-mark' }),
        tags: [],
        when: until,
      }),
    ]);
  }

  // Waiting: what is with someone else and the questions the user decided that the agent is
  // still acting on, one list (check due first, then the longest in their state). Folded until opened; a search
  // with matches opens it. Rows are plain, like Later: none of them counts anywhere.
  // Waiting's rows in this filter, and whether the section is unfolded (a search with matches
  // opens it).
  function waitingView() {
    const all = app.state ? app.state.waiting || [] : [];
    const items = all.filter(inFilter);
    return { items: items, open: app.waitingOpen || ((!!app.query || app.filter === 'unread') && items.length > 0) };
  }

  function renderWaiting() {
    const ul = byId('waiting');
    clear(ul);
    if (recentView()) {
      ul.hidden = true;
      byId('waiting-title').hidden = true;
      return;
    }
    const { items, open } = waitingView();
    const off = (!!app.query || app.filter !== 'all') && !items.length;
    byId('waiting-title').hidden = off;
    ul.hidden = off || !open;
    const toggle = byId('waiting-toggle');
    toggle.setAttribute('aria-expanded', String(open));
    byId('waiting-count').textContent = String(items.length);
    // Folded, the rows' unread counts are summed on the title.
    let unread = 0;
    for (const it of items) unread += unreadCount(it.id);
    const badge = byId('waiting-unread');
    badge.hidden = open || !unread;
    badge.textContent = unread ? countText(unread, unread >= UNREAD_WINDOW) : '';
    toggle.setAttribute('aria-label', 'Waiting, ' + items.length + (unread && !open ? ', ' + unread + ' new from ' + AGENT : ''));
    if (!open) return;
    if (!items.length) ul.appendChild(el('li', { cls: 'muted', text: 'Nothing waiting.' }));
    for (const it of items) ul.appendChild(waitingLi(it));
  }

  function waitingLi(it) {
    const li = el('li', { cls: 'waiting-item' }, [waitingRow(it)]);
    // A decided question can still be blocked (waiting on a terminal OK): said here.
    if (it.state === 'decided') {
      for (const p of attentionLines(it).filter((x) => x.classList.contains('blocked'))) li.appendChild(p);
    }
    return li;
  }

  // A waiting row: who it waits on and for how long, "check due" in amber once past its
  // check. A decided question's row reads the agent's name and how long ago it was decided.
  function waitingRow(it) {
    const decided = it.state === 'decided';
    const on = decided ? AGENT : it.waitingOn || '';
    const since = waitingSince(it);
    const ago = since ? (decided ? 'decided ' : '') + agoText(since) : '';
    const due = !decided && checkDue(it);
    const tags = [
      el('span', { cls: 'waiting-who', text: 'on ' + on, title: on }),
      due ? el('span', { cls: 'tag tag-due', text: 'check due' }) : null,
    ];
    return quietRow(it, {
      cls: 'is-waiting' + (due ? ' is-due' : ''),
      label: rowLabel(it.kind, it.title, it.id, []) + ', waiting on ' + on + (due ? ', check due' : '') + (ago ? ', ' + ago : ''),
      attrs: { 'data-waiting-row': it.id },
      lead: el('span', { cls: 'wait-mark' }),
      tags: tags,
      when: ago,
    });
  }

  // Where the user's words were said.
  const VIA = { option: 'in the app', decide: 'in the app', telegram: 'via Telegram', session: 'in the session' };

  // The decision's words, then how many pictures it carried; the pictures themselves are on the
  // "Decided" message in the thread. A Decide with no words shows the user's last message in
  // the thread in their place, or just "Decided" when there is none.
  function decisionLine(it) {
    const n = Array.isArray(it.decisionImages) ? it.decisionImages.length : 0;
    const words = decisionWords(it);
    const parts = words
      ? [el('span', { cls: 'muted', text: 'Decided ' + (VIA[it.decision.via] || it.decision.via) + ': ' }), el('q', { text: words })]
      : [el('span', { cls: 'muted', text: 'Decided' })];
    if (n) parts.push(el('span', { cls: 'muted decision-pics-count', text: ' · ' + n + (n === 1 ? ' picture' : ' pictures') }));
    return el('p', { cls: 'decision' }, parts);
  }

  // The decision's words; for a Decide with none, the user's last message in the item's thread
  // (not a "Decided" marker), or '' when there is none.
  function decisionWords(it) {
    if (it.decision.text) return it.decision.text;
    const msgs = app.threads[it.id] || [];
    for (let i = msgs.length - 1; i >= 0; i--) {
      const m = msgs[i];
      if (m.from === 'user' && m.text && !/^Decided($|: | \()/.test(m.text)) return m.text;
    }
    return '';
  }

  // Recently closed's rows by search, newest first. Under Unread: every unread closed item, the
  // week's and older ones too (those have only a thread in /state; their items come from
  // GET /items/:id into app.extra: unreadMissing), newest first.
  function closedPool() {
    const s = app.state;
    if (!s) return [];
    if (app.filter === 'focus') return s.recentlyClosed.filter(inSection);
    if (app.filter !== 'unread') return s.recentlyClosed.filter(matches);
    const week = s.recentlyClosed.filter(listed);
    const old = [];
    for (const t of s.threads || []) {
      const it = t.itemId !== null && !inState(t.itemId) ? app.extra[t.itemId] : null;
      if (it && CLOSED.includes(it.state) && listed(it)) old.push(it);
    }
    old.sort((a, b) => ((a.closedAt || '') < (b.closedAt || '') ? 1 : -1));
    return week.concat(old);
  }

  // The newest CLOSED_SHOWN closed items; "Show all N" lists every item closed this week. Under
  // Unread every one listed, with no cap.
  function shownClosed() {
    const all = closedPool();
    return app.closedAll || app.filter === 'unread' ? all : all.slice(0, CLOSED_SHOWN);
  }

  function renderClosed() {
    const ul = byId('closed');
    clear(ul);
    if (recentView()) {
      ul.hidden = true;
      byId('closed-title').hidden = true;
      byId('closed-all').hidden = true;
      return;
    }
    const all = closedPool();
    const unread = app.filter === 'unread';
    const off = (!!app.query || unread || app.filter === 'focus') && !all.length;
    ul.hidden = off;
    byId('closed-title').hidden = off;
    if (!all.length) ul.appendChild(el('li', { cls: 'muted', text: 'Nothing closed this week.' }));
    const items = shownClosed();
    const more = byId('closed-all');
    more.hidden = unread || all.length <= CLOSED_SHOWN;
    more.textContent = app.closedAll ? 'Show the latest ' + CLOSED_SHOWN : 'Show all ' + all.length;
    more.setAttribute('aria-expanded', String(app.closedAll));
    for (const it of items) ul.appendChild(closedLi(it));
  }

  function closedLi(it) {
    const li = el('li', { cls: 'closed-item' }, [
      closedRow(it),
    ]);
    // One line each: the decision and the receipt are on the card. What still needs the
    // user (a blocker, an outcome the agent could not check) stays said here.
    // A decided question can still be blocked (waiting on a terminal OK), and any closed
    // item can carry an outcome the agent could not check: both stay said here.
    if (it.state === 'decided' || it.attention === 'needs-terminal') {
      for (const p of attentionLines(it).filter((x) => x.classList.contains('blocked'))) li.appendChild(p);
    }
    if (it.attention === 'outcome-unknown') {
      li.appendChild(
        el('p', { cls: 'unknown' }, [
          el('strong', { text: 'Outcome unknown' }),
          it.attentionNote ? el('span', { text: ': ' + it.attentionNote }) : null,
          el('button', {
            cls: 'btn link',
            text: 'Open ' + it.id,
            attrs: { type: 'button', 'data-open-closed': it.id },
            on: { click: () => openCard(it.id, true) },
          }),
        ])
      );
    }
    return li;
  }

  // Closed rows lead with a text glyph (U+FE0E keeps it from turning into an emoji): a check
  // for done or decided, a dash for dropped or withdrawn.
  function closedRow(it) {
    const tags = [
      el('span', { cls: 'tag state-' + it.state, text: it.state === 'decided' ? 'decided, waiting for ' + AGENT : it.state }),
      it.attention === 'outcome-unknown' ? el('span', { cls: 'tag tag-unknown', text: 'outcome unknown' }) : null,
    ];
    const ago = it.closedAt ? agoText(it.closedAt) : '';
    const ok = it.state === 'done' || it.state === 'decided';
    return quietRow(it, {
      cls: 'is-closed',
      label: rowLabel(it.kind, it.title, it.id, tags) + (ago ? ', ' + ago : ''),
      attrs: { 'data-closed-row': it.id },
      lead: el('span', { cls: 'closed-mark', text: ok ? '\u2713\uFE0E' : '\u2013\uFE0E' }),
      tags: tags,
      when: ago,
    });
  }

  // General: the general thread and its box, in the card's place.
  function renderGeneral() {
    if (app.screen !== 'chat') return;
    const slot = byId('general-alert');
    clear(slot);
    const strip = alertStrip(null);
    if (strip) slot.appendChild(strip);
    slot.hidden = !strip;
    const said = byId('general-said');
    clear(said);
    showSaid(said, flashStrip());
    mount(byId('general-thread'), pane(GENERAL));
    mount(byId('general-composer'), composer(GENERAL));
  }

  // ---------------------------------------------------------------------------------------
  // start

  // ⌘J/⌘K: every row shown, in list order (shownRows): one step from the open card, stopping
  // at either end, never unfolding anything. On General, or with the open card not among the
  // rows shown, it starts at the top.
  function stepCard(dir) {
    const order = shownRows();
    if (!order.length) return;
    const cur = app.screen === 'next' ? current() : null;
    const at = cur ? order.findIndex((x) => x.it.id === cur.id) : -1;
    // No card, General, or a card that is not among the rows shown: the top.
    const next = at < 0 ? order[0] : order[Math.min(order.length - 1, Math.max(0, at + dir))];
    if (cur && next.it.id === cur.id && app.screen === 'next') return;
    app.screen = 'next';
    openCard(next.it.id, next.pinned);
  }

  // Every row on screen, in display order: Doing, Up next, Later, Waiting (when unfolded), the
  // Recently closed rows shown (the latest few, or all after Show all). Each section as drawn:
  // the queue and Waiting by the kind filter and search, Later and Recently closed by search
  // (under Unread, every section by listed, and all of Recently closed's).
  // pinned: the row opens as a pinned card, as a click on it does.
  function shownRows() {
    if (!app.state) return [];
    if (recentView()) return recentRows();
    const queue = visible();
    const rows = queue
      .filter((x) => x.state === 'doing')
      .concat(queue.filter((x) => x.state !== 'doing'))
      .map((it) => ({ it: it, pinned: false }));
    const pin = (it) => ({ it: it, pinned: true });
    const waiting = waitingView();
    return rows.concat(
      app.state.deferred.filter(inSection).map(pin),
      waiting.open ? waiting.items.map(pin) : [],
      shownClosed().map(pin)
    );
  }

  // A new page after a deploy: each new connection compares the page's files with the ones
  // this page loaded, and a change reloads, but only while the user is away from it (the
  // window hidden or in the background, or untouched for a minute with no text box focused).
  // Drafts are kept across a reload (localStorage), so nothing typed is lost either way.
  const pageVersion = {
    base: null,
    stale: false,
    last: Date.now(),
    async sig() {
      const r = await Promise.all(['/app.js', '/app.css', '/'].map((u) => fetch(u, { cache: 'no-store', referrerPolicy: 'same-origin' }).then((x) => (x.ok ? x.text() : ''))));
      let h = 0;
      for (const ch of r.join('\u0000')) h = (Math.imul(h, 31) + ch.charCodeAt(0)) | 0;
      return h;
    },
    async check() {
      try {
        const s = await pageVersion.sig();
        if (pageVersion.base === null) pageVersion.base = s;
        else if (s !== pageVersion.base) pageVersion.stale = true;
      } catch (_) {
        // A failed fetch says nothing about the version: the next connection asks again.
      }
    },
    idle() {
      const a = document.activeElement;
      const typing = !!a && (a.tagName === 'TEXTAREA' || a.tagName === 'INPUT');
      if (document.hidden || !document.hasFocus()) return true;
      return !typing && Date.now() - pageVersion.last > 60000;
    },
    start() {
      for (const t of ['keydown', 'pointerdown', 'wheel', 'touchstart']) {
        document.addEventListener(t, () => (pageVersion.last = Date.now()), { capture: true, passive: true });
      }
      setInterval(() => {
        if (pageVersion.stale && pageVersion.idle()) location.reload();
      }, 5000);
    },
  };

  function showScreen(screen) {
    docView.dismiss();
    app.opened++;
    app.screen = screen;
    narrowView.open();
    render();
    landFocus(true);
    threads.refresh();
  }

  function bindStatic() {
    let fitting = false;
    const refit = () => {
      if (fitting) return;
      fitting = true;
      requestAnimationFrame(() => {
        fitting = false;
        fitToViewport();
      });
    };
    window.addEventListener('resize', refit, { passive: true });
    window.addEventListener('scroll', refit, { passive: true });
    narrowView.track(refit);
    // A file dropped anywhere but a reply box does nothing: the page never opens it in place
    // of itself. (A reply box takes it first: attach.dropTarget.)
    const files = (e) => !!e.dataTransfer && Array.from(e.dataTransfer.types || []).includes('Files');
    document.addEventListener('dragover', (e) => {
      if (!files(e)) return;
      e.preventDefault();
      e.dataTransfer.dropEffect = 'none';
    });
    document.addEventListener('drop', (e) => {
      if (files(e)) e.preventDefault();
    });
    window.addEventListener('popstate', (e) => {
      if (!docView.popstate(e)) narrowView.popstate(e);
    });
    byId('docs-btn').addEventListener('click', () => docView.toggleList());
    byId('voice-btn').addEventListener('click', () => voice.toggle());
    byId('voice-rate').addEventListener('click', () => speech.nextRate());
    // Widening the window shows both panes again; narrowing it starts from the list.
    NARROW.addEventListener('change', () => render());
    byId('face-btn').addEventListener('click', () => {
      app.sheet = !app.sheet;
      render();
    });
    // A tap anywhere else closes the sheet.
    document.addEventListener('click', (e) => {
      if (app.sheet && !e.target.closest('#face-btn')) {
        app.sheet = false;
        render();
      }
    });
    // ⌘N is Add in the window only (onKey); in a browser it stays the browser's.
    if (location.protocol === 'mc:') byId('add-fab').title = 'Add my own item (⌘N)';
    byId('add-fab').addEventListener('click', () => {
      if (app.adding) {
        app.adding = false;
        render();
      } else openAdd();
    });
    byId('search').addEventListener('input', (e) => setQuery(e.target.value, true));
    byId('general-back').addEventListener('click', () => narrowView.back());
    byId('gate-retry').addEventListener('click', () => location.reload());
    byId('fresh').addEventListener('click', () => {
      app.fresh = [];
      render();
    });
    window.addEventListener('click', () => alerts.ask(), { capture: true });
    byId('general-row').addEventListener('click', () => showScreen('chat'));
    byId('waiting-toggle').addEventListener('click', () => {
      app.waitingOpen = !app.waitingOpen;
      render();
    });
    byId('closed-all').addEventListener('click', () => {
      app.closedAll = !app.closedAll;
      render();
    });
    // Coming back to the window counts as seeing the thread on screen; leaving it stops that.
    window.addEventListener('focus', () => {
      render();
      comeBack.back();
    });
    window.addEventListener('blur', () => {
      comeBack.left();
      render();
    });
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState !== 'visible') comeBack.left();
      render();
      comeBack.back();
    });
    for (const b of byId('filters').querySelectorAll('button')) {
      b.addEventListener('click', () => {
        // The filter already chosen: nothing changes (the card on screen stays).
        if (b.dataset.filter === app.filter) return;
        app.opened++;
        app.filter = b.dataset.filter;
        app.selectedId = null;
        app.focus = null;
        app.laterFor = null;
        app.unreadHold = null;
        render();
        unreadMissing.load();
      });
    }
    for (const b of byId('sorts').querySelectorAll('button')) {
      b.addEventListener('click', () => {
        if (b.dataset.sort === app.sort) return;
        app.sort = b.dataset.sort;
        app.menuFor = null;
        render();
      });
    }
    byId('add').addEventListener('submit', async (e) => {
      e.preventDefault();
      const input = byId('add-title');
      const typed = input.value;
      const title = typed.trim();
      if (!title) return;
      // Cleared (and the phone's Add closed) only if the field still holds what was sent: a
      // title typed while the add was on its way stays.
      if ((await act('add', null, { title: title })) && input.value === typed) {
        input.value = '';
        app.adding = false;
        render();
        landFocus(true);
      }
    });
    byId('flash-undo').addEventListener('click', () => undoKey(false));
    byId('pair-phone-btn').addEventListener('click', () => phone.open());
    byId('pair-phone-new').addEventListener('click', () => phone.open());
    byId('pair-phone-close').addEventListener('click', () => phone.close());
    document.addEventListener('keydown', onKey);
    // A button clicked with the pointer never keeps the focus, or Space would press it again:
    // once its own handler has run, the focus goes where landFocus says. If what it did opened
    // something (Later's choices, a menu), the button lets go and the open thing keeps the
    // focus. clicking.now tells act() the action came from a click, so the focus lands again
    // when it finishes. A button pressed from the keyboard (detail 0) keeps its focus.
    document.addEventListener(
      'click',
      (e) => {
        const b = e.target && e.target.closest ? e.target.closest('button') : null;
        if (!b || !e.detail) return;
        clicking.now = true;
        setTimeout(() => {
          clicking.now = false;
          if (narrow()) return;
          if (somethingOpen()) {
            if (document.activeElement === b) b.blur();
          } else landFocus(false);
        }, 0);
      },
      true
    );
    pageVersion.start();
    document.addEventListener('pointermove', drag.move);
    document.addEventListener('pointerup', (e) => drag.end(e, false));
    document.addEventListener('pointercancel', (e) => drag.end(e, true));
    for (const type of ['input', 'click', 'scroll', 'focus', 'keydown']) {
      window.addEventListener(type, noteActivity, { capture: true, passive: true });
    }
  }

  async function start() {
    // Back to the list restores its place itself (narrowView.toList).
    if ('scrollRestoration' in history) history.scrollRestoration = 'manual';
    // A reload on the card screen starts from the list: the entry it left no longer leads anywhere.
    if (history.state && (history.state.mc === 'card' || history.state.mc === 'doc')) history.replaceState(null, '');
    bindStatic();
    dropDeviceMarks();
    if (inWindow()) {
      window.mcOpenItem = alerts.fromApp;
      window.mcPendingOpen = takePendingOpen;
      // The Edit menu's Undo and Redo (mac/src/menu.rs) run these, by key or by click.
      window.mcUndo = () => menuUndo(false);
      window.mcRedo = () => menuUndo(true);
    }
    await pairFromFragment();
    render();
    // Relative times ("checked live 6 min ago") move without a store change.
    setInterval(render, 30000);
    live.run();
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', start);
  } else {
    start();
  }
})();
