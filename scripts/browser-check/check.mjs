// Headless Chrome check of the page, over the DevTools protocol. Node only, no packages.
//
// It makes its own scratch store in a temp folder, starts `mc serve` on a free port and a
// headless Chrome with its own profile, drives the page through the cases below, prints
// PASS/FAIL per check and a result line, and removes everything it started or wrote.
// Exit 0: every check passed. 1: a check failed or the run broke. 2: a prerequisite is missing.
//
//   node scripts/browser-check/check.mjs            (Node 22+)
//   node --experimental-websocket scripts/browser-check/check.mjs    (Node 20)
//
// MC_BIN: the mc binary (default target/debug/mc). CHROME: the Chrome binary (default the
// macOS app). MC_CHECK_TMP: where the temp folder goes (default the OS temp folder).
// Needs the sqlite3 command line tool (read presence, write the bad-row fixture).
// See README.md for what each check covers.
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import zlib from 'node:zlib';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const mc = process.env.MC_BIN || path.join(repo, 'target', 'debug', 'mc');
const chromeBin = process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';

function missing(what) {
  console.error('browser-check: ' + what);
  process.exit(2);
}
if (typeof WebSocket === 'undefined') missing('needs Node 22+, or Node 20 with --experimental-websocket');
if (!fs.existsSync(mc)) missing('no mc binary at ' + mc + ' (cargo build, or set MC_BIN)');
if (!fs.existsSync(chromeBin)) missing('no Chrome at ' + chromeBin + ' (set CHROME)');
try {
  execFileSync('sqlite3', ['-version'], { stdio: 'ignore' });
} catch (e) {
  missing('needs the sqlite3 command line tool');
}

const tmp = fs.mkdtempSync(path.join(process.env.MC_CHECK_TMP || os.tmpdir(), 'mc-browser-check-'));
const state = path.join(tmp, 'state');
const profile = path.join(tmp, 'chrome');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function freePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.unref();
    s.on('error', reject);
    s.listen(0, '127.0.0.1', () => {
      const p = s.address().port;
      s.close(() => resolve(p));
    });
  });
}

// Children this run started; cleanup stops them, then removes the temp folder.
const children = [];
function start(cmd, args, env) {
  const p = spawn(cmd, args, { env, stdio: ['ignore', 'pipe', 'pipe'] });
  children.push(p);
  return p;
}
async function stop(p) {
  if (p.exitCode !== null || p.signalCode !== null) return;
  const gone = new Promise((r) => p.once('exit', r));
  p.kill('SIGTERM');
  if (await Promise.race([gone.then(() => true), sleep(5000).then(() => false)])) return;
  p.kill('SIGKILL');
  await gone;
}
let cleaned = false;
async function cleanup() {
  if (cleaned) return;
  cleaned = true;
  for (const p of children.reverse()) await stop(p);
  // Chrome's helper processes can outlive it for a moment and still write to the profile.
  try {
    fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  } catch (e) {
    // What was still there (paths inside the temp folder), to see what was writing.
    const left = [];
    const walk = (d, depth) => {
      let names = [];
      try {
        names = fs.readdirSync(d);
      } catch (err) {
        return;
      }
      for (const n of names) {
        const f = path.join(d, n);
        left.push(path.relative(tmp, f));
        if (depth < 4 && left.length < 50) walk(f, depth + 1);
      }
    };
    walk(tmp, 0);
    console.error('browser-check: the temp folder could not be removed; left in it: ' + left.slice(0, 50).join(', '));
    throw e;
  }
}
for (const sig of ['SIGINT', 'SIGTERM']) {
  process.on(sig, () => cleanup().then(() => process.exit(1)));
}

const port = String(await freePort());
// The phone's own port (MC_PHONE_PORT): a free one, never the default 8741. The check never uses it.
const phonePort = String(await freePort());
// The agent's status comes from this file, never from `claude agents`: the check starts no
// claude process. Block V rewrites it.
const agentsFile = path.join(tmp, 'agents.json');
const setAgent = (status) => fs.writeFileSync(agentsFile, JSON.stringify({ agents: [{ name: 'ada', status, kind: 'interactive' }] }));
setAgent('working');
// The settings file (MC_CONFIG), like a copy's own: the agent is Ada in the session `ada`, with
// pictures drawn here (a 284 px face, a 600 px icon: neither is the built-in mark's 512). The
// accent is the default unless MC_CHECK_ACCENT names another (the contrast checks then run on
// that theme).
const agentPics = path.join(tmp, 'pictures');
fs.mkdirSync(agentPics);
fs.writeFileSync(path.join(agentPics, 'face.png'), chartPng(284, 284, [0.4, 0.7, 0.9], [183, 155, 255]));
fs.writeFileSync(path.join(agentPics, 'icon.png'), chartPng(600, 600, [0.3, 0.6, 0.9], [183, 155, 255]));
fs.writeFileSync(path.join(agentPics, 'icon-maskable.png'), chartPng(512, 512, [0.3, 0.6, 0.9], [183, 155, 255]));
const accentHex = (process.env.MC_CHECK_ACCENT || '#3ee08f').toLowerCase();
if (!/^#[0-9a-f]{6}$/.test(accentHex)) missing('MC_CHECK_ACCENT must be #rrggbb');
const hexRgb = (h) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16));
const cssRgb = (c) => 'rgb(' + c.join(', ') + ')';
// The tint is the accent at 17% over --bg (#08161a), each channel rounded (src/config.rs).
const tintRgb = hexRgb(accentHex).map((a, i) => Math.round([8, 22, 26][i] + 0.17 * (a - [8, 22, 26][i])));
const configFile = path.join(tmp, 'config.toml');
fs.writeFileSync(configFile, [
  'agent_name = "Ada"',
  'session = "ada"',
  'face = ' + JSON.stringify(path.join(agentPics, 'face.png')),
  'icon = ' + JSON.stringify(path.join(agentPics, 'icon.png')),
  'icon_maskable = ' + JSON.stringify(path.join(agentPics, 'icon-maskable.png')),
  ...(process.env.MC_CHECK_ACCENT ? ['accent = ' + JSON.stringify(accentHex)] : []),
  '',
].join('\n'));
// Phone access is set up (block Q): the phone host is never reached, only named.
const env = {
  ...process.env,
  MC_CONFIG: configFile,
  MC_STATE_DIR: state,
  MC_PORT: port,
  MC_AGENT_STATUS_CMD: 'cat ' + agentsFile,
  MC_PHONE_HOST: 'mac.tail0000.ts.net',
  MC_TAILSCALE_LOGIN: 'user@example.com',
  MC_PHONE_PORT: phonePort,
};
const runRaw = (args, input) => {
  try {
    return JSON.parse(execFileSync(mc, args, { env, input: input || '' }).toString());
  } catch (e) {
    return { exit: e.status, out: String(e.stdout), err: String(e.stderr) };
  }
};
// Slice 7: an item added without a position goes to the top of its level. Most checks here
// were written when it went to the bottom, so `run` keeps that for them: an add with no
// position (and not waiting) is sent with one past the end, which the hub keeps at the bottom
// of the item's level. `runRaw` sends the body as it is (the slice 7 checks use it).
const run = (args, input) => {
  if (args[0] === 'item' && args[1] === 'add' && input) {
    const body = JSON.parse(input);
    if (body.position === undefined && body.state !== 'waiting') {
      const snap = runRaw(['snapshot']);
      body.position = ((snap.queue && snap.queue.length) || 0) + 1;
      input = JSON.stringify(body);
    }
  }
  return runRaw(args, input);
};
// PV: a PNG drawn here (a bar chart, w x h, RGB): what `mc say --image` sends.
function crc32(buf) {
  let c = ~0;
  for (const b of buf) {
    c ^= b;
    for (let k = 0; k < 8; k++) c = c & 1 ? (c >>> 1) ^ 0xedb88320 : c >>> 1;
  }
  return ~c >>> 0;
}
function chartPng(w, h, bars, colour) {
  const bg = [14, 35, 40];
  const axis = [90, 120, 125];
  const raw = Buffer.alloc((w * 3 + 1) * h);
  const bw = Math.floor((w - 80) / bars.length);
  for (let y = 0; y < h; y++) {
    raw[y * (w * 3 + 1)] = 0;
    for (let x = 0; x < w; x++) {
      let px = bg;
      const base = h - 30;
      if ((y === base && x >= 40) || (x === 40 && y <= base && y >= 20)) px = axis;
      else if (y % 60 === 0 && x > 40 && x % 4 < 2 && y < base) px = [30, 58, 61];
      const i = Math.floor((x - 50) / bw);
      if (x >= 50 && i < bars.length && (x - 50) % bw < bw - 12 && y < base && y >= base - bars[i] * (base - 30)) px = bars[i] > 0.8 ? [240, 110, 90] : colour;
      raw.set(px, y * (w * 3 + 1) + 1 + x * 3);
    }
  }
  const chunk = (type, data) => {
    const len = Buffer.alloc(4);
    len.writeUInt32BE(data.length);
    const td = Buffer.concat([Buffer.from(type), data]);
    const crc = Buffer.alloc(4);
    crc.writeUInt32BE(crc32(td));
    return Buffer.concat([len, td, crc]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk('IHDR', ihdr), chunk('IDAT', zlib.deflateSync(raw)), chunk('IEND', Buffer.alloc(0))]);
}
const results = [];
const ok = (name, cond, detail) => {
  results.push([cond ? 'PASS' : 'FAIL', name]);
  console.log(cond ? 'PASS' : 'FAIL', name, cond ? '' : JSON.stringify(detail));
};

// The last line: ALL PASSED n, or FAILED k of n. Returns k.
const summary = () => {
  const failed = results.filter((r) => r[0] === 'FAIL').length;
  console.log((failed ? 'FAILED ' + failed + ' of ' : 'ALL PASSED ') + results.length);
  return failed;
};

// Waits for `f` to return a truthy value; throws after `ms`.
async function until(what, f, ms) {
  for (let t = 0; t < ms; t += 100) {
    const v = await f();
    if (v) return v;
    await sleep(100);
  }
  throw new Error('timed out: ' + what);
}

let ws = null;
let code = 1;
// MC_CHECK_SLOW=<ms>: every answer to a POST /events reaches the page this much later (the
// store has the change first), as on a slow machine. MC_CHECK_SETTLE=0: no settled() (below),
// to show what it is for. Both for checking the check; a normal run uses neither.
const slowMs = Number(process.env.MC_CHECK_SLOW || 0);
// MC_CHECK_CPU=<n>: the page runs n times slower (CDP CPU throttling), as on a slow CI runner.
const cpuRate = Number(process.env.MC_CHECK_CPU || 0);
const settleOn = process.env.MC_CHECK_SETTLE !== '0';
const capMin = slowMs || cpuRate > 1 ? 30 : 15;
const deadline = setTimeout(() => {
  console.error('browser-check: the run took over ' + capMin + ' minutes');
  // A run cut short ends with a FAILED line too, so it never looks unfinished.
  ok('the run finished within ' + capMin + ' minutes', false, null);
  summary();
  cleanup().then(() => process.exit(1));
}, capMin * 60000);

try {
  // The store: five items, ids Q-1, D-2, D-3, R-4, Q-5.
  run(['init']);
  for (const b of [
    { kind: 'question', title: 'Pick the database', why: 'schema work waits', urgency: { level: 'today' }, ask: 'Postgres or MySQL?',
      options: [{ id: 'pg', label: 'Postgres' }, { id: 'my', label: 'MySQL' }], links: [{ label: 'Spec', url: 'https://GitHub.com/acme/spec' }] },
    { kind: 'do', title: 'Rotate the API keys', why: 'they expire Friday', urgency: { level: 'today' } },
    // Today, so the five keep the order they had before slice 7 grouped the queue by level.
    { kind: 'do', title: 'Tidy the README', why: 'low', urgency: { level: 'today' } },
    { kind: 'review', title: 'Review the billing PR', why: 'blocks release', urgency: { level: 'today' } },
    { kind: 'question', title: 'Ship on Friday?', why: 'release', urgency: { level: 'whenever' }, ask: 'Ship Friday?' },
  ]) {
    const out = run(['item', 'add'], JSON.stringify(b));
    if (!out.item) throw new Error('seeding failed: ' + JSON.stringify(out));
  }

  // The hub.
  const hub = start(mc, ['serve'], env);
  // The hub running now: SN and FM stop it and start another on the same port and store.
  let liveHub = hub;
  let hubOut = '';
  hub.stdout.on('data', (d) => (hubOut += d));
  hub.stderr.on('data', (d) => (hubOut += d));
  await until('the hub to listen', () => hubOut.includes('"listening"') || hub.exitCode !== null, 10000);
  if (hub.exitCode !== null) throw new Error('mc serve exited: ' + hubOut.trim());

  // Chrome, headless, with its own profile; it picks its DevTools port and writes it down.
  start(chromeBin, ['--headless=new', '--user-data-dir=' + profile, '--remote-debugging-port=0', '--no-first-run',
    '--no-default-browser-check', '--window-size=1100,900', 'about:blank'], process.env);
  const portFile = path.join(profile, 'DevToolsActivePort');
  const cdpPort = await until('Chrome DevTools', () => fs.existsSync(portFile) && fs.readFileSync(portFile, 'utf8').split('\n')[0], 15000);
  const targets = await until('a page target', async () => {
    try {
      const t = await (await fetch(`http://127.0.0.1:${cdpPort}/json`)).json();
      return t.find((x) => x.type === 'page');
    } catch (e) {
      return null;
    }
  }, 10000);
  ws = new WebSocket(targets.webSocketDebuggerUrl);
  await new Promise((r, j) => {
    ws.addEventListener('open', r);
    ws.addEventListener('error', j);
  });
  let n = 0;
  const pending = new Map();
  // Every POST to /events and /presence passes through here: recorded, and failed while
  // failEvents is set (for /events only).
  let failEvents = false;
  // While set, a POST to /events gets this answer from here instead ({status, body}), `after`
  // ms late if given, or once the promise `gate` resolves.
  let fakeEvents = null;
  // While set, the live stream (and every other request P lets through here) gets this answer.
  let fakeStream = null;
  // While set, a POST to /events reaches the hub this many ms late (its answer comes later).
  let delayEvents = 0;
  // While LA enables the answer stage for /events: its answer reaches the page this late.
  let delayAnswers = 0;
  // DV: GET /docs/<path> answered from here, by path: a body (HTML the hub would never send,
  // for the page's own allowlist), or 'fail' (the request fails, as with no connection).
  const fakeDocs = {};
  const requests = [];
  // Read marks (slice 19): the page's POST /events of type read go here, not into `requests`,
  // and pass through untouched by failEvents, fakeEvents and delayEvents, so no case about the
  // user's actions counts them. They fail while failReads is set, and the next fakeReads.n of
  // them get fakeReads.status (and fakeReads.body, if given) from here instead of the hub's
  // answer (RM).
  const readPosts = [];
  let failReads = false;
  let fakeReads = null;
  ws.addEventListener('message', (m) => {
    const d = JSON.parse(m.data);
    if (d.id && pending.has(d.id)) {
      pending.get(d.id)(d);
      pending.delete(d.id);
    } else if (d.method === 'Fetch.requestPaused' && d.params.responseStatusCode !== undefined) {
      // The answer stage (only while LA enables it): held delayAnswers ms, then passed on.
      const id = d.params.requestId;
      setTimeout(async () => {
        const r = await send('Fetch.continueResponse', { requestId: id });
        if (r.error) send('Fetch.continueRequest', { requestId: id });
      }, delayAnswers || slowMs);
    } else if (d.method === 'Fetch.requestPaused') {
      const { url, postData } = d.params.request;
      let body = null;
      try {
        body = JSON.parse(postData || 'null');
      } catch (e) {
        body = null;
      }
      if (url.includes('/events') && body && body.type === 'read') {
        const faked = !failReads && fakeReads && fakeReads.n > 0 ? fakeReads.status : null;
        const fakedBody = faked && fakeReads.body ? fakeReads.body : { error: 'faked by the check' };
        readPosts.push({ body, failed: failReads || (!!faked && faked !== 200) });
        if (failReads) send('Fetch.failRequest', { requestId: d.params.requestId, errorReason: 'ConnectionRefused' });
        else if (faked) {
          fakeReads.n--;
          send('Fetch.fulfillRequest', { requestId: d.params.requestId, responseCode: faked, responseHeaders: [{ name: 'Content-Type', value: 'application/json' }], body: Buffer.from(JSON.stringify(fakedBody)).toString('base64') });
        } else send('Fetch.continueRequest', { requestId: d.params.requestId });
        return;
      }
      requests.push({ path: new URL(url).pathname, body, auth: /^Bearer [0-9a-f]+$/.test((d.params.request.headers || {}).Authorization || '') });
      const fake = fakeDocs[new URL(url).pathname];
      if (fake === 'fail') send('Fetch.failRequest', { requestId: d.params.requestId, errorReason: 'ConnectionRefused' });
      else if (fake)
        send('Fetch.fulfillRequest', {
          requestId: d.params.requestId,
          responseCode: 200,
          responseHeaders: [{ name: 'Content-Type', value: 'application/json' }],
          body: Buffer.from(JSON.stringify(fake)).toString('base64'),
        });
      else if (fakeStream && (url.includes('/stream') || url.includes('/items/') || url.includes('/general')))
        send('Fetch.fulfillRequest', {
          requestId: d.params.requestId,
          responseCode: fakeStream.status,
          responseHeaders: [{ name: 'Content-Type', value: 'application/json' }],
          body: Buffer.from(JSON.stringify(fakeStream.body)).toString('base64'),
        });
      else if (fakeEvents && url.includes('/events') && (!fakeEvents.when || fakeEvents.when(body))) {
        const fake = fakeEvents;
        const answer = () =>
          send('Fetch.fulfillRequest', {
            requestId: d.params.requestId,
            responseCode: fake.status,
            responseHeaders: [{ name: 'Content-Type', value: 'application/json' }],
            body: Buffer.from(JSON.stringify(fake.body)).toString('base64'),
          });
        if (fake.gate) fake.gate.then(answer);
        else setTimeout(answer, fake.after || 0);
      }
      else if (failEvents && url.includes('/events')) send('Fetch.failRequest', { requestId: d.params.requestId, errorReason: 'ConnectionRefused' });
      else if (delayEvents && url.includes('/events')) setTimeout(() => send('Fetch.continueRequest', { requestId: d.params.requestId }), delayEvents);
      else send('Fetch.continueRequest', { requestId: d.params.requestId });
    }
  });
  const rawSend = (method, params) =>
    new Promise((r) => {
      const id = ++n;
      pending.set(id, r);
      ws.send(JSON.stringify({ id, method, params: params || {} }));
    });
  // settled(): before the check acts on the page, the page has no request in flight (an action
  // the store already has may still be waiting for its answer, and the page ignores input
  // while it is busy). Skipped while a case holds or fakes requests on purpose: there the
  // busy page is what it checks. A page with a request in flight for 15 s is a failure of its
  // own ("the page settled before <step>").
  const deliberate = () => !!(delayEvents || delayAnswers || failEvents || fakeEvents);
  const settled = async (step) => {
    if (!settleOn || deliberate()) return true;
    for (let t = 0; t < 15000; t += 25) {
      const r = await rawSend('Runtime.evaluate', { expression: 'window.__inflight || 0', returnByValue: true });
      if (!r.result || r.result.exceptionDetails || r.result.result.value === 0) return true;
      await sleep(25);
    }
    console.log('  (timed out waiting for the page to settle before ' + step + ')');
    ok('the page settled before ' + step, false, null);
    return false;
  };
  const acts = (method, p) => (method === 'Input.dispatchMouseEvent' && p && p.type === 'mousePressed') || (method === 'Input.dispatchTouchEvent' && p && p.type === 'touchStart');
  const send = async (method, params) => {
    if (acts(method, params)) await settled(params.type === 'touchStart' ? 'a touch' : 'a mouse press');
    return rawSend(method, params);
  };
  const js = async (expr) => {
    if (/\.click\(|requestSubmit\(|dispatchEvent\(/.test(expr)) await settled('a script click: ' + expr.replace(/\s+/g, ' ').slice(0, 80));
    const r = await send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true });
    if (r.result.exceptionDetails) throw new Error(expr + ' -> ' + JSON.stringify(r.result.exceptionDetails));
    return r.result.result.value;
  };
  const click = (sel) => js(`(() => { const b = document.querySelector(${JSON.stringify(sel)}); if (!b) return false; b.click(); return true; })()`);
  // A real pointer click (mouse pressed and released at the element's centre), as a person
  // makes it: Chrome focuses the button, and the click's detail is 1. click() above is a
  // script's click: no focus, detail 0.
  const pointerClick = async (sel) => {
    const at = await js(`(() => { const b = document.querySelector(${JSON.stringify(sel)}); if (!b) return null; b.scrollIntoView({ block: 'nearest' }); const r = b.getBoundingClientRect(); return { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) }; })()`);
    if (!at) return false;
    const m = (type, extra) => send('Input.dispatchMouseEvent', Object.assign({ type, x: at.x, y: at.y, button: 'left', clickCount: 1, pointerType: 'mouse' }, extra));
    await m('mouseMoved', { buttons: 0 });
    await m('mousePressed', { buttons: 1 });
    await m('mouseReleased', { buttons: 0 });
    return true;
  };
  // What has the focus: 'body', a reply box ('card:<id>' or 'general', ':ro' if read-only), or
  // the element (tag, #id, [data-action]).
  const focused = () => js(`(() => { const a = document.activeElement; if (!a || a === document.body) return 'body'; if (a.classList.contains('reply')) return (a.closest('#general') ? 'general' : 'card:' + document.getElementById('card').dataset.item) + (a.readOnly ? ':ro' : ''); return a.tagName + (a.id ? '#' + a.id : '') + (a.dataset.action ? '[' + a.dataset.action + ']' : ''); })()`);
  const text = (sel) => js(`(() => { const b = document.querySelector(${JSON.stringify(sel)}); return b && !b.closest('[hidden]') ? b.innerText : null; })()`);
  const card = () => js(`document.getElementById('card').dataset.item`);
  // Waits up to `ms` for `f`. A wait that times out is a failure of its own ("waited for
  // <what>"), so a case can never pass on a wait that proved nothing; `{ optional: true }`
  // (in place of or after `ms`) marks one whose timeout is meant. Returns whether it came.
  const waitFor = async (what, f, ms = 4000, opts = {}) => {
    if (typeof ms === 'object') [ms, opts] = [4000, ms];
    for (let t = 0; t < ms; t += 100) {
      if (await f()) return true;
      await sleep(100);
    }
    console.log('  (timed out waiting for', what + ')');
    if (!opts.optional) ok('waited for ' + what, false, null);
    return false;
  };
  // Doing and Up next only (Later and Recently closed rows share the .row class).
  const rowClick = (id) => js(`(() => { for (const b of document.querySelectorAll('#doing .row, #upnext .row')) if (b.querySelector('.row-id').innerText === ${JSON.stringify(id)}) { b.click(); return true; } return false; })()`);
  // The right-hand pane: General, or the card. toNext goes back to the card that was open
  // (its row), or the first row.
  const onGeneral = () => js(`!document.getElementById('general').hidden`);
  const toGeneral = async () => {
    await click('#general-row');
    await waitFor('General', onGeneral);
  };
  const toNext = () => js(`(() => {
    if (document.getElementById('general').hidden) return true;
    const id = document.getElementById('card').dataset.item;
    const rows = [...document.querySelectorAll('#doing .row, #upnext .row')];
    const r = rows.find((b) => b.querySelector('.row-id').innerText === id) || rows[0];
    if (r) r.click();
    return !!r;
  })()`);
  // An item's row anywhere in the list column (Doing, Up next, Later, Recently closed): its
  // unread badge text, '' when it has none, null when there is no row.
  const rowBadge = (id) => js(`(() => {
    const b = [...document.querySelectorAll('#list .row')].find((x) => { const i = x.querySelector('.row-id'); return i && i.innerText === ${JSON.stringify(id)}; });
    if (!b) return null;
    const c = b.querySelector('.unread-count');
    return c ? c.innerText : '';
  })()`);
  // The page's own connection, from the status detail.
  // Null until the page is drawn: right after Page.navigate the old document may still be there.
  const connTone = () => js(`(() => { const c = document.getElementById('conn'); return c ? c.dataset.tone || null : null; })()`);
  // Opens a closed item's card from Recently closed, listing the whole week first if need be.
  const openClosed = async (id) => {
    const sel = `#closed [data-closed-row="${id}"]`;
    if (!(await js(`!!document.querySelector(${JSON.stringify(sel)})`)) && (await js(`document.getElementById('closed-all').getAttribute('aria-expanded')`)) !== 'true') await click('#closed-all');
    await waitFor('closed row ' + id, async () => js(`!!document.querySelector(${JSON.stringify(sel)})`));
    await click(sel);
  };
  // Opens an item's card from Waiting (a waiting item, or a decided question), unfolding it first.
  const unfoldWaiting = async () => {
    if ((await js(`document.getElementById('waiting-toggle').getAttribute('aria-expanded')`)) !== 'true') await click('#waiting-toggle');
  };
  const openWaiting = async (id) => {
    const sel = `#waiting [data-waiting-row="${id}"]`;
    await unfoldWaiting();
    await waitFor('waiting row ' + id, async () => js(`!!document.querySelector(${JSON.stringify(sel)})`));
    await click(sel);
  };
  const typeInto = async (sel, v) => {
    await settled('typing into ' + sel);
    return typeIntoNow(sel, v);
  };
  const typeIntoNow = (sel, v) => js(`(() => { const t = document.querySelector(${JSON.stringify(sel)}); t.focus(); t.value = ${JSON.stringify(v)}; t.dispatchEvent(new Event('input')); return t.value; })()`);
  // MC_CHECK_SHOTS=<dir>: also saves a PNG at a few points, to look at the page. Off by default.
  const shot = async (name) => {
    if (!process.env.MC_CHECK_SHOTS) return;
    const r = await send('Page.captureScreenshot', { format: 'png' });
    if (r.result && r.result.data) fs.writeFileSync(path.join(process.env.MC_CHECK_SHOTS, name + '.png'), Buffer.from(r.result.data, 'base64'));
  };
  const inbox = () => run(['inbox', 'read']);
  const findEvent = (pred) => (inbox().events || []).find(pred);

  await send('Page.enable');
  if (cpuRate > 1) await send('Emulation.setCPUThrottlingRate', { rate: cpuRate });
  const fetchPatterns = [{ urlPattern: '*/events*', requestStage: 'Request' }, { urlPattern: '*/presence*', requestStage: 'Request' }].concat(slowMs ? [{ urlPattern: '*/events*', requestStage: 'Response' }] : []);
  await send('Fetch.enable', { patterns: fetchPatterns });
  // Notification permission starts undecided; the page's first click asks, and the answer is yes.
  await send('Page.addScriptToEvaluateOnNewDocument', {
    source: `
    window.__notes = [];
    // Focus is the check's to say (headless windows may not report it); U turns it off and on.
    window.__focused = true;
    Document.prototype.hasFocus = function () { return window.__focused; };
    let perm = 'default';
    window.__noteBodies = [];
    window.Notification = function (title, o) { window.__notes.push(title); window.__noteBodies.push(o && o.body); };
    Object.defineProperty(window.Notification, 'permission', { get: () => perm });
    window.Notification.requestPermission = () => new Promise((r) => setTimeout(() => { perm = 'granted'; r(perm); }, 200));
    // The page's requests in flight (not the stream), for settled(): one counts until the page
    // has read its answer, and one task more, so what the page does with it (busy cleared, the
    // undo recorded, the render) is done. An answer never read stops counting after 1 s.
    window.__inflight = 0;
    const realFetch = window.fetch.bind(window);
    window.fetch = function (input, init) {
      const url = typeof input === 'string' ? input : (input && input.url) || '';
      // The live stream, through a hold: while __holdStream is set its frames are kept back;
      // __dropStream then ends it with them unread, and the page reconnects (W's seen race).
      if (new URL(url, location.href).pathname === '/stream')
        return realFetch(input, init).then((res) => {
          if (!res.body) return res;
          let ctl;
          const ts = new TransformStream({
            start(c) { ctl = c; },
            transform(chunk, c) { if (!window.__holdStream) c.enqueue(chunk); },
          });
          window.__dropStream = () => { window.__holdStream = false; ctl.error(new TypeError('dropped by the check')); };
          // A state frame of the check's own (UN's stale frame), as the hub sends one.
          window.__injectFrame = (body) => ctl.enqueue(new TextEncoder().encode('event: state\\ndata: ' + JSON.stringify(body) + '\\n\\n'));
          return new Response(res.body.pipeThrough(ts), { status: res.status, statusText: res.statusText, headers: res.headers });
        });
      window.__inflight++;
      // What is in flight, for a failure's detail.
      const what = ((init && init.method) || 'GET') + ' ' + new URL(url, location.href).pathname;
      window.__inflightList = (window.__inflightList || []).concat([what]);
      let over = false;
      const end = () => { if (!over) { over = true; setTimeout(() => { window.__inflight--; const i = window.__inflightList.indexOf(what); if (i >= 0) window.__inflightList.splice(i, 1); }, 0); } };
      return realFetch(input, init).then((res) => {
        for (const m of ['json', 'text', 'arrayBuffer', 'blob']) {
          const f = res[m].bind(res);
          res[m] = () => f().then((v) => { end(); return v; }, (e) => { end(); throw e; });
        }
        setTimeout(end, 1000);
        return res;
      }, (e) => { end(); throw e; });
    };
  `,
  });
  await send('Page.navigate', { url: run(['open', '--print']).url });
  await waitFor('live', async () => (await connTone()) === 'ok');
  await sleep(500);
  // Motion as on a Mac with Reduce Motion off, whatever the machine's setting (a CI runner may
  // have it on, and the phone drag's slide is turned off by it). PD's reduced-motion case asks
  // for `reduce` itself.
  console.log('  (this machine: prefers-reduced-motion: reduce is ' + (await js(`matchMedia('(prefers-reduced-motion: reduce)').matches`)) + '; the check uses no-preference)');
  await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }] });

  // --- 14: an alert before the permission is answered -----------------------------------------
  const above = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Hotfix the login loop', why: 'prod is down', urgency: { level: 'now' }, position: 1 }));
  const hot = above.item.id;
  await waitFor('banner', async () => (await text('#alert')) !== null);
  ok('14 banner shows while permission is undecided', (await text('#alert')) !== null, await text('#alert'));
  const bannerText = (await text('#alert')) || '';
  ok('14 the banner names the item and says it is marked now', /^Marked now:/.test(bannerText) && bannerText.includes(hot) && bannerText.includes('Hotfix the login loop') && !/ranked above/i.test(bannerText), bannerText);
  await shot('alert-banner');
  ok('14 not marked shown before the permission is answered', (await js(`localStorage.getItem('alerted:${hot}')`)) === null, null);
  ok('14 no notification yet', (await js('window.__notes.length')) === 0, await js('window.__notes'));
  await js(`document.body.click()`);
  await waitFor('notification', async () => (await js('window.__notes.length')) > 0);
  ok('14 notification after permission granted', (await js('window.__notes.length')) === 1, await js('window.__notes'));
  ok('14 marked shown after', (await js(`localStorage.getItem('alerted:${hot}')`)) !== null, null);
  ok('14 the notification body says marked now', (await js('window.__noteBodies || []')).every((b) => b === 'Marked now.'), await js('window.__noteBodies'));
  await click('#alert button:not(.primary)');
  // Today, at the top, above the open card: no banner, no notification.
  const notesBefore = await js('window.__notes.length');
  const todayTop = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Today at the top', why: 'not urgent', urgency: { level: 'today' }, position: 1 })).item.id;
  await sleep(1500);
  ok('14 an item added at today above the open card raises nothing', (await text('#alert')) === null && (await js('window.__notes.length')) === notesBefore, await text('#alert'));
  run(['item', 'close', todayTop], JSON.stringify({ state: 'withdrawn', receipt: 'alert check' }));

  // --- 1: a decision binds to the wording the user saw ------------------------------------------
  await rowClick('Q-1');
  await waitFor('Q-1 card', async () => (await card()) === 'Q-1');
  const words = 'Postgres, and keep MySQL for reports  \n  ';
  await typeInto('#card textarea', words);
  const v = run(['item', 'show', 'Q-1']).item.version;
  run(['item', 'update', 'Q-1', '--version', String(v)], JSON.stringify({ ask: 'Postgres, MySQL or SQLite?' }));
  await waitFor('changed notice', async () => (await text('#card .changed')) !== null);
  ok('1 changed notice on a wording change', /question changed, review before deciding/.test((await text('#card .changed')) || ''), await text('#card .changed'));
  ok('1 draft kept on wording change', (await js(`document.querySelector('#card textarea').value`)) === words, null);
  await click('#card [data-action=decide]');
  await waitFor('refusal', async () => /changed since you saw it/.test((await text('#flash')) || ''));
  ok('1 decide on unseen wording refused (409 changed)', /changed since you saw it/.test((await text('#flash')) || ''), await text('#flash'));
  ok('1 draft kept after refusal', (await js(`document.querySelector('#card textarea').value`)) === words, null);
  ok('1 notice still there after refusal', (await text('#card .changed')) !== null, null);
  ok('1 Q-1 still open in store', run(['item', 'show', 'Q-1']).item.state === 'open', null);
  await click('#card [data-reviewed]');
  await click('#card [data-action=decide]');
  await waitFor('decided', async () => run(['item', 'show', 'Q-1']).item.state === 'decided');
  const q1 = run(['item', 'show', 'Q-1']).item;
  ok('1 decide after review saved', q1.state === 'decided', q1.state);
  ok('10 decision text exact, trailing whitespace kept', q1.decision && q1.decision.text === words, q1.decision);

  // --- 4: the blocker on a decided question in Waiting; Open switches to All -------------------
  const dec = findEvent((e) => e.itemId === 'Q-1' && e.type === 'decide');
  const term = run(['item', 'add', '--answers', dec.id], JSON.stringify({
    kind: 'do', title: 'Approve the migration in worker-3', why: 'refused from here', urgency: { level: 'today' }, blocks: 'Q-1',
    terminal: { session: 'worker-3', command: 'tmux attach -t worker-3', sentence: 'Yes, run the migration.' },
  }));
  const blocker = term.item.id;
  await click('#filters [data-filter=question]');
  await unfoldWaiting();
  await waitFor('waiting blocker line', async () => (await text(`#waiting [data-open-blocker="${blocker}"]`)) !== null);
  const waitingQ1 = await js(`[...document.querySelectorAll('#waiting .waiting-item')].map((l) => l.innerText).find((t) => t.includes('Q-1')) || ''`);
  ok('4 decided question shows its blocker in Waiting', /Waiting on your terminal OK/.test(waitingQ1) && waitingQ1.includes('Open ' + blocker), waitingQ1);
  ok('4 decided question is not in Recently closed', (await js(`!!document.querySelector('#closed [data-closed-row="Q-1"]')`)) === false, null);
  await click(`#waiting [data-open-blocker="${blocker}"]`);
  await sleep(300);
  ok('4 Open blocker switches the filter to All', (await js(`document.querySelector('#filters [data-filter=all]').getAttribute('aria-pressed')`)) === 'true', null);
  ok('4 Open blocker opens the blocker card', (await card()) === blocker, await card());

  // --- 9: a remote close leaves the open card open, closed and pinned (hotfix 2: only this
  // page's own action moves on) ------------------------------------------------------------------
  const order = async () => js(`[...document.querySelectorAll('.row .row-id')].map((x) => x.innerText)`);
  await rowClick('D-3');
  await waitFor('D-3 card', async () => (await card()) === 'D-3');
  const before = await order();
  const expected = before[before.indexOf('D-3') + 1];
  run(['item', 'close', 'D-3'], JSON.stringify({ state: 'done', receipt: 'README tidied in PR 12' }));
  await waitFor('D-3 closed on its card', async () => (await js(`((document.querySelector('#card .card-head .tag') || {}).innerText || '')`)) === 'done');
  ok('9 a remote close leaves the card open, now closed (Reopen)', (await card()) === 'D-3' && (await js(`!!document.querySelector('#card [data-action="reopen"]')`)), { before, card: await card() });
  // Pinned: a new item ranked first does not move it.
  run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Another urgent thing', why: 'x', urgency: { level: 'today' }, position: 1 }));
  await sleep(1200);
  ok('9 the card stays pinned', (await card()) === 'D-3', await card());
  // Opening something else ends the pin.
  await rowClick(expected);
  await waitFor('card ' + expected, async () => (await card()) === expected);

  // --- 17: receipt on the card; link host in any case -------------------------------------------
  run(['say', '--note'], JSON.stringify({ itemId: 'D-3', text: 'Tidied.' }));
  // A closed item's row in Recently closed shows its unread count, like a queue row.
  await waitFor('D-3 closed badge', async () => (await rowBadge('D-3')) === '1');
  ok('17 a closed item\'s row shows its unread badge', (await rowBadge('D-3')) === '1', await rowBadge('D-3'));
  await openClosed('D-3');
  await waitFor('D-3 card', async () => (await card()) === 'D-3');
  ok('17 receipt shown on the card', (await text('#card .receipt')) === 'Receipt: README tidied in PR 12', await text('#card .receipt'));
  await openWaiting('Q-1');
  await waitFor('Q-1 card', async () => (await card()) === 'Q-1');
  ok('17 link with an upper-case host becomes a link', (await js(`(document.querySelector('#card .links a') || {}).href`)) === 'https://github.com/acme/spec', await js(`document.querySelector('#card .links').innerHTML`));

  // --- 8: presence is the last activity only: no open card is reported or stored ---------------
  const currentItem = () => execFileSync('sqlite3', [state + '/mc.db', "SELECT count(*) FROM settings WHERE key IN ('current_item', 'current_item_at')"]).toString().trim();
  await toNext();
  await sleep(600);
  await toGeneral();
  await sleep(600);
  const reports = requests.filter((r) => r.path === '/presence');
  ok('8 every presence report is the activity time alone (no open card, no sentAt)', reports.length > 0 && reports.every((r) => r.body && Object.keys(r.body).join() === 'activeAt' && !isNaN(Date.parse(r.body.activeAt))), reports.slice(-3));
  ok('8 the hub stores no open card', currentItem() === '0', currentItem());

  // --- 3: unknown outcomes: Recently closed, header, card, general thread ------------------------
  await toNext();
  await rowClick('R-4');
  await waitFor('R-4 card', async () => (await card()) === 'R-4');
  const r4rev = run(['item', 'show', 'R-4']).item.contentRev;
  await click('#card [data-action=done]');
  await waitFor('R-4 done', async () => run(['item', 'show', 'R-4']).item.state === 'done');
  const doneBody = requests.map((r) => r.body).find((b) => b && b.type === 'done' && b.itemId === 'R-4');
  ok('1 a state action carries the contentRev shown (' + r4rev + ')', doneBody && doneBody.seenVersion === r4rev, doneBody);
  const doneEv = findEvent((e) => e.itemId === 'R-4' && e.type === 'done');
  run(['inbox', 'close', doneEv.id, '--outcome', 'unknown', '--note', 'the merge state is unclear']);
  await waitFor('closed unknown', async () => (await text('#closed [data-open-closed="R-4"]')) !== null);
  // R-4's closed row was there before the outcome: wait for what is read, the outcome and the header.
  await waitFor('the outcome on the closed row', async () => /the merge state is unclear/.test(await js(`[...document.querySelectorAll('#closed .closed-item')].map((l) => l.innerText).find((t) => t.includes('R-4')) || ''`)), 6000);
  await waitFor('the header count', async () => /1 outcome unknown/.test((await text('#unknowns')) || ''), 6000);
  const closedR4 = await js(`[...document.querySelectorAll('#closed .closed-item')].map((l) => l.innerText).find((t) => t.includes('R-4')) || ''`);
  ok('3 unknown shown on a closed item in Recently closed', /outcome unknown/i.test(closedR4) && /the merge state is unclear/.test(closedR4), closedR4);
  ok('3 header count with a link', /1 outcome unknown/.test((await text('#unknowns')) || '') && (await text('#unknowns [data-unknown="R-4"]')) === 'R-4', await text('#unknowns'));
  await rowClick(expected);
  await click('#unknowns [data-unknown="R-4"]');
  await waitFor('R-4 card', async () => (await card()) === 'R-4');
  ok('3 header link opens the card with Outcome unknown', /Outcome unknown/.test((await text('#card .unknown')) || ''), await text('#card .unknown'));
  await click('#closed [data-open-closed="R-4"]');
  ok('3 Recently closed link opens the card', (await card()) === 'R-4', await card());
  // General thread.
  await toGeneral();
  await waitFor('general box', async () => (await js(`!!document.querySelector('#general-composer textarea')`)));
  await typeInto('#general-composer textarea', 'Did the deploy finish?');
  await click('#general-composer [data-action=reply]');
  await waitFor('general event', async () => !!findEvent((e) => !e.itemId && e.type === 'message'));
  const gen = findEvent((e) => !e.itemId && e.type === 'message');
  run(['inbox', 'close', gen.id, '--outcome', 'unknown', '--note', 'no access to the deploy log']);
  await waitFor('general unknown', async () => /no access to the deploy log/.test((await text('#general-thread')) || ''));
  // The thread and the header are drawn from different answers: wait for the header too.
  await waitFor('the header count', async () => /2 outcomes unknown/.test((await text('#unknowns')) || ''), 6000);
  ok('3 general-thread unknown shown on its message', /Outcome unknown: no access to the deploy log/.test((await text('#general-thread .unknown')) || ''), await text('#general-thread'));
  ok('3 header counts it with a General link', /2 outcomes unknown/.test((await text('#unknowns')) || '') && (await text('#unknowns [data-unknown="general"]')) === 'General', await text('#unknowns'));
  // Resolved: a later Reply that the agent answers. The first message shows that outcome.
  await typeInto('#general-composer textarea', 'Is it done now?');
  await click('#general-composer [data-action=reply]');
  await waitFor('second general event', async () => !!findEvent((e) => !e.itemId && e.type === 'message'));
  const gen2 = findEvent((e) => !e.itemId && e.type === 'message');
  run(['say', '--answers', gen2.id], JSON.stringify({ text: 'Yes: deployed at 10:02.' }));
  await waitFor('resolved', async () => (await text('#general-thread .unknown')) === null);
  await waitFor('the header count drops', async () => /^1 outcome unknown/.test((await text('#unknowns')) || '') && (await text('#unknowns [data-unknown="general"]')) === null, 6000);
  const firstMsg = await js(`[...document.querySelectorAll('#general-thread .msg.from-user')].map((m) => m.innerText).find((t) => t.includes('Did the deploy finish?')) || ''`);
  ok('3 a resolved message no longer reads Outcome unknown, and shows the later outcome', !/unknown/i.test(firstMsg) && /answered/.test(firstMsg), firstMsg);
  ok('3 the header count drops to the one left', /^1 outcome unknown/.test((await text('#unknowns')) || '') && (await text('#unknowns [data-unknown="general"]')) === null, await text('#unknowns'));
  // An item that aged out of Recently closed: its header link opens a card with the warning.
  const old = new Date(Date.now() - 10 * 86400000).toISOString().replace(/\.\d+Z$/, '.000Z');
  execFileSync('sqlite3', [state + '/mc.db', `UPDATE items SET created_at = '${old}', updated_at = '${old}', closed_at = '${old}' WHERE id = 'R-4';`]);
  await toNext();
  await waitFor('R-4 aged out', async () => !(await js(`document.getElementById('closed').innerText`)).includes('R-4'));
  ok('3 R-4 left Recently closed', !(await js(`document.getElementById('closed').innerText`)).includes('R-4'), null);
  // Start from another card (a row that is in the queue), so the wait below sees the link work.
  const other = (await js(`[...document.querySelectorAll('.row .row-id')].map((x) => x.innerText)`)).find((x) => x !== 'R-4');
  await rowClick(other);
  await waitFor('another card', async () => (await card()) === other);
  ok('3 (setup) another card is open before the header link', (await card()) === other, await card());
  await click('#unknowns [data-unknown="R-4"]');
  await waitFor('R-4 card', async () => (await card()) === 'R-4');
  await waitFor('R-4 warning', async () => (await text('#card .unknown')) !== null);
  ok('3 the header link opens an aged-out item with its warning', /Outcome unknown: the merge state is unclear/.test((await text('#card .unknown')) || ''), await text('#card .unknown'));
  // A row picked while that link's fetch is still on its way wins: the late fetch does not
  // take the card back.
  await js(`(() => {
    document.querySelector('#unknowns [data-unknown="R-4"]').click();
    for (const b of document.querySelectorAll('.row')) if (b.querySelector('.row-id').innerText === ${JSON.stringify(other)}) b.click();
  })()`);
  await sleep(1000);
  ok('3 a card picked during the link\'s fetch stays open', (await card()) === other, await card());

  // --- 1: a decision draft keeps its revision across a reload -----------------------------------
  await rowClick('Q-5');
  await waitFor('Q-5 card', async () => (await card()) === 'Q-5');
  await typeInto('#card textarea', 'Yes, ship on Friday');
  ok('1 the draft keeps the revision it was written against', (await js(`localStorage.getItem('rev:Q-5')`)) === '1', await js(`localStorage.getItem('rev:Q-5')`));
  const v5 = run(['item', 'show', 'Q-5']).item.version;
  run(['item', 'update', 'Q-5', '--version', String(v5)], JSON.stringify({ ask: 'Ship on Friday, or wait for Monday?' }));
  await send('Page.reload');
  await sleep(800);
  await waitFor('live after reload', async () => (await connTone()) === 'ok');
  await rowClick('Q-5');
  await waitFor('Q-5 card again', async () => (await card()) === 'Q-5');
  ok('1 after a reload the draft is back and the card says the question changed', (await js(`document.querySelector('#card textarea').value`)) === 'Yes, ship on Friday' && (await text('#card .changed')) !== null, await text('#card .changed'));
  await click('#card [data-action=decide]');
  await waitFor('refusal after reload', async () => /changed since you saw it/.test((await text('#flash')) || ''));
  ok('1 a decision from the reloaded draft is refused', run(['item', 'show', 'Q-5']).item.state === 'open' && /changed since you saw it/.test((await text('#flash')) || ''), await text('#flash'));
  await toGeneral();
  await waitFor('general box again', async () => (await js(`!!document.querySelector('#general-composer textarea')`)));

  // --- 10: a send in doubt is kept, locked, and resent with its id after a reload --------------
  failEvents = true;
  const msg = 'Second message, exact  \n';
  await typeInto('#general-composer textarea', msg);
  await click('#general-composer [data-action=reply]');
  await sleep(1500);
  const kept = await js(`Object.keys(localStorage).filter((k) => k.startsWith('pending:')).map((k) => JSON.parse(localStorage.getItem(k)))`);
  ok('10 the event is kept in localStorage while in doubt', kept.length === 1 && kept[0].body.payload.text === msg, kept);
  ok('10 the box is locked and says so', (await js(`document.querySelector('#general-composer textarea').readOnly`)) && (await text('#general-composer .sending-note')) === 'Sending…', await text('#general-composer .sending-note'));
  failEvents = false;
  await send('Page.reload');
  await sleep(800);
  await waitFor('live again', async () => (await connTone()) === 'ok');
  await waitFor('resent', async () => (await js(`Object.keys(localStorage).filter((k) => k.startsWith('pending:')).length`)) === 0, 8000);
  const exported = run(['export']);
  const sent = (exported.messages || []).filter((m) => m.text === msg);
  ok('10 resent after reload with the same id, saved once', sent.length === 1 && sent[0].eventId === kept[0].body.id, sent);
  ok('10 only the sent text left the draft', (await js(`localStorage.getItem('draft:general')`)) === null, await js(`localStorage.getItem('draft:general')`));

  // --- 17: Up next ids never wrap ---------------------------------------------------------------
  await toNext();
  await send('Emulation.setDeviceMetricsOverride', { width: 380, height: 800, deviceScaleFactor: 1, mobile: false });
  await sleep(300);
  const wraps = await js(`[...document.querySelectorAll('.row .row-id')].map((x) => ({ id: x.innerText, h: x.getBoundingClientRect().height, lh: parseFloat(getComputedStyle(x).lineHeight) || 20, over: x.scrollWidth > x.clientWidth + 1, tags: x.closest('.row').querySelectorAll('.tag').length })).filter((r) => r.h > r.lh * 1.5 || r.over)`);
  await shot('narrow-380');
  ok('17 no row id wraps at 380 px', wraps.length === 0, wraps);
  const narrow = await js(`({ page: document.documentElement.scrollWidth, list: Math.round(document.querySelector('.layout > .list').getBoundingClientRect().width), titles: [...document.querySelectorAll('.row-title')].filter((t) => t.getBoundingClientRect().height > (parseFloat(getComputedStyle(t).lineHeight) || 20) * 1.5).length })`);
  ok('17 at 380 px the list fits the window (one column) and titles stay on one line', narrow.page <= 380 && narrow.list <= 380 && narrow.titles === 0, narrow);
  await send('Emulation.clearDeviceMetricsOverride');

  // --- K: keyboard (slice 6, as in Slack): Enter is Reply, Shift+Enter a new line, Ctrl+Enter
  // is Done, Ctrl+Shift+Enter nothing; focus returns to the box --
  const k1 = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Key test one', why: 'keys', urgency: { level: 'whenever' } })).item.id;
  const k2 = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Key test two', why: 'keys', urgency: { level: 'whenever' } })).item.id;
  const key = async (k, mods, extra) => {
    await settled('the key ' + k);
    return Promise.all(['keyDown', 'keyUp'].map((type) => send('Input.dispatchKeyEvent', Object.assign({ type, key: k, modifiers: mods }, extra || {}))));
  };
  const enter = { code: 'Enter', windowsVirtualKeyCode: 13 };
  const stateOf = (id) => (run(['export']).items || []).find((i) => i.id === id).state;
  const boxFocused = () => js(`(() => { const a = document.activeElement; return !!a && a.classList.contains('reply') && !!a.closest('#card') && !a.readOnly; })()`);
  await toNext();
  await waitFor('key items listed', async () => rowClick(k1));
  await waitFor('card ' + k1, async () => (await card()) === k1);
  const keyText = 'Sent with the keyboard';
  const kBox = '#card .card-composer textarea';
  const enterText = Object.assign({ text: '\r' }, enter);
  const msgCount = () => (run(['export']).messages || []).length;
  await typeInto(kBox, keyText);
  await key('Enter', 0, enterText);
  await waitFor('keyboard reply saved', async () => (run(['export']).messages || []).some((m) => m.text === keyText && m.itemId === k1));
  ok('K Enter in the box sends a Reply, the words as typed', (run(['export']).messages || []).some((m) => m.text === keyText && m.itemId === k1), null);
  ok('K the box has focus again after Reply, and empty', (await waitFor('focus after reply', boxFocused)) && (await js(`document.querySelector('${kBox}').value`)) === '', await js('document.activeElement && document.activeElement.outerHTML.slice(0, 80)'));
  // Shift+Enter: a new line, nothing sent.
  const kBefore = msgCount();
  await typeInto(kBox, 'line one');
  await key('Enter', 8, enterText);
  await sleep(800);
  ok('K Shift+Enter is a new line and sends nothing', (await js(`document.querySelector('${kBox}').value`)) === 'line one\n' && msgCount() === kBefore, await js(`document.querySelector('${kBox}').value`));
  // Enter on an empty box: nothing, not even a new line.
  await typeInto(kBox, '');
  await key('Enter', 0, enterText);
  await sleep(800);
  ok('K Enter in an empty box (no pictures) does nothing', (await js(`document.querySelector('${kBox}').value`)) === '' && msgCount() === kBefore, { value: await js(`document.querySelector('${kBox}').value`), sent: msgCount() - kBefore });
  // Enter while an input method composes a character is the input method's.
  await typeInto(kBox, 'かな');
  await js(`document.querySelector('${kBox}').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', isComposing: true, bubbles: true, cancelable: true }))`);
  await js(`document.querySelector('${kBox}').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 229, bubbles: true, cancelable: true }))`);
  await sleep(800);
  ok('K Enter while composing (isComposing, or key code 229) sends nothing', msgCount() === kBefore && (await js(`document.querySelector('${kBox}').value`)) === 'かな', msgCount() - kBefore);
  // The buttons show their keys; their titles say them too.
  const kLabels = await js(`(() => { const b = (a) => document.querySelector('#card .card-composer [data-action="' + a + '"]'); const k = (x) => (x && x.querySelector('.kbd') ? x.querySelector('.kbd').innerText : null); const v = (x) => !!x && getComputedStyle(x.querySelector('.kbd')).display !== 'none'; return { reply: k(b('reply')), replyTitle: b('reply').title, done: k(b('done')), doneTitle: b('done').title, shown: v(b('reply')) && v(b('done')), hint: null }; })()`);
  ok('K Reply shows ↩ and Done shows ⌘↩, on the buttons and in their titles', kLabels.reply === '↩' && kLabels.replyTitle === 'Reply (↩)' && kLabels.done === '⌘↩' && kLabels.doneTitle === 'Done (⌘↩)' && kLabels.shown, kLabels);
  await typeInto(kBox, '');
  await pointerClick('#card .card-composer [data-action=done]');
  await waitFor(k1 + ' done', async () => stateOf(k1) === 'done');
  ok('K a click on Done is Done', stateOf(k1) === 'done', stateOf(k1));
  ok('K the next card\'s box has focus after a clicked Done', await waitFor('focus after done', async () => (await card()) !== k1 && (await boxFocused())), { card: await card(), focus: await focused() });
  await waitFor('row ' + k2, async () => rowClick(k2));
  await waitFor('card ' + k2, async () => (await card()) === k2);
  // Ctrl+Shift+Enter: nothing any more.
  const k2Draft = 'Draft kept on Done';
  await typeInto(kBox, k2Draft);
  const k2Before = msgCount();
  await key('Enter', 2 | 8, enter);
  await sleep(800);
  ok('K Ctrl+Shift+Enter does nothing', stateOf(k2) === 'open' && msgCount() === k2Before && (await js(`document.querySelector('${kBox}').value`)) === k2Draft, stateOf(k2));
  // Ctrl+Enter in the box is Done; the words in the box are neither sent nor dropped.
  await key('Enter', 2, enter);
  await waitFor(k2 + ' done', async () => stateOf(k2) === 'done');
  await sleep(300);
  ok('K Ctrl+Enter in the box is Done', stateOf(k2) === 'done', stateOf(k2));
  // As every state button (TDD "Typed text is never lost to a button"): the draft goes first as
  // a Reply, then Done.
  ok('K Done by Ctrl+Enter sends the draft first as a Reply, as the Done button does', (run(['export']).messages || []).some((m) => m.text === k2Draft && m.itemId === k2) && !(await js(`localStorage.getItem('draft:${k2}')`)), { sent: msgCount() - k2Before, kept: await js(`localStorage.getItem('draft:${k2}')`) });

  // --- F: ⌘↩ is the card's final action: Decide on a question, Done otherwise, nothing on General --
  const evs = () => run(['export']).events || [];
  const fq = run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'Final key question', why: 'keys', urgency: { level: 'whenever' }, ask: 'Ship it?', options: [{ id: 'yes', label: 'Yes' }, { id: 'no', label: 'No' }] })).item.id;
  const decidesOf = (id) => evs().filter((e) => e.itemId === id && e.type === 'decide');
  await waitFor('row ' + fq, async () => rowClick(fq));
  await waitFor('card ' + fq, async () => (await card()) === fq);
  const fqBox = '#card .card-composer textarea';
  await js(`(() => { const t = document.querySelector(${JSON.stringify(fqBox)}); t.value = ''; t.dispatchEvent(new Event('input')); t.blur(); })()`);
  // D outside a text field: never a decision.
  const fBefore = evs().length;
  await key('d', 0, { code: 'KeyD', text: 'd', windowsVirtualKeyCode: 68 });
  await sleep(1200);
  ok('F D on a question sends nothing', evs().length === fBefore && stateOf(fq) === 'open' && (await card()) === fq, { events: evs().length - fBefore, state: stateOf(fq) });
  // ⌘↩ with an empty box decides with no words (part C), on another question.
  const fq0 = run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'Final key, no words', why: 'keys', urgency: { level: 'whenever' }, ask: 'Ship it?', options: [{ id: 'yes', label: 'Yes' }] })).item.id;
  await waitFor('row ' + fq0, async () => rowClick(fq0));
  await waitFor('card ' + fq0, async () => (await card()) === fq0);
  await typeInto(fqBox, '');
  await key('Enter', 2, enter);
  await waitFor(fq0 + ' decided', async () => stateOf(fq0) === 'decided');
  await sleep(300);
  const fd0 = decidesOf(fq0);
  ok('F Ctrl+Enter with an empty box decides, with no words and no option', stateOf(fq0) === 'decided' && fd0.length === 1 && JSON.stringify(fd0[0].payload) === '{}' && !(await js(`!!document.querySelector('#card .decide-hint:not([hidden])')`)), fd0.map((e) => e.payload));
  await waitFor('row ' + fq, async () => rowClick(fq));
  await waitFor('card ' + fq + ' again', async () => (await card()) === fq);
  // With text: exactly one decide, with the words as typed, and the card moves on.
  const fWords = 'Yes, ship it on Friday  ';
  await typeInto(fqBox, fWords);
  const fLabels = await js(`(() => { const b = document.querySelector('#card .card-composer [data-action="decide"]'); return { key: b.querySelector('.kbd') && b.querySelector('.kbd').innerText, title: b.title, hint: ([...document.querySelectorAll('#card p.hint')].find((h) => /keeps discussing/.test(h.innerText)) || {}).innerText }; })()`);
  ok('F the Decide button shows ⌘↩, and the hint names Enter and ⌘↩', fLabels.key === '⌘↩' && fLabels.title === 'Decide (⌘↩)' && fLabels.hint === 'Reply ↩ keeps discussing. Decide ⌘↩ closes it with your words.', fLabels);
  await key('Enter', 2, enter);
  await waitFor(fq + ' decided', async () => stateOf(fq) === 'decided');
  await sleep(600);
  const fd = decidesOf(fq);
  ok('F Ctrl+Enter on a question with text sends exactly one decide with that text', fd.length === 1 && fd[0].payload.text === fWords && !fd[0].payload.optionId, fd.map((e) => e.payload));
  ok('F the question is decided and its card closes', stateOf(fq) === 'decided' && (await waitFor('card moved on', async () => (await card()) !== fq)), { state: stateOf(fq), card: await card() });
  // A do card: still Done.
  const fd2 = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Final key do', why: 'keys', urgency: { level: 'whenever' } })).item.id;
  await waitFor('row ' + fd2, async () => rowClick(fd2));
  await waitFor('card ' + fd2, async () => (await card()) === fd2);
  await js('document.activeElement && document.activeElement.blur()');
  await key('Enter', 2, enter);
  await waitFor(fd2 + ' done', async () => stateOf(fd2) === 'done');
  ok('F Ctrl+Enter outside a text field on a do card is Done', stateOf(fd2) === 'done' && decidesOf(fd2).length === 0, stateOf(fd2));
  // On General: nothing, not even on the card hidden behind it.
  const fg = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Behind General', why: 'keys', urgency: { level: 'whenever' } })).item.id;
  await waitFor('row ' + fg, async () => rowClick(fg));
  await waitFor('card ' + fg, async () => (await card()) === fg);
  await toGeneral();
  await waitFor('general', onGeneral);
  const fBeforeG = evs().length;
  await js('document.activeElement && document.activeElement.blur()');
  await key('Enter', 2, enter);
  await key('d', 0, { code: 'KeyD', text: 'd', windowsVirtualKeyCode: 68 });
  await typeInto('#general .card-composer textarea', 'Typed in General');
  await key('Enter', 2, enter);
  await sleep(1200);
  ok('F on General, Ctrl+Enter and D do nothing; the words stay', evs().length === fBeforeG && stateOf(fg) === 'open' && (await onGeneral()) && (await js(`document.querySelector('#general .card-composer textarea').value`)) === 'Typed in General', { events: evs().length - fBeforeG, state: stateOf(fg) });
  // Enter in General's box sends; Shift+Enter there is a new line.
  await typeInto('#general .card-composer textarea', 'From General');
  await key('Enter', 8, enterText);
  await sleep(500);
  const gNewline = await js(`document.querySelector('#general .card-composer textarea').value`);
  await key('Enter', 0, enterText);
  const gSent = await waitFor('general by Enter', async () => (run(['export']).messages || []).some((m) => m.text.trimEnd() === 'From General' && !m.itemId));
  ok('F Enter in General\'s box sends it (Shift+Enter made a new line first)', gNewline === 'From General\n' && gSent && stateOf(fg) === 'open', { gNewline, gSent });
  await toNext();

  // --- U: unread: General's badge, each item row's badge, the title ---------------------------
  const gBadge = () => text('#general-unread');
  const title = () => js('document.title');
  const typeKey = (ch) => key(ch, 0, { code: 'Key' + ch.toUpperCase(), text: ch, windowsVirtualKeyCode: ch.toUpperCase().charCodeAt(0) });
  await toNext();
  await waitFor('no unread', async () => (await gBadge()) === null && !(await title()).startsWith('('));
  ok('U (setup) nothing unread, the window has focus', (await gBadge()) === null && (await js('document.hasFocus() && document.visibilityState')) === 'visible', { badge: await gBadge(), title: await title() });
  run(['say'], JSON.stringify({ text: 'Unread in general' }));
  await waitFor('badge 1', async () => (await gBadge()) === '1');
  ok('U a message from the agent in general, on a card: the General row shows 1', (await gBadge()) === '1', await gBadge());
  ok('U and the title starts with (1)', (await title()).startsWith('(1) '), await title());
  ok('U the General row previews the last message', (await text('#general-preview')) === 'Unread in general', await text('#general-preview'));
  await key('g', 4, { code: 'KeyG', windowsVirtualKeyCode: 71 });
  await waitFor('general by key', onGeneral);
  ok('U ⌘G opens General in the card\'s place', (await onGeneral()) && (await js(`document.getElementById('card').hidden`)), null);
  await waitFor('badge cleared', async () => (await gBadge()) === null);
  ok('U on General the badge clears and the title is restored', (await gBadge()) === null && !(await title()).startsWith('('), { badge: await gBadge(), title: await title() });
  await toNext();
  await waitFor('next again', async () => !(await onGeneral()));
  // An item thread whose card is not open: its row shows the count.
  const uItem = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Unread item', why: 'unread', urgency: { level: 'whenever' } })).item.id;
  await waitFor('row ' + uItem, async () => (await rowBadge(uItem)) !== null);
  ok('U (setup) another card is open', (await card()) !== uItem, await card());
  run(['say'], JSON.stringify({ itemId: uItem, text: 'Unread in the item' }));
  await waitFor('row badge 1', async () => (await rowBadge(uItem)) === '1');
  ok('U a message from the agent in a thread whose card is not open: its row shows 1', (await rowBadge(uItem)) === '1', await rowBadge(uItem));
  ok('U and the title counts it, General does not', (await title()).startsWith('(1) ') && (await gBadge()) === null, { title: await title(), general: await gBadge() });
  ok('U the row\'s label says so', /1 new from Ada/.test((await js(`[...document.querySelectorAll('#list .row')].find((b) => b.querySelector('.row-id').innerText === ${JSON.stringify(uItem)}).getAttribute('aria-label')`)) || ''), null);
  await rowClick(uItem);
  await waitFor('card ' + uItem, async () => (await card()) === uItem);
  await waitFor('cleared on open', async () => (await rowBadge(uItem)) === '' && !(await title()).startsWith('('));
  ok('U opening the card clears its row and the title', (await card()) === uItem && (await rowBadge(uItem)) === '' && !(await title()).startsWith('('), { row: await rowBadge(uItem), title: await title() });
  // A message in the open card's thread is seen at once.
  run(['say'], JSON.stringify({ itemId: uItem, text: 'Into the open card' }));
  await waitFor('in the card', async () => /Into the open card/.test((await text('#card .card-thread')) || ''));
  await sleep(500);
  ok('U a message in the open card\'s thread adds nothing', (await rowBadge(uItem)) === '' && !(await title()).startsWith('('), { row: await rowBadge(uItem), title: await title() });
  // The window loses focus: a message in the shown thread counts; focus back clears it.
  await js(`window.__focused = false; window.dispatchEvent(new Event('blur'))`);
  run(['say'], JSON.stringify({ itemId: uItem, text: 'While you were away' }));
  await waitFor('in the card while away', async () => /While you were away/.test((await text('#card .card-thread')) || ''));
  await waitFor('badge while away', async () => (await rowBadge(uItem)) === '1');
  ok('U without focus, a message in the shown thread counts', (await rowBadge(uItem)) === '1' && (await title()).startsWith('(1) '), { row: await rowBadge(uItem), title: await title() });
  // A user message never counts, even while away: send one in General.
  await key('g', 4, { code: 'KeyG', windowsVirtualKeyCode: 71 });
  await waitFor('general while away', onGeneral);
  await typeInto('#general-composer textarea', 'Mine, while away');
  await click('#general-composer [data-action=reply]');
  await waitFor('user message saved', async () => (run(['export']).messages || []).some((m) => m.text === 'Mine, while away'));
  await waitFor('user message shown', async () => /Mine, while away/.test((await text('#general-thread')) || ''));
  await sleep(500);
  ok('U a user message is never counted', (await gBadge()) === null && (await title()).startsWith('(1) '), { general: await gBadge(), title: await title() });
  ok('U the General row previews the user\'s own last message', (await text('#general-preview')) === 'You: Mine, while away', await text('#general-preview'));
  await rowClick(uItem);
  await waitFor('back to the card', async () => !(await onGeneral()) && (await card()) === uItem);
  await js(`window.__focused = true; window.dispatchEvent(new Event('focus'))`);
  await waitFor('cleared on focus', async () => (await rowBadge(uItem)) === '' && !(await title()).startsWith('('));
  ok('U focus back on the shown thread clears it', (await rowBadge(uItem)) === '' && !(await title()).startsWith('('), { row: await rowBadge(uItem), title: await title() });
  ok('U the General row names ⌘G, and Up next names no one-letter key', (await js(`document.getElementById('general-row').title`)) === 'General (⌘G)' && !/N opens the first/.test(await js(`document.getElementById('upnext-title').title`)), null);

  // --- FO: the reply box takes the focus. Opening a card or General puts the cursor in its box,
  // a closed card's too (slice 12); after a clicked action the box has it again, so Space
  // never presses a button; a push never moves it; D, N, G, C, /, + and = are text, and outside
  // a field do nothing; a draft survives a switch. -----------------------------------------------------------------------------------
  {
    const foEvents = () => requests.filter((r) => r.path === '/events').length;
    const add = (title) => run(['item', 'add'], JSON.stringify({ kind: 'do', title, why: 'focus', urgency: { level: 'today' } })).item.id;
    const foA = add('Focus test one');
    const foB = add('Focus test two');
    const foC = add('Focus test closed');
    run(['item', 'close', foC], JSON.stringify({ state: 'done', receipt: 'closed for the focus test' }));
    const foBox = (id) => async () => (await focused()) === 'card:' + id;
    // The keys that were page keys before (D, N, G, C, /, + and =), as a person types them.
    const foKeys = ['d', 'n', 'g', 'c', '/', '+', '='];
    const foChar = (ch) => {
      const k = { '/': ['Slash', 191, 0], '+': ['Equal', 187, 8], '=': ['Equal', 187, 0] }[ch] || ['Key' + ch.toUpperCase(), ch.toUpperCase().charCodeAt(0), 0];
      return key(ch, k[2], { code: k[0], text: ch, windowsVirtualKeyCode: k[1] });
    };
    await toNext();
    await waitFor('focus rows', async () => (await rowBadge(foA)) !== null && (await rowBadge(foB)) !== null);
    // A row click (a script's click, as the window's code would make it) and a person's click.
    await js('document.activeElement && document.activeElement.blur()');
    await rowClick(foA);
    await waitFor('card ' + foA, async () => (await card()) === foA);
    ok('FO a row click puts the cursor in the card\'s reply box', await waitFor('box ' + foA, foBox(foA), 2000), await focused());
    await pointerClick(`#upnext li[data-item="${foB}"] .row`);
    await waitFor('card ' + foB, async () => (await card()) === foB);
    ok('FO a clicked row (the pointer) puts the cursor in the card\'s reply box, not on the row', await waitFor('box ' + foB, foBox(foB), 2000), await focused());
    // With no field focused, none of them does anything: no action, no screen change, the
    // focus where it was. (First the click's own landing, a task after the click, has run.)
    await sleep(200);
    await js('document.activeElement && document.activeElement.blur()');
    const foEv0 = foEvents();
    for (const ch of foKeys) await foChar(ch);
    await sleep(800);
    const foNone = { sent: foEvents() - foEv0, card: await card(), general: await onGeneral(), focus: await focused(), search: await js(`document.getElementById('search').value`), adding: await js(`document.body.classList.contains('m-adding')`), state: stateOf(foB) };
    ok('FO with no field focused, D, N, G, C, /, + and = do nothing', foNone.sent === 0 && foNone.card === foB && !foNone.general && foNone.focus === 'body' && foNone.search === '' && !foNone.adding && foNone.state === 'open', foNone);
    // ⌘J and ⌘K: the next card's box. The same keys typed right after are text in it.
    await key('j', 4, { code: 'KeyJ', windowsVirtualKeyCode: 74 });
    await waitFor('moved by ⌘J', async () => (await card()) !== foB);
    const foJ = await card();
    ok('FO ⌘J puts the cursor in the next card\'s reply box', await waitFor('box ' + foJ, foBox(foJ), 2000), { card: foJ, focus: await focused() });
    const foEv = foEvents();
    for (const ch of foKeys) await foChar(ch);
    await sleep(800);
    const foTyped = await js(`document.querySelector('#card .card-composer textarea').value`);
    ok('FO D, N, G, C, /, + and = typed after ⌘J go into the box and do nothing else', foTyped.endsWith('dngc/+=') && (await card()) === foJ && !(await onGeneral()) && foEvents() === foEv && stateOf(foJ) === 'open', { typed: foTyped, card: await card(), general: await onGeneral(), sent: foEvents() - foEv });
    // The draft stays with its card across a switch, and the box has the cursor again.
    await key('k', 4, { code: 'KeyK', windowsVirtualKeyCode: 75 });
    await waitFor('back by ⌘K', async () => (await card()) !== foJ);
    ok('FO ⌘K puts the cursor in that card\'s reply box', await waitFor('box after ⌘K', async () => (await focused()) === 'card:' + (await card()), 2000), await focused());
    await key('j', 4, { code: 'KeyJ', windowsVirtualKeyCode: 74 });
    await waitFor('again by ⌘J', async () => (await card()) === foJ);
    await waitFor('box again', foBox(foJ), 2000);
    ok('FO the draft is still in the box after switching away and back, with the cursor in it', (await js(`document.querySelector('#card .card-composer textarea').value`)) === foTyped && (await focused()) === 'card:' + foJ, { value: await js(`document.querySelector('#card .card-composer textarea').value`), focus: await focused() });
    await typeInto('#card .card-composer textarea', '');
    // ⌘G: General's box.
    await key('g', 4, { code: 'KeyG', windowsVirtualKeyCode: 71 });
    await waitFor('general by ⌘G', onGeneral);
    ok('FO ⌘G puts the cursor in General\'s reply box', await waitFor('general box', async () => (await focused()) === 'general', 2000), await focused());
    // Opening from search: the card's box takes the cursor from the search field.
    await typeInto('#search', 'Focus test one');
    await waitFor('search shows ' + foA, async () => (await rowBadge(foA)) !== null && (await rowBadge(foB)) === null);
    await rowClick(foA);
    await waitFor('card ' + foA + ' from search', async () => !(await onGeneral()) && (await card()) === foA);
    ok('FO opening a card from search puts the cursor in its reply box', await waitFor('box from search', foBox(foA), 2000), await focused());
    // Esc in search clears it, and the box has the cursor again.
    await js(`document.getElementById('search').focus()`);
    await key('Escape', 0, { code: 'Escape', windowsVirtualKeyCode: 27 });
    ok('FO Esc in search clears it and the reply box has the cursor again', (await js(`document.getElementById('search').value`)) === '' && (await waitFor('box after Esc', foBox(foA), 2000)), await focused());
    // A push never moves the focus: not out of search, not out of Add.
    await js(`document.getElementById('search').focus()`);
    const foPush1 = add('Focus test pushed while searching');
    await waitFor('pushed row', async () => (await rowBadge(foPush1)) !== null);
    await sleep(300);
    ok('FO a pushed update leaves the cursor in search', (await focused()) === 'INPUT#search', await focused());
    await key('Escape', 0, { code: 'Escape', windowsVirtualKeyCode: 27 });
    await waitFor('box after search', foBox(foA), 2000);
    await pointerClick('#add-fab');
    await waitFor('Add open', async () => (await focused()) === 'INPUT#add-title');
    const foPush2 = add('Focus test pushed while adding');
    await waitFor('pushed row 2', async () => (await rowBadge(foPush2)) !== null);
    await sleep(300);
    ok('FO a pushed update leaves the cursor in Add', (await focused()) === 'INPUT#add-title', await focused());
    await key('Escape', 0, { code: 'Escape', windowsVirtualKeyCode: 27 });
    ok('FO Esc closes Add and the reply box has the cursor again', await waitFor('box after Add', foBox(foA), 2000), await focused());
    // Later, clicked: the button lets go while its choices are open; a clicked choice ends with
    // the cursor in the box of the card on screen, and Space then presses nothing.
    await rowClick(foB);
    await waitFor('card ' + foB, async () => (await card()) === foB);
    await pointerClick('#card .card-composer [data-action=later]');
    await waitFor('later choices', async () => js(`!!document.querySelector('#card .later-choices [data-action=later]')`));
    ok('FO with Later\'s choices open, the Later button does not keep the focus', !/BUTTON/.test(await focused()), await focused());
    await pointerClick('#card .later-choices [data-action=later]');
    await waitFor(foB + ' deferred', async () => stateOf(foB) === 'deferred');
    await waitFor('card moved on from ' + foB, async () => (await card()) !== foB);
    const foAfter = await card();
    ok('FO after a clicked Later choice, the cursor is in the reply box of the card on screen', await waitFor('box after Later', foBox(foAfter), 2000), { card: foAfter, focus: await focused() });
    const foEv2 = foEvents();
    const foState = stateOf(foAfter);
    await key(' ', 0, { code: 'Space', text: ' ', windowsVirtualKeyCode: 32 });
    await sleep(800);
    ok('FO Space after a clicked Later choice presses nothing', foEvents() === foEv2 && (await card()) === foAfter && stateOf(foAfter) === foState && stateOf(foB) === 'deferred', { sent: foEvents() - foEv2, card: await card() });
    await typeInto('#card .card-composer textarea', '');
    // CF (slice 12): a closed card, opened with the pointer from Recently closed, puts the
    // cursor in its reply box, as any card does; after a Reply there it is back in the box;
    // ⌘↩ (no Done on a closed card) sends nothing.
    if ((await js(`document.getElementById('closed-all').getAttribute('aria-expanded')`)) !== 'true') await click('#closed-all');
    await waitFor('closed row ' + foC, async () => js(`!!document.querySelector('#closed [data-closed-row="${foC}"]')`));
    await pointerClick(`#closed [data-closed-row="${foC}"]`);
    await waitFor('card ' + foC, async () => (await card()) === foC);
    ok('CF a closed card: the cursor is in its reply box, not on the clicked row', await waitFor('closed box', foBox(foC), 2000), await focused());
    await typeInto('#card .card-composer textarea', 'A note on a closed item');
    await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
    await waitFor('closed reply saved', async () => (run(['export']).messages || []).some((m) => m.itemId === foC && m.text === 'A note on a closed item'));
    ok('CF after a Reply on the closed card the cursor is back in its box', await waitFor('closed box after reply', foBox(foC), 2000), { card: await card(), focus: await focused() });
    const cfEv = foEvents();
    await key('Enter', 2, { code: 'Enter', windowsVirtualKeyCode: 13 });
    await sleep(800);
    ok('CF ⌘↩ on a closed card sends nothing', foEvents() === cfEv && stateOf(foC) === 'done' && (await card()) === foC, { sent: foEvents() - cfEv, state: stateOf(foC), card: await card() });
    if ((await js(`document.getElementById('closed-all').getAttribute('aria-expanded')`)) === 'true') await click('#closed-all');
    await toNext();
  }

  // --- UN: ⌘Z undoes this window's last action, ⇧⌘Z redoes the last undo (focus-undo part B);
  // in a text field both are the text's.
  // Every case drives the page with real keys; the hub's events and items say what happened. ---
  {
    // On the queue: with nothing focused.
    const Z = async () => { await blur(); return key('z', 4, { code: 'KeyZ', windowsVirtualKeyCode: 90 }); };
    const SZ = async () => { await blur(); return key('z', 12, { code: 'KeyZ', windowsVirtualKeyCode: 90 }); };
    const flash = async () => (await text('#flash')) || '';
    const sawFlash = (t) => waitFor('flash "' + t + '"', async () => (await flash()) === t, 6000);
    const it = (id) => run(['item', 'show', id]).item;
    const unRank = (id) => it(id).rank;
    const evs = (id, t) => (run(['export']).events || []).filter((e) => e.itemId === id && (!t || e.type === t));
    const sent = () => requests.filter((r) => r.path === '/events' && r.body);
    const unAdd = (title, o) => run(['item', 'add'], JSON.stringify(Object.assign({ kind: 'do', title, why: 'undo check', urgency: { level: 'today' } }, o || {}))).item.id;
    const unOpen = async (id) => {
      await waitFor('row ' + id, async () => rowClick(id));
      await waitFor('card ' + id, async () => (await card()) === id);
    };
    const press = (a) => waitFor('button ' + a, async () => click(`#card [data-action=${a}]`));
    const becomes = async (id, st) => {
      const got = await waitFor(id + ' ' + st, async () => stateOf(id) === st, 6000);
      if (got) await settled('the step after ' + id + ' became ' + st);
      return got;
    };
    const blur = () => js('document.activeElement && document.activeElement.blur()');
    // Nothing sent and nothing changed for a while.
    const still = async (n0) => {
      await sleep(900);
      return sent().length === n0;
    };
    const boxOf = (id) => js(`localStorage.getItem('draft:${id}') || ''`);
    const up = { code: 'ArrowUp', windowsVirtualKeyCode: 38 };
    await toNext();
    await click('#filters [data-filter=all]');
    await typeInto('#search', '');
    await blur();

    // Done on an Up next item: reopened, back in its place and level; only the reopen names
    // the Done. Then ⇧⌘Z does it again, and ⌘Z undoes the redone Done.
    const a1 = unAdd('Undo: done in Up next');
    const a1Below = unAdd('Undo: below it');
    // The page must show the row below before the Done: ⌘Z puts a1 back above the row the page
    // had below it.
    await waitFor('row ' + a1Below, async () => js(`!!document.querySelector('#upnext li[data-item="${a1Below}"]')`));
    await unOpen(a1);
    const a1Was = it(a1);
    await press('done');
    await becomes(a1, 'done');
    const a1Done = evs(a1, 'done')[0];
    const n1 = sent().length;
    await blur();
    await Z();
    await sawFlash('Undid Done on ' + a1);
    await waitFor(a1 + ' back in place', async () => stateOf(a1) === 'open' && unRank(a1) === a1Was.rank);
    const a1Now = it(a1);
    ok('UN ⌘Z after Done on an Up next item: reopened at its old place and level, its card open, "Undid Done on <id>"', a1Now.state === 'open' && a1Now.rank === a1Was.rank && a1Now.urgency.level === a1Was.urgency.level && (await card()) === a1 && (await flash()) === 'Undid Done on ' + a1, { was: [a1Was.rank, a1Was.urgency.level], now: [a1Now.state, a1Now.rank, a1Now.urgency.level], card: await card(), flash: await flash() });
    const steps1 = sent().slice(n1).map((r) => r.body);
    ok('UN only the first step names the action it undoes (reopen, then a rank back above the row that was below it)', steps1.length === 2 && steps1[0].type === 'reopen' && steps1[0].payload.undoes === a1Done.id && steps1[1].type === 'rank' && !('undoes' in steps1[1].payload) && !('level' in steps1[1].payload) && steps1[1].payload.before === a1Below, steps1);
    await SZ();
    await sawFlash('Redid Done on ' + a1);
    await becomes(a1, 'done');
    ok('UN ⇧⌘Z does the undone Done again, as a new event, its card open, "Redid Done on <id>"', stateOf(a1) === 'done' && evs(a1, 'done').length === 2 && !('undoes' in evs(a1, 'done')[1].payload) && (await card()) === a1, { state: stateOf(a1), dones: evs(a1, 'done').length, card: await card() });
    await Z();
    await sawFlash('Undid Done on ' + a1);
    ok('UN a redone action goes back on the stack: ⌘Z undoes it again', await becomes(a1, 'open'), stateOf(a1));

    // In a text field ⌘Z and ⇧⌘Z are the text's, and never reach the
    // queue: a reply box, search and Add's title. `TZ` carries the editing command the Mac gives
    // the key (Chrome runs it only if the page leaves the keydown alone).
    const TZ = () => key('z', 4, { code: 'KeyZ', windowsVirtualKeyCode: 90, commands: ['undo'] });
    const TSZ = () => key('z', 12, { code: 'KeyZ', windowsVirtualKeyCode: 90, commands: ['redo'] });
    const CZ = (shift) => key('z', shift ? 10 : 2, { code: 'KeyZ', windowsVirtualKeyCode: 90 });
    const cardBox = () => js(`document.querySelector('#card .card-composer textarea').value`);
    const t1 = unAdd('Undo: started from a card');
    const t2 = unAdd('Undo: the box with words');
    await unOpen(t1);
    await press('start');
    await becomes(t1, 'doing');
    await unOpen(t2);
    await js(`document.querySelector('#card .card-composer textarea').focus()`);
    await send('Input.insertText', { text: 'Typed words' });
    let nT = sent().length;
    await TZ();
    await waitFor('the words undone', async () => (await cardBox()) === '');
    ok('UN ⌘Z in a reply box undoes the typing, not the last action; the saved draft follows', (await still(nT)) && stateOf(t1) === 'doing' && (await boxOf(t2)) === '', { state: stateOf(t1), draft: await boxOf(t2) });
    await TSZ();
    await waitFor('the words back', async () => (await cardBox()) === 'Typed words');
    await CZ(false);
    await CZ(true);
    ok('UN ⇧⌘Z there redoes the typing; Ctrl+Z and Ctrl+Shift+Z leave the queue alone too', (await still(nT)) && stateOf(t1) === 'doing' && (await cardBox()) === 'Typed words', { state: stateOf(t1), box: await cardBox() });
    // The page has one text history, as the browser keeps it: the extra ⌘Z may bring back text
    // typed earlier in another field (search), so nothing is said here about the text.
    await TZ();
    await waitFor('the words undone again', async () => (await cardBox()) === '');
    await TZ();
    ok('UN one more ⌘Z, the box empty again, still leaves the queue alone', (await still(nT)) && stateOf(t1) === 'doing', { state: stateOf(t1), box: await cardBox() });
    await typeInto('#search', '');
    await js(`document.querySelector('#card .card-composer textarea').focus()`);
    await send('Input.insertText', { text: 'Typed words' });
    await waitFor('the draft', async () => (await boxOf(t2)) === 'Typed words');
    await Z();
    await sawFlash('Undid Start on ' + t1);
    ok('UN out of the text field ⌘Z undoes the last action and leaves the words', stateOf(t1) === 'open' && (await boxOf(t2)) === 'Typed words', { state: stateOf(t1), draft: await boxOf(t2) });
    ok('UN an undo from outside a text field leaves the cursor out of the box', (await focused()) === 'body', await focused());
    // Nor in a box not typed in: a restored draft, and the next card's box after Done.
    const undoBtn = () => js(`(() => { const b = document.getElementById('flash-undo'); return !!b && b.getClientRects().length > 0; })()`);
    await unOpen(t1);
    await press('start');
    await becomes(t1, 'doing');
    await unOpen(t2);
    const t2At = await focused();
    nT = sent().length;
    await key('z', 4, { code: 'KeyZ', windowsVirtualKeyCode: 90 });
    ok('UN ⌘Z in a box holding a restored draft leaves the queue alone', t2At === 'card:' + t2 && (await still(nT)) && stateOf(t1) === 'doing', { at: t2At, state: stateOf(t1), draft: await boxOf(t2) });
    await typeInto('#card .card-composer textarea', '');
    await unOpen(t1);
    await waitFor('Done on ' + t1, async () => pointerClick('#card .card-composer [data-action=done]'));
    await becomes(t1, 'done');
    await waitFor('the next card\'s box', async () => /^card:/.test(await focused()) && (await focused()) !== 'card:' + t1);
    nT = sent().length;
    await key('z', 4, { code: 'KeyZ', windowsVirtualKeyCode: 90 });
    ok('UN right after Done, the cursor in the next card\'s box, ⌘Z leaves the queue alone; the note has Undo', (await still(nT)) && stateOf(t1) === 'done' && (await undoBtn()), { state: stateOf(t1), button: await undoBtn() });
    await shot('undo-button');
    await pointerClick('#flash-undo');
    await sawFlash('Undid Done on ' + t1);
    ok('UN the note\'s Undo undoes the Done (back in Doing), its card open, the cursor out of its box, and the button goes', (await becomes(t1, 'doing')) && (await card()) === t1 && (await focused()) === 'body' && !(await undoBtn()), { state: stateOf(t1), card: await card(), at: await focused(), button: await undoBtn() });
    await press('putback');
    await becomes(t1, 'open');
    ok('UN the note has Undo after Put back', await waitFor('Undo after Put back', undoBtn), await flash());
    await unOpen(t2);
    await press('start');
    await becomes(t2, 'doing');
    await js(`document.getElementById('search').focus()`);
    await send('Input.insertText', { text: 'zz' });
    nT = sent().length;
    await TZ();
    await waitFor('the search undone', async () => (await js(`document.getElementById('search').value`)) === '');
    await TZ();
    ok('UN ⌘Z in search undoes the search text, not the last action', (await still(nT)) && stateOf(t2) === 'doing', stateOf(t2));
    await key('Escape', 0, { code: 'Escape', windowsVirtualKeyCode: 27 });
    await pointerClick('#add-fab');
    await waitFor('Add open', async () => (await focused()) === 'INPUT#add-title');
    await send('Input.insertText', { text: 'Half a title' });
    await TZ();
    await waitFor('the title undone', async () => (await js(`document.getElementById('add-title').value`)) === '');
    await TZ();
    ok('UN ⌘Z in Add\'s title undoes the title, not the last action', (await still(nT)) && stateOf(t2) === 'doing', stateOf(t2));
    await key('Escape', 0, { code: 'Escape', windowsVirtualKeyCode: 27 });
    await Z();
    await sawFlash('Undid Start on ' + t2);

    // The stops: a sent message, Add, Reopen and Bring to queue are named, nothing is sent, and
    // the next ⌘Z goes on to the action before.
    const s1 = unAdd('Undo: a message after a start');
    await unOpen(s1);
    await press('start');
    await becomes(s1, 'doing');
    await typeInto('#card .card-composer textarea', 'A reply to undo');
    await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
    await waitFor('the reply', async () => (run(['export']).messages || []).some((m) => m.text === 'A reply to undo'));
    await settled('the step after the reply');
    const noUndo = { message: [await undoBtn(), await flash()] };
    let n0 = sent().length;
    await Z();
    await sawFlash('A sent message can\'t be undone');
    ok('UN ⌘Z after a sent message says it can\'t be undone and sends nothing', (await still(n0)) && stateOf(s1) === 'doing' && (await flash()) === 'A sent message can\'t be undone', sent().slice(n0).map((r) => r.body.type));
    await Z();
    await sawFlash('Undid Start on ' + s1);
    ok('UN the next ⌘Z goes on to the action before the message', stateOf(s1) === 'open', stateOf(s1));
    await pointerClick('#add-fab');
    await waitFor('Add open', async () => (await focused()) === 'INPUT#add-title');
    await typeInto('#add-title', 'Undo: added here');
    await js(`document.getElementById('add').requestSubmit()`);
    await waitFor('added', async () => (run(['export']).items || []).some((x) => x.title === 'Undo: added here'));
    await settled('the step after the Add');
    noUndo.add = [await undoBtn(), await flash()];
    n0 = sent().length;
    await Z();
    await sawFlash('Add can\'t be undone');
    ok('UN ⌘Z after Add says it can\'t be undone and sends nothing', (await still(n0)) && (await flash()) === 'Add can\'t be undone', sent().slice(n0).map((r) => r.body.type));
    const r1 = unAdd('Undo: reopened by hand');
    run(['item', 'close', r1], JSON.stringify({ state: 'done', receipt: 'closed for the undo check' }));
    await openClosed(r1);
    await waitFor('card ' + r1, async () => (await card()) === r1);
    await press('reopen');
    await becomes(r1, 'open');
    noUndo.reopen = [await undoBtn(), await flash()];
    n0 = sent().length;
    await Z();
    await sawFlash('Reopen can\'t be undone');
    ok('UN ⌘Z after Reopen says it can\'t be undone and sends nothing', (await still(n0)) && stateOf(r1) === 'open' && (await flash()) === 'Reopen can\'t be undone', sent().slice(n0).map((r) => r.body.type));
    const b1 = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Undo: waiting, brought back', why: 'undo check', urgency: { level: 'today' }, state: 'waiting', waitingOn: 'someone' })).item.id;
    await openWaiting(b1);
    await waitFor('card ' + b1, async () => (await card()) === b1);
    await press('bring');
    await becomes(b1, 'open');
    noUndo.bring = [await undoBtn(), await flash()];
    n0 = sent().length;
    await Z();
    await sawFlash('Bring to queue can\'t be undone');
    ok('UN ⌘Z after Bring to queue says it can\'t be undone and sends nothing', (await still(n0)) && stateOf(b1) === 'open' && (await flash()) === 'Bring to queue can\'t be undone', sent().slice(n0).map((r) => r.body.type));

    // Refused by the hub: the item changed since (the agent reopened it). The note names it,
    // and the entry is dropped: the next ⌘Z goes on to the one before.
    const c1 = unAdd('Undo: started before');
    const c2 = unAdd('Undo: reopened by the agent');
    await unOpen(c1);
    await press('start');
    await becomes(c1, 'doing');
    await unOpen(c2);
    await press('done');
    await becomes(c2, 'done');
    run(['item', 'close', c2], JSON.stringify({ state: 'open', reason: 'not finished' }));
    await waitFor(c2 + ' open on the page', async () => js(`!!document.querySelector('#upnext li[data-item="${c2}"]')`));
    await Z();
    await sawFlash(c2 + ' changed since; not undone');
    ok('UN a refused undo says "<id> changed since; not undone"', stateOf(c2) === 'open' && (await flash()) === c2 + ' changed since; not undone', { state: stateOf(c2), flash: await flash() });
    await Z();
    await sawFlash('Undid Start on ' + c1);
    ok('UN after a refusal the next ⌘Z goes on to the action before', stateOf(c1) === 'open', stateOf(c1));

    // The inverses.
    const w1 = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Undo: waiting, not mine', why: 'undo check', urgency: { level: 'today' }, state: 'waiting', waitingOn: 'someone' })).item.id;
    await openWaiting(w1);
    await waitFor('card ' + w1, async () => (await card()) === w1);
    await press('drop');
    await becomes(w1, 'dropped');
    await waitFor('Undo on the note', undoBtn);
    n0 = sent().length;
    await Z();
    await sawFlash('Undid Not mine on ' + w1 + ': reopened (was waiting)');
    ok('UN Not mine on a waiting item: reopened only, "reopened (was waiting)"', stateOf(w1) === 'open' && sent().slice(n0).map((r) => r.body.type).join() === 'reopen', sent().slice(n0).map((r) => r.body.type));
    await SZ();
    await sawFlash('Redid Not mine on ' + w1);
    ok('UN ⇧⌘Z after a partial undo does the action again on the item as it is now', (await becomes(w1, 'dropped')) && evs(w1, 'drop').length === 2 && (await flash()) === 'Redid Not mine on ' + w1, { state: stateOf(w1), flash: await flash() });

    const d1 = unAdd('Undo: done while doing');
    await unOpen(d1);
    await press('start');
    await becomes(d1, 'doing');
    await press('done');
    await becomes(d1, 'done');
    n0 = sent().length;
    await Z();
    await sawFlash('Undid Done on ' + d1);
    await becomes(d1, 'doing');
    ok('UN Done on a doing item: reopened, then started; only the reopen names the Done', stateOf(d1) === 'doing' && sent().slice(n0).map((r) => r.body.type + ':' + ('undoes' in r.body.payload)).join() === 'reopen:true,start:false', sent().slice(n0).map((r) => r.body));

    const q1 = run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'Undo: a decided question', why: 'undo check', urgency: { level: 'today' }, ask: 'Which one?', options: [{ id: 'a', label: 'A' }, { id: 'b', label: 'B' }] })).item.id;
    unAdd('Undo: below the question');
    await unOpen(q1);
    const q1Rank = unRank(q1);
    await typeInto('#card .card-composer textarea', 'Take B, it is cheaper');
    await press('decide');
    await becomes(q1, 'decided');
    await waitFor('Undo on the note', undoBtn);
    await Z();
    await sawFlash('Reopened ' + q1 + '. Your decision had already been sent.');
    await waitFor(q1 + ' back', async () => stateOf(q1) === 'open' && unRank(q1) === q1Rank);
    ok('UN Decide: reopened at its old place, "Reopened <id>. Your decision had already been sent.", the box empty', stateOf(q1) === 'open' && unRank(q1) === q1Rank && (await card()) === q1 && (await js(`document.querySelector('#card .card-composer textarea').value`)) === '', { state: stateOf(q1), rank: [unRank(q1), q1Rank] });
    await SZ();
    await sawFlash('Redid Decide on ' + q1);
    await becomes(q1, 'decided');
    const q1Dec = evs(q1, 'decide');
    ok('UN ⇧⌘Z decides again with the original words', q1Dec.length === 2 && q1Dec[1].payload.text === 'Take B, it is cheaper', q1Dec.map((e) => e.payload));

    const l1 = unAdd('Undo: later');
    await unOpen(l1);
    await press('later');
    await waitFor('later choices', async () => js(`!!document.querySelector('#card .later-choices [data-action=later]')`));
    await click('#card .later-choices [data-action=later]');
    await becomes(l1, 'deferred');
    await waitFor('Undo on the note', undoBtn);
    await Z();
    await sawFlash('Undid Later on ' + l1);
    ok('UN Later: put back', await becomes(l1, 'open'), stateOf(l1));

    const p1 = unAdd('Undo: put back from doing');
    await unOpen(p1);
    await press('start');
    await becomes(p1, 'doing');
    await press('putback');
    await becomes(p1, 'open');
    await Z();
    await sawFlash('Undid Put back on ' + p1);
    ok('UN Put back from doing: started again', await becomes(p1, 'doing'), stateOf(p1));

    const p2 = unAdd('Undo: put back from later');
    await unOpen(p2);
    await press('later');
    await waitFor('later choices', async () => js(`!!document.querySelector('#card .later-choices [data-action=later]')`));
    await click('#card .later-choices [data-action=later]');
    await becomes(p2, 'deferred');
    const p2Until = it(p2).deferUntil;
    await waitFor('later row ' + p2, async () => js(`(() => { const r = [...document.querySelectorAll('.row.is-later')].find((x) => x.querySelector('.row-id') && x.querySelector('.row-id').innerText === ${JSON.stringify(p2)}); if (r) r.click(); return !!r; })()`));
    await waitFor('card ' + p2, async () => (await card()) === p2);
    await press('putback');
    await becomes(p2, 'open');
    await Z();
    await sawFlash('Undid Put back on ' + p2);
    await becomes(p2, 'deferred');
    ok('UN Put back from Later: deferred again with the same time', stateOf(p2) === 'deferred' && it(p2).deferUntil === p2Until, { state: stateOf(p2), until: [it(p2).deferUntil, p2Until] });

    // Moves are not in the stack: Done, then a drag in Up next; ⌘Z passes over the drag and
    // undoes the Done. The dragged row stays where it went: just above its target (the Done's
    // item comes back above both, so their ranks move down one).
    const x1 = unAdd('Undo: done before a drag');
    const y1 = unAdd('Undo: drag target', { urgency: { level: 'eventually' } });
    const y2 = unAdd('Undo: dragged row', { urgency: { level: 'eventually' } });
    await unOpen(x1);
    await press('done');
    await becomes(x1, 'done');
    const x1Done = evs(x1, 'done')[0];
    const y1Rank = unRank(y1);
    const rowAt = (id) => js(`(() => {
      const r = [...document.querySelectorAll('#upnext .row')].find((b) => b.querySelector('.row-id').innerText === ${JSON.stringify(id)});
      const b = r.getBoundingClientRect();
      return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2), top: Math.round(b.top) };
    })()`);
    await waitFor('row ' + y2, async () => js(`[...document.querySelectorAll('#upnext .row')].some((b) => b.querySelector('.row-id').innerText === ${JSON.stringify(y2)})`));
    await js(`[...document.querySelectorAll('#upnext .row')].find((b) => b.querySelector('.row-id').innerText === ${JSON.stringify(y1)}).scrollIntoView({ block: 'center' })`);
    const dFrom = await rowAt(y2);
    const dTo = await rowAt(y1);
    const dMouse = (type, x, y, extra) => send('Input.dispatchMouseEvent', Object.assign({ type, x, y, button: 'left', buttons: type === 'mouseReleased' ? 0 : 1, clickCount: 1, pointerType: 'mouse' }, extra || {}));
    // What the drag saw, for the failure's detail: the rows where measured and at the press, the
    // order, and whether the drag started.
    const upOrder = () => js(`[...document.querySelectorAll('#upnext .row .row-id')].map((x) => x.innerText)`);
    const dSeen = { measured: { from: dFrom, to: dTo }, order0: await upOrder() };
    await dMouse('mouseMoved', dFrom.x, dFrom.y, { buttons: 0 });
    const reqsAtPress = requests.length;
    await dMouse('mousePressed', dFrom.x, dFrom.y);
    dSeen.inflightAtPress = await js(`(window.__inflightList || []).slice()`);
    dSeen.atPress = { from: await rowAt(y2), to: await rowAt(y1), under: await js(`(() => { const e = document.elementFromPoint(${dFrom.x}, ${dFrom.y}); const r = e && e.closest('.row'); return r ? r.querySelector('.row-id').innerText : (e ? e.tagName : null); })()`) };
    for (let i = 1; i <= 6; i++) await dMouse('mouseMoved', dFrom.x, Math.round(dFrom.y + ((dTo.top + 2 - dFrom.y) * i) / 6));
    dSeen.started = await js(`({ dragOn: document.getElementById('upnext').classList.contains('drag-on'), held: (document.querySelector('#upnext li.dragging') || {}).dataset ? document.querySelector('#upnext li.dragging').dataset.item : null, lines: document.querySelectorAll('#upnext .drop-before, #upnext .drop-after').length })`);
    await dMouse('mouseReleased', dFrom.x, dTo.top + 2);
    dSeen.order1 = await upOrder();
    // The drop, at the release and 1 s later: the flash, whether the drag ended, the page's busy
    // guard (its action buttons are disabled while an action is on its way), what was in flight,
    // the requests sent since the press, and the two rows' ranks on the page and in the store.
    const dropSeen = async () => ({
      page: await js(`(() => {
        const li = (id) => document.querySelector('#upnext li[data-item="' + id + '"]');
        const acts = [...document.querySelectorAll('#card .card-actions [data-action], #card [data-action]')];
        return { flash: (document.getElementById('flash') || {}).textContent || null, dragging: !!document.querySelector('#upnext li.dragging'), dragOn: document.getElementById('upnext').classList.contains('drag-on'),
          busyGuard: acts.length ? acts.filter((b) => b.disabled).map((b) => b.dataset.action) : null, inflight: (window.__inflightList || []).slice(),
          rank: { [${JSON.stringify(y1)}]: li(${JSON.stringify(y1)}) && li(${JSON.stringify(y1)}).dataset.rank, [${JSON.stringify(y2)}]: li(${JSON.stringify(y2)}) && li(${JSON.stringify(y2)}).dataset.rank } };
      })()`),
      sent: requests.slice(reqsAtPress).filter((r) => r.path === '/events' && r.body).map((r) => ({ type: r.body.type, itemId: r.body.itemId, payload: r.body.payload })),
      store: { [y1]: unRank(y1), [y2]: unRank(y2) },
    });
    dSeen.atRelease = await dropSeen();
    await sleep(1000);
    dSeen.after1s = await dropSeen();
    await waitFor(y2 + ' dragged', async () => unRank(y2) === y1Rank);
    await settled('the step after the drag');
    noUndo.move = [await undoBtn(), await flash()];
    ok('UN no Undo on the note of a sent message, Add, Reopen, Bring to queue or a move', Object.values(noUndo).every(([b, f]) => b === false && !!f), noUndo);
    n0 = sent().length;
    await blur();
    await Z();
    await sawFlash('Undid Done on ' + x1);
    const xStep = sent().slice(n0).map((r) => r.body);
    ok('UN ⌘Z after a Done and then a drag undoes the Done; the drag stays', stateOf(x1) === 'open' && unRank(y1) === unRank(y2) + 1 && xStep[0].type === 'reopen' && xStep[0].payload.undoes === x1Done.id && !xStep.some((b) => b.itemId === y2), { x1: stateOf(x1), ranks: [unRank(y2), unRank(y1), y1Rank], steps: xStep, ids: { x1, y1, y2 }, dSeen });

    // A follow-up step the hub refuses: the note says where the item ended up.
    const f1 = unAdd('Undo: the start is refused');
    await unOpen(f1);
    await press('start');
    await becomes(f1, 'doing');
    await press('done');
    await becomes(f1, 'done');
    fakeEvents = { status: 409, body: { refused: true, reason: 'test refusal' }, when: (b) => b && b.type === 'start' };
    await Z();
    await sawFlash('Undid Done on ' + f1 + ', but it is in Up next, not back in Doing');
    fakeEvents = null;
    ok('UN a refused follow-up: the note says where the item ended up', stateOf(f1) === 'open', stateOf(f1));

    // Redo: several undos are redone in reverse order; a new action ends them; a refusal is
    // named and dropped; nothing to redo, nothing happens.
    const g1 = unAdd('Undo: first of two');
    const g2 = unAdd('Undo: second of two');
    await unOpen(g1);
    await press('start');
    await becomes(g1, 'doing');
    await unOpen(g2);
    await press('start');
    await becomes(g2, 'doing');
    await Z();
    await sawFlash('Undid Start on ' + g2);
    await Z();
    await sawFlash('Undid Start on ' + g1);
    await SZ();
    await sawFlash('Redid Start on ' + g1);
    await SZ();
    await sawFlash('Redid Start on ' + g2);
    ok('UN two ⌘Z, then two ⇧⌘Z: redone in reverse order', stateOf(g1) === 'doing' && stateOf(g2) === 'doing' && evs(g1, 'start').length === 2 && evs(g2, 'start').length === 2 && (await flash()) === 'Redid Start on ' + g2, { states: [stateOf(g1), stateOf(g2)], flash: await flash() });
    await Z();
    await sawFlash('Undid Start on ' + g2);
    await unOpen(g1);
    await press('putback');
    await becomes(g1, 'open');
    n0 = sent().length;
    const fl0 = await flash();
    await SZ();
    ok('UN a new action ends the redos: ⇧⌘Z then does nothing', (await still(n0)) && stateOf(g2) === 'open' && (await flash()) === fl0, { sent: sent().length - n0, flash: await flash() });
    const h1 = unAdd('Undo: closed by the agent before the redo');
    await unOpen(h1);
    await press('done');
    await becomes(h1, 'done');
    await Z();
    await sawFlash('Undid Done on ' + h1);
    await becomes(h1, 'open');
    run(['item', 'close', h1], JSON.stringify({ state: 'withdrawn', receipt: 'not needed' }));
    await waitFor(h1 + ' withdrawn on the page', async () => !(await js(`!!document.querySelector('#upnext li[data-item="${h1}"]')`)));
    await SZ();
    await waitFor('not redone', async () => /^Not redone: /.test(await flash()));
    n0 = sent().length;
    const fl1 = await flash();
    await SZ();
    ok('UN a redo the hub refuses says so, and is dropped', /^Not redone: /.test(fl1) && stateOf(h1) === 'withdrawn' && (await still(n0)) && (await flash()) === fl1, { flash: fl1, state: stateOf(h1) });

    // A frame read before an undo's step was saved, arriving after its answer (the poller's
    // read and the save race): the item stays as the answer left it, so ⇧⌘Z redoes it. The
    // stream is held so no real frame comes between; the stale frame is the hub's /state from
    // before the undo, with another row's title marked so the page is seen to have taken it.
    const sf = unAdd('Undo: a frame older than the answer');
    const sMark = unAdd('Undo: the marked row');
    await unOpen(sf);
    await press('start');
    await becomes(sf, 'doing');
    // Held first, so the stale body's seq is above every frame the page has taken.
    await js('window.__holdStream = true');
    const sStale = await js(`(async () => { const r = await fetch('/state', { headers: { Authorization: 'Bearer ' + localStorage.getItem('mc.token') }, cache: 'no-store' }); return r.json(); })()`);
    for (const x of sStale.queue) if (x.id === sMark) x.title += ' (stale frame)';
    await Z();
    await sawFlash('Undid Start on ' + sf);
    await js(`window.__injectFrame(${JSON.stringify(sStale)})`);
    await waitFor('the stale frame taken', async () => js(`[...document.querySelectorAll('#list .row')].some((x) => x.textContent.includes('the marked row (stale frame)'))`));
    const sShown = await js(`!!document.querySelector('#card [data-action=start]')`);
    await SZ();
    await waitFor('the redo answered', async () => /^(Redid|Not redone)/.test(await flash()));
    const sFlash = await flash();
    await js('window.__holdStream = false');
    ok('UN a frame older than an undo\'s answer leaves the item as the answer had it, and ⇧⌘Z redoes it', sShown && sFlash === 'Redid Start on ' + sf && stateOf(sf) === 'doing', { startShown: sShown, flash: sFlash, state: stateOf(sf) });
    await press('putback');
    await becomes(sf, 'open');
    run(['item', 'close', sMark], JSON.stringify({ state: 'done', receipt: 'undo check' }));

    // Not on the phone layout: the keys there are the system's.
    const k1 = unAdd('Undo: not on the phone');
    await unOpen(k1);
    await press('done');
    await becomes(k1, 'done');
    await send('Emulation.setDeviceMetricsOverride', { width: 380, height: 800, deviceScaleFactor: 1, mobile: false });
    await sleep(300);
    n0 = sent().length;
    await Z();
    ok('UN on the phone layout ⌘Z undoes nothing, and the note has no Undo', (await still(n0)) && stateOf(k1) === 'done' && !(await undoBtn()), { state: stateOf(k1), button: await undoBtn() });
    await send('Emulation.clearDeviceMetricsOverride');
    await sleep(300);
    await Z();
    await sawFlash('Undid Done on ' + k1);
    await becomes(k1, 'open');

    // A reload clears both stacks.
    await unOpen(k1);
    await press('done');
    await becomes(k1, 'done');
    await Z();
    await sawFlash('Undid Done on ' + k1);
    await becomes(k1, 'open');
    await send('Page.reload');
    await sleep(800);
    await waitFor('live after the reload', async () => (await connTone()) === 'ok');
    await sleep(500);
    n0 = sent().length;
    await SZ();
    await Z();
    ok('UN after a reload, ⇧⌘Z and ⌘Z do nothing', (await still(n0)) && stateOf(k1) === 'open', { sent: sent().length - n0, state: stateOf(k1) });
    await toNext();
  }

  // --- DW: Decide without words (focus-undo part C): the card shows the user's last message in
  // the decision's place, or just "Decided"; the thread's marker has no words. ---------------
  {
    await toNext();
    await click('#filters [data-filter=all]');
    const dwAdd = (title) => run(['item', 'add'], JSON.stringify({ kind: 'question', title, why: 'no words', urgency: { level: 'today' }, ask: 'Which one?', options: [{ id: 'a', label: 'A' }] })).item.id;
    const dwBox = '#card .card-composer textarea';
    const line = async () => js(`(() => { const p = document.querySelector('#card p.decision'); return p ? p.innerText.replace(/[“”"]/g, '') : null; })()`);
    const lastMsg = async () => js(`(() => { const m = [...document.querySelectorAll('#card [data-msg]')].pop(); const t = m && m.querySelector('.msg-text'); return m ? { you: m.classList.contains('from-user'), text: t ? t.innerText : '' } : null; })()`);
    const dw1 = dwAdd('No words: after a reply');
    await waitFor('row ' + dw1, async () => rowClick(dw1));
    await waitFor('card ' + dw1, async () => (await card()) === dw1);
    await typeInto(dwBox, 'Go with the second one');
    await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
    await waitFor('the reply', async () => (run(['export']).messages || []).some((m) => m.itemId === dw1 && m.text === 'Go with the second one'));
    await settled('the step after the reply');
    await click('#card .card-composer [data-action=decide]');
    await waitFor(dw1 + ' decided', async () => stateOf(dw1) === 'decided');
    // In Waiting: the decided question's card.
    await openWaiting(dw1);
    await waitFor('card ' + dw1, async () => (await card()) === dw1);
    await waitFor('the decision line', async () => (await line()) !== null && /second one/.test(await line()), 4000);
    ok('DW a decided question (Waiting) with no words shows the user\'s last message in their place', (await line()) === 'Decided in the app: Go with the second one', await line());
    await waitFor('the marker', async () => ((await lastMsg()) || {}).text === 'Decided');
    const mk = await lastMsg();
    ok('DW the thread\'s marker says "Decided", with no words', mk && mk.you && mk.text === 'Decided', mk);
    // Closed: the agent did it and closed it; its card from Recently closed.
    run(['item', 'close', dw1], JSON.stringify({ state: 'done', receipt: 'went with the second' }));
    await openClosed(dw1);
    await waitFor('card ' + dw1 + ' closed', async () => (await card()) === dw1 && stateOf(dw1) === 'done');
    await waitFor('the closed decision line', async () => /second one/.test((await line()) || ''), 4000);
    ok('DW a closed question decided with no words shows the user\'s last message in their place', (await line()) === 'Decided in the app: Go with the second one', await line());
    // No message of the user's in the thread: just "Decided".
    const dw2 = dwAdd('No words: nothing said');
    await waitFor('row ' + dw2, async () => rowClick(dw2));
    await waitFor('card ' + dw2, async () => (await card()) === dw2);
    await typeInto(dwBox, '');
    await click('#card .card-composer [data-action=decide]');
    await waitFor(dw2 + ' decided', async () => stateOf(dw2) === 'decided');
    await openWaiting(dw2);
    await waitFor('card ' + dw2, async () => (await card()) === dw2);
    await waitFor('the line', async () => (await line()) !== null, 4000);
    await sleep(500);
    ok('DW with no message of the user\'s, the card says just "Decided"', (await line()) === 'Decided', await line());
    await toNext();
  }

  // --- TF: clock times are 24-hour, whatever the locale. In an en-US (12-hour) locale and New
  // York's time zone, a deadline at 14:05 shows as 14:05 with no AM or PM, and one at 00:07 as
  // 00:07, not 24:07 or 12:07. ---
  {
    await send('Emulation.setLocaleOverride', { locale: 'en-US' });
    await send('Emulation.setTimezoneOverride', { timezoneId: 'America/New_York' });
    const tfAdd = (title, deadline) => run(['item', 'add'], JSON.stringify({ kind: 'do', title, why: 'clock check', urgency: { level: 'today' }, deadline })).item.id;
    const tf1 = tfAdd('Clock: after noon', '2026-12-15T19:05:00Z');
    const tf2 = tfAdd('Clock: after midnight', '2026-12-16T05:07:00Z');
    await toNext();
    await click('#filters [data-filter=all]');
    const tfLine = async (id) => {
      await waitFor('row ' + id, async () => rowClick(id));
      await waitFor('card ' + id, async () => (await card()) === id);
      return js(`(() => { const p = [...document.querySelectorAll('#card p.muted')].find((x) => x.innerText.startsWith('Deadline: ')); return p ? p.innerText : null; })()`);
    };
    const l1 = await tfLine(tf1);
    const l2 = await tfLine(tf2);
    // The locale really is 12-hour: the same time without the page's option has PM.
    const plain = await js(`new Date('2026-12-15T19:05:00Z').toLocaleString(undefined, { hour: '2-digit', minute: '2-digit' })`);
    ok('TF after noon in an en-US locale: 14:05, no AM or PM', /PM/.test(plain) && /\b14:05\b/.test(l1 || '') && !/AM|PM/i.test(l1 || ''), { line: l1, plain });
    ok('TF just after midnight: 00:07, not 24:07 or 12:07', /\b00:07\b/.test(l2 || '') && !/24:07|12:07|AM|PM/i.test(l2 || ''), l2);
    await send('Emulation.setTimezoneOverride', { timezoneId: '' });
    await send('Emulation.setLocaleOverride', {});
    for (const id of [tf1, tf2]) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'clock check' }));
    await toNext();
  }

  // --- CB: code blocks and inline code in messages and docs (highlight.js, served as /hl.js).
  // Messages are read by the page only: fences, a language, inline code, no links inside code,
  // nothing run from the text; docs carry the hub's language class. ---
  {
    const F = '```';
    const cbItem = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Code in the thread', why: 'code blocks', urgency: { level: 'today' }, position: 1 })).item.id;
    const fenced = [
      'Before the code, see https://github.com/acme/out for more.',
      F + 'rust',
      '// a comment',
      'fn main() { let n = 42; let s = "https://github.com/acme/in"; }',
      F,
      F,
      'no language https://github.com/acme/plain',
      F,
      F + 'nosuchlang',
      'let a = 1;',
      F,
      F + 'TS',
      'const n: number = 1;',
      F,
      F + 'diff',
      '+added line',
      '-removed line',
      F,
      'Run `cargo test` first, and a lone ` backtick stays.',
    ].join('\n');
    run(['say'], JSON.stringify({ itemId: cbItem, text: fenced }));
    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
    await toNext();
    await click('#filters [data-filter="all"]');
    await waitFor('row ' + cbItem, async () => rowClick(cbItem));
    await waitFor('card ' + cbItem, async () => (await card()) === cbItem && js(`!!document.querySelector('#card .msg.from-agent .msg-text')`), 6000);
    const lastOf = (who) => `[...document.querySelectorAll('#card .msg.from-${who}')].pop().querySelector('.msg-text')`;
    const blocks = await js(`(() => {
      const t = ${lastOf('agent')};
      const pres = [...t.querySelectorAll('pre.code-block')];
      return {
        hl: typeof window.hljs === 'object',
        n: pres.length,
        blocks: pres.map((p) => { const c = p.querySelector('code'); return { text: c.textContent, spans: [...new Set([...c.querySelectorAll('span')].map((s) => s.className))], ws: getComputedStyle(c).whiteSpace, ox: getComputedStyle(p).overflowX, mono: /mono|menlo|courier/i.test(getComputedStyle(c).fontFamily), bg: getComputedStyle(p).backgroundColor, links: p.querySelectorAll('a').length }; }),
        fences: t.textContent.includes('${F}'),
        out: [...t.querySelectorAll('a')].map((a) => a.getAttribute('href')),
        inline: [...t.querySelectorAll('code.inline-code')].map((c) => c.textContent),
        lone: t.textContent.includes('a lone \` backtick stays.'),
        bubble: getComputedStyle(t.closest('.bubble')).backgroundColor,
      };
    })()`);
    const b = blocks.blocks;
    // Any block missing (an older page) reads as an empty one, so each case fails on its own.
    const B = (i) => b[i] || { spans: [], text: null, mono: false, ws: '', ox: '', bg: '', links: 0 };
    ok('CB a fenced block with a language is highlighted (rust: keywords, a string, a number, a comment, a title)', blocks.hl && blocks.n === 5 && ['hljs-keyword', 'hljs-string', 'hljs-number', 'hljs-comment'].every((c) => B(0).spans.includes(c)) && B(0).spans.some((c) => c.startsWith('hljs-title')) && B(0).text === '// a comment\nfn main() { let n = 42; let s = "https://github.com/acme/in"; }', blocks);
    ok('CB a block with no language, and one hljs does not know, is plain monospace', B(1).spans.length === 0 && B(1).text === 'no language https://github.com/acme/plain' && B(2).spans.length === 0 && B(2).text === 'let a = 1;' && b.length === 5 && b.every((x) => x.mono), b);
    ok('CB an alias (TS) is highlighted through hljs\'s own lookup', B(3).spans.includes('hljs-keyword'), B(3));
    ok('CB a block does not wrap and scrolls sideways, on its own background (not the bubble\'s)', b.length === 5 && b.every((x) => x.ws === 'pre' && x.ox === 'auto' && x.bg !== blocks.bubble), { b, bubble: blocks.bubble });
    ok('CB the fence lines are not shown', !blocks.fences, blocks);
    ok('CB inside code nothing is a link; outside, a URL still is', b.length === 5 && b.every((x) => x.links === 0) && blocks.out.length === 1 && blocks.out[0] === 'https://github.com/acme/out', blocks.out);
    ok('CB a pair of backticks is inline code, unhighlighted; a lone backtick stays as typed', blocks.inline.length === 1 && blocks.inline[0] === 'cargo test' && blocks.lone, blocks);

    // An opening fence with no closing one runs to the end.
    run(['say'], JSON.stringify({ itemId: cbItem, text: 'Run this:\n' + F + 'sh\necho one\necho two' }));
    await waitFor('the unclosed fence', async () => js(`${lastOf('agent')}.textContent.startsWith('Run this:')`), 6000);
    const open = await js(`(() => { const t = ${lastOf('agent')}; const p = [...t.querySelectorAll('pre.code-block')]; return { n: p.length, text: p.length ? p[0].textContent : null, last: t.lastElementChild === p[0], words: t.textContent }; })()`);
    ok('CB an unclosed fence runs to the end of the message', open.n === 1 && open.text === 'echo one\necho two' && open.last, open);

    // Untrusted text, inside and outside a block: shown as text, nothing runs.
    const evil = '<script>window.__cbPwned = 1</script> <img src=x onerror="window.__cbPwned = 2">\n' + F + 'html\n<script>window.__cbPwned = 3</script><img src=x onerror="window.__cbPwned = 4">\n' + F;
    run(['say'], JSON.stringify({ itemId: cbItem, text: evil }));
    await waitFor('the injection message', async () => js(`${lastOf('agent')}.textContent.includes('__cbPwned = 4')`), 6000);
    await sleep(500);
    const inj = await js(`(() => { const t = ${lastOf('agent')}; return { pwned: window.__cbPwned === undefined ? null : window.__cbPwned, tags: [...t.querySelectorAll('*')].map((n) => n.tagName.toLowerCase()).filter((n) => !['span', 'pre', 'code'].includes(n)), text: t.textContent.includes('<script>window.__cbPwned = 1</script>') && t.textContent.includes('<img src=x onerror="window.__cbPwned = 4">') }; })()`);
    ok('CB a script tag and an onerror attribute, inside and outside a block, are text and run nothing', inj.pwned === null && inj.tags.length === 0 && inj.text, inj);

    // The user's own message renders as the agent's.
    const same = 'Mine: `inline` and\n' + F + 'rust\nfn main() { let n = 1; }\n' + F + '\nafter https://github.com/acme/after';
    await typeInto('#card .card-composer textarea', same);
    await click('#card .card-composer [data-action=reply]');
    await waitFor('my code message', async () => js(`(() => { const m = [...document.querySelectorAll('#card .msg.from-user')].pop(); return !!m && !!m.querySelector('.msg-text pre.code-block'); })()`), 8000);
    run(['say'], JSON.stringify({ itemId: cbItem, text: same }));
    await waitFor('the agent\'s copy', async () => js(`${lastOf('agent')}.textContent.startsWith('Mine:')`), 6000);
    const both = await js(`({ user: ${lastOf('user')}.innerHTML, agent: ${lastOf('agent')}.innerHTML })`);
    ok('CB code blocks and inline code render the same in the user\'s messages as in the agent\'s', both.user === both.agent && both.user.includes('hljs-keyword') && both.user.includes('inline-code'), both);
    // Message text reads at 1.5 line height; a code block inside keeps its own (normal).
    const lh = await js(`(() => { const t = ${lastOf('user')}; const b = t.querySelector('pre.code-block'); const c = getComputedStyle(t); return { text: parseFloat(c.lineHeight) / parseFloat(c.fontSize), block: getComputedStyle(b).lineHeight }; })()`);
    ok('CB message text has line height 1.5, and a code block in it keeps normal', Math.abs(lh.text - 1.5) < 0.01 && lh.block === 'normal', lh);
    // Inter is the page's font, bundled and served by the hub (/fonts/InterVariable.woff2), and
    // it loads (a CSP or path that refused it leaves the face in "error"). Code keeps monospace:
    // inline code, a code block and a path link.
    const font = await js(`(async () => {
      const t = ${lastOf('user')};
      const first = (el) => el ? getComputedStyle(el).fontFamily.split(',')[0].trim().replace(/^["']|["']$/g, '') : null;
      const mono = (el) => !!el && /mono|menlo|courier/i.test(getComputedStyle(el).fontFamily) && !/inter/i.test(getComputedStyle(el).fontFamily);
      const p = document.createElement('a'); p.className = 'path-link'; p.textContent = '/tmp/x'; t.appendChild(p);
      let loaded = false;
      try { loaded = (await document.fonts.load('16px Inter')).length > 0; } catch (e) { loaded = String(e); }
      const faces = [...document.fonts].filter((f) => f.family.replace(/["']/g, '') === 'Inter').map((f) => f.status);
      const out = { body: first(document.body), text: first(t), button: first(document.querySelector('button')), loaded, check: document.fonts.check('16px Inter'), faces, inline: mono(t.querySelector('code.inline-code')), block: mono(t.querySelector('pre.code-block code')), path: mono(p) };
      p.remove();
      return out;
    })()`);
    ok('CB the page\'s text is Inter, loaded from the hub, and code (inline, block, path link) stays monospace', font.body === 'Inter' && font.text === 'Inter' && font.button === 'Inter' && font.loaded === true && font.check === true && font.faces.length === 1 && font.faces[0] === 'loaded' && font.inline && font.block && font.path, font);

    // Token colours: 4.5:1 on what is behind them, and none the urgency red, the amber or the
    // question blue. In a bubble here, in a doc below.
    const tokens = (scope) => js(`(() => {
      const parse = (c) => { const m = c && c.match(/rgba?\\(([^)]+)\\)/); if (!m) return null; const p = m[1].split(/[\\s,/]+/).filter(Boolean).map(Number); return { r: p[0], g: p[1], b: p[2], a: p.length > 3 ? p[3] : 1 }; };
      const lum = (c) => [c.r, c.g, c.b].map((x) => { x /= 255; return x <= 0.03928 ? x / 12.92 : Math.pow((x + 0.055) / 1.055, 2.4); }).reduce((s, v, i) => s + v * [0.2126, 0.7152, 0.0722][i], 0);
      const ratio = (a, b) => { const x = lum(a), y = lum(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
      const bgOf = (n) => { for (; n; n = n.parentElement) { const c = parse(getComputedStyle(n).backgroundColor); if (c && c.a > 0.5) return c; } return parse(getComputedStyle(document.body).backgroundColor); };
      const probe = document.createElement('i'); document.body.appendChild(probe);
      const banned = ['--red', '--amber', '--kind-question'].map((v) => { probe.style.color = 'var(' + v + ')'; return getComputedStyle(probe).color; });
      probe.remove();
      const seen = {};
      for (const s of document.querySelectorAll(${JSON.stringify(scope)} + ' pre code span[class^="hljs-"]')) {
        if (!s.getClientRects().length) continue;
        const c = getComputedStyle(s).color;
        const r = Math.round(ratio(parse(c), bgOf(s)) * 100) / 100;
        const k = s.className.split(' ')[0];
        if (!seen[k] || r < seen[k].r) seen[k] = { color: c, r, banned: banned.includes(c) };
      }
      return seen;
    })()`);
    const want = ['hljs-comment', 'hljs-string', 'hljs-keyword', 'hljs-number', 'hljs-title', 'hljs-addition', 'hljs-deletion'];
    const tokBubble = await tokens('#card');
    ok('CB each token colour in a message is 4.5:1 or more on the code background, and none is red, amber or question blue', want.every((k) => tokBubble[k] && tokBubble[k].r >= 4.5 && !tokBubble[k].banned) && Object.values(tokBubble).every((t) => t.r >= 4.5 && !t.banned), tokBubble);

    // Each token colour on both code backgrounds, --sub (docs) and --bg (bubbles), from the
    // variables themselves.
    const tokBoth = await js(`(() => {
      const parse = (c) => { const m = c && c.match(/rgba?\\(([^)]+)\\)/); const p = m[1].split(/[\\s,/]+/).filter(Boolean).map(Number); return { r: p[0], g: p[1], b: p[2] }; };
      const lum = (c) => [c.r, c.g, c.b].map((x) => { x /= 255; return x <= 0.03928 ? x / 12.92 : Math.pow((x + 0.055) / 1.055, 2.4); }).reduce((s, v, i) => s + v * [0.2126, 0.7152, 0.0722][i], 0);
      const ratio = (a, b) => { const x = lum(a), y = lum(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
      const d = document.createElement('i'); document.body.appendChild(d);
      const col = (v) => { d.style.color = 'var(' + v + ')'; return getComputedStyle(d).color; };
      const bgs = { sub: col('--sub'), bg: col('--bg') };
      const out = {};
      for (const t of ['comment', 'string', 'keyword', 'number', 'title', 'addition', 'deletion']) {
        const c = col('--tok-' + t);
        out[t] = { color: c, sub: Math.round(ratio(parse(c), parse(bgs.sub)) * 100) / 100, bg: Math.round(ratio(parse(c), parse(bgs.bg)) * 100) / 100 };
      }
      d.remove();
      return out;
    })()`);
    ok('CB each token colour is 4.5:1 or more on both code backgrounds, --sub and --bg', Object.keys(tokBoth).length === 7 && Object.values(tokBoth).every((t) => t.sub >= 4.5 && t.bg >= 4.5), tokBoth);
    // The code background differs from its bubble's, in the agent's bubble and the user's,
    // with the default accent and with the second test accent's tint (#b79bff at 17% over
    // --bg, as src/config.rs makes it; the user's bubble follows the accent).
    const codeVsBubble = () => js(`(() => {
      const pick = (who) => {
        const m = [...document.querySelectorAll('#card .msg.from-' + who)].filter((x) => x.querySelector('pre.code-block')).pop();
        if (!m) return null;
        const bubble = getComputedStyle(m.querySelector('.bubble')).backgroundColor;
        return { bubble, block: getComputedStyle(m.querySelector('pre.code-block')).backgroundColor, inline: m.querySelector('code.inline-code') ? getComputedStyle(m.querySelector('code.inline-code')).backgroundColor : null };
      };
      return { agent: pick('agent'), user: pick('user') };
    })()`);
    const differs = (x) => !!x && !!x.agent && !!x.user && ['agent', 'user'].every((w) => x[w].block !== x[w].bubble && (x[w].inline === null || x[w].inline !== x[w].bubble));
    const dflt = await codeVsBubble();
    const secondTint = hexRgb('#b79bff').map((a, i) => Math.round([8, 22, 26][i] + 0.17 * (a - [8, 22, 26][i])));
    await js(`document.documentElement.style.setProperty('--accent-tint', 'rgb(${secondTint.join(', ')})')`);
    await sleep(100);
    const second = await codeVsBubble();
    await js(`document.documentElement.style.removeProperty('--accent-tint')`);
    ok('CB the code background differs from the bubble\'s, the agent\'s and the user\'s, with the default and the second accent', differs(dflt) && differs(second) && second.user.bubble !== dflt.user.bubble, { dflt, second });

    // The row's preview (General's): words, never a fence; all code shows its first line.
    run(['say'], JSON.stringify({ text: 'See this:\n' + F + 'sh\ngit log\n' + F }));
    await waitFor('the mixed preview', async () => (await js(`document.getElementById('general-preview').textContent`)) === 'See this:', 6000);
    const mixed = await js(`document.getElementById('general-preview').textContent`);
    run(['say'], JSON.stringify({ text: F + 'sh\n\n   git status --short\nmore\n' + F }));
    await waitFor('the all-code preview', async () => (await js(`document.getElementById('general-preview').textContent`)) !== mixed, 6000);
    const allCode = await js(`document.getElementById('general-preview').textContent`);
    ok('CB a row\'s preview shows words, never a fence; all code previews as its first non-empty line', mixed === 'See this:' && allCode === 'git status --short', { mixed, allCode });

    // Phone width: a long line scrolls inside its block; the page does not scroll sideways.
    run(['say'], JSON.stringify({ itemId: cbItem, text: F + '\n' + 'x'.repeat(300) + '\n' + F }));
    await waitFor('the long line', async () => js(`${lastOf('agent')}.textContent.startsWith('xxxx')`), 6000);
    await send('Emulation.setDeviceMetricsOverride', { width: 380, height: 800, deviceScaleFactor: 1, mobile: false });
    await sleep(400);
    await waitFor('row ' + cbItem + ' on the phone', async () => rowClick(cbItem));
    await waitFor('the long block on the phone', async () => js(`(() => { const t = ${lastOf('agent')}; const p = t && t.querySelector('pre.code-block'); return !!p && p.clientWidth > 0; })()`), 6000);
    const phone = await js(`(() => { const p = ${lastOf('agent')}.querySelector('pre.code-block') || { clientWidth: 0, scrollWidth: 0, getBoundingClientRect: () => ({ right: 0 }) }; return { inner: innerWidth, page: document.documentElement.scrollWidth, pre: p.clientWidth, scroll: p.scrollWidth, right: Math.round(p.getBoundingClientRect().right) }; })()`);
    ok('CB at phone width a long code line scrolls sideways in its block, and the page does not overflow', phone.scroll > phone.pre && phone.page <= phone.inner && phone.right <= phone.inner, phone);
    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
    await sleep(300);

    // A doc: the hub's language class, highlighted; a bad name dropped; inline code the same
    // rule as a message's.
    const cbSrc = path.join(tmp, 'cbdocs');
    fs.mkdirSync(cbSrc, { recursive: true });
    fs.writeFileSync(path.join(cbSrc, 'code.md'), '# Code\n\nInline `mc check` here.\n\n' + F + 'rust\n// note\nfn main() { let n = 7; let s = "x"; }\n' + F + '\n\n' + F + 'bad.name\nlet a = 1;\n' + F + '\n\n' + F + 'diff\n+in\n-out\n' + F + '\n');
    run(['doc', 'share', path.join(cbSrc, 'code.md')]);
    run(['say'], JSON.stringify({ itemId: cbItem, text: 'The code is in /docs/code.md.' }));
    await toNext();
    await waitFor('row ' + cbItem, async () => rowClick(cbItem));
    await waitFor('the doc link', async () => js(`!!document.querySelector('#card .msg-text [data-doc-link="code.md"]')`), 6000);
    await click('#card .msg-text [data-doc-link="code.md"]');
    await waitFor('the doc', async () => js(`!!document.querySelector('#docs .doc-text pre code')`), 6000);
    const doc = await js(`(() => {
      const codes = [...document.querySelectorAll('#docs .doc-text pre code')];
      const st = (n) => { const c = getComputedStyle(n); return [c.fontFamily, c.fontSize, c.color, c.borderRadius, c.padding].join('|'); };
      const docInline = document.querySelector('#docs .doc-text p code');
      return {
        codes: codes.map((c) => ({ cls: c.getAttribute('class'), spans: [...new Set([...c.querySelectorAll('span')].map((s) => s.className))] })),
        inline: docInline ? st(docInline) : null,
      };
    })()`);
    ok('CB a doc\'s fenced block keeps its language class and is highlighted; a bad name is dropped', doc.codes.length === 3 && doc.codes[0].cls === 'language-rust' && doc.codes[0].spans.includes('hljs-keyword') && doc.codes[1].cls === null && doc.codes[1].spans.length === 0 && doc.codes[2].cls === 'language-diff', doc.codes);
    const tokDoc = await tokens('#docs .doc-text');
    ok('CB each token colour in a doc is 4.5:1 or more on the code background, and none is red, amber or question blue', want.every((k) => tokDoc[k] && tokDoc[k].r >= 4.5 && !tokDoc[k].banned) && Object.values(tokDoc).every((t) => t.r >= 4.5 && !t.banned), tokDoc);
    await js('history.back()');
    await waitFor('the doc closed', async () => js(`document.getElementById('docs').hidden`), 6000);
    const msgInline = await js(`(() => { const n = document.querySelector('#card .msg-text code.inline-code'); if (!n) return null; const c = getComputedStyle(n); return [c.fontFamily, c.fontSize, c.color, c.borderRadius, c.padding].join('|'); })()`);
    ok('CB inline code in a message is styled as a doc\'s (one shared rule)', !!doc.inline && doc.inline === msgInline, { doc: doc.inline, msg: msgInline });
    // The docs block (DV) expects only its own two docs.
    fs.rmSync(path.join(state, 'docs', 'code.md'));
    run(['item', 'close', cbItem], JSON.stringify({ state: 'done', receipt: 'code check' }));
    await toNext();
  }

  // --- P: the chat fits the window, threads scroll in their own panes and load in pages -------
  // 119 general messages straight into the store (in the last two seconds, after every earlier
  // one), then one from mc, then a reload so the Chat screen loads the thread fresh.
  const seed = (prefix, item, n) => {
    const rows = [];
    const now = Date.now();
    for (let i = 0; i < n; i++) rows.push(`('${prefix}-${String(i).padStart(3, '0')}', '${new Date(now - (n - i) * 10).toISOString()}', 'chief-of-staff', ${item ? `'${item}'` : 'NULL'}, 'Paged ${prefix} ${i}')`);
    execFileSync('sqlite3', [state + '/mc.db', `INSERT INTO messages (id, at, sender, item_id, text) VALUES ${rows.join(', ')};`]);
  };
  seed('msg-p', null, 119);
  run(['say'], JSON.stringify({ text: 'Paged newest' }));
  const total = run(['export']).messages.filter((m) => !m.itemId).length;
  await send('Page.reload');
  await sleep(800);
  await waitFor('live after the seed', async () => (await connTone()) === 'ok');
  await toGeneral();
  const P = `document.querySelector('#general-thread .thread-pane')`;
  const paneInfo = () => js(`(() => { const s = ${P}; return { top: s.scrollTop, gap: s.scrollHeight - s.scrollTop - s.clientHeight, count: s.querySelectorAll('[data-msg]').length, head: s.querySelector('.thread-top').innerText, btn: !document.querySelector('#general-thread .new-below').hidden }; })()`);
  await waitFor('newest message in the pane', async () => /Paged newest/.test((await text('#general-thread')) || ''));
  await sleep(300);
  const fit = await js(`({ doc: document.documentElement.scrollHeight, win: window.innerHeight })`);
  ok('P the Chat screen is no taller than the window with ' + total + ' general messages', fit.doc <= fit.win, fit);
  let pi = await paneInfo();
  ok('P the general pane opens at the newest message, with one page loaded', pi.gap <= 4 && pi.count === 50, pi);
  // Scroll to the top: the previous page loads, and the message at the top stays where it was.
  // Scrolls to the top and, before the scroll event can run, notes the first message's place.
  const toTop = () => js(`(() => { const s = ${P}; s.scrollTop = 0; const n = s.querySelector('[data-msg]'); return { id: n.dataset.msg, y: n.getBoundingClientRect().top - s.getBoundingClientRect().top, count: s.querySelectorAll('[data-msg]').length }; })()`);
  const holds = [];
  for (let i = 0; i < 6; i++) {
    const a = await toTop();
    const before = a.count;
    if (!(await waitFor('an older page', async () => (await paneInfo()).count > before || /Start of the thread/.test((await paneInfo()).head), 4000))) break;
    await sleep(100);
    const y = await js(`(() => { const s = ${P}; const n = s.querySelector('[data-msg=${JSON.stringify(a.id)}]'); return n.getBoundingClientRect().top - s.getBoundingClientRect().top; })()`);
    holds.push({ id: a.id, was: a.y, now: y, count: (await paneInfo()).count });
    if (/Start of the thread/.test((await paneInfo()).head)) break;
  }
  ok('P scrolling to the top loads older pages', holds.length >= 2 && holds[0].count === 100, holds);
  ok('P the first visible message stays put as each page lands', holds.every((h) => Math.abs(h.now - h.was) <= 1), holds);
  pi = await paneInfo();
  ok('P it reaches the oldest message and says so', pi.count === total && /Start of the thread/.test(pi.head), { pi, total });
  await js(`${P}.scrollTop = 1; ${P}.scrollTop = 0`);
  await sleep(600);
  ok('P at the start, no more pages are asked for', (await paneInfo()).count === total, await paneInfo());
  // Scrolled up: a new message does not move the pane, and the button shows.
  await js(`${P}.scrollTop = 300`);
  await sleep(200);
  const upAt = (await paneInfo()).top;
  run(['say'], JSON.stringify({ text: 'Arrived while scrolled up' }));
  await waitFor('the new message', async () => /Arrived while scrolled up/.test((await text('#general-thread')) || ''));
  await sleep(200);
  pi = await paneInfo();
  ok('P a new message while scrolled up does not move the pane', Math.abs(pi.top - upAt) <= 1 && pi.count === total + 1, { pi, upAt });
  ok('P and the New messages button shows', pi.btn, pi);
  await click('#general-thread .new-below');
  await sleep(200);
  pi = await paneInfo();
  ok('P the button scrolls to the bottom and hides', pi.gap <= 4 && !pi.btn, pi);
  run(['say'], JSON.stringify({ text: 'Arrived at the bottom' }));
  await waitFor('the second new message', async () => /Arrived at the bottom/.test((await text('#general-thread')) || ''));
  await sleep(200);
  pi = await paneInfo();
  ok('P a new message at the bottom keeps the pane at the bottom', pi.gap <= 4 && !pi.btn && pi.count === total + 2, pi);
  // A card with a long thread: the pane is capped and Done stays on screen.
  const long = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Long thread item', why: 'paging', urgency: { level: 'whenever' }, position: 1 })).item.id;
  seed('msg-c', long, 80);
  run(['say'], JSON.stringify({ itemId: long, text: 'Card newest' }));
  await toNext();
  await waitFor('row ' + long, async () => rowClick(long));
  await waitFor('card ' + long, async () => (await card()) === long);
  await waitFor('card thread', async () => /Card newest/.test((await text('#card .card-thread')) || ''));
  await sleep(300);
  const cardBox = await js(`(() => {
    const s = document.querySelector('#card .thread-pane'), d = document.querySelector('#card [data-action=done]').getBoundingClientRect(), c = document.getElementById('card').getBoundingClientRect();
    return { win: window.innerHeight, paneH: s.clientHeight, paneFull: s.scrollHeight, gap: s.scrollHeight - s.scrollTop - s.clientHeight, doneTop: d.top, doneBottom: d.bottom, cardBottom: c.bottom, count: s.querySelectorAll('[data-msg]').length };
  })()`);
  ok('P the card thread pane is capped, opens at the newest message', cardBox.paneH < cardBox.paneFull && cardBox.gap <= 4 && cardBox.count === 50, cardBox);
  ok('P the card and its Done button stay on screen', cardBox.cardBottom <= cardBox.win && cardBox.doneTop >= 0 && cardBox.doneBottom <= cardBox.win, cardBox);

  // --- H: the card never scrolls; its head stays, the thread pane takes the rest -------------
  // A closed review with a receipt and 45 messages, and an open question with every long field
  // and 45 messages, at 1100x900 and 1100x700; then General at both sizes.
  const hLong = (n) => ('Long words to fill the field so it wraps over several lines in the card. ').repeat(8).slice(0, n);
  const hRev = run(['item', 'add'], JSON.stringify({ kind: 'review', title: 'Review the long-thread PR, closed with a receipt, so the card has every closed part', why: hLong(300), urgency: { level: 'today', reason: 'blocked on it' }, links: [{ label: 'PR', url: 'https://github.com/acme/app/pull/1' }] })).item.id;
  seed('msg-hr', hRev, 45);
  run(['item', 'close', hRev], JSON.stringify({ state: 'done', receipt: hLong(300) }));
  const hQ = run(['item', 'add'], JSON.stringify({ kind: 'question', title: hLong(200), why: hLong(300), urgency: { level: 'today', reason: 'today' }, ask: hLong(300), recommendation: hLong(300), unlocks: hLong(300),
    options: [{ id: 'a', label: 'Option A' }, { id: 'b', label: 'Option B' }, { id: 'c', label: 'Option C' }, { id: 'd', label: 'Option D' }], links: [{ label: 'Spec', url: 'https://github.com/acme/spec' }] })).item.id;
  seed('msg-hq', hQ, 45);
  const cardFit = () => js(`(() => {
    const c = document.getElementById('card'), win = window.innerHeight;
    const inView = (sel) => { const n = c.querySelector(sel); if (!n) return null; const r = n.getBoundingClientRect(); return r.top >= 0 && r.bottom <= win && r.height > 0; };
    const p = c.querySelector('.thread-pane');
    return { item: c.dataset.item, win, scrollTop: c.scrollTop, head: inView('.card-head'), title: inView('.card-title'), composer: inView('.card-composer'), actions: inView('.card-composer .actions'),
      paneScrolls: p.scrollHeight > p.clientHeight, paneH: p.clientHeight, cardBottom: Math.round(c.getBoundingClientRect().bottom),
      headInCard: Math.round(c.querySelector('.card-head').getBoundingClientRect().top - c.getBoundingClientRect().top),
      parts: [...c.children].map((x) => x.className.split(' ')[0] + ':' + Math.round(x.getBoundingClientRect().height)).join(' ') };
  })()`);
  const wheelAt = async (sel) => {
    const r = await js(`(() => { const b = document.querySelector(${JSON.stringify(sel)}).getBoundingClientRect(); return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + Math.min(b.height / 2, 10)) }; })()`);
    await send('Input.dispatchMouseEvent', { type: 'mouseWheel', x: r.x, y: r.y, deltaX: 0, deltaY: 600 });
    await sleep(250);
  };
  const hCheck = async (id, label, open) => {
    await js('window.scrollTo(0, 0)');
    if (open) await open();
    await waitFor('card ' + id, async () => (await card()) === id);
    await waitFor(id + ' thread', async () => (await js(`document.querySelectorAll('#card .thread-pane [data-msg]').length`)) >= 45);
    await sleep(300);
    // A card taller than the space below the header (a short window) is whole once the page
    // scrolls the rest of the way, as the user would.
    const tall = await js(`(() => { const r = document.getElementById('card').getBoundingClientRect(); return r.bottom > window.innerHeight ? Math.ceil(r.bottom - window.innerHeight + window.scrollY + 4) : 0; })()`);
    if (tall) {
      await js(`window.scrollTo(0, ${tall})`);
      await sleep(300);
    }
    let f = await cardFit();
    ok(`H ${label}: the card does not scroll; head, title, composer and actions are on screen; the thread pane scrolls (page scrolled ${tall}px)`, f.scrollTop === 0 && f.head && f.title && f.composer && f.actions && f.paneScrolls && f.paneH >= 150, f);
    const headAt = f.headInCard;
    // The wheel in the thread and the details scrolls those panes only; a script cannot scroll the card.
    await js(`document.getElementById('card').scrollBy(0, 500)`);
    await wheelAt('#card .thread-pane');
    await wheelAt('#card .card-main');
    f = await cardFit();
    ok(`H ${label}: after scrollBy and the wheel in the card, the card has not scrolled and everything is still on screen`, f.scrollTop === 0 && f.headInCard === headAt && f.head && f.title && f.composer && f.actions, f);
    // The wheel over the head or the buttons may scroll the page, never the card.
    await wheelAt('#card .card-head');
    await wheelAt('#card .card-composer');
    f = await cardFit();
    ok(`H ${label}: the wheel over the head or the buttons leaves the card unscrolled, head at its top`, f.scrollTop === 0 && f.headInCard === headAt, f);
  };
  for (const height of [900, 700]) {
    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height, deviceScaleFactor: 1, mobile: false });
    await sleep(300);
    await toNext();
    await click('#filters [data-filter=all]');
    await hCheck(hRev, `closed review at 1100x${height}`, () => openClosed(hRev));
    await hCheck(hQ, `long open question at 1100x${height}`, async () => {
      await waitFor('row ' + hQ, async () => rowClick(hQ));
    });
    await toGeneral();
    await sleep(300);
    const g = await js(`(() => {
      const p = document.querySelector('#general-thread .thread-pane'), c = document.querySelector('#general-composer'), win = window.innerHeight, r = c.getBoundingClientRect();
      const head = document.querySelector('#general .general-head').getBoundingClientRect();
      return { win, doc: document.documentElement.scrollHeight, paneScrolls: p.scrollHeight > p.clientHeight, composer: r.top >= 0 && r.bottom <= win, head: head.top >= 0, boxScroll: document.getElementById('general').scrollTop };
    })()`);
    ok(`H General at 1100x${height}: the thread pane scrolls, the General pane does not, its head and composer are on screen, the page fits`, g.paneScrolls && g.composer && g.head && g.boxScroll === 0 && g.doc <= g.win, g);
  }
  await send('Emulation.clearDeviceMetricsOverride');
  await sleep(300);
  await js('window.scrollTo(0, 0)');

  // --- R: Recently closed opens its cards, shows the latest 5, and Reopen puts an item first ---
  await toNext();
  await click('#filters [data-filter=all]');
  const closedNow = [];
  for (let i = 1; i <= 12; i++) {
    const id = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Closed batch ' + i, why: 'closed list', urgency: { level: 'whenever' } })).item.id;
    run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'Receipt for batch ' + i }));
    closedNow.push(id);
  }
  const weekAgo = new Date(Date.now() - 7 * 86400000).toISOString();
  // A decided question is in Waiting (the agent is still acting on it), not Recently closed.
  const closedCount = () => (run(['export']).items || []).filter((it) => it.closedAt && it.closedAt > weekAgo && it.state !== 'decided').length;
  const total7 = closedCount();
  const listed = () => js(`document.querySelectorAll('#closed .closed-item').length`);
  const moreBtn = '#closed-all';
  if ((await js(`document.getElementById('closed-all').getAttribute('aria-expanded')`)) === 'true') await click(moreBtn);
  await waitFor('the batch closed', async () => (await js(`document.getElementById('closed').innerText`)).includes('Closed batch 12'));
  const newest5 = (run(['export']).items || []).filter((it) => it.closedAt && it.closedAt > weekAgo && it.state !== 'decided').sort((a, b) => (a.closedAt < b.closedAt ? 1 : -1)).slice(0, 5).map((it) => it.id);
  const listedIds = () => js(`[...document.querySelectorAll('#closed [data-closed-row]')].map((b) => b.dataset.closedRow)`);
  ok('R Recently closed lists the newest 5, with "Show all ' + total7 + '"', (await listed()) === 5 && (await text(moreBtn)) === 'Show all ' + total7, { listed: await listed(), more: await text(moreBtn) });
  ok('R the 5 are the newest, newest first', (await listedIds()).join() === newest5.join(), { listed: await listedIds(), newest5 });
  ok('R Recently closed sits in the list column, under Up next and Later', await js(`(() => { const l = document.getElementById('list'), c = document.getElementById('closed'), u = document.getElementById('upnext'), d = document.getElementById('deferred'); return l.contains(c) && l.contains(d) && !!(u.compareDocumentPosition(d) & 4) && !!(d.compareDocumentPosition(c) & 4) && !document.querySelector('.lower'); })()`), null);
  await click(moreBtn);
  await waitFor('all listed', async () => (await listed()) === total7);
  ok('R Show all lists every item closed this week', (await listed()) === total7 && (await text(moreBtn)) === 'Show the latest 5', { listed: await listed(), total7, more: await text(moreBtn) });
  // Clicking a closed row opens its card, receipt and all.
  const target = closedNow[11];
  await click(`#closed [data-closed-row="${target}"]`);
  await waitFor('closed card', async () => (await card()) === target);
  ok('R clicking a closed row opens its card with the receipt', (await card()) === target && /Receipt for batch 12/.test((await text('#card .receipt')) || ''), await text('#card .receipt'));
  ok('R a closed card offers Reopen, and not as primary', (await js(`(() => { const b = document.querySelector('#card [data-action=reopen]'); return !!b && !b.classList.contains('primary') && !b.disabled; })()`)), null);
  await click('#card [data-action=reopen]');
  await waitFor('reopened', async () => (run(['item', 'show', target]).item || {}).state === 'open');
  const reopened = run(['item', 'show', target]).item;
  // Slice 7: at the top of its level (whenever), under the now and today items.
  const aboveWhenever = (runRaw(['snapshot']).queue || []).filter((q) => q.urgencyLevel === 'now' || q.urgencyLevel === 'today').length;
  ok('R Reopen saves it open, at the top of its level', reopened.state === 'open' && reopened.rank === aboveWhenever + 1, { state: reopened.state, rank: reopened.rank, aboveWhenever });
  const firstWhenever = () => js(`(() => { const r = document.querySelector('#upnext li.level-head-whenever + li .row-id'); return r ? r.innerText : null; })()`);
  await waitFor('first under Whenever', async () => (await firstWhenever()) === target);
  ok('R it is first under the Whenever header', (await firstWhenever()) === target, null);
  ok('R and gone from Recently closed', (await js(`!!document.querySelector('#closed [data-closed-row="${target}"]')`)) === false, null);
  ok('R the card stays on it, now open, with no Reopen', (await card()) === target && (await js(`!document.querySelector('#card [data-action=reopen]')`)), await card());
  const reopenEv = findEvent((e) => e.itemId === target && e.type === 'reopen');
  ok('R the reopen event waits for the agent', !!reopenEv, inbox());

  // --- W: unread on closed items: each row counts its own; only rows in the list count ---------
  const tCount = async () => { const m = /^\((\d+)\+?\) /.exec(await title()); return m ? Number(m[1]) : 0; };
  const collapse = async () => { if ((await js(`document.getElementById('closed-all').getAttribute('aria-expanded')`)) === 'true') await click(moreBtn); };
  await collapse();
  await rowClick(target);
  await waitFor('card on ' + target, async () => (await card()) === target);
  await waitFor('nothing unread', async () => (await tCount()) === 0);
  ok('W (setup) nothing unread, a card in Up next open', (await tCount()) === 0 && (await gBadge()) === null, { title: await title(), general: await gBadge() });
  // The open card shows a message (its thread fetched) before any frame carries it, then the
  // item closes and the card moves on: the message was on screen, so it is seen. Frames held,
  // then dropped: the page gets the close and the message together on reconnect, with the card
  // already elsewhere (CB's shape: its item closed, then the page went to Chat).
  const wShown = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Shown then closed', why: 'seen race', urgency: { level: 'today' }, position: 1 })).item.id;
  await waitFor('row ' + wShown, async () => rowClick(wShown));
  await waitFor('card ' + wShown, async () => (await card()) === wShown);
  await js('window.__holdStream = true');
  run(['say'], JSON.stringify({ itemId: wShown, text: 'Shown before any frame' }));
  await rowClick(target);
  await waitFor('card on ' + target, async () => (await card()) === target);
  await rowClick(wShown);
  await waitFor('the message in the card', async () => js(`[...document.querySelectorAll('#card .msg.from-agent .msg-text')].some((n) => n.textContent.includes('Shown before any frame'))`), 6000);
  run(['item', 'close', wShown], JSON.stringify({ state: 'done', receipt: 'seen race' }));
  await rowClick(target);
  await waitFor('card back on ' + target, async () => (await card()) === target);
  await js('window.__dropStream()');
  await waitFor('the close after the reconnect', async () => (await js(`!!document.querySelector('#closed [data-closed-row="${wShown}"]')`)) && (await connTone()) === 'ok');
  ok('W a message the open card showed before any frame, then the item closed: seen, nothing unread', (await tCount()) === 0 && (await rowBadge(wShown)) === '', { title: await title(), row: await rowBadge(wShown) });
  // An item closes, then the agent posts in its thread: its closed row counts it.
  const wItem = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Closed then posted', why: 'closed unread', urgency: { level: 'whenever' } })).item.id;
  run(['item', 'close', wItem], JSON.stringify({ state: 'done', receipt: 'Closed first' }));
  run(['say', '--note'], JSON.stringify({ itemId: wItem, text: 'After the close' }));
  await waitFor('closed row badge', async () => (await rowBadge(wItem)) === '1');
  ok('W a post after the close: the closed row shows 1', (await rowBadge(wItem)) === '1', await rowBadge(wItem));
  ok('W the title counts it, General\'s badge does not', (await tCount()) === 1 && (await gBadge()) === null, { title: await title(), general: await gBadge() });
  await click(`#closed [data-closed-row="${wItem}"]`);
  await waitFor('closed card cleared', async () => (await card()) === wItem && (await rowBadge(wItem)) === '' && (await tCount()) === 0);
  ok('W opening the closed card clears its row and the title', (await card()) === wItem && (await rowBadge(wItem)) === '' && (await tCount()) === 0 && (await gBadge()) === null, { row: await rowBadge(wItem), title: await title(), general: await gBadge() });
  // Q-1's shape: an item closes, five more close after it, then the agent posts twice in its thread.
  // It is past the shown 5, so it has no row; since slice 12 the title counts it anyway (every
  // unread thread, as the Unread chip does). A post in a shown closed row afterwards is the
  // sentinel that the page has both: the title then counts 3.
  await rowClick(target);
  await waitFor('card back on ' + target, async () => (await card()) === target);
  const qItem = run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'Closed long ago', why: 'q-1 shape', ask: 'Which?', urgency: { level: 'whenever' } })).item.id;
  run(['item', 'close', qItem], JSON.stringify({ state: 'done', receipt: 'Done' }));
  let lastFiller = null;
  for (let i = 1; i <= 5; i++) {
    lastFiller = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Closed after ' + i, why: 'push it out', urgency: { level: 'whenever' } })).item.id;
    run(['item', 'close', lastFiller], JSON.stringify({ state: 'done', receipt: 'Done ' + i }));
  }
  await waitFor('the five listed', async () => (await listedIds())[0] === lastFiller);
  run(['say', '--note'], JSON.stringify({ itemId: qItem, text: 'Blocked on something' }));
  run(['say', '--note'], JSON.stringify({ itemId: qItem, text: 'Done after all' }));
  const sentinel = lastFiller;
  run(['say', '--note'], JSON.stringify({ itemId: sentinel, text: 'Sentinel' }));
  await waitFor('sentinel badge', async () => (await rowBadge(sentinel)) === '1');
  await waitFor('the title counts both', async () => (await tCount()) === 3);
  ok('W two posts in a closed item past the shown 5: no row, and the title counts them with the shown row (3)', (await rowBadge(qItem)) === null && (await tCount()) === 3, { q: await rowBadge(qItem), title: await title(), listed: await listedIds() });
  await click(`#closed [data-closed-row="${sentinel}"]`);
  await waitFor('sentinel cleared', async () => (await rowBadge(sentinel)) === '' && (await tCount()) === 2);
  ok('W with the shown row read, the title total is the 2 past the shown 5', (await tCount()) === 2 && (await gBadge()) === null, { title: await title(), general: await gBadge() });
  // Show all puts its row on screen: then it counts there, and in the title.
  await rowClick(target);
  await waitFor('card back on ' + target, async () => (await card()) === target);
  await click(moreBtn);
  await waitFor('its row', async () => (await rowBadge(qItem)) === '2');
  await waitFor('the title counts it', async () => (await tCount()) === 2);
  ok('W Show all: its row shows 2 and the title counts it', (await rowBadge(qItem)) === '2' && (await tCount()) === 2, { row: await rowBadge(qItem), title: await title() });
  await collapse();
  await waitFor('collapsed', async () => (await rowBadge(qItem)) === null);
  ok('W the latest 5 again: no row, and the title still counts it (2)', (await tCount()) === 2, await title());
  // A reload (slice 19): the counts come from the hub's marks, nothing from this device. The
  // item past the shown 5 still counts until it is opened; the old per-device marks are gone.
  run(['say', '--note'], JSON.stringify({ itemId: sentinel, text: 'Sentinel again' }));
  await waitFor('sentinel again', async () => (await rowBadge(sentinel)) === '1');
  await js(`localStorage.setItem('seen:' + ${JSON.stringify(qItem)}, new Date().toISOString())`);
  await send('Page.reload');
  await sleep(800);
  await waitFor('live after reload', async () => (await connTone()) === 'ok');
  await waitFor('rows back', async () => (await rowBadge(sentinel)) !== null);
  await waitFor('the title after the reload', async () => (await tCount()) === 3);
  ok('W reload: a shown closed row keeps its count, and the item past the shown 5 still counts (3)', (await rowBadge(sentinel)) === '1' && (await tCount()) === 3, { row: await rowBadge(sentinel), title: await title() });
  ok('W reload: the old per-device marks are removed, and a stale one counts for nothing', (await js(`Object.keys(localStorage).filter((k) => k.startsWith('seen:')).length`)) === 0, await js(`Object.keys(localStorage)`));
  await click(moreBtn);
  await waitFor('its row again', async () => (await rowBadge(qItem)) === '2');
  await click(`#closed [data-closed-row="${qItem}"]`);
  await waitFor('read once opened', async () => (await card()) === qItem && (await rowBadge(qItem)) === '' && (await tCount()) === 1);
  ok('W and opening it clears it: only the sentinel counts (1)', (await rowBadge(qItem)) === '' && (await tCount()) === 1, { row: await rowBadge(qItem), title: await title() });
  await rowClick(target);
  await waitFor('card back on ' + target, async () => (await card()) === target);
  await collapse();
  await click(`#closed [data-closed-row="${sentinel}"]`);
  await waitFor('sentinel read', async () => (await tCount()) === 0);
  await rowClick(target);

  // --- T: text left in the box goes as a Reply before Done or Later; nothing if it fails --------
  const newDo = (title) => run(['item', 'add'], JSON.stringify({ kind: 'do', title: title, why: 'draft first', urgency: { level: 'whenever' }, position: 1 })).item.id;
  const openRow = async (id) => {
    await waitFor('row ' + id, async () => rowClick(id));
    await waitFor('card ' + id, async () => (await card()) === id);
  };
  const savedOn = (id) => {
    const x = run(['export']);
    return { msgs: (x.messages || []).filter((m) => m.itemId === id), evs: (x.events || []).filter((e) => e.itemId === id), item: (x.items || []).find((i) => i.id === id) };
  };
  await toNext();
  const tA = newDo('Draft then Done');
  await openRow(tA);
  await typeInto('#card .card-composer textarea', 'Note typed before Done');
  await click('#card .card-composer [data-action=done]');
  await waitFor(tA + ' done', async () => savedOn(tA).item.state === 'done');
  let sv = savedOn(tA);
  let tMsg = sv.msgs.find((m) => m.text === 'Note typed before Done');
  let doneE = sv.evs.find((e) => e.type === 'done');
  ok('T Done with text in the box: the text is saved as a Reply on the item', !!tMsg && tMsg.from === 'user', sv.msgs);
  ok('T the Reply is saved before the done event', !!tMsg && !!doneE && sv.evs.find((e) => e.id === tMsg.eventId).at <= doneE.at && sv.evs.findIndex((e) => e.id === tMsg.eventId) < sv.evs.indexOf(doneE), { tMsg, doneE });
  ok('T the item is done and the draft is cleared', sv.item.state === 'done' && !(await js(`localStorage.getItem('draft:${tA}')`)), await js(`localStorage.getItem('draft:${tA}')`));
  const tB = newDo('Draft then Later');
  await openRow(tB);
  await typeInto('#card .card-composer textarea', 'Note typed before Later');
  await click('#card .card-composer [data-action=later]');
  await waitFor('later choices', async () => !!(await js(`!!document.querySelector('#card .later-choices [data-action=later]')`)));
  await click('#card .later-choices [data-action=later]');
  await waitFor(tB + ' deferred', async () => savedOn(tB).item.state === 'deferred');
  sv = savedOn(tB);
  tMsg = sv.msgs.find((m) => m.text === 'Note typed before Later');
  const laterE = sv.evs.find((e) => e.type === 'later');
  ok('T Later with text in the box: Reply first, then Later, draft cleared', !!tMsg && !!laterE && sv.evs.findIndex((e) => e.id === tMsg.eventId) < sv.evs.indexOf(laterE) && !(await js(`localStorage.getItem('draft:${tB}')`)), { msgs: sv.msgs, evs: sv.evs.map((e) => e.type) });
  // The Reply cannot be sent: no Done, and the text stays.
  const tC = newDo('Draft fails');
  await openRow(tC);
  await typeInto('#card .card-composer textarea', 'Kept when it fails');
  failEvents = true;
  await click('#card .card-composer [data-action=done]');
  await sleep(1500);
  sv = savedOn(tC);
  ok('T a Reply that cannot be sent: the item stays open, no done is sent', sv.item.state === 'open' && !sv.evs.some((e) => e.type === 'done') && !requests.some((r) => r.path === '/events' && r.body && r.body.type === 'done' && r.body.itemId === tC), sv.evs);
  ok('T and the text is kept', (await js(`localStorage.getItem('draft:${tC}')`)) === 'Kept when it fails' && (await js(`document.querySelector('#card .card-composer textarea').value`)) === 'Kept when it fails', await js(`localStorage.getItem('draft:${tC}')`));
  failEvents = false;
  // Once the Reply gets through, the Done the user asked for follows.
  await waitFor(tC + ' settles', async () => savedOn(tC).item.state === 'done', 20000);
  ok('T when the Reply goes through after all, the Done follows', savedOn(tC).item.state === 'done' && savedOn(tC).msgs.some((m) => m.text === 'Kept when it fails'), savedOn(tC).item.state);

  // --- L: list rows lead with the title; the kind is a coloured bar, said in words too ----------
  await toNext();
  await click('#filters [data-filter=all]');
  const longTitle = 'A very long title that cannot fit on one line of the Up next list, so it is cut with an ellipsis and shown whole in the tooltip';
  const lk = {
    question: run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'Layout question', why: 'layout', urgency: { level: 'whenever' }, ask: 'Which?' })).item.id,
    review: run(['item', 'add'], JSON.stringify({ kind: 'review', title: 'Layout review', why: 'layout', urgency: { level: 'whenever' } })).item.id,
    do: run(['item', 'add'], JSON.stringify({ kind: 'do', title: longTitle, why: 'layout', urgency: { level: 'whenever' } })).item.id,
  };
  await waitFor('layout rows', async () => (await js(`[...document.querySelectorAll('.row .row-id')].map((x) => x.innerText)`)).includes(lk.do));
  const rowInfo = (id) => js(`(() => {
    const r = [...document.querySelectorAll('.row')].find((b) => b.querySelector('.row-id').innerText === ${JSON.stringify(id)});
    if (!r) return null;
    const t = r.querySelector('.row-title'), i = r.querySelector('.row-id'), cs = getComputedStyle(r);
    const firstText = [...r.querySelector('.row-main').querySelectorAll('*')].find((n) => n.children.length === 0 && n.textContent.trim());
    return {
      cls: r.className, aria: r.getAttribute('aria-label'), tip: r.title,
      firstIsTitle: firstText === t, titleWeight: parseInt(getComputedStyle(t).fontWeight, 10),
      titleSize: parseFloat(getComputedStyle(t).fontSize), idSize: parseFloat(getComputedStyle(i).fontSize),
      idText: i.innerText, idSelectable: getComputedStyle(i).userSelect, idColor: getComputedStyle(i).color, idWeight: parseInt(getComputedStyle(i).fontWeight, 10),
      bar: cs.borderLeftColor, barWidth: parseFloat(cs.borderLeftWidth),
      cut: t.scrollWidth > t.clientWidth, titleLines: Math.round(t.getBoundingClientRect().height / (parseFloat(getComputedStyle(t).lineHeight) || 20)),
      pills: r.querySelectorAll('.kind').length,
    };
  })()`);
  const lr = {};
  for (const k of Object.keys(lk)) lr[k] = await rowInfo(lk[k]);
  const kindWord = { question: 'Question', review: 'Review', do: 'To do' };
  ok('L the title is the first text in a row, and bold', Object.values(lr).every((x) => x && x.firstIsTitle && x.titleWeight >= 700), lr);
  ok('L the id is in the row, smaller than the title, and selectable', Object.keys(lk).every((k) => lr[k].idText === lk[k] && lr[k].idSize < lr[k].titleSize && lr[k].idSelectable !== 'none'), lr);
  ok('L no kind pill in any list row', (await js(`document.querySelectorAll('.row .kind, #deferred .kind, #closed .kind').length`)) === 0, null);
  ok('L each row carries its kind class and a 3-4 px left bar', Object.keys(lk).every((k) => lr[k].cls.includes('kind-bar-' + k) && lr[k].barWidth >= 3 && lr[k].barWidth <= 4), lr);
  // Kind is text: the row id, bold, in the kind's colour (three different ones). The stripe is
  // urgency: none on these "whenever" rows.
  const kc = await js(`(() => { const o = {}; for (const v of ['question', 'review', 'do', 'question-dim', 'review-dim', 'do-dim']) { const d = document.createElement('i'); d.style.color = 'var(--kind-' + v + ')'; document.body.appendChild(d); o[v] = getComputedStyle(d).color; d.remove(); } for (const v of ['red', 'amber', 'line', 'accent', 'accent-tint', 'card', 'body', 'muted', 'ink']) { const d = document.createElement('i'); d.style.color = 'var(--' + v + ')'; document.body.appendChild(d); o[v] = getComputedStyle(d).color; d.remove(); } return o; })()`);
  ok('L the row id is bold in its kind\'s colour, three different colours', Object.keys(lk).every((k) => lr[k].idColor === kc[k] && lr[k].idWeight >= 700) && new Set(Object.values(lr).map((x) => x.idColor)).size === 3, { lr, kc });
  ok('L a "whenever" row has no stripe colour (the stripe is urgency, not kind)', Object.values(lr).every((x) => x.bar === 'rgba(0, 0, 0, 0)'), Object.values(lr).map((x) => x.bar));
  // Urgency: red stripe on now, amber on today; the right-hand dot hidden; the label says it.
  const urgRows = await js(`(() => { const o = {}; for (const u of ['now', 'today']) { const r = document.querySelector('#upnext .row.urg-row-' + u + ', #doing .row.urg-row-' + u); if (!r) continue; const d = r.querySelector('.urg'); o[u] = { stripe: getComputedStyle(r).borderLeftColor, w: parseFloat(getComputedStyle(r).borderLeftWidth), dot: !!d && d.getClientRects().length > 0, aria: r.getAttribute('aria-label') }; } return o; })()`);
  ok('L urgency is the stripe: red on now, amber on today, no dot, and named in the label', urgRows.now && urgRows.today && urgRows.now.stripe === kc.red && urgRows.today.stripe === kc.amber && urgRows.now.w === 3 && !urgRows.now.dot && !urgRows.today.dot && /, now(,|$)/.test(urgRows.now.aria) && /, today(,|$)/.test(urgRows.today.aria), urgRows);
  ok('L the label and tooltip name the kind', Object.keys(lk).every((k) => lr[k].aria.startsWith(kindWord[k] + ': ') && lr[k].aria.includes(lk[k]) && lr[k].tip.startsWith(kindWord[k] + ': ')), lr);
  ok('L a long title is one line, cut, and whole in the tooltip', lr.do.cut && lr.do.titleLines === 1 && lr.do.tip === 'To do: ' + longTitle, lr.do);
  ok('L no legend line above Up next', (await js(`!document.getElementById('kind-legend') && !document.querySelector('.swatch')`)) === true, null);
  // The kind filters carry the kind colours instead: every chip is the same pill, a kind chip
  // leads with a 9 px dot in its kind's colour, and when selected takes the kind's tint with
  // the colour all round and text at 4.5:1 or more. All stays neutral.
  const chipInfo = () => js(`(() => {
    const rgb = (c) => { const m = c.match(/[\\d.]+/g).map(Number); return m.slice(0, 3); };
    const lum = (c) => { const v = rgb(c).map((x) => { x /= 255; return x <= 0.03928 ? x / 12.92 : Math.pow((x + 0.055) / 1.055, 2.4); }); return 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]; };
    const ratio = (a, b) => { const x = lum(a), y = lum(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
    const out = {};
    for (const b of document.querySelectorAll('#filters button')) {
      const cs = getComputedStyle(b);
      const dot = getComputedStyle(b, '::before');
      out[b.dataset.filter] = { pressed: b.getAttribute('aria-pressed'), bar: cs.borderLeftColor, barWidth: parseFloat(cs.borderLeftWidth), right: cs.borderRightColor, rightWidth: parseFloat(cs.borderRightWidth), bg: cs.backgroundColor, weight: parseInt(cs.fontWeight, 10), text: b.textContent, h: Math.round(b.getBoundingClientRect().height), radius: cs.borderTopLeftRadius,
        dot: dot.content === 'none' ? null : { bg: dot.backgroundColor, w: parseFloat(dot.width), h: parseFloat(dot.height), round: dot.borderTopLeftRadius },
        contrast: Math.round(ratio(cs.color, cs.backgroundColor) * 100) / 100 };
    }
    return out;
  })()`);
  let chips = await chipInfo();
  const chipKeys = ['all', 'question', 'review', 'do'];
  // (Chrome draws a 1.5 px border as 1 px at DPR 1.)
  ok('L every filter chip is the same pill: no coloured left bar, the same 1.5 px border all round', chipKeys.every((k) => chips[k].barWidth === chips[k].rightWidth && chips[k].barWidth >= 1 && chips[k].barWidth <= 1.5 && chips[k].bar === chips[k].right && chips[k].radius === chips.all.radius && chips[k].h === chips.all.h), chips);
  const chipColor = await js(`(() => { const o = {}; for (const b of document.querySelectorAll('#filters button')) o[b.dataset.filter] = getComputedStyle(b).color; return o; })()`);
  ok('L each kind filter has its kind\'s colour on text and border, and no dot', ['question', 'review', 'do'].every((k) => !chips[k].dot && chipColor[k] === kc[k] && chips[k].bar === kc[k] && chips[k].right === kc[k]), { chips, chipColor, kc });
  ok('L All stays neutral: no dot, no kind colour', !chips.all.dot && ![kc.question, kc.review, kc.do].includes(chips.all.bar) && chips.all.bar === chips.all.right, chips.all);
  const chipSel = {};
  for (const k of ['question', 'review', 'do', 'all']) {
    await click(`#filters [data-filter=${k}]`);
    await sleep(100);
    chipSel[k] = (await chipInfo())[k];
  }
  const tints = await js(`(() => { const o = {}; for (const k of ['question', 'review', 'do', 'sub', 'ink']) { const d = document.createElement('i'); d.style.color = 'var(--' + (['sub', 'ink'].includes(k) ? k : 'kind-' + k + '-tint') + ')'; document.body.appendChild(d); o[k] = getComputedStyle(d).color; d.remove(); } return o; })()`);
  ok('L a selected kind filter: its kind\'s tint, its colour all round, bold text at 4.5:1 or more', ['question', 'review', 'do'].every((k) => chipSel[k].pressed === 'true' && chipSel[k].bg === tints[k] && chipSel[k].bar === kc[k] && chipSel[k].right === kc[k] && chipSel[k].weight >= 700 && chipSel[k].contrast >= 4.5), { chipSel, tints });
  ok('L the selected All chip: the raised surface, an ink border, bold text at 4.5:1 or more', chipSel.all.pressed === 'true' && chipSel.all.bg === tints.sub && chipSel.all.right === tints.ink && chipSel.all.weight >= 700 && chipSel.all.contrast >= 4.5, { all: chipSel.all, tints });
  ok('L the chip label is still the name and count (the dot is drawn, not text)', /^Questions? \d+$/.test(chipSel.question.text), chipSel.question.text);
  // The list column is wider: 380 to 460 px, titles still one line.
  const listW = await js(`Math.round(document.querySelector('.layout > .list').getBoundingClientRect().width)`);
  ok('L the Up next column is 380 to 460 px wide at 1100 px', listW >= 380 && listW <= 460, listW);
  // The other lists: Later and Recently closed use the same row as Up next, quiet: the dim
  // stripe, a lighter title, a muted lead (a ring for Later, a text glyph for Closed), the time
  // at the end of the meta line; Closed on the page itself.
  const laterId = run(['item', 'add'], JSON.stringify({ kind: 'review', title: 'Layout later', why: 'layout', urgency: { level: 'whenever' } })).item.id;
  await waitFor('row ' + laterId, async () => rowClick(laterId));
  await waitFor('card ' + laterId, async () => (await card()) === laterId);
  await click('#card .card-composer [data-action=later]');
  await waitFor('later choices', async () => !!(await js(`!!document.querySelector('#card .later-choices [data-action=later]')`)));
  await click('#card .later-choices [data-action=later]');
  await waitFor(laterId + ' deferred', async () => savedOn(laterId).item.state === 'deferred');
  await waitFor('Later row ' + laterId, async () => js(`[...document.querySelectorAll('#deferred .row .row-id')].some((x) => x.innerText === ${JSON.stringify(laterId)})`));
  const anyRow = (sel) => js(`(() => {
    const b = document.querySelector(${JSON.stringify(sel)}); if (!b) return null;
    const cs = getComputedStyle(b), t = b.querySelector('.row-title'), lead = b.firstElementChild, meta = b.querySelector('.row-meta');
    const firstText = [...b.querySelector('.row-main').querySelectorAll('*')].find((n) => n.children.length === 0 && n.textContent.trim());
    const ring = lead.querySelector('.ring-mark'), rcs = ring && getComputedStyle(ring);
    const sib = b.closest('ul, ol'), lis = [...sib.children].filter((li) => li.querySelector('.row'));
    return { tag: b.tagName, cls: b.className, lead: lead.className, leadText: lead.textContent, leadColor: getComputedStyle(lead).color, leadSize: parseFloat(getComputedStyle(lead).fontSize),
      ring: ring ? { w: ring.getBoundingClientRect().width, bw: parseFloat(rcs.borderTopWidth), border: rcs.borderTopColor, round: rcs.borderTopLeftRadius } : null,
      firstIsTitle: firstText === t, titleColor: getComputedStyle(t).color, titleWeight: parseInt(getComputedStyle(t).fontWeight, 10), titleSize: parseFloat(getComputedStyle(t).fontSize), titleWrap: getComputedStyle(t).whiteSpace,
      metaLast: meta.lastElementChild.className, metaLastText: meta.lastElementChild.textContent, idSize: parseFloat(getComputedStyle(b.querySelector('.row-id')).fontSize),
      stripe: cs.borderLeftColor, stripeW: parseFloat(cs.borderLeftWidth), edge: cs.borderTopColor, edgeW: parseFloat(cs.borderTopWidth), radius: cs.borderTopLeftRadius + ' ' + cs.borderBottomRightRadius,
      rule: cs.borderBottomColor, ruleW: parseFloat(cs.borderBottomWidth), shadow: cs.boxShadow, leadW: Math.round(lead.getBoundingClientRect().width * 10) / 10, titleX: Math.round(t.getBoundingClientRect().left * 10) / 10,
      idColor: getComputedStyle(b.querySelector('.row-id')).color, idContrast: (() => { const p = (c) => c.slice(c.indexOf('(') + 1, c.indexOf(')')).split(',').map(Number); const l = (c) => { const v = p(c).slice(0, 3).map((x) => { x /= 255; return x <= 0.03928 ? x / 12.92 : Math.pow((x + 0.055) / 1.055, 2.4); }); return 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]; }; let bgc = 'rgb(0, 0, 0)'; for (let n = b; n; n = n.parentElement) { const c = getComputedStyle(n).backgroundColor, q = p(c); if (q.length < 4 || q[3] > 0.5) { bgc = c; break; } } const x = l(getComputedStyle(b.querySelector('.row-id')).color), y = l(bgc); return Math.round((Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05) * 100) / 100; })(),
      bg: cs.backgroundColor, h: Math.round(b.getBoundingClientRect().height), pad: cs.padding, gap: cs.columnGap, listGap: getComputedStyle(sib).rowGap, urg: [...b.querySelectorAll('.urg')].some((u) => u.getClientRects().length), aria: b.getAttribute('aria-label') };
  })()`);
  const tok = await js(`(() => { const o = {}; for (const v of ['card', 'edge', 'body', 'muted', 'ink', 'kind-review', 'kind-review-dim', 'kind-question-dim', 'kind-do-dim', 'kind-question', 'kind-do']) { const d = document.createElement('i'); d.style.color = 'var(--' + v + ')'; document.body.appendChild(d); o[v] = getComputedStyle(d).color; d.remove(); } return o; })()`);
  const upRow = await anyRow('#upnext .row');
  const laterRow = await js(`(() => { const r = [...document.querySelectorAll('#deferred .row')].find((b) => b.querySelector('.row-id').innerText === ${JSON.stringify(laterId)}); return r ? r.parentElement.matches('li') && (r.dataset.probe = 'later', true) : false; })()`) ? await anyRow('#deferred .row[data-probe=later]') : null;
  const closedRow = await anyRow('#closed .row');
  const clear = 'rgba(0, 0, 0, 0)';
  // Every row is plain: no box, square, a 1 px --line rule below, no gap between rows, the
  // 3 px urgency stripe, the same 1.75rem lead column (titles line up across the sections).
  const same = (r) => r && upRow && r.tag === 'BUTTON' && /(^| )row( |$)/.test(r.cls) && r.lead === upRow.lead && r.radius === '0px 0px' && r.pad === upRow.pad && r.gap === upRow.gap && r.stripeW === 3 && r.edgeW === 0 && r.ruleW === 1 && r.rule === kc.line && r.h >= 54 && r.listGap === '0px' && r.firstIsTitle && r.titleSize === upRow.titleSize && r.titleWrap === 'nowrap' && r.idSize === upRow.idSize && r.leadW === upRow.leadW && !r.urg;
  const remPx = await js(`parseFloat(getComputedStyle(document.documentElement).fontSize)`);
  ok('L Up next rows are plain: transparent, square, a 1 px rule below, list gap 0, a 1.75rem lead, no urgency dot', same(upRow) && upRow.bg === clear && upRow.leadSize > 16 && Math.abs(upRow.leadW - 1.75 * remPx) < 0.5 && !upRow.cls.includes('current'), { upRow, kc, remPx });
  ok('L Later rows are the Up next row, quiet: no stripe, hollow ring, title --body 600, the dim kind id, "until" at the end', same(laterRow) && laterRow.stripe === clear && laterRow.ring && laterRow.ring.w === 11 && laterRow.ring.round === '50%' && laterRow.ring.bw >= 1 && laterRow.ring.border === tok.muted && laterRow.titleColor === tok.body && laterRow.titleWeight === 600 && laterRow.bg === clear && laterRow.idColor === kc['review-dim'] && laterRow.metaLast === 'line-when' && /^until /.test(laterRow.metaLastText) && /, until /.test(laterRow.aria), { laterRow, kc });
  ok('L Recently closed rows are the Up next row, quiet: no stripe, a muted text glyph, the dim kind id, the time at the end, kind in the label', same(closedRow) && closedRow.stripe === clear && /^[\u2713\u2013]\uFE0E$/.test(closedRow.leadText) && closedRow.leadColor === tok.muted && closedRow.leadSize < 16 && closedRow.titleColor === tok.body && closedRow.titleWeight === 600 && closedRow.bg === clear && [kc['question-dim'], kc['review-dim'], kc['do-dim']].includes(closedRow.idColor) && closedRow.metaLast === 'line-when' && /^(Question|Review|To do): /.test(closedRow.aria), { closedRow, kc });
  ok('L titles line up across Up next, Later and Recently closed', upRow.titleX === laterRow.titleX && upRow.titleX === closedRow.titleX, [upRow.titleX, laterRow.titleX, closedRow.titleX]);
  // Selected, a Later row looks like any selected row: accent border and fill, full stripe, ink title.
  await js(`document.querySelector('#deferred .row[data-probe=later]').click()`);
  await waitFor('card ' + laterId, async () => (await card()) === laterId);
  const laterSel = await anyRow('#deferred .row.current');
  ok('L a selected Later row: accent tint, an inset 1 px accent ring, still no stripe, title ink 700, its id at 4.5:1', !!laterSel && laterSel.bg === kc['accent-tint'] && laterSel.shadow.includes(kc.accent) && /inset/.test(laterSel.shadow) && / 0px 0px 0px 1px/.test(laterSel.shadow) && laterSel.stripe === clear && laterSel.titleColor === tok.ink && laterSel.titleWeight === 700 && laterSel.idContrast >= 4.5, laterSel);
  await click('#card [data-action=putback]');
  await waitFor(laterId + ' put back', async () => savedOn(laterId).item.state === 'open');
  await toNext();
  ok('L Chat\'s own thread list is gone: item threads live in their cards', (await js(`!document.getElementById('item-threads') && !document.getElementById('screens') && !document.getElementById('screen-chat')`)) === true, null);

  // --- M: the user's own order: drag a row in Up next, Alt+↑/↓ on the card, a refusal reverts ---
  await toNext();
  await click('#filters [data-filter=all]');
  // Three new items, each put first in the eventually group (the only items there, slice 7):
  // A, B, C hold ranks r0, r0 + 1, r0 + 2.
  const mAdd = (t) => run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Move ' + t, why: 'order', urgency: { level: 'eventually' }, position: 1 })).item.id;
  const mC = mAdd('C');
  const mB = mAdd('B');
  const mA = mAdd('A');
  const upIds = () => js(`[...document.querySelectorAll('#upnext .row.urg-row-eventually .row-id')].map((x) => x.innerText).slice(0, 3)`);
  const rankOf = (id) => run(['item', 'show', id]).item.rank;
  const r0 = rankOf(mA);
  await waitFor('A B C under Eventually', async () => (await upIds()).join() === [mA, mB, mC].join());
  ok('M setup: A, B, C are the three Eventually rows, ranked in a row', (await upIds()).join() === [mA, mB, mC].join() && rankOf(mC) === r0 + 2 && (await js(`document.querySelector('#upnext li.level-head-eventually + li .row-id').innerText`)) === mA, { ids: await upIds(), r0 });
  await openRow(mA);
  // Drag C (row 3) by the mouse to above A (row 1).
  // Measured without scrolling: B is scrolled to the middle once, so A, B and C keep their places.
  const centre = (id) => js(`(() => {
    const r = [...document.querySelectorAll('#upnext .row')].find((b) => b.querySelector('.row-id').innerText === ${JSON.stringify(id)});
    const b = r.getBoundingClientRect();
    return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2), top: Math.round(b.top) };
  })()`);
  await js(`[...document.querySelectorAll('#upnext .row')].find((b) => b.querySelector('.row-id').innerText === ${JSON.stringify(mB)}).scrollIntoView({ block: 'center' })`);
  const from = await centre(mC);
  const to = await centre(mA);
  const mouse = (type, x, y, extra) => send('Input.dispatchMouseEvent', Object.assign({ type, x, y, button: 'left', buttons: type === 'mouseReleased' ? 0 : 1, clickCount: 1, pointerType: 'mouse' }, extra || {}));
  await mouse('mouseMoved', from.x, from.y, { buttons: 0 });
  await mouse('mousePressed', from.x, from.y);
  for (let i = 1; i <= 6; i++) await mouse('mouseMoved', from.x, Math.round(from.y + ((to.top + 2 - from.y) * i) / 6));
  const mid = await js(`(() => {
    const li = (id) => [...document.querySelectorAll('#upnext > li')].find((l) => l.dataset.item === id);
    const a = li(${JSON.stringify(mA)}), c = li(${JSON.stringify(mC)});
    return { line: a.classList.contains('drop-before'), lineShown: getComputedStyle(a, '::before').content !== 'none', held: c.classList.contains('dragging'), lines: document.querySelectorAll('#upnext .drop-before, #upnext .drop-after').length };
  })()`);
  ok('M while dragging, a line shows where the row will land (above A), and only one', mid.line && mid.lineShown && mid.held && mid.lines === 1, mid);
  await mouse('mouseReleased', from.x, to.top + 2);
  ok('M on drop the new order shows at once: C, A, B', (await upIds()).join() === [mC, mA, mB].join(), await upIds());
  await waitFor('the move saved', async () => rankOf(mC) === r0);
  const dragEv = findEvent((e) => e.type === 'rank' && e.itemId === mC);
  ok('M the move is saved as a rank event naming A as the row it goes above, its context, and no level (same group)', !!dragEv && dragEv.payload.before === mA && !('position' in dragEv.payload) && dragEv.payload.from === r0 + 2 && dragEv.payload.to === r0 && dragEv.payload.below === mA && !('level' in dragEv.payload), dragEv);
  ok('M the hub has C, A, B in a row', rankOf(mC) === r0 && rankOf(mA) === r0 + 1 && rankOf(mB) === r0 + 2, [rankOf(mC), rankOf(mA), rankOf(mB)]);
  ok('M the card stays on A, and the drop opened nothing', (await card()) === mA, await card());
  // Alt+↓ on the card, from the reply box with a draft in it: A goes down one, the draft stays.
  const down = { code: 'ArrowDown', windowsVirtualKeyCode: 40 };
  const up = { code: 'ArrowUp', windowsVirtualKeyCode: 38 };
  await typeInto('#card .card-composer textarea', 'Draft stays put');
  await key('ArrowDown', 1, down);
  ok('M Alt+↓ moves the card one place down at once: C, B, A', (await upIds()).join() === [mC, mB, mA].join(), await upIds());
  await waitFor('A down one', async () => rankOf(mA) === r0 + 2);
  const keyEv = findEvent((e) => e.type === 'rank' && e.itemId === mA);
  ok('M Alt+↓ saves a rank event naming B as the row it goes below', !!keyEv && keyEv.payload.after === mB && rankOf(mA) === r0 + 2, keyEv);
  ok('M the draft is not sent by a move, and the card stays on A', (await js(`document.querySelector('#card .card-composer textarea').value`)) === 'Draft stays put' && !(run(['export']).messages || []).some((m) => m.text === 'Draft stays put') && (await card()) === mA, await card());
  await typeInto('#card .card-composer textarea', '');
  // A refusal (409): the order goes back, and the flash says Not saved.
  const sentRanks = () => requests.filter((r) => r.path === '/events' && r.body && r.body.type === 'rank').length;
  const sentBefore = sentRanks();
  fakeEvents = { status: 409, body: { error: 'the item changed since you saw it', changed: true } };
  await key('ArrowUp', 1, up);
  // The order goes back once the page has the hub's order (here a GET /state, as this answer
  // has none), which can be after the flash.
  await waitFor('the order back', async () => (await upIds()).join() === [mC, mB, mA].join());
  fakeEvents = null;
  ok('M a refused move reverts the order: C, B, A again', (await upIds()).join() === [mC, mB, mA].join() && rankOf(mA) === r0 + 2, await upIds());
  ok('M and the flash says Not saved', /^Not saved/.test((await text('#flash')) || ''), await text('#flash'));
  ok('M the refused move was sent once, above B, and the card stayed on A', sentRanks() === sentBefore + 1 && requests.filter((r) => r.body && r.body.type === 'rank').pop().body.payload.before === mB && (await card()) === mA, { sent: sentRanks() - sentBefore, card: await card() });
  // The race: a frame comes while the move is on its way (the move laid over it, a newer seq),
  // then the refusal brings an older state. The page never takes the older one: it asks the
  // hub again, and the order goes back.
  const staleState = await js(`(async () => { const r = await fetch('/state', { headers: { Authorization: 'Bearer ' + localStorage.getItem('mc.token') }, cache: 'no-store' }); const s = await r.json(); s.seq = 1; return s; })()`);
  let release;
  fakeEvents = { status: 409, body: { error: 'the item changed since you saw it', changed: true, state: staleState }, gate: new Promise((r) => (release = r)) };
  await key('ArrowUp', 1, up);
  // The frame's item is added ahead of the Eventually group, so A, B and C each move down one
  // rank while it is open: the hub's order is checked, not its ranks.
  const mFrame = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'A frame while the move is on its way', why: 'race', urgency: { level: 'whenever' } })).item.id;
  await waitFor('the frame in flight', async () => (await rowBadge(mFrame)) !== null);
  const laidOver = await upIds();
  release();
  await waitFor('the stale refusal', async () => /^Not saved/.test((await text('#flash')) || ''));
  await waitFor('the order back after the stale refusal', async () => (await upIds()).join() === [mC, mB, mA].join());
  fakeEvents = null;
  ok('M a refusal older than a frame shown meanwhile: the page asks the hub again and the order goes back', laidOver.join() === [mC, mA, mB].join() && (await upIds()).join() === [mC, mB, mA].join() && rankOf(mC) < rankOf(mB) && rankOf(mB) < rankOf(mA), { laidOver, order: await upIds(), ranks: [rankOf(mC), rankOf(mB), rankOf(mA)], r0 });
  run(['item', 'close', mFrame], JSON.stringify({ state: 'done', receipt: 'race check' }));
  // Once the hub takes it again, the same keys move it.
  await key('ArrowUp', 1, up);
  await waitFor('A up one', async () => rankOf(mA) === r0 + 1 && (await upIds()).join() === [mC, mA, mB].join());
  ok('M after a refusal, Alt+↑ moves it up one: C, A, B', rankOf(mA) === r0 + 1 && (await upIds()).join() === [mC, mA, mB].join() && /^Moved /.test((await text('#flash')) || ''), { order: await upIds(), flash: await text('#flash') });
  // A plain click on a row still opens it.
  await rowClick(mB);
  await waitFor('card B', async () => (await card()) === mB);
  ok('M a click (no drag) still opens the row', (await card()) === mB, await card());

  // --- NB: moves by neighbour. Every move names the row it goes above (or below, at the end of
  // a group), so a page whose numbers are stale (straight after a Done, which renumbers the
  // queue) still lands the row where the user put it: a drag, Alt+↑/↓ inside a group and past a
  // header, the level menu, ⌘Z after Done, a drag with a kind filter on or a Doing item ranked
  // between the rows shown, and two quick moves, which never jump back. ---
  {
    await toNext();
    await click('#filters [data-filter=all]');
    await typeInto('#search', '');
    const nbDown = { code: 'ArrowDown', windowsVirtualKeyCode: 40 };
    const nbUp = { code: 'ArrowUp', windowsVirtualKeyCode: 38 };
    const made = [];
    // Each new item goes first in Eventually, so adding E4, E3, E2, E1 shows E1 E2 E3 E4.
    const nbAdd = (title, kind) => {
      const id = run(['item', 'add'], JSON.stringify({ kind: kind || 'do', title: 'Neighbour ' + title, why: 'moves by neighbour', urgency: { level: 'eventually' }, position: 1 })).item.id;
      made.push(id);
      return id;
    };
    const group = (ids) => ids.slice().reverse().map((t) => nbAdd(t)).reverse();
    // The hub's order of a level (open and doing items), and the page's rows in it.
    const hubOrder = (level) =>
      (run(['export']).items || [])
        .filter((i) => (i.state === 'open' || i.state === 'doing') && i.urgency.level === level)
        .sort((a, b) => a.rank - b.rank)
        .map((i) => i.id);
    const pageOrder = (level) => js(`[...document.querySelectorAll('#upnext li.movable')].filter((l) => l.dataset.level === ${JSON.stringify(level)}).map((l) => l.dataset.item)`);
    const startsWith = (got, want) => want.every((id, i) => got[i] === id);
    const rankEvs = (id) => (run(['export']).events || []).filter((e) => e.itemId === id && e.type === 'rank');
    // The last move saved for `id`; none, an empty one (its check fails, the run goes on).
    const lastRank = (id) => rankEvs(id).pop() || { payload: {} };
    const doneNow = async (id) => {
      await openRow(id);
      await waitFor('Done on ' + id, async () => click('#card [data-action=done]'));
      await waitFor(id + ' done', async () => stateOf(id) === 'done', 6000);
      // The answer is in; the stream may not have brought the new numbers yet.
      await settled('the move after Done on ' + id);
    };
    const nbDrag = async (id, aboveId) => {
      const at = (x) => js(`(() => { const li = document.querySelector('#upnext li[data-item="${x}"]'); li.scrollIntoView({ block: 'center' }); const b = li.getBoundingClientRect(); return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2), top: Math.round(b.top) }; })()`);
      // Both rows drawn before either is measured.
      await waitFor('rows ' + id + ' and ' + aboveId, async () => js(`!!document.querySelector('#upnext li[data-item="${id}"]') && !!document.querySelector('#upnext li[data-item="${aboveId}"]')`));
      await at(aboveId);
      const r = await js(`(() => { const b = document.querySelector('#upnext li[data-item="${id}"]').getBoundingClientRect(); return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2) }; })()`);
      const t = await js(`Math.round(document.querySelector('#upnext li[data-item="${aboveId}"]').getBoundingClientRect().top) + 2`);
      await mouse('mouseMoved', r.x, r.y, { buttons: 0 });
      await mouse('mousePressed', r.x, r.y);
      for (let i = 1; i <= 6; i++) await mouse('mouseMoved', r.x, Math.round(r.y + ((t - r.y) * i) / 6));
      await mouse('mouseReleased', r.x, t);
    };
    const blurAll = () => js('document.activeElement && document.activeElement.blur && document.activeElement.blur()');

    // Straight after a Done: a drag, Alt+↑ and Alt+↓ inside the group.
    const [x1, x2, x3, e1, e2, e3, e4] = group(['X1', 'X2', 'X3', 'E1', 'E2', 'E3', 'E4']);
    await waitFor('E1 to E4 shown', async () => startsWith(await pageOrder('eventually'), [x1, x2, x3, e1, e2, e3, e4]));
    await doneNow(x1);
    await nbDrag(e3, e1);
    await waitFor('E3 above E1 at the hub', async () => startsWith(hubOrder('eventually'), [x2, x3, e3, e1, e2, e4]));
    ok('NB a drag straight after a Done lands where it was dropped, named by the row below it', startsWith(hubOrder('eventually'), [x2, x3, e3, e1, e2, e4]) && lastRank(e3).payload.before === e1 && !('position' in lastRank(e3).payload), { hub: hubOrder('eventually'), ev: lastRank(e3) });
    await doneNow(x2);
    await openRow(e2);
    await blurAll();
    await key('ArrowUp', 1, nbUp);
    await waitFor('E2 above E1 at the hub', async () => startsWith(hubOrder('eventually'), [x3, e3, e2, e1, e4]));
    ok('NB Alt+↑ straight after a Done goes directly above the row above', startsWith(hubOrder('eventually'), [x3, e3, e2, e1, e4]) && lastRank(e2).payload.before === e1, { hub: hubOrder('eventually'), ev: lastRank(e2) });
    await doneNow(x3);
    await openRow(e2);
    await blurAll();
    await key('ArrowDown', 1, nbDown);
    await waitFor('E2 below E1 at the hub', async () => startsWith(hubOrder('eventually'), [e3, e1, e2, e4]));
    ok('NB Alt+↓ straight after a Done goes directly below the row below', startsWith(hubOrder('eventually'), [e3, e1, e2, e4]) && lastRank(e2).payload.after === e1, { hub: hubOrder('eventually'), ev: lastRank(e2) });
    await settled('the step after Alt+↓');
    ok('NB the page shows the hub\'s order', startsWith(await pageOrder('eventually'), [e3, e1, e2, e4]), await pageOrder('eventually'));

    // Past a header, straight after a Done: Alt+↑ on the first Eventually row puts it below the
    // last Whenever row, as whenever; Alt+↓ brings it back above the first Eventually row.
    const x4 = nbAdd('X4');
    await doneNow(x4);
    const lastW = (await pageOrder('whenever')).pop();
    await openRow(e3);
    await blurAll();
    await key('ArrowUp', 1, nbUp);
    const belowLastW = () => {
      const w = hubOrder('whenever');
      return w.indexOf(e3) > 0 && w.indexOf(e3) === w.indexOf(lastW) + 1;
    };
    await waitFor('E3 whenever', async () => belowLastW());
    ok('NB Alt+↑ past a header goes below the last row of the group above, with its level', belowLastW() && lastRank(e3).payload.after === lastW && lastRank(e3).payload.level === 'whenever', { ev: lastRank(e3), lastW });
    const x5 = nbAdd('X5');
    await doneNow(x5);
    await openRow(e3);
    await blurAll();
    await key('ArrowDown', 1, nbDown);
    await waitFor('E3 eventually', async () => startsWith(hubOrder('eventually'), [e3, e1, e2, e4]));
    ok('NB Alt+↓ past a header goes above the first row of the group below, with its level', startsWith(hubOrder('eventually'), [e3, e1, e2, e4]) && lastRank(e3).payload.before === e1 && lastRank(e3).payload.level === 'eventually', lastRank(e3));

    // The level menu straight after a Done: the top of the level, by the level alone.
    const x6 = nbAdd('X6');
    await doneNow(x6);
    await openRow(e4);
    await waitFor('the level menu', async () => click('#card [data-action=level]'));
    await waitFor('Whenever in the menu', async () => click('#card .level-menu [data-level=whenever]'));
    await waitFor('E4 first in Whenever', async () => hubOrder('whenever')[0] === e4);
    const menuEv = lastRank(e4);
    ok('NB the level menu straight after a Done moves the item to the top of that level, naming no row', hubOrder('whenever')[0] === e4 && menuEv.payload.level === 'whenever' && !('before' in menuEv.payload) && !('after' in menuEv.payload), menuEv);

    // Done, then ⌘Z at once: back between its old neighbours.
    await settled('the step before Done and ⌘Z');
    const eWas = hubOrder('eventually');
    await openRow(e1);
    await waitFor('Done on ' + e1, async () => click('#card [data-action=done]'));
    await waitFor(e1 + ' done', async () => stateOf(e1) === 'done', 6000);
    await blurAll();
    await key('z', 4, { code: 'KeyZ', windowsVirtualKeyCode: 90 });
    await waitFor(e1 + ' back', async () => stateOf(e1) === 'open' && hubOrder('eventually').join() === eWas.join());
    ok('NB Done then ⌘Z at once puts the item back in its old place', hubOrder('eventually').join() === eWas.join() && lastRank(e1).payload.before === e2, { was: eWas, now: hubOrder('eventually'), ev: lastRank(e1) });
    await settled('the step after ⌘Z');

    // A drag with a kind filter on: a review between two to-dos is hidden. F2 dropped above
    // T2 lands directly above T2, below the hidden review.
    const tB = nbAdd('T2'); // added first: the last of the three
    const rv = nbAdd('R', 'review');
    const tA = nbAdd('T1');
    const f2 = nbAdd('F2');
    // Eventually now starts F2, T1, R, T2.
    await waitFor('F2 T1 R T2', async () => startsWith(hubOrder('eventually'), [f2, tA, rv, tB]));
    await click('#filters [data-filter=do]');
    await waitFor('the review hidden', async () => !(await pageOrder('eventually')).includes(rv) && startsWith(await pageOrder('eventually'), [f2, tA, tB]));
    await nbDrag(f2, tB);
    await waitFor('F2 above T2 at the hub', async () => startsWith(hubOrder('eventually'), [tA, rv, f2, tB]));
    ok('NB with a kind filter on, a drop lands directly above the row shown below it, past the hidden row', startsWith(hubOrder('eventually'), [tA, rv, f2, tB]) && lastRank(f2).payload.before === tB, { hub: hubOrder('eventually'), ev: lastRank(f2) });
    await click('#filters [data-filter=all]');
    await settled('the step after the filter drag');

    // A Doing item ranked between the two rows shown: G3 dropped above G2 goes directly above
    // G2, below the Doing item.
    const [g1, gd, g2, g3] = group(['G1', 'GD', 'G2', 'G3']);
    await openRow(gd);
    await waitFor('Start on ' + gd, async () => click('#card [data-action=start]'));
    await waitFor(gd + ' doing', async () => stateOf(gd) === 'doing', 6000);
    await settled('the drag after a start');
    await waitFor('G1 G2 G3 shown in a row', async () => startsWith(await pageOrder('eventually'), [g1, g2, g3]));
    await nbDrag(g3, g2);
    await waitFor('G3 above G2 at the hub', async () => startsWith(hubOrder('eventually'), [g1, gd, g3, g2]));
    ok('NB a drop with a Doing item ranked between the rows shown lands directly above the row below it', startsWith(hubOrder('eventually'), [g1, gd, g3, g2]) && lastRank(g3).payload.before === g2, { hub: hubOrder('eventually'), ev: lastRank(g3) });
    await settled('the step after the Doing drag');

    // A neighbour closed while the move is on its way: the hub refuses it by name, the page
    // says "Not moved: …" and shows the hub's order from the refusal.
    const [h1, h2] = group(['H1', 'H2']);
    await waitFor('H1 H2 shown', async () => startsWith(await pageOrder('eventually'), [h1, h2]));
    await openRow(h2);
    await blurAll();
    await settled('the move whose neighbour closes');
    // What the page shows when "Not moved" first appears: the refusal's own state, at once.
    await js(`(() => {
      window.__nbRefused = null;
      window.__nbWatch = setInterval(() => {
        const f = document.getElementById('flash');
        if (f && /^Not moved/.test(f.innerText) && !window.__nbRefused) {
          window.__nbRefused = [...document.querySelectorAll('#upnext li.movable')].filter((l) => l.dataset.level === 'eventually').map((l) => l.dataset.item);
          clearInterval(window.__nbWatch);
        }
      }, 5);
    })()`);
    delayEvents = 800;
    await key('ArrowUp', 1, nbUp);
    run(['item', 'close', h1], JSON.stringify({ state: 'done', receipt: 'closed under a move' }));
    await waitFor('the refusal', async () => /^Not moved/.test((await text('#flash')) || ''), 8000);
    delayEvents = 0;
    await settled('the step after the refused move');
    const hNote = await text('#flash');
    const atOnce = await js('window.__nbRefused');
    ok('NB a move whose neighbour closed meanwhile is refused by name: "Not moved: <id> is no longer in the queue." and the hub\'s order shows as the note does', hNote === 'Not moved: ' + h1 + ' is no longer in the queue.' && rankEvs(h2).length === 0 && !(await pageOrder('eventually')).includes(h1) && (await pageOrder('eventually'))[0] === h2 && !!atOnce && !atOnce.includes(h1), { hNote, atOnce, order: await pageOrder('eventually') });

    // Two quick moves: the second Alt+↓ as soon as the first's answer is in, before the next
    // frame. The page samples Q1's place every 5 ms: it never goes back up, and both are saved.
    const [q1, q2, q3, q4] = group(['Q1', 'Q2', 'Q3', 'Q4']);
    await waitFor('Q1 to Q4 shown', async () => startsWith(await pageOrder('eventually'), [q1, q2, q3, q4]));
    await openRow(q1);
    await blurAll();
    await js(`(() => {
      const at = () => [...document.querySelectorAll('#upnext li.movable')].filter((l) => l.dataset.level === 'eventually').map((l) => l.dataset.item).indexOf(${JSON.stringify(q1)});
      window.__nbPlaces = [at()];
      window.__nbTimer = setInterval(() => { const p = at(); if (p !== window.__nbPlaces[window.__nbPlaces.length - 1]) window.__nbPlaces.push(p); }, 5);
    })()`);
    await key('ArrowDown', 1, nbDown);
    // key() waits until the page has the first move's answer.
    await key('ArrowDown', 1, nbDown);
    await waitFor('Q1 two down at the hub', async () => startsWith(hubOrder('eventually'), [q2, q3, q1, q4]));
    await settled('the step after two quick moves');
    await sleep(500);
    const places = await js(`(() => { clearInterval(window.__nbTimer); return window.__nbPlaces; })()`);
    const back = places.some((p, i) => i > 0 && p < places[i - 1]);
    ok('NB two quick moves: both are saved, and the row never jumps back', startsWith(hubOrder('eventually'), [q2, q3, q1, q4]) && startsWith(await pageOrder('eventually'), [q2, q3, q1, q4]) && !back && places[places.length - 1] === 2 && rankEvs(q1).length === 2 && !/^Not saved/.test((await text('#flash')) || ''), { places, hub: hubOrder('eventually'), evs: rankEvs(q1).map((e) => e.payload), flash: await text('#flash') });

    // Leave the queue as it was.
    for (const id of made) if (!['done', 'dropped', 'withdrawn'].includes(stateOf(id))) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'moves by neighbour check' }));
    await settled('the step after the neighbour checks');
  }

  // --- V: the redesign: images, dark palette and contrast, one status, General in the list -----
  await toNext();
  await click('#filters [data-filter=all]');
  // The images: each route answers 200 with its type and decodes; the ones on screen are loaded.
  const imgSrcs = ['/img/avatar', '/img/empty', '/img/icon-192.png', '/img/icon-512.png', '/img/icon-maskable-512.png'];
  const imgLoads = await js(`Promise.all(${JSON.stringify(imgSrcs)}.map(async (src) => {
    const r = await fetch(src);
    const i = new Image();
    i.src = src;
    try { await i.decode(); } catch (e) {}
    return { src, status: r.status, type: r.headers.get('content-type'), w: i.naturalWidth };
  }))`);
  ok('V every image loads: 200 and naturalWidth > 0', imgLoads.every((x) => x.status === 200 && x.w > 0), imgLoads);
  ok('V the favicon is the avatar', (await js(`document.querySelector('link[rel=icon]').getAttribute('href')`)) === '/img/avatar', null);
  // The pictures are the configured ones: the avatar is the face, the empty screen the icon.
  const pics = await js(`Promise.all(['/img/avatar', '/img/empty'].map(async (src) => { const i = new Image(); i.src = src; await i.decode(); return i.naturalWidth; }))`);
  ok('V the avatar is the configured face (284 px) and the empty picture the configured icon (600 px)', pics[0] === 284 && pics[1] === 600, pics);
  const gilCard = (run(['export']).items || []).find((it) => it.addedBy === 'chief-of-staff' && ['open', 'doing'].includes(it.state)).id;
  await rowClick(gilCard);
  await waitFor('card ' + gilCard, async () => (await card()) === gilCard);
  const shownImgs = () => js(`[...document.images].filter((i) => i.getClientRects().length).map((i) => ({ src: i.getAttribute('src'), ok: i.complete && i.naturalWidth > 0 }))`);
  await waitFor('images decoded', async () => (await shownImgs()).every((x) => x.ok));
  let imgsNow = await shownImgs();
  ok('V on a card from the agent: the bar\'s face, General\'s avatar and the card\'s mark are the avatar, loaded', imgsNow.filter((x) => x.src === '/img/avatar' && x.ok).length >= 3, imgsNow);
  ok('V the empty queue shows the icon with "Nothing waiting on you."', (await js(`(() => { const e = document.getElementById('empty'); const i = e.querySelector('img'); return i.getAttribute('src') === '/img/empty' && i.width >= 240 && i.width <= 280 && e.innerText.includes('Nothing waiting on you.'); })()`)) === true, null);

  // Dark, the only theme.
  const theme = await js(`({ scheme: getComputedStyle(document.documentElement).colorScheme, meta: document.querySelector('meta[name=color-scheme]').content, bg: getComputedStyle(document.body).backgroundColor, card: getComputedStyle(document.getElementById('card')).backgroundColor })`);
  ok('V color-scheme is dark; page #08161a, card #0f2328', theme.scheme === 'dark' && theme.meta === 'dark' && theme.bg === 'rgb(8, 22, 26)' && theme.card === 'rgb(15, 35, 40)', theme);
  // The accent and its tint come from the settings (/theme.css, after app.css).
  const acc = { accent: kc.accent, tint: kc['accent-tint'], focus: await js(`(() => { const d = document.createElement('i'); d.style.color = 'var(--focus)'; document.body.appendChild(d); const c = getComputedStyle(d).color; d.remove(); return c; })()`) };
  ok('V the accent is ' + accentHex + ' (also the focus ring) and its tint the accent at 17% over the page', acc.accent === cssRgb(hexRgb(accentHex)) && acc.focus === acc.accent && acc.tint === cssRgb(tintRgb), { acc, want: [cssRgb(hexRgb(accentHex)), cssRgb(tintRgb)] });
  // Contrast, computed in the page: every visible piece of text against what is behind it
  // (4.5:1, or 3:1 for large text); bars, control borders and the focus ring at 3:1.
  const contrast = () => js(`(() => {
    const parse = (c) => { const m = c && c.match(/rgba?\\(([^)]+)\\)/); if (!m) return null; const p = m[1].split(/[\\s,/]+/).filter(Boolean).map(Number); return { r: p[0], g: p[1], b: p[2], a: p.length > 3 ? p[3] : 1 }; };
    const lum = (c) => [c.r, c.g, c.b].map((x) => { x /= 255; return x <= 0.03928 ? x / 12.92 : Math.pow((x + 0.055) / 1.055, 2.4); }).reduce((s, v, i) => s + v * [0.2126, 0.7152, 0.0722][i], 0);
    const ratio = (a, b) => { const x = lum(a), y = lum(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
    const bgOf = (n) => { for (; n; n = n.parentElement) { const c = parse(getComputedStyle(n).backgroundColor); if (c && c.a > 0.5) return c; } return parse(getComputedStyle(document.body).backgroundColor); };
    const faded = (n) => { for (; n; n = n.parentElement) if (parseFloat(getComputedStyle(n).opacity) < 1) return true; return false; };
    const hex = (c) => '#' + [c.r, c.g, c.b].map((x) => Math.round(x).toString(16).padStart(2, '0')).join('');
    const text = [], ui = [];
    let checked = 0;
    for (const n of document.querySelectorAll('body *')) {
      if (!n.getClientRects().length || n.closest('[hidden]') || n.closest('[disabled]') || faded(n)) continue;
      if (![...n.childNodes].some((t) => t.nodeType === 3 && t.textContent.trim())) continue;
      const cs = getComputedStyle(n);
      const size = parseFloat(cs.fontSize), bold = parseInt(cs.fontWeight, 10) >= 700;
      const need = size >= 24 || (bold && size >= 18.66) ? 3 : 4.5;
      const fg = parse(cs.color), bg = bgOf(n), r = ratio(fg, bg);
      checked++;
      if (r < need) text.push({ el: n.tagName + '.' + n.className, text: n.textContent.trim().slice(0, 30), fg: hex(fg), bg: hex(bg), r: Math.round(r * 100) / 100 });
    }
    for (const n of document.querySelectorAll('input, textarea')) {
      if (!n.getClientRects().length) continue;
      const r = ratio(parse(getComputedStyle(n, '::placeholder').color), bgOf(n));
      checked++;
      if (r < 4.5) text.push({ el: 'placeholder ' + n.tagName, r });
    }
    const edge = (n, side, label) => {
      const c = parse(getComputedStyle(n)['border' + side + 'Color']);
      // A filled control (its border the colour of its fill) is bounded by the fill itself.
      const own = bgOf(n);
      for (const b of hex(own) === hex(c) ? [bgOf(n.parentElement)] : [own, bgOf(n.parentElement)]) { const r = ratio(c, b); if (r < 3) ui.push({ el: label, c: hex(c), bg: hex(b), r: Math.round(r * 100) / 100 }); }
    };
    // The urgency stripe; a transparent one (no urgency) is no UI element.
    for (const n of document.querySelectorAll('#list .row.kind-bar')) if (n.getClientRects().length && parse(getComputedStyle(n).borderLeftColor).a > 0) edge(n, 'Left', 'stripe ' + n.className);
    // A text button (Later, Not mine) has no border: its text is checked as text.
    for (const n of document.querySelectorAll('.filters button, .btn:not(.primary):not(.quiet), .reply, .add input')) if (n.getClientRects().length && !n.disabled) edge(n, 'Top', 'control ' + n.tagName + '.' + n.className);
    const varColor = (v) => { const d = document.createElement('i'); d.style.color = 'var(' + v + ')'; document.body.appendChild(d); const c = parse(getComputedStyle(d).color); d.remove(); return c; };
    for (const v of ['--focus', '--accent', '--amber', '--red', '--control']) for (const b of ['--bg', '--card', '--sub']) {
      const r = ratio(varColor(v), varColor(b));
      if (r < 3) ui.push({ el: v + ' on ' + b, r: Math.round(r * 100) / 100 });
    }
    // The kinds are text now: the full colours at 4.5:1 on every surface (ids, badges, chips),
    // the dim ones (quiet rows' ids, at rest on the page) at 4.5:1 on --bg.
    for (const k of ['question', 'review', 'do']) {
      for (const b of ['--bg', '--card', '--sub', '--accent-tint']) {
        const full = ratio(varColor('--kind-' + k), varColor(b));
        if (full < 4.5) ui.push({ el: '--kind-' + k + ' on ' + b, r: Math.round(full * 100) / 100 });
      }
      const dim = ratio(varColor('--kind-' + k + '-dim'), varColor('--bg'));
      if (dim < 4.5) ui.push({ el: '--kind-' + k + '-dim on --bg', r: Math.round(dim * 100) / 100 });
    }
    return { checked, text, ui };
  })()`);
  await shot('v-card');
  let cr = await contrast();
  ok('V on a card: every text at 4.5:1 (large 3:1), every bar, control border and ring at 3:1 (' + cr.checked + ' texts)', cr.checked > 50 && !cr.text.length && !cr.ui.length, cr);
  await js(`document.getElementById('status-detail').style.display = 'block'`);
  await shot('v-status-detail');
  cr = await contrast();
  await js(`document.getElementById('status-detail').style.display = ''`);
  ok('V the status detail passes too', !cr.text.length && !cr.ui.length, cr);
  // A selected kind chip, a flash, an alert and the General pane.
  await click('#filters [data-filter=review]');
  await toGeneral();
  await waitFor('general thread', async () => (await js(`document.querySelectorAll('#general-thread [data-msg]').length`)) > 0);
  await shot('v-general');
  cr = await contrast();
  ok('V on General with a kind filter selected: contrast holds (' + cr.checked + ' texts)', !cr.text.length && !cr.ui.length, cr);
  await click('#filters [data-filter=all]');

  // General: pinned first in the list, opens in the card's place, the agent's lines with its face.
  const gRow = await js(`(() => { const l = document.getElementById('list'), g = document.getElementById('general-row'); return { first: l.firstElementChild === g, sticky: getComputedStyle(g).position, current: g.classList.contains('current'), pressed: g.getAttribute('aria-pressed'), avatar: !!g.querySelector('img.avatar'), cardHidden: document.getElementById('card').hidden }; })()`);
  ok('V the General row is the list\'s first row, pinned (sticky), with the avatar; selected, it replaces the card', gRow.first && gRow.sticky === 'sticky' && gRow.current && gRow.pressed === 'true' && gRow.avatar && gRow.cardHidden, gRow);
  const faces = await js(`(() => { const ms = [...document.querySelectorAll('#general-thread .msg')]; return { gil: ms.filter((m) => m.classList.contains('from-agent')).map((m) => !!m.querySelector(':scope > img.avatar[src="/img/avatar"]')), user: ms.filter((m) => m.classList.contains('from-user')).map((m) => !!m.querySelector('img')) }; })()`);
  ok('V each message from the agent has its avatar beside it; the user\'s have none', faces.gil.length > 0 && faces.gil.every((x) => x) && faces.user.every((x) => !x), faces);
  await toNext();
  ok('V a row click puts the card back and General is no longer selected', (await js(`document.getElementById('general').hidden && !document.getElementById('card').hidden && !document.getElementById('general-row').classList.contains('current')`)) === true, null);

  // One status element in place of the pills. Here the agent works, but no adapter is connected.
  const status = () => js(`(() => { const s = document.getElementById('status'); return { tone: s.dataset.tone, text: document.getElementById('status-text').innerText, face: document.getElementById('brand-face').dataset.tone, ring: getComputedStyle(document.getElementById('brand-face')).boxShadow, parts: ['agent', 'adapter', 'channel', 'conn'].map((k) => document.getElementById(k).dataset.tone + ':' + document.getElementById(k).textContent), pills: document.querySelectorAll('.pill').length }; })()`);
  await waitFor('ada working', async () => /Ada: working/.test((await status()).parts[0]), 15000);
  let st = await status();
  ok('V adapter down: the status names it and goes red, the face\'s ring too; no pills', st.tone === 'bad' && /^Adapter not connected · app channel off$/.test(st.text) && st.face === 'bad' && st.ring.includes('rgb(255, 92, 92)') && st.pills === 0, st);
  ok('V the detail lists all four parts', st.parts.join('|') === 'ok:Ada: working|bad:Adapter: not connected|bad:App channel: off — start Ada\'s session|ok:Page: live', st.parts);
  // All well: an adapter with its ping answered (written as the hub would), then Ada idle.
  const closedEv = (run(['export']).events || []).find((e) => e.status === 'closed').id;
  execFileSync('sqlite3', [state + '/mc.db', `INSERT OR REPLACE INTO settings (key, value) VALUES ('channel_state', '{"adapter":true,"pingId":"${closedEv}"}');`]);
  await waitFor('all well', async () => (await status()).tone === 'ok', 8000);
  st = await status();
  ok('V all well: "Ada working · all connected", green ring', st.text === 'Ada working · all connected' && st.face === 'ok' && st.ring.includes(cssRgb(hexRgb(accentHex))), st);
  setAgent('idle');
  await waitFor('idle', async () => (await status()).text === 'Ada idle · all connected', 15000);
  ok('V Ada idle is still well: "Ada idle · all connected"', (await status()).text === 'Ada idle · all connected' && (await status()).tone === 'ok', await status());
  // The adapter drops: red again, named.
  execFileSync('sqlite3', [state + '/mc.db', `INSERT OR REPLACE INTO settings (key, value) VALUES ('channel_state', '{"adapter":false}');`]);
  await waitFor('adapter down', async () => (await status()).tone === 'bad', 8000);
  st = await status();
  ok('V the adapter goes down: the status changes to name it, in red', st.tone === 'bad' && st.text.startsWith('Adapter not connected'), st);
  setAgent('working');
  // Hover or focus shows the detail.
  await js(`document.getElementById('status').focus()`);
  ok('V focus on the status shows the four parts', (await js(`getComputedStyle(document.getElementById('status-detail')).display`)) === 'block', null);
  await js('document.activeElement.blur()');
  ok('V and it hides again', (await js(`getComputedStyle(document.getElementById('status-detail')).display`)) === 'none', null);

  // The list scrolls on its own; the page does not grow with the queue. Up next is not capped.
  // On General, at 1100x800: this run has left five notices above the list (an outcome unknown,
  // an alert, the agent not picking up, a flash...), and the panes still fit under them.
  await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 800, deviceScaleFactor: 1, mobile: false });
  await toGeneral();
  await sleep(400);
  for (let i = 0; i < 25; i++) run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Filler ' + i, why: 'a long queue', urgency: { level: 'whenever' } }));
  const openNotDoing = () => (run(['export']).items || []).filter((it) => it.state === 'open').length;
  await waitFor('fillers listed', async () => (await js(`document.querySelectorAll('#upnext .row').length`)) === openNotDoing());
  const lp = () => js(`(() => { const l = document.getElementById('list'), g = document.getElementById('general-row').getBoundingClientRect(); return { scrolls: l.scrollHeight > l.clientHeight, top: l.scrollTop, gap: Math.round(g.top - l.getBoundingClientRect().top), doc: document.documentElement.scrollHeight, win: window.innerHeight, y: window.scrollY, rows: document.querySelectorAll('#upnext .row').length }; })()`);
  let lpNow = await lp();
  const notices = await js(`[...document.querySelectorAll('.page > div:not([hidden])')].map((n) => n.id || n.className)`);
  ok('V with ' + lpNow.rows + ' rows the list pane scrolls and the page fits the window (above it: ' + notices.join(', ') + ')', lpNow.scrolls && lpNow.doc <= lpNow.win && lpNow.rows === openNotDoing(), lpNow);
  await js(`document.getElementById('list').scrollTop = 100000`);
  await sleep(200);
  await shot('v-list-scrolled');
  lpNow = await lp();
  ok('V scrolled to the bottom: General stays pinned at the top, the page has not moved', lpNow.top > 0 && Math.abs(lpNow.gap) <= 1 && lpNow.y === 0 && lpNow.doc <= lpNow.win, lpNow);
  await js(`document.getElementById('list').scrollTop = 0`);
  await send('Emulation.clearDeviceMetricsOverride');
  await toNext();
  await sleep(300);
  for (let i = 0; i < 25; i++) {
    const id = (run(['export']).items || []).find((it) => it.title === 'Filler ' + i).id;
    run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'filler' }));
  }

  // --- Q: Pair phone: the Mac page shows a one-time QR, as an image, and closes it ------------
  const phoneCodes = () => Number(execFileSync('sqlite3', [state + '/mc.db', "SELECT COUNT(*) FROM pair_codes WHERE client = 'phone';"]).toString().trim());
  ok('Q the Mac page offers Pair phone', (await text('#pair-phone-btn')) === 'Pair phone', await text('#pair-phone-btn'));
  const codesBefore = phoneCodes();
  await click('#pair-phone-btn');
  const qrShown = () => js(`(() => { const i = document.getElementById('pair-phone-qr'); return !document.getElementById('pair-phone').hidden && !i.hidden && i.complete && i.naturalWidth > 0 && i.getAttribute('src').startsWith('data:image/svg+xml;base64,'); })()`);
  await waitFor('the phone QR', qrShown);
  await shot('pair-phone');
  ok('Q the QR shows as an image, with the time left', (await qrShown()) && /works once; \d+ s left/.test((await text('#pair-phone-text')) || ''), await text('#pair-phone-text'));
  ok('Q it made one phone pairing code', phoneCodes() === codesBefore + 1, [codesBefore, phoneCodes()]);
  await click('#pair-phone-new');
  await waitFor('a new code', async () => phoneCodes() === codesBefore + 2);
  await waitFor('the new QR', qrShown);
  ok('Q New code makes another', phoneCodes() === codesBefore + 2 && (await qrShown()), phoneCodes());
  await key('Escape');
  await waitFor('closed', async () => js(`document.getElementById('pair-phone').hidden`));
  ok('Q Escape closes it and drops the image', await js(`document.getElementById('pair-phone').hidden && !document.getElementById('pair-phone-qr').getAttribute('src')`), null);
  await click('#pair-phone-btn');
  await waitFor('the phone QR again', qrShown);
  await click('#pair-phone-close');
  ok('Q Close closes it', await js(`document.getElementById('pair-phone').hidden`), null);

  // --- P: the phone layout at 390x844: two screens, Back, drafts, next after Done, the keyboard,
  // the ⋯ menu, the strip, the sheet, +, and the 403 and 401 screens --------------------------
  const pIds = [];
  for (let i = 0; i < 14; i++) pIds.push(run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Phone item ' + i + ' with a title long enough to need two lines on a phone screen', why: 'phone layout', urgency: { level: 'whenever' } })).item.id);
  await toNext();
  await click('#filters [data-filter="all"]');
  await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
  await sleep(400);
  const onCard = () => js(`document.body.classList.contains('m-card')`);
  const pLast = pIds[pIds.length - 1];
  await waitFor('phone rows', async () => (await js(`[...document.querySelectorAll('#upnext .row-id')].some((x) => x.innerText === ${JSON.stringify(pLast)})`)));
  const listShape = await js(`(() => {
    const vis = (n) => n && getComputedStyle(n).display !== 'none';
    const chips = [...document.querySelectorAll('#filters button')].filter((b) => !b.hidden).map((b) => b.getBoundingClientRect().top);
    const rows = [...document.querySelectorAll('#list .row')].filter((r) => r.offsetParent).map((r) => r.getBoundingClientRect().height);
    const gen = document.getElementById('general-row').getBoundingClientRect().height;
    return { card: vis(document.getElementById('card')), list: vis(document.getElementById('list')), brand: vis(document.querySelector('.brand')), fab: vis(document.getElementById('add-fab')), add: vis(document.getElementById('add')),
      chipsOneRow: chips.every((t) => Math.abs(t - chips[0]) < 1), chipScroll: getComputedStyle(document.getElementById('filters')).overflowX, minRow: Math.min(...rows), gen, page: document.documentElement.scrollWidth, bar: Math.round(document.querySelector('.appbar').getBoundingClientRect().height) };
  })()`);
  await shot('phone-list');
  ok('P the list is the home screen: no card beside it, a slim bar, the + button, Add closed', listShape.list && !listShape.card && !listShape.brand && listShape.fab && !listShape.add && listShape.bar <= 60 && listShape.page <= 390, listShape);
  ok('P the chips sit in one row that scrolls sideways, rows are 54 px tall as on the Mac, General at least 44', listShape.chipsOneRow && listShape.chipScroll === 'auto' && listShape.minRow >= 54 && listShape.gen >= 44, listShape);
  cr = await contrast();
  ok('P contrast holds on the phone list (' + cr.checked + ' texts)', !cr.text.length && !cr.ui.length, cr);

  // Open a row far down the list: the card comes in over the whole screen with its header.
  const pA = pIds[3];
  await js(`window.scrollTo(0, 600)`);
  await sleep(150);
  const yBefore = await js('window.scrollY');
  await rowClick(pA);
  await waitFor('phone card', onCard);
  await waitFor('card ' + pA, async () => (await card()) === pA);
  await sleep(200);
  await shot('phone-card');
  const head = await js(`(() => {
    const c = document.getElementById('card').getBoundingClientRect();
    const h = document.querySelector('#card .card-head');
    const t = document.querySelector('#card .card-title');
    const lh = parseFloat(getComputedStyle(t).lineHeight) || 20;
    const vis = (n) => n && getComputedStyle(n).display !== 'none';
    return { full: Math.round(c.left) === 0 && Math.round(c.top) === 0 && Math.round(c.width) === 390 && Math.round(c.height) === 844,
      back: vis(h.querySelector('[data-action=back]')), kind: (h.querySelector('.kind-badge') || {}).innerText, id: (h.querySelector('.card-id') || {}).innerText,
      titleLines: Math.round(t.getBoundingClientRect().height / lh), clamp: getComputedStyle(t).webkitLineClamp, folded: document.getElementById('card').classList.contains('folded'), list: vis(document.getElementById('list')), bar: vis(document.querySelector('.appbar')),
      pushed: !!(history.state && history.state.mc === 'card') };
  })()`);
  ok('P opening a row pushes the card over the whole screen', head.full && !head.list && !head.bar && head.pushed, head);
  ok('P its header has back, the kind, the id, and the title (whole while the details show, 2 lines at most folded: block PT)', head.back && /to do/i.test(head.kind || '') && head.id === pA && head.clamp === (head.folded ? '2' : 'none'), head);
  cr = await contrast();
  ok('P contrast holds on the phone card (' + cr.checked + ' texts)', !cr.text.length && !cr.ui.length, cr);

  // A draft typed on the card is kept through Back (the browser's), at the same list place.
  const pDraft = 'Half a thought on the phone';
  await typeInto('#card .card-composer textarea', pDraft);
  await js('history.back()');
  await waitFor('back to the list', async () => !(await onCard()));
  await sleep(200);
  const yAfter = await js('window.scrollY');
  ok('P the browser back returns to the list at the same scroll position', !(await onCard()) && Math.abs(yAfter - yBefore) <= 1 && yBefore > 0, { yBefore, yAfter });
  await rowClick(pA);
  await waitFor('phone card again', onCard);
  await waitFor('card ' + pA + ' again', async () => (await card()) === pA);
  ok('P the draft is still in its box', (await js(`document.querySelector('#card .card-composer textarea').value`)) === pDraft, await js(`document.querySelector('#card .card-composer textarea').value`));
  await click('#card [data-action=back]');
  await waitFor('back by the button', async () => !(await onCard()));
  await sleep(200);
  ok('P the back button returns to the list at the same scroll position', Math.abs((await js('window.scrollY')) - yBefore) <= 1, await js('window.scrollY'));

  // PF: the card's details fold away under the title, at every width (here the phone; at
  // 1440x900 below). Open: unfolded, options in reach, head and details within 45% of the card. Closed: folded. The chevron or the title
  // row toggles (and the keyboard); the reply box taking focus folds; a manual choice wins.
  const longWhy = ('Why it matters, at length: ' + 'the passthrough checks are blocked until this is settled, and every day it waits the backlog grows. '.repeat(3)).slice(0, 290);
  const fQ = run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'Fold: an open question with a long why', why: longWhy, urgency: { level: 'whenever' }, ask: 'Which way?',
    options: [{ id: 'a', label: 'One way' }, { id: 'b', label: 'The other way' }, { id: 'c', label: 'Neither' }], recommendation: 'One way.' })).item.id;
  const fC = run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'Fold: a closed question', why: longWhy, urgency: { level: 'whenever' }, ask: 'Ok?', options: [{ id: 'y', label: 'Yes' }, { id: 'n', label: 'No' }] })).item.id;
  run(['item', 'close', fC], JSON.stringify({ state: 'done', receipt: 'Settled elsewhere' }));
  // The card's look: radius 4 (square when it fills the phone's screen), the kind badge as coloured uppercase text with no background, the
  // fold a plain transparent button (32 px, 40 on the phone) with the chevron drawn in borders.
  const cardLook = () => js(`(() => {
    const c = document.getElementById('card'), k = c.querySelector('.kind-badge'), b = c.querySelector('.card-fold'), v = b && b.querySelector('.chev');
    const kv = document.createElement('i'); kv.style.color = 'var(--kind-' + (k ? [...k.classList].find((x) => x.startsWith('kind-') && x !== 'kind-badge').slice(5) : 'do') + ')'; document.body.appendChild(kv); const kindColor = getComputedStyle(kv).color; kv.remove();
    const ks = getComputedStyle(k), bs = getComputedStyle(b), vs = getComputedStyle(v);
    return { radius: getComputedStyle(c).borderTopLeftRadius, badgeBg: ks.backgroundColor, badgeColor: ks.color, kindColor, upper: ks.textTransform,
      foldW: Math.round(b.getBoundingClientRect().width), foldH: Math.round(b.getBoundingClientRect().height), foldBg: bs.backgroundColor, foldBorder: parseFloat(bs.borderTopWidth),
      chevText: v.textContent.trim(), chevBorder: parseFloat(vs.borderRightWidth) > 0 && parseFloat(vs.borderBottomWidth) > 0 && vs.borderRightStyle === 'solid' };
  })()`);
  const lookOk = (l, w, radius) => l.radius === radius && l.badgeBg === 'rgba(0, 0, 0, 0)' && l.badgeColor === l.kindColor && l.upper === 'uppercase' && l.foldW === w && l.foldH === w && l.foldBg === 'rgba(0, 0, 0, 0)' && l.foldBorder === 0 && l.chevText === '' && l.chevBorder;
  const foldInfo = () => js(`(() => {
    const c = document.getElementById('card'), b = c.querySelector('.card-fold'), m = c.querySelector(':scope > .card-main'), t = c.querySelector(':scope > .card-top');
    const vh = c.clientHeight;
    const opts = [...c.querySelectorAll('.options button')].filter((x) => x.getClientRects().length);
    return { item: c.dataset.item, folded: c.classList.contains('folded'), expanded: b && b.getAttribute('aria-expanded'), label: b && b.getAttribute('aria-label'), controls: b && b.getAttribute('aria-controls'),
      chevron: !!b && getComputedStyle(b).display !== 'none', main: getComputedStyle(m).display, opts: opts.length,
      head: Math.round(t.getBoundingClientRect().height), mainH: Math.round(m.getBoundingClientRect().height), share: (t.getBoundingClientRect().height + m.getBoundingClientRect().height) / vh,
      scrolls: m.scrollHeight > m.clientHeight + 1, overflow: getComputedStyle(m).overflowY, thread: Math.round(c.querySelector(':scope > .card-thread').getBoundingClientRect().height),
      active: document.activeElement && (document.activeElement.tagName + '.' + document.activeElement.className), titleLines: Math.round(c.querySelector('.card-title').getBoundingClientRect().height / (parseFloat(getComputedStyle(c.querySelector('.card-title')).lineHeight) || 20)) };
  })()`);
  await waitFor('row ' + fQ, async () => rowClick(fQ));
  await waitFor('card ' + fQ, async () => (await card()) === fQ && (await onCard()));
  await sleep(200);
  let fi = await foldInfo();
  await js('document.activeElement && document.activeElement.blur()');
  const lookP = await cardLook();
  ok('PF phone card: full screen (square), the kind as coloured uppercase text, the fold a plain 40 px button with a CSS chevron', lookOk(lookP, 40, '0px'), lookP);
  ok('PF an open question opens unfolded: the chevron says expanded, the options are in reach', !fi.folded && fi.expanded === 'true' && fi.chevron && fi.main !== 'none' && fi.opts === 3 && fi.controls === 'card-main', fi);
  ok('PF unfolded, the head and the details take at most 45% of the card, the details scroll on their own', fi.share <= 0.46 && fi.scrolls && fi.overflow === 'auto' && fi.thread >= 100, fi);
  await click('#card .card-fold');
  await sleep(100);
  fi = await foldInfo();
  ok('PF the chevron folds it: details hidden, the title (2 lines at most) and the chips stay, the thread takes the room', fi.folded && fi.expanded === 'false' && fi.main === 'none' && fi.titleLines <= 2 && fi.opts === 0 && fi.label === 'Show the details', fi);
  const threadFolded = fi.thread;
  await click('#card .card-title');
  await sleep(100);
  fi = await foldInfo();
  ok('PF a tap on the title row unfolds it again', !fi.folded && fi.expanded === 'true' && fi.opts === 3 && threadFolded > fi.thread, { fi, threadFolded });
  await js(`document.querySelector('#card .card-fold').focus()`);
  await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
  await sleep(100);
  fi = await foldInfo();
  ok('PF the chevron is a button: Enter on it folds', fi.folded && (await js(`document.activeElement === document.querySelector('#card .card-fold')`)), fi);
  // A new state redraws the card: the chevron keeps the focus, so the next Enter still works.
  run(['say'], JSON.stringify({ itemId: fQ, text: 'A message that redraws the card' }));
  await waitFor('redraw', async () => js(`[...document.querySelectorAll('#card [data-msg]')].some((m) => m.innerText.includes('redraws the card'))`));
  ok('PF a redraw keeps the chevron focused', await js(`!!document.activeElement && document.activeElement.classList.contains('card-fold')`), await js(`document.activeElement && document.activeElement.className`));
  await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
  await sleep(100);
  // Unfolded by hand: the reply box taking focus leaves it so (the manual choice wins).
  await js(`document.querySelector('#card .card-composer textarea').focus()`);
  await sleep(100);
  fi = await foldInfo();
  ok('PF unfolded by hand, the reply box taking focus does not fold it', !fi.folded, fi);
  // The phone layout: Enter is a new line, the button sends; no keys on the buttons.
  const pMsgs = (run(['export']).messages || []).length;
  await typeInto('#card .card-composer textarea', 'phone line');
  await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
  await sleep(800);
  const pEnter = await js(`(() => { const t = document.querySelector('#card .card-composer textarea'); const k = [...document.querySelectorAll('#card .btn .kbd')]; return { value: t.value, keys: k.length, shown: k.filter((x) => getComputedStyle(x).display !== 'none').length, hint: ([...document.querySelectorAll('#card p.hint')].find((h) => /keeps discussing/.test(h.innerText)) || {}).innerText || null }; })()`);
  ok('PF on the phone layout Enter is a new line and sends nothing; the buttons show no keys', pEnter.value === 'phone line\n' && (run(['export']).messages || []).length === pMsgs && pEnter.keys > 0 && pEnter.shown === 0 && (pEnter.hint === null || !/↩/.test(pEnter.hint)), pEnter);
  await typeInto('#card .card-composer textarea', '');
  await js('document.activeElement.blur()');
  // A closed item: folded by default.
  await js(`history.back()`);
  await waitFor('list again', async () => !(await onCard()));
  await waitFor('closed row ' + fC, async () => js(`!!document.querySelector('#closed [data-closed-row="${fC}"]')`));
  await click(`#closed [data-closed-row="${fC}"]`);
  await waitFor('card ' + fC, async () => (await card()) === fC && (await onCard()));
  await sleep(200);
  fi = await foldInfo();
  ok('PF a closed item opens folded', fi.folded && fi.expanded === 'false' && fi.main === 'none' && fi.chevron, fi);
  await js(`history.back()`);
  await waitFor('list again', async () => !(await onCard()));
  // An open item no one has toggled: the reply box taking focus folds it.
  const fR = pIds[5];
  await rowClick(fR);
  await waitFor('card ' + fR, async () => (await card()) === fR && (await onCard()));
  await sleep(100);
  const foldBefore = (await foldInfo()).folded;
  await js(`document.querySelector('#card .card-composer textarea').focus()`);
  await sleep(100);
  fi = await foldInfo();
  ok('PF the reply box taking focus folds an open item (the keyboard is up)', !foldBefore && fi.folded && fi.expanded === 'false', { foldBefore, fi });
  await js('document.activeElement.blur()');
  // The open question keeps the state the user gave it, for this page's life.
  await js(`history.back()`);
  await waitFor('list again', async () => !(await onCard()));
  await rowClick(fQ);
  await waitFor('card ' + fQ + ' again', async () => (await card()) === fQ && (await onCard()));
  fi = await foldInfo();
  ok('PF back on the open question: still unfolded as the user left it', !fi.folded, fi);
  await js(`history.back()`);
  await waitFor('list again', async () => !(await onCard()));

  // Done opens the next item in rank order, on the card screen.
  const pB = pIds[6];
  const pNext = pIds[7];
  await rowClick(pB);
  await waitFor('card ' + pB, async () => (await card()) === pB && (await onCard()));
  await click('#card [data-action=done]');
  await waitFor(pB + ' done', async () => stateOf(pB) === 'done');
  await waitFor('next card', async () => (await card()) === pNext);
  ok('P after Done the next item in rank order opens, on the card screen', (await card()) === pNext && (await onCard()) && (await text('#card .card-id')) === pNext, await card());

  // The keyboard: the visible viewport shrinks; the header, reply box and buttons stay on screen.
  await js(`document.querySelector('#card .card-composer textarea').focus()`);
  await js(`(() => { Object.defineProperty(visualViewport, 'height', { configurable: true, get: () => 420 }); visualViewport.dispatchEvent(new Event('resize')); })()`);
  await sleep(250);
  await shot('phone-keyboard');
  const kb = await js(`(() => {
    const r = (s) => document.querySelector(s).getBoundingClientRect();
    const c = r('#card'), h = r('#card .card-head'), t = r('#card .card-composer textarea'), d = r('#card .card-composer [data-action=done]'), rp = r('#card .card-composer [data-action=reply]');
    return { card: Math.round(c.height), headTop: Math.round(h.top), box: [Math.round(t.top), Math.round(t.bottom)], reply: Math.round(rp.bottom), done: Math.round(d.bottom), headBottom: Math.round(h.bottom) };
  })()`);
  ok('P with the keyboard open (viewport 420 px) the card fits it: header, reply box and buttons all on screen', kb.card === 420 && kb.headTop >= 0 && kb.box[0] >= kb.headBottom && kb.box[1] <= 420 && kb.reply <= 420 && kb.done <= 420, kb);
  await js(`(() => { delete visualViewport.height; visualViewport.dispatchEvent(new Event('resize')); document.activeElement.blur(); })()`);
  await sleep(200);

  // The ⋯ menu: Move up sends the same move as on the Mac.
  const rankBefore = rankOf(pNext);
  await click('#card [data-action=menu]');
  await waitFor('menu', async () => (await text('#card .card-menu')) !== null);
  await click('#card [data-action=move-up]');
  await waitFor('moved', async () => rankOf(pNext) === rankBefore - 1);
  ok('P ⋯ Move up moves the item one place, and the card stays', rankOf(pNext) === rankBefore - 1 && (await card()) === pNext && (await onCard()), [rankBefore, rankOf(pNext)]);
  ok('P the move went as a rank event', requests.some((r) => r.path === '/events' && r.body && r.body.type === 'rank' && r.body.itemId === pNext), null);

  // An interruption shows as a strip under the header; the card does not move.
  const pHot = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Phone interruption', why: 'urgent', urgency: { level: 'now' }, position: 1 })).item.id;
  const stripText = async () => (await text('#card .card-alert')) || '';
  await waitFor('strip', async () => /Phone interruption/.test(await stripText()), 6000);
  ok('P the interruption shows as a strip on the card (the newest alert), which stays', /Phone interruption/.test(await stripText()) && (await stripText()).includes(pHot) && (await card()) === pNext, await stripText());
  ok('P the strip says it is marked now', /^Marked now:/.test(await stripText()) && !/ranked above/i.test(await stripText()), await stripText());
  await shot('alert-strip-phone');
  run(['item', 'close', pHot], JSON.stringify({ state: 'done', receipt: 'phone check' }));
  await waitFor('strip moves on', async () => !(await stripText()).includes(pHot), 6000);
  ok('P once that item closes the strip no longer names it', !(await stripText()).includes(pHot), await stripText());

  // General is a card screen too.
  await click('#card [data-action=back]');
  await waitFor('list', async () => !(await onCard()));
  await click('#general-row');
  await waitFor('general screen', async () => (await onCard()) && (await onGeneral()));
  ok('P General opens as its own screen, its box on screen', await js(`(() => { const g = document.getElementById('general').getBoundingClientRect(), t = document.querySelector('#general-composer textarea').getBoundingClientRect(); return Math.round(g.height) === 844 && t.bottom <= 844 && t.top > 0; })()`), null);
  await js('history.back()');
  await waitFor('list again', async () => !(await onCard()));
  await toNext();
  await js('history.back()');
  await waitFor('list once more', async () => !(await onCard()));

  // The face opens the status as a sheet; + opens Add.
  await click('#face-btn');
  const sheet = await js(`(() => { const d = document.getElementById('status-detail'), cs = getComputedStyle(d), r = d.getBoundingClientRect(); return { shown: cs.display === 'block', fixed: cs.position === 'fixed', bottom: Math.round(r.bottom), width: Math.round(r.width) }; })()`);
  ok('P the face opens the status detail as a sheet', sheet.shown && sheet.fixed && sheet.bottom === 844 && sheet.width === 390, sheet);
  await js('document.body.click()');
  ok('P a tap elsewhere closes it', (await js(`getComputedStyle(document.getElementById('status-detail')).display`)) === 'none', null);
  await click('#add-fab');
  ok('P + opens the Add field, focused', await js(`getComputedStyle(document.getElementById('add')).display !== 'none' && document.activeElement === document.getElementById('add-title')`), null);
  await click('#add-fab');

  // The list has no current item: after Back, D, ⌘↩ and Alt+↑ send nothing.
  const pK = pIds[12];
  await rowClick(pK);
  await waitFor('card ' + pK, async () => (await card()) === pK && (await onCard()));
  await click('#card [data-action=back]');
  await waitFor('list after ' + pK, async () => !(await onCard()));
  await js('document.activeElement && document.activeElement.blur()');
  const evCount = () => requests.filter((r) => r.path === '/events').length;
  const evBefore = evCount();
  const pKRank = rankOf(pK);
  await key('d', 0, { code: 'KeyD', text: 'd', windowsVirtualKeyCode: 68 });
  await key('Enter', 2, { code: 'Enter', windowsVirtualKeyCode: 13 });
  await key('ArrowUp', 1, { code: 'ArrowUp', windowsVirtualKeyCode: 38 });
  await sleep(800);
  ok('P on the list, D, Ctrl+Enter and Alt+↑ send nothing', evCount() === evBefore && stateOf(pK) === 'open' && rankOf(pK) === pKRank && !(await onCard()), { sent: evCount() - evBefore, state: stateOf(pK) });

  // A late answer never changes the card the user has moved to: Done on A, Back, open C.
  const pD1 = pIds[9];
  const pD3 = pIds[11];
  await rowClick(pD1);
  await waitFor('card ' + pD1, async () => (await card()) === pD1 && (await onCard()));
  delayEvents = 1500;
  await click('#card [data-action=done]');
  await sleep(100);
  await click('#card [data-action=back]');
  await waitFor('list during the late Done', async () => !(await onCard()));
  await rowClick(pD3);
  await waitFor('card ' + pD3, async () => (await card()) === pD3 && (await onCard()));
  await waitFor(pD1 + ' done late', async () => stateOf(pD1) === 'done', 6000);
  await waitFor('the page has the answer', async () => !(await js(`document.querySelector('#card .card-composer [data-action=done]').disabled`)), 4000);
  await sleep(300);
  delayEvents = 0;
  ok('P a late Done does not replace the card the user opened since', (await card()) === pD3 && (await onCard()), await card());

  // A 503 on Done, on the card: the message shows on the card screen.
  fakeEvents = { status: 503, body: { error: 'the store refuses changes' } };
  await click('#card [data-action=done]');
  await waitFor('Not saved on the card', async () => /Not saved/.test((await text('#card .card-flash')) || ''));
  const saidOnCard = await js(`(() => { const f = document.querySelector('#card .card-flash'); if (!f) return null; const r = f.getBoundingClientRect(); return { text: f.innerText, shown: r.height > 0 && r.top >= 0 && r.bottom <= window.innerHeight }; })()`);
  fakeEvents = null;
  await shot('phone-503');
  ok('P a 503 on Done shows "Not saved" on the card screen', !!saidOnCard && saidOnCard.shown && /Not saved/.test(saidOnCard.text) && stateOf(pD3) === 'open', saidOnCard);

  // A very short viewport (landscape with the keyboard): the reply box and Done can be reached.
  await js(`(() => { Object.defineProperty(visualViewport, 'height', { configurable: true, get: () => 260 }); visualViewport.dispatchEvent(new Event('resize')); })()`);
  await sleep(250);
  const reach = await js(`(() => {
    const out = {};
    for (const [k, sel] of [['box', '#card .card-composer textarea'], ['done', '#card .card-composer [data-action=done]'], ['head', '#card .card-head']]) {
      const n = document.querySelector(sel);
      n.scrollIntoView({ block: 'nearest' });
      const r = n.getBoundingClientRect();
      out[k] = r.top >= 0 && r.bottom <= 261;
    }
    out.card = Math.round(document.getElementById('card').getBoundingClientRect().height);
    out.window = window.scrollY;
    return out;
  })()`);
  await shot('phone-short');
  ok('P with the viewport at 260 px the reply box and Done can be scrolled to, inside the card', reach.box && reach.done && reach.card === 260, reach);
  // Done pressed down there gets a 503: "Not saved" shows where the user is looking, focus kept.
  await js(`document.getElementById('card').scrollTop = 100000`);
  await sleep(100);
  const focusBefore = await js(`document.activeElement === document.body ? 'body' : document.activeElement.outerHTML.slice(0, 40)`);
  fakeEvents = { status: 503, body: { error: 'the store refuses changes again' } };
  await js(`document.querySelector('#card .card-composer [data-action=done]').click()`);
  await waitFor('Not saved, short card', async () => /refuses changes again/.test((await js(`(document.querySelector('#card .card-flash') || {}).innerText || ''`))));
  fakeEvents = null;
  await sleep(200);
  const seenShort = await js(`(() => { const f = document.querySelector('#card .card-flash'); const r = f.getBoundingClientRect(); return { top: Math.round(r.top), bottom: Math.round(r.bottom), focus: document.activeElement === document.body ? 'body' : document.activeElement.outerHTML.slice(0, 40) }; })()`);
  await shot('phone-short-503');
  ok('P on the scrolled short card a 503 shows "Not saved" in view, the focus unmoved', seenShort.top >= 0 && seenShort.bottom <= 261 && seenShort.focus === focusBefore, Object.assign({ focusBefore }, seenShort));
  await js(`(() => { delete visualViewport.height; visualViewport.dispatchEvent(new Event('resize')); document.getElementById('card').scrollTop = 0; })()`);
  await sleep(200);

  // Across the breakpoint: Back, widen, Forward, narrow again; one Back still reaches the list,
  // where it was (the wide window never overwrites the narrow list's place).
  await click('#card [data-action=back]');
  await waitFor('list before the breakpoint', async () => !(await onCard()));
  await js(`window.scrollTo(0, 500)`);
  await sleep(150);
  const yList = await js('window.scrollY');
  await rowClick(pIds[13]);
  await waitFor('card ' + pIds[13], async () => (await card()) === pIds[13] && (await onCard()));
  await js('history.back()');
  await waitFor('list at its place', async () => !(await onCard()));
  await sleep(150);
  await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 844, deviceScaleFactor: 1, mobile: false });
  await sleep(200);
  await js('history.forward()');
  await sleep(300);
  await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
  await sleep(300);
  const cardAgain = await onCard();
  await js('history.back()');
  await waitFor('one Back to the list', async () => !(await onCard()));
  await sleep(200);
  const yBack = await js('window.scrollY');
  ok('P after Forward across the breakpoint the card entry shows the card, and one Back reaches the list at its place', cardAgain && !(await onCard()) && yList > 0 && Math.abs(yBack - yList) <= 1, { cardAgain, yList, yBack });

  // Add: a title typed while the add is on its way stays, and the field stays open.
  await click('#add-fab');
  await typeInto('#add-title', 'Phone add one');
  delayEvents = 1200;
  await js(`document.getElementById('add').requestSubmit()`);
  await sleep(150);
  await typeInto('#add-title', 'Phone add two');
  const addedOne = () => (run(['export']).items || []).find((i) => i.title === 'Phone add one');
  await waitFor('added late', async () => !!addedOne(), 6000);
  await waitFor('the add answered', async () => !(await js(`document.body.classList.contains('m-adding')`)) || (await js(`!document.getElementById('add-title').disabled`)), 3000);
  await sleep(400);
  delayEvents = 0;
  const addField = await js(`({ value: document.getElementById('add-title').value, open: getComputedStyle(document.getElementById('add')).display !== 'none' })`);
  ok('P a title typed while Add was on its way stays, and Add stays open', addField.value === 'Phone add two' && addField.open, addField);
  await typeInto('#add-title', '');
  await click('#add-fab');
  if (addedOne()) run(['item', 'close', addedOne().id], JSON.stringify({ state: 'done', receipt: 'phone check' }));

  // 403 and 401: a full-screen message. (The token is put back afterwards.)
  const token = await js(`localStorage.getItem('mc.token')`);
  await send('Fetch.enable', { patterns: fetchPatterns.concat([{ urlPattern: '*/stream*', requestStage: 'Request' }]) });
  fakeStream = { status: 403, body: { error: "this device's token is not for this address" } };
  await send('Page.reload');
  await waitFor('403 screen', async () => (await text('#gate')) !== null);
  await shot('phone-403');
  // Null while a reload has no #gate yet.
  const gate = () => js(`(() => { const g = document.getElementById('gate'); if (!g || !document.getElementById('gate-title')) return null; const r = g.getBoundingClientRect(); return { shown: !g.hidden, full: Math.round(r.width) === 390 && Math.round(r.height) === 844, title: document.getElementById('gate-title').innerText, text: document.getElementById('gate-text').innerText }; })()`);
  let g = await gate();
  ok('P a 403 shows a full-screen message, and the token is kept', !!g && g.shown && g.full && g.title === 'Not paired for this address' && /mc open/.test(g.text) && (await js(`localStorage.getItem('mc.token')`)) === token, g);
  fakeStream = { status: 403, body: { error: "not the user's tailnet identity" } };
  await send('Page.reload');
  await waitFor('403 login screen', async () => ((await gate()) || {}).title === 'Not this account');
  g = await gate();
  ok('P a 403 for the tailnet login says to switch Tailscale accounts', !!g && g.shown && /Tailscale/.test(g.text), g);
  fakeStream = { status: 401, body: { error: 'not paired; run mc open' } };
  await send('Page.reload');
  await waitFor('401 screen', async () => ((await gate()) || {}).title === 'Not paired');
  await shot('phone-401');
  g = await gate();
  ok('P a 401 shows the full-screen "Not paired" message', !!g && g.shown && g.full && /mc open/.test(g.text), g);
  fakeStream = null;
  await send('Fetch.enable', { patterns: fetchPatterns });
  await js(`localStorage.setItem('mc.token', ${JSON.stringify(token)})`);
  await send('Page.reload');
  await waitFor('live again after the gate', async () => (await connTone()) === 'ok', 8000);
  ok('P paired again, the message is gone', (await js(`document.getElementById('gate').hidden`)) && (await connTone()) === 'ok', null);
  await send('Emulation.clearDeviceMetricsOverride');
  await sleep(300);
  ok('P back at 1100 px both panes show again', await js(`getComputedStyle(document.getElementById('list')).display !== 'none' && (getComputedStyle(document.getElementById('card')).display !== 'none' || getComputedStyle(document.getElementById('general')).display !== 'none')`), null);
  // PF at 1440x900: the same fold on the desktop card. The gate check above reloaded the page,
  // so no manual choices carry over from the phone. Focus emulation: the headless window has
  // lost the real focus by now, and without it the reply box gets no focus event.
  const manyOpts = 'abcd'.split('').map((x) => ({ id: x, label: 'Option ' + x.toUpperCase() + ', spelled out at some length' }));
  const longAsk = ('Which one, given all of it: ' + 'each option moves a different team and none of them is cheap to undo later. '.repeat(4)).slice(0, 290);
  const fW = run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'Fold: a desktop question with long details', why: longWhy, urgency: { level: 'whenever' }, ask: longAsk, options: manyOpts, recommendation: longAsk })).item.id;
  await send('Emulation.setFocusEmulationEnabled', { enabled: true });
  await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  await sleep(300);
  await toNext();
  await js(`(() => { const b = document.getElementById('closed-all'); if (!document.querySelector('#closed [data-closed-row="${fC}"]') && !b.hidden) b.click(); })()`);
  await waitFor('closed row ' + fC + ' desktop', async () => js(`!!document.querySelector('#closed [data-closed-row="${fC}"]')`));
  await click(`#closed [data-closed-row="${fC}"]`);
  await waitFor('card ' + fC + ' desktop', async () => (await card()) === fC);
  await sleep(200);
  fi = await foldInfo();
  ok('PF desktop: a closed item opens folded, with the chevron', fi.folded && fi.expanded === 'false' && fi.main === 'none' && fi.chevron, fi);
  await click('#card .card-title');
  await sleep(100);
  fi = await foldInfo();
  ok('PF desktop: a click on the title row unfolds it, within 45% of the card', !fi.folded && fi.expanded === 'true' && fi.main !== 'none' && fi.share <= 0.46 && fi.thread >= 160, fi);
  await click('#card .card-fold');
  await sleep(100);
  fi = await foldInfo();
  ok('PF desktop: the chevron folds it again', fi.folded && fi.expanded === 'false' && fi.main === 'none', fi);
  await waitFor('row ' + fQ + ' desktop', async () => rowClick(fQ));
  await waitFor('card ' + fQ + ' desktop', async () => (await card()) === fQ);
  await sleep(200);
  fi = await foldInfo();
  const lookD = await cardLook();
  ok('PF desktop card: radius 4, the kind as coloured uppercase text, the fold a plain 32 px button with a CSS chevron', lookOk(lookD, 32, '4px'), lookD);
  ok('PF desktop: an open question opens unfolded with its options', !fi.folded && fi.expanded === 'true' && fi.opts === 3 && fi.share <= 0.46, fi);
  // The row click put the cursor in the box (the page did): the card folds when the user goes
  // to type, at the first keystroke.
  await send('Input.insertText', { text: 'x' });
  await sleep(100);
  fi = await foldInfo();
  ok('PF desktop: the first keystroke in the reply box folds it', fi.folded && fi.main === 'none', fi);
  await js(`(() => { const t = document.querySelector('#card .card-composer textarea'); t.value = ''; t.dispatchEvent(new Event('input')); })()`);
  await waitFor('row ' + fW + ' desktop', async () => rowClick(fW));
  await waitFor('card ' + fW + ' desktop', async () => (await card()) === fW);
  await sleep(200);
  fi = await foldInfo();
  ok('PF desktop: details longer than the cap: head and details stop at 45% of the card, the details scroll, the thread keeps its room', !fi.folded && fi.share <= 0.46 && fi.share >= 0.35 && fi.scrolls && fi.overflow === 'auto' && fi.thread >= 160, fi);
  // Or at the first press in the box.
  await pointerClick('#card .card-composer textarea');
  await sleep(100);
  fi = await foldInfo();
  ok('PF desktop: the first press in the reply box folds it', fi.folded && fi.main === 'none', fi);
  await js('document.activeElement && document.activeElement.blur()');
  // Done puts the cursor back in the next card's box: the page did that, not the user, so the
  // next question stays unfolded with its options.
  const fD1 = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Fold: done then next', why: 'fold', urgency: { level: 'now' }, position: 1 })).item.id;
  const fD2 = run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'Fold: the next question', why: 'fold', urgency: { level: 'now' }, position: 2, ask: 'Ok?', options: [{ id: 'y', label: 'Yes' }, { id: 'n', label: 'No' }] })).item.id;
  await waitFor('row ' + fD1 + ' desktop', async () => rowClick(fD1));
  await waitFor('card ' + fD1 + ' desktop', async () => (await card()) === fD1);
  await click('#card .card-composer [data-action=done]');
  await waitFor('the next card after Done, answered, the cursor in its box', async () => (await card()) !== fD1 &&
    js(`(() => { const d = document.querySelector('#card .card-composer [data-action=done], #card .card-composer [data-action=decide]'); return document.activeElement === document.querySelector('#card .card-composer textarea') && (!d || !d.disabled); })()`), 4000);
  await sleep(300);
  fi = await foldInfo();
  ok('PF desktop: after Done the cursor is in the next card\'s box and the card stays unfolded', fi.item !== fD1 && !fi.folded && fi.main !== 'none' && /TEXTAREA/.test(fi.active), fi);
  await js('document.activeElement && document.activeElement.blur()');
  // Closing a question bumps its revision; a closed question has nothing left to review, so no
  // "The question changed" notice on it.
  run(['item', 'close', fD2], JSON.stringify({ state: 'done', receipt: 'fold check' }));
  await js(`(() => { const b = document.getElementById('closed-all'); if (!document.querySelector('#closed [data-closed-row="${fD2}"]') && !b.hidden) b.click(); })()`);
  await waitFor('closed row ' + fD2, async () => js(`!!document.querySelector('#closed [data-closed-row="${fD2}"]')`));
  await click(`#closed [data-closed-row="${fD2}"]`);
  await waitFor('card ' + fD2 + ' closed', async () => (await card()) === fD2 && js(`!!document.querySelector('#card [data-action=reopen]')`), 4000);
  await sleep(200);
  ok('PF a question closed while on screen shows no "question changed" notice', (await card()) === fD2 && (await text('#card .changed')) === null, await text('#card .changed'));
  run(['item', 'close', fW], JSON.stringify({ state: 'done', receipt: 'fold check' }));
  await send('Emulation.setFocusEmulationEnabled', { enabled: false });
  await send('Emulation.clearDeviceMetricsOverride');
  await sleep(300);
  for (const id of pIds) if (stateOf(id) === 'open') run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'phone check' }));

  // --- LA: late answers on the Mac: the view moves only where the action started -------------
  const rIds = [];
  for (let i = 0; i < 4; i++) rIds.push(run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Late answer ' + i, why: 'late answers', urgency: { level: 'whenever' } })).item.id);
  await toNext();
  const doneOn = () => js(`(() => { const b = document.querySelector('#card .card-composer [data-action=done]'); return !!b && !b.disabled; })()`);
  const rowOf = (sel, id) => `[...document.querySelectorAll(${JSON.stringify(sel)})].find((b) => { const i = b.querySelector('.row-id'); return i && i.innerText === ${JSON.stringify(id)}; })`;
  // Re-clicking the filter already chosen during Done: still advances to the next.
  await waitFor('row ' + rIds[0], async () => rowClick(rIds[0]));
  await waitFor('card ' + rIds[0], async () => (await card()) === rIds[0]);
  delayEvents = 1500;
  await click('#card [data-action=done]');
  await sleep(100);
  await click('#filters [data-filter="all"]');
  await waitFor(rIds[0] + ' done', async () => stateOf(rIds[0]) === 'done', 6000);
  await waitFor('answered', doneOn, 4000);
  await sleep(300);
  delayEvents = 0;
  ok('LA re-clicking the chosen filter during Done still opens the next item', (await card()) === rIds[1], await card());
  // A title typed into Add during a late Done keeps the cursor.
  delayEvents = 1500;
  await click('#card [data-action=done]');
  await sleep(100);
  await js(`document.body.classList.contains('m-adding') || document.getElementById('add-fab').click()`); // Add opens from the + on every width
  await typeInto('#add-title', 'kept here');
  await waitFor(rIds[1] + ' done', async () => stateOf(rIds[1]) === 'done', 6000);
  await waitFor('answered again', doneOn, 4000);
  await sleep(300);
  delayEvents = 0;
  ok('LA focus stays in Add during a late Done', await js(`document.activeElement === document.getElementById('add-title') && document.getElementById('add-title').value === 'kept here'`), await js(`document.activeElement.outerHTML.slice(0, 60)`));
  await typeInto('#add-title', '');
  await js('document.activeElement.blur()');
  // Re-clicking the same Later row during Put back: the card is back in the queue, and Alt+↑/↓ move it.
  const rL = rIds[3];
  await waitFor('row ' + rL, async () => rowClick(rL));
  await waitFor('card ' + rL, async () => (await card()) === rL);
  await click('#card .card-composer [data-action=later]');
  await waitFor('later choices', async () => js(`!!document.querySelector('#card .later-choices [data-action=later]')`));
  await click('#card .later-choices [data-action=later]');
  await waitFor(rL + ' deferred', async () => stateOf(rL) === 'deferred');
  await waitFor('Later row ' + rL, async () => js(`!!${rowOf('#deferred .row', rL)}`));
  await js(`${rowOf('#deferred .row', rL)}.click()`);
  await waitFor('card ' + rL + ' from Later', async () => (await card()) === rL);
  delayEvents = 1500;
  await click('#card [data-action=putback]');
  await sleep(100);
  await js(`(${rowOf('#deferred .row', rL)} || document.body).click()`);
  await waitFor(rL + ' put back', async () => stateOf(rL) === 'open', 6000);
  await waitFor('put back answered', doneOn, 4000);
  await sleep(300);
  delayEvents = 0;
  await js('document.activeElement && document.activeElement.blur()');
  const ranksBefore = requests.filter((r) => r.path === '/events' && r.body && r.body.type === 'rank' && r.body.itemId === rL).length;
  await key('ArrowDown', 1, { code: 'ArrowDown', windowsVirtualKeyCode: 40 });
  await sleep(300);
  await waitFor('moved', async () => doneOn(), 3000);
  await key('ArrowUp', 1, { code: 'ArrowUp', windowsVirtualKeyCode: 38 });
  await sleep(600);
  const ranksAfter = requests.filter((r) => r.path === '/events' && r.body && r.body.type === 'rank' && r.body.itemId === rL).length;
  ok('LA re-clicking the Later row during Put back leaves the card in the queue: Alt+↑/↓ move it', (await card()) === rL && ranksAfter > ranksBefore, { card: await card(), ranks: ranksAfter - ranksBefore });
  // A To do opened from its alert under the Questions filter (pinned), Done answered late while
  // the stream lands first: unpinned, and on to the next card.
  await click('#filters [data-filter="question"]');
  await sleep(300);
  const pinT = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Pinned alert to do', why: 'pinned', urgency: { level: 'now' }, position: 1 })).item.id;
  await waitFor('alert ' + pinT, async () => js(`!!document.querySelector('#alert [data-alert-open="${pinT}"]')`), 8000);
  await click(`#alert [data-alert-open="${pinT}"]`);
  await waitFor('card ' + pinT, async () => (await card()) === pinT);
  await send('Fetch.enable', { patterns: fetchPatterns.concat([{ urlPattern: '*/events*', requestStage: 'Response' }]) });
  delayAnswers = 1500;
  await click('#card [data-action=done]');
  await waitFor(pinT + ' done', async () => stateOf(pinT) === 'done', 6000);
  // Not busy any more: the reply box's button is live again (a question has no Done).
  await waitFor('answered, pinned', async () => js(`(() => { const b = document.querySelector('#card .card-composer [data-action=reply]'); return !!b && !b.disabled; })()`), 6000);
  await sleep(300);
  delayAnswers = 0;
  await send('Fetch.enable', { patterns: fetchPatterns });
  const pinAfter = await js(`(() => { const c = document.getElementById('card'); return { id: c.dataset.item, kind: (c.querySelector('.kind-badge') || {}).innerText }; })()`);
  ok('LA a pinned card from an alert, Done answered after the stream: the card moves on to the next in the filter', pinAfter.id !== pinT && /question/i.test(pinAfter.kind || ''), pinAfter);
  await click('#filters [data-filter="all"]');
  await sleep(200);

  // Ctrl+Enter typed in Add is Add's, never the card's: nothing sent, the caret and the text stay.
  const addKey = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Not done from Add', why: 'keys', urgency: { level: 'whenever' } })).item.id;
  await waitFor('row ' + addKey, async () => rowClick(addKey));
  await waitFor('card ' + addKey, async () => (await card()) === addKey);
  await js(`document.body.classList.contains('m-adding') || document.getElementById('add-fab').click()`); // Add opens from the + on every width
  await typeInto('#add-title', 'typed in Add');
  const evsBeforeAdd = requests.filter((r) => r.path === '/events').length;
  await key('Enter', 2, { code: 'Enter', windowsVirtualKeyCode: 13 });
  await sleep(800);
  const addAfter = await js(`({ focus: document.activeElement === document.getElementById('add-title'), value: document.getElementById('add-title').value })`);
  ok('LA Ctrl+Enter in Add sends nothing; the caret and the text stay in Add', requests.filter((r) => r.path === '/events').length === evsBeforeAdd && stateOf(addKey) === 'open' && addAfter.focus && addAfter.value === 'typed in Add', Object.assign({ state: stateOf(addKey) }, addAfter));
  await typeInto('#add-title', '');
  await js('document.activeElement.blur()');
  rIds.push(addKey);
  for (const id of rIds) if (['open', 'doing', 'deferred'].includes(stateOf(id))) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'late answers' }));

  // --- DV: shared docs: opened from a card, a thread, General and the Docs list; Back to where it was --
  // Two docs shared with mc doc share: a plan with a copied PNG, an SVG, a remote image, raw
  // HTML and a link to the second; the second links back. An item links the plan; its thread
  // and General name the docs in their text.
  {
    const docSrc = path.join(tmp, 'docsrc');
    fs.mkdirSync(path.join(docSrc, 'img'), { recursive: true });
    // A 2x2 red PNG.
    fs.writeFileSync(path.join(docSrc, 'img', 'chart.png'), Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEklEQVR4nGP4z8AARAwM/xkYAAzxAP+VNqqyAAAAAElFTkSuQmCC', 'base64'));
    fs.writeFileSync(path.join(docSrc, 'logo.svg'), '<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10"/></svg>');
    const filler = Array.from({ length: 40 }, (_, i) => 'Paragraph ' + i + ' of the plan, long enough to need a few lines in a 70ch column of text.').join('\n\n');
    fs.writeFileSync(path.join(docSrc, 'plan.md'), '# The rollout plan\n\nSee [the notes](/docs/notes.md) and [the spec](https://github.com/acme/spec).\n\n![chart](img/chart.png)\n\n![vector](logo.svg)\n\n![remote](https://example.com/x.png)\n\n![outside](../x.png)\n\n<script>window.__pwned = 1</script>\n\nInline <img src=x onerror="window.__pwned = 2"> and <b>bold</b>.\n\n' + filler + '\n');
    fs.writeFileSync(path.join(docSrc, 'notes.md'), '# Notes on the plan\n\nBack to [the plan](/docs/plan.md).\n');
    const sharedPlan = run(['doc', 'share', path.join(docSrc, 'plan.md')]);
    await sleep(1100);
    const sharedNotes = run(['doc', 'share', path.join(docSrc, 'notes.md')]);
    ok('DV mc doc share copies the PNG and skips the SVG, the remote and the .. image', sharedPlan.images === 1 && (sharedPlan.skipped || []).length === 3 && !!sharedNotes.name, { sharedPlan, sharedNotes });
    const dItem = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Read the rollout plan', why: 'docs', urgency: { level: 'whenever' }, links: [{ label: 'Plan', url: '/docs/plan.md' }] })).item.id;
    for (let i = 0; i < 30; i++) run(['say'], JSON.stringify({ itemId: dItem, text: 'Thread line ' + i + (i === 29 ? ': read /docs/notes.md first.' : '') }));
    run(['say'], JSON.stringify({ text: 'The plan is at /docs/plan.md.' }));
    await send('Emulation.setFocusEmulationEnabled', { enabled: true });
    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
    await toNext();
    await click('#filters [data-filter="all"]');
    await waitFor('row ' + dItem, async () => rowClick(dItem));
    await waitFor('card ' + dItem, async () => (await card()) === dItem && js(`!!document.querySelector('#card [data-doc-link="plan.md"]') && !!document.querySelector('#card .msg-text [data-doc-link="notes.md"]')`));
    const draft = 'A draft that must survive the docs';
    await typeInto('#card .card-composer textarea', draft);
    await js(`(() => { const p = document.querySelector('#card .thread-pane'); p.scrollTop = 120; p.dispatchEvent(new Event('scroll')); })()`);
    await sleep(200);
    const cardPlace = () => js(`(() => {
      const c = document.getElementById('card');
      const t = c.querySelector('.card-composer textarea');
      const p = c.querySelector('.thread-pane');
      return { id: c.dataset.item, shown: getComputedStyle(c).visibility === 'visible' && !c.hidden, draft: t && t.value, scroll: p && Math.round(p.scrollTop) };
    })()`);
    const before = await cardPlace();
    const docShown = () => js(`(() => {
      const d = document.getElementById('docs');
      if (d.hidden) return null;
      const t = d.querySelector('.docs-title');
      return { title: t && t.innerText, list: !!d.querySelector('.doc-list'), rect: d.getBoundingClientRect().toJSON() };
    })()`);
    const tabs = async () => (await (await fetch(`http://127.0.0.1:${cdpPort}/json`)).json()).filter((x) => x.type === 'page').length;
    const tabsBefore = await tabs();
    await click('#card [data-doc-link="plan.md"]');
    await waitFor('the plan', async () => ((await docShown()) || {}).title === 'The rollout plan');
    const inPane = await js(`(() => {
      const d = document.getElementById('docs').getBoundingClientRect();
      const l = document.getElementById('list').getBoundingClientRect();
      return { right: d.left >= l.right, cardHidden: getComputedStyle(document.getElementById('card')).visibility === 'hidden', list: getComputedStyle(document.getElementById('list')).display !== 'none' };
    })()`);
    await sleep(300);
    ok('DV a card link opens the doc in the right-hand pane, over the card, never a new tab', inPane.right && inPane.cardHidden && inPane.list && (await tabs()) === tabsBefore, Object.assign({ tabs: await tabs(), tabsBefore }, inPane));
    const planImg = await js(`(() => { const i = document.querySelector('#docs img.doc-img'); return i ? '/docs/plan.md/img/' + i.dataset.docImg : null; })()`);
    const imgOk = await waitFor('the PNG', async () => js(`(() => { const i = document.querySelector('#docs img.doc-img'); return !!i && i.src.startsWith('data:image/png;base64,') && i.complete && i.naturalWidth === 2; })()`));
    await shot('wide-doc');
    ok('DV the copied PNG shows (fetched with the token, as a data: URL)', imgOk, await js(`[...document.querySelectorAll('#docs img')].map((i) => i.src.slice(0, 40))`));
    const imgs = await js(`({ imgs: document.querySelectorAll('#docs img').length, text: document.querySelector('#docs .doc-text').innerText })`);
    ok('DV the SVG, the remote and the .. image show their alt text only', imgs.imgs === 1 && ['[vector]', '[remote]', '[outside]'].every((a) => imgs.text.includes(a)), { imgs: imgs.imgs, text: imgs.text.slice(0, 300) });
    const inert = await js(`(() => { const t = document.querySelector('#docs .doc-text'); return { pwned: window.__pwned === undefined ? null : window.__pwned, scripts: document.querySelectorAll('#docs script, #docs b, #docs [onerror]').length, text: t.innerText.includes('<script>window.__pwned = 1</script>') && t.innerText.includes('<b>bold</b>') }; })()`);
    ok('DV raw HTML in the doc is shown as text and runs nothing', inert.pwned === null && inert.scripts === 0 && inert.text, inert);
    const outLink = await js(`(() => { const a = [...document.querySelectorAll('#docs .doc-text a')].find((x) => x.innerText === 'the spec'); return a ? { href: a.getAttribute('href'), target: a.target, rel: a.rel } : null; })()`);
    ok('DV an allowed outside link follows the card link rule (new tab, noopener)', !!outLink && outLink.href === 'https://github.com/acme/spec' && outLink.target === '_blank' && /noopener/.test(outLink.rel), outLink);
    // The card's keys do nothing on a doc.
    const evsBeforeKeys = requests.filter((r) => r.path === '/events').length;
    for (const k of ['d', 'n', 'g']) await key(k, 0, { code: 'Key' + k.toUpperCase(), text: k });
    await key('Enter', 2, enter);
    await sleep(600);
    ok('DV the old one-letter keys (D, N, G) and Ctrl+Enter do nothing on a doc', requests.filter((r) => r.path === '/events').length === evsBeforeKeys && stateOf(dItem) === 'open' && ((await docShown()) || {}).title === 'The rollout plan' && (await card()) === dItem, { events: requests.filter((r) => r.path === '/events').length - evsBeforeKeys, doc: await docShown() });
    // A link to another doc opens it in the viewer; Esc steps back to the plan, then to the card.
    await click('#docs [data-doc-link="notes.md"]');
    await waitFor('the notes', async () => ((await docShown()) || {}).title === 'Notes on the plan');
    await key('Escape', 0, { code: 'Escape', windowsVirtualKeyCode: 27 });
    await waitFor('back to the plan', async () => ((await docShown()) || {}).title === 'The rollout plan');
    const backToPlan = ((await docShown()) || {}).title;
    await key('Escape', 0, { code: 'Escape', windowsVirtualKeyCode: 27 });
    await waitFor('back to the card', async () => (await docShown()) === null);
    await sleep(200);
    const afterEsc = await cardPlace();
    ok('DV a doc link inside a doc opens it; Esc goes back one step, then to the card', backToPlan === 'The rollout plan' && (await docShown()) === null, backToPlan);
    ok('DV back on the card: the same card, its draft and its thread scroll kept', afterEsc.shown && afterEsc.id === before.id && afterEsc.draft === draft && afterEsc.scroll === before.scroll, { before, afterEsc });
    // The thread's link, and the browser's Back.
    await click('#card .msg-text [data-doc-link="notes.md"]');
    await waitFor('the notes from the thread', async () => ((await docShown()) || {}).title === 'Notes on the plan');
    const fromThread = ((await docShown()) || {}).title;
    await js('history.back()');
    await waitFor('back to the card again', async () => (await docShown()) === null);
    await sleep(200);
    const afterBack = await cardPlace();
    // From the keyboard: Enter on the card's link, Esc back: the focus is on that link again
    // (the card was redrawn meanwhile, so it is a new element).
    // (The reply box had the focus, which folds the details the link is in: unfold them.)
    await js(`(() => { document.activeElement && document.activeElement.blur(); if (document.getElementById('card').classList.contains('folded')) document.querySelector('#card .card-fold').click(); })()`);
    await sleep(200);
    const oldLink = await js(`(() => { const a = document.querySelector('#card [data-doc-link="plan.md"]'); a.focus(); window.__oldLink = a; return document.activeElement === a; })()`);
    await key('Enter', 0, Object.assign({ text: '\r' }, enter));
    await waitFor('the plan from the keyboard', async () => ((await docShown()) || {}).title === 'The rollout plan');
    await key('Escape', 0, { code: 'Escape', windowsVirtualKeyCode: 27 });
    await waitFor('back from the keyboard', async () => (await docShown()) === null);
    await sleep(200);
    const focusAfter = await js(`(() => { const a = document.activeElement; return { link: !!a && !!a.dataset && a.dataset.docLink === 'plan.md' && !!a.closest('#card'), redrawn: a !== window.__oldLink, tag: a && a.tagName }; })()`);
    ok('DV Esc after a doc opened from a card link gives the focus back to that link, redrawn or not', oldLink && focusAfter.link, Object.assign({ oldLink }, focusAfter));
    ok('DV a thread link opens the doc; the browser Back returns to the card as it was', fromThread === 'Notes on the plan' && afterBack.shown && afterBack.id === before.id && afterBack.draft === draft && afterBack.scroll === before.scroll, { fromThread, afterBack });
    // General's link, and the Back button.
    await toGeneral();
    await waitFor('general link', async () => js(`!!document.querySelector('#general .msg-text [data-doc-link="plan.md"]')`));
    await click('#general .msg-text [data-doc-link="plan.md"]');
    await waitFor('the plan from General', async () => ((await docShown()) || {}).title === 'The rollout plan');
    const fromGeneral = await js(`getComputedStyle(document.getElementById('general')).visibility`);
    await click('#docs .docs-back');
    await waitFor('back to General', async () => (await docShown()) === null && js(`getComputedStyle(document.getElementById('general')).visibility === 'visible' && !document.getElementById('general').hidden`));
    ok('DV a General link opens the doc over General; Back returns to General', fromGeneral === 'hidden' && (await docShown()) === null && (await onGeneral()), fromGeneral);
    // The Docs list: newest first, title, file and when; a doc from it, and Back to the list, then out.
    await click('#docs-btn');
    await waitFor('the docs list', async () => js(`document.querySelectorAll('#docs .doc-row').length === 2`));
    const listRows = await js(`[...document.querySelectorAll('#docs .doc-row')].map((r) => ({ doc: r.dataset.doc, title: r.querySelector('.doc-row-title').innerText, meta: r.querySelector('.doc-row-meta').innerText }))`);
    ok('DV the Docs button lists the shared docs, newest first, with title, file name and when shared', listRows.length === 2 && listRows[0].doc === 'notes.md' && listRows[1].title === 'The rollout plan' && /plan\.md/.test(listRows[1].meta) && /shared/.test(listRows[1].meta), listRows);
    await click('#docs .doc-row[data-doc="plan.md"]');
    await waitFor('the plan from the list', async () => ((await docShown()) || {}).title === 'The rollout plan');
    await key('Escape', 0, { code: 'Escape', windowsVirtualKeyCode: 27 });
    await waitFor('back to the list', async () => ((await docShown()) || {}).list);
    const backList = !!((await docShown()) || {}).list;
    await js('history.back()');
    await waitFor('out of the docs', async () => (await docShown()) === null);
    ok('DV from the Docs list: a doc, Back to the list, Back to General', backList && (await docShown()) === null && (await onGeneral()), backList);
    // The page's own allowlist, on HTML the hub would never send (answered here, not by the
    // hub): only the allowed tags, no attribute but a link's and a numeric start, no other
    // doc's image, no link but an allowed one, and nothing runs.
    fakeDocs['/docs/evil.md'] = {
      name: 'evil.md', title: 'Evil', sharedAt: new Date().toISOString(), linkedFrom: [],
      html: '<h1 onclick="window.__pwned=3" id="x" class="y">Evil</h1><p><script>window.__pwned=4</script><img src=x onerror="window.__pwned=5"><iframe src="https://example.com/"></iframe><div style="color:red">div text</div><svg onload="window.__pwned=8"><text>svg text</text></svg></p>' +
        '<p><a href="javascript:window.__pwned=6">js link</a> <a href="https://evil.example.com/x">bad host</a> <a href="/docs/plan.md" onclick="window.__pwned=7">plan link</a> <a href="/docs/../mc.db">dots</a></p>' +
        '<p><img src="' + planImg + '" alt="other doc image"><img src="/docs/evil.md/img/1.svg" alt="svg file"><img src="data:image/png;base64,AAAA" alt="data image"><img src="https://example.com/x.png" alt="remote image"></p>' +
        '<ol start="3" onmouseover="window.__pwned=9"><li>three</li></ol><ol start="1;x"><li>bad start</li></ol>',
    };
    await send('Fetch.enable', { patterns: fetchPatterns.concat([{ urlPattern: '*/docs/*.md', requestStage: 'Request' }]) });
    run(['say'], JSON.stringify({ text: 'Evil at /docs/evil.md here.' }));
    await waitFor('the evil link', async () => js(`!!document.querySelector('#general .msg-text [data-doc-link="evil.md"]')`));
    await click('#general .msg-text [data-doc-link="evil.md"]');
    await waitFor('the evil doc', async () => ((await docShown()) || {}).title === 'Evil' && js(`!!document.querySelector('#docs .doc-text h1')`));
    await sleep(500);
    const evil = await js(`(() => {
      const box = document.querySelector('#docs .doc-text');
      const allowed = { a: ['href', 'target', 'rel', 'class', 'data-doc-link'], img: ['alt', 'class', 'data-doc-img', 'src'], ol: ['start'], span: ['class'] };
      const bad = [];
      for (const n of box.querySelectorAll('*')) {
        const tag = n.tagName.toLowerCase();
        if (!['p', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'blockquote', 'pre', 'code', 'ul', 'ol', 'li', 'table', 'thead', 'tbody', 'tr', 'th', 'td', 'em', 'strong', 'del', 'a', 'img', 'hr', 'br', 'span'].includes(tag)) bad.push(tag);
        for (const at of n.getAttributeNames()) if (!(allowed[tag] || []).includes(at)) bad.push(tag + '[' + at + ']');
      }
      return { pwned: window.__pwned === undefined ? null : window.__pwned, bad, imgs: box.querySelectorAll('img').length, anchors: [...box.querySelectorAll('a')].map((a) => a.getAttribute('href')),
        starts: [...box.querySelectorAll('ol')].map((o) => o.getAttribute('start')), text: box.innerText };
    })()`);
    delete fakeDocs['/docs/evil.md'];
    ok('DV the page rebuilds a doc from its own allowlist: no other tag or attribute, no script', evil.pwned === null && !evil.bad.length && /div text/.test(evil.text) && /window.__pwned=4/.test(evil.text), evil);
    ok('DV only an allowed link is a link, and a doc link opens in the viewer', evil.anchors.length === 1 && evil.anchors[0] === '/docs/plan.md' && /js link/.test(evil.text) && /bad host/.test(evil.text), evil.anchors);
    ok("DV no image but the doc's own copies: another doc's, an SVG name, data: and remote show their alt", evil.imgs === 0 && ['[other doc image]', '[svg file]', '[data image]', '[remote image]'].every((a) => evil.text.includes(a)), evil.text);
    ok('DV a numbered list keeps a numeric start only', evil.starts[0] === '3' && evil.starts[1] === null, evil.starts);
    await click('#docs .docs-back');
    await waitFor('out of the evil doc', async () => (await docShown()) === null);
    // A doc whose fetch fails says so, and is asked for again until the hub answers.
    const lateBody = (ms) => ({ name: 'late.md', title: 'Late', sharedAt: new Date().toISOString(), expiresAt: new Date(Date.now() + ms).toISOString(), linkedFrom: [], html: '<p>Arrived.</p>' });
    fakeDocs['/docs/late.md'] = 'fail';
    run(['say'], JSON.stringify({ text: 'Late at /docs/late.md here.' }));
    await waitFor('the late link', async () => js(`!!document.querySelector('#general .msg-text [data-doc-link="late.md"]')`));
    await click('#general .msg-text [data-doc-link="late.md"]');
    const lateFailed = await waitFor('the failure', async () => /Could not reach/.test((await text('#docs .docs-body')) || ''));
    fakeDocs['/docs/late.md'] = lateBody(3600000);
    const lateCame = await waitFor('the late doc', async () => ((await docShown()) || {}).title === 'Late' && /Arrived/.test((await text('#docs .doc-text')) || ''), 8000);
    ok('DV a failed doc fetch says so and is tried again: the doc shows once the hub answers', lateFailed && lateCame, await text('#docs .docs-body'));
    // A copy kept on the page past its expiresAt is not shown, even when the hub cannot be asked.
    await click('#docs .docs-back');
    await waitFor('out of the late doc', async () => (await docShown()) === null);
    fakeDocs['/docs/late.md'] = lateBody(1500);
    await click('#general .msg-text [data-doc-link="late.md"]');
    await waitFor('the late doc again', async () => /Arrived/.test((await text('#docs .doc-text')) || ''));
    await click('#docs .docs-back');
    await waitFor('out again', async () => (await docShown()) === null);
    fakeDocs['/docs/late.md'] = 'fail';
    await sleep(1800);
    await click('#general .msg-text [data-doc-link="late.md"]');
    const lateGone = await waitFor('no longer shared', async () => /no longer shared/.test((await text('#docs .docs-body')) || ''));
    ok('DV a doc past its expiresAt is not shown from the page\'s copy when the hub cannot be asked', lateGone && !/Arrived/.test((await text('#docs .docs-body')) || ''), await text('#docs .docs-body'));
    await click('#docs .docs-back');
    await waitFor('out of the expired doc', async () => (await docShown()) === null);
    delete fakeDocs['/docs/late.md'];
    await send('Fetch.enable', { patterns: fetchPatterns });
    await send('Emulation.setFocusEmulationEnabled', { enabled: false });

    // The phone: the doc is a pushed screen over the card; the phone's back returns to it.
    await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
    await sleep(400);
    await js(`window.scrollTo(0, 0)`);
    await waitFor('phone row ' + dItem, async () => rowClick(dItem));
    await waitFor('phone card ' + dItem, async () => (await card()) === dItem && js(`document.body.classList.contains('m-card')`));
    await sleep(200);
    await click('#card [data-doc-link="plan.md"]');
    await waitFor('the plan on the phone', async () => ((await docShown()) || {}).title === 'The rollout plan');
    await sleep(200);
    const phoneDoc = await js(`(() => { const r = document.getElementById('docs').getBoundingClientRect(); const top = document.elementFromPoint(195, 420); return { full: Math.round(r.left) === 0 && Math.round(r.top) === 0 && Math.round(r.width) === 390 && Math.round(r.height) === 844, onTop: !!top && !!top.closest('#docs'), back: !!document.querySelector('#docs .docs-back') && document.querySelector('#docs .docs-back').getBoundingClientRect().width >= 44 }; })()`);
    await shot('phone-doc');
    ok('DV phone: the doc is a full screen over the card, with a Back button', phoneDoc.full && phoneDoc.onTop && phoneDoc.back, phoneDoc);
    await js('history.back()');
    await waitFor('phone back to the card', async () => (await docShown()) === null);
    await sleep(200);
    const phoneBack = await cardPlace();
    ok('DV phone: back returns to the card with its draft', phoneBack.id === dItem && phoneBack.draft === draft && (await js(`document.body.classList.contains('m-card')`)), phoneBack);
    await js('history.back()');
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));
    await click('#docs-btn');
    await waitFor('phone docs list', async () => js(`document.querySelectorAll('#docs .doc-row').length === 2`));
    await click('#docs .doc-row[data-doc="notes.md"]');
    await waitFor('phone notes', async () => ((await docShown()) || {}).title === 'Notes on the plan');
    await click('#docs .docs-back');
    await waitFor('phone docs list again', async () => ((await docShown()) || {}).list);
    await js('history.back()');
    await waitFor('phone home', async () => (await docShown()) === null);
    ok('DV phone: Docs list, a doc, back to the list, back to the home list', (await docShown()) === null && !(await js(`document.body.classList.contains('m-card')`)) && (await js(`getComputedStyle(document.getElementById('list')).display !== 'none'`)), null);
    await send('Emulation.clearDeviceMetricsOverride');
    await sleep(300);
    run(['item', 'close', dItem], JSON.stringify({ state: 'done', receipt: 'docs check' }));
  }

  // --- WT: Waiting: folded with its count, plain rows in order, "check due" in amber, the kind
  // filters and search, the waiting card's actions as events, a decided question, never counted --
  {
    await toNext();
    await click('#filters [data-filter=all]');
    await typeInto('#search', '');
    const titleBefore = await js('document.title');
    const yesterday = new Date(Date.now() - 86400000).toISOString();
    const nextWeek = new Date(Date.now() + 7 * 86400000).toISOString();
    const wAdd = (o) => run(['item', 'add'], JSON.stringify(Object.assign({ why: 'waiting check', state: 'waiting' }, o))).item.id;
    const wDue = wAdd({ kind: 'do', title: 'Legal sign-off on the vendor contract', urgency: { level: 'now' }, waitingOn: 'Dana in Legal, back when she signs', checkAt: yesterday, note: 'Owner: worker-2 (mine).\nNext: chase on Friday.' });
    const wCi = wAdd({ kind: 'review', title: 'CI on PR 88 before the review', urgency: { level: 'today' }, waitingOn: 'CI on PR 88', checkAt: nextWeek });
    const wQ = wAdd({ kind: 'question', title: 'Pricing tier for the pilot', urgency: { level: 'whenever' }, waitingOn: 'Sam to send the quote', ask: 'Which tier?' });
    // All three must have reached the page (the stream may lag the CLI), and the count with them.
    const inState = (run(['export']).items || []).filter((it) => it.state === 'waiting' || it.state === 'decided').length;
    await waitFor('waiting count', async () => (await js(`document.getElementById('waiting-count').innerText`)) === String(inState));
    const fold0 = await js(`(() => { const t = document.getElementById('waiting-title'), u = document.getElementById('waiting'), l = document.getElementById('later-title'), c = document.getElementById('closed-title');
      return { shown: !t.hidden, folded: u.hidden && document.getElementById('waiting-toggle').getAttribute('aria-expanded') === 'false', count: document.getElementById('waiting-count').innerText,
        between: !!(l.compareDocumentPosition(t) & 4) && !!(t.compareDocumentPosition(c) & 4) }; })()`);
    ok('WT Waiting sits between Later and Recently closed, folded, with its count', fold0.shown && fold0.folded && fold0.between && fold0.count === String(inState), { fold0, inState });
    ok('WT waiting items are not in Up next or Doing', (await js(`[...document.querySelectorAll('#doing .row-id, #upnext .row-id')].map((x) => x.innerText)`)).every((id) => ![wDue, wCi, wQ].includes(id)), null);
    ok('WT waiting items change neither the title nor the urgent count', (await js('document.title')) === titleBefore, { before: titleBefore, after: await js('document.title') });
    await unfoldWaiting();
    const wIds = () => js(`[...document.querySelectorAll('#waiting [data-waiting-row]')].map((b) => b.dataset.waitingRow)`);
    const order0 = (await wIds()).filter((id) => [wDue, wCi, wQ].includes(id));
    ok('WT unfolded: check due first, then the longest waiting', order0.join() === [wDue, wCi, wQ].join(), order0);
    // One list: due first (soonest check), then the longest in its state; a decided question's
    // "since" is its decision time.
    const nowIso = new Date().toISOString();
    const since = (it) => (it.state === 'decided' ? (it.decision && it.decision.at) || it.closedAt : it.waitingSince);
    const key = (it) => [it.state === 'waiting' && it.checkAt && it.checkAt <= nowIso ? '0' + it.checkAt : '1', since(it), it.id];
    const cmp = (a, b) => { const x = key(a), y = key(b); for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] < y[i] ? -1 : 1; return 0; };
    const wantOrder = (run(['export']).items || []).filter((it) => it.state === 'waiting' || it.state === 'decided').sort(cmp).map((it) => it.id);
    const decidedIds = wantOrder.filter((id) => run(['item', 'show', id]).item.state === 'decided');
    ok('WT one list: due first, then the longest in its state, decided questions by their decision time', (await wIds()).join() === wantOrder.join() && decidedIds.length > 0 && !decidedIds.includes(wantOrder[wantOrder.length - 1]), { rows: await wIds(), wantOrder, decidedIds });

    const dueRow = await js(`(() => { const r = document.querySelector('#waiting [data-waiting-row="${wDue}"]'), c = document.querySelector('#waiting [data-waiting-row="${wCi}"]'), tag = r.querySelector('.tag-due');
      const amber = getComputedStyle(document.documentElement).getPropertyValue('--amber').trim();
      const hex = (rgb) => '#' + rgb.match(/\\d+/g).slice(0, 3).map((n) => Number(n).toString(16).padStart(2, '0')).join('');
      return { text: r.innerText, due: !!tag && tag.innerText === 'check due', amber: !!tag && hex(getComputedStyle(tag).color) === amber, notDue: !c.querySelector('.tag-due'), urgent: r.className.includes('urg-row'), label: r.getAttribute('aria-label') }; })()`);
    ok('WT a row says the id, title, who it waits on and for how long', dueRow.text.includes(wDue) && dueRow.text.includes('Legal sign-off on the vendor contract') && dueRow.text.includes('on Dana in Legal') && /min ago|h ago|days ago/.test(dueRow.text), dueRow);
    ok('WT past its check the row says "check due" in amber; a later check does not', dueRow.due && dueRow.amber && dueRow.notDue && !dueRow.urgent, dueRow);
    ok('WT the row is said in words too', /waiting on Dana in Legal/.test(dueRow.label) && /check due/.test(dueRow.label), dueRow.label);
    // Kind filters and search cover it.
    await click('#filters [data-filter=question]');
    await sleep(200);
    const qOnly = await wIds();
    ok('WT the kind filter covers Waiting', qOnly.includes(wQ) && !qOnly.includes(wDue) && !qOnly.includes(wCi), qOnly);
    await click('#filters [data-filter=all]');
    await click('#waiting-toggle');
    await sleep(100);
    await typeInto('#search', 'vendor contract');
    await sleep(200);
    const found = await js(`({ open: !document.getElementById('waiting').hidden, rows: [...document.querySelectorAll('#waiting [data-waiting-row]')].map((b) => b.dataset.waitingRow) })`);
    ok('WT search covers Waiting and opens it on a match', found.open && found.rows.join() === wDue, found);
    await typeInto('#search', 'nothing matches this zzq');
    await sleep(200);
    ok('WT searching with no match hides Waiting', (await js(`document.getElementById('waiting-title').hidden`)) === true, null);
    await typeInto('#search', '');
    await sleep(200);
    ok('WT clearing the search folds it back', (await js(`document.getElementById('waiting').hidden`)) === true, null);
    // The waiting card.
    await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
    await sleep(300);
    await openWaiting(wDue);
    await waitFor(wDue + ' card', async () => (await card()) === wDue);
    await sleep(200);
    const wCard = await js(`(() => { const c = document.getElementById('card'); const acts = [...c.querySelectorAll('.card-composer [data-action]')].filter((b) => !b.hidden).map((b) => b.dataset.action);
      const note = c.querySelector('.note-text');
      return { acts, text: c.querySelector('.card-main').innerText, note: note ? note.innerText : null, pre: note ? getComputedStyle(note).whiteSpace : null, tag: (c.querySelector('.card-head .tag') || {}).innerText }; })()`);
    ok('WT the waiting card has Reply, Done, Bring to queue and Not mine, and no Later or Decide', ['reply', 'done', 'bring', 'drop'].every((a) => wCard.acts.includes(a)) && !wCard.acts.includes('later') && !wCard.acts.includes('decide'), wCard.acts);
    ok('WT the card says who it waits on, since when, and the check due', /Waiting on: Dana in Legal, back when she signs/.test(wCard.text) && /since/.test(wCard.text) && /check due/.test(wCard.text) && wCard.tag === 'waiting', wCard);
    ok("WT the agent's note shows on the card with its line breaks", wCard.note === 'Owner: worker-2 (mine).\nNext: chase on Friday.' && wCard.pre === 'pre-wrap', wCard);
    await shot('waiting-wide-card');
    await js(`document.getElementById('waiting-title').scrollIntoView()`);
    await shot('waiting-wide-section');
    await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
    await sleep(400);
    if (await js(`document.body.classList.contains('m-card')`)) await click('#card [data-action=back]');
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));
    await js(`document.getElementById('waiting-title').scrollIntoView()`);
    await sleep(200);
    await shot('waiting-phone-section');
    await click(`#waiting [data-waiting-row="${wDue}"]`);
    await waitFor('phone waiting card', async () => js(`document.body.classList.contains('m-card')`));
    await sleep(300);
    const phoneW = await js(`(() => { const c = document.getElementById('card'); return { acts: [...c.querySelectorAll('.card-composer [data-action]')].filter((b) => !b.hidden && b.offsetParent).map((b) => b.dataset.action), page: document.documentElement.scrollWidth }; })()`);
    await shot('waiting-phone-card');
    ok('WT phone: the waiting card fits, with Done, Bring to queue and Not mine', ['done', 'bring', 'drop'].every((a) => phoneW.acts.includes(a)) && phoneW.page <= 390, phoneW);
    // Not mine goes with Reply: the same line, Not mine on the left and Reply at the right edge;
    // "not checked live" keeps the card's right padding clear of the scroll bar.
    const phoneRow = await js(`(() => { const c = document.getElementById('card'), r = (s) => { const e = c.querySelector(s); return e && e.getBoundingClientRect(); };
      const drop = r('.card-composer [data-action=drop]'), reply = r('.card-composer [data-action=reply]'), done = r('.card-composer [data-action=done]'), box = r('.card-composer textarea');
      const main = c.querySelector('.card-main'), stale = c.querySelector('.card-main .checked.stale'), m = main.getBoundingClientRect();
      const inner = m.left + main.clientWidth - parseFloat(getComputedStyle(main).paddingRight);
      return { sameLine: Math.abs(drop.top - reply.top) < 2, dropLeft: drop.right <= reply.left, replyRight: Math.round(box.right - reply.right), doneAbove: done.bottom <= drop.top + 1 || Math.abs(done.top - drop.top) < 2,
        stale: !!stale, staleGap: stale ? Math.round(inner - stale.getBoundingClientRect().right) : null, pad: parseFloat(getComputedStyle(main).paddingRight) }; })()`);
    ok('WT phone: Not mine and Reply share a line, Not mine on the left, Reply at the right', phoneRow.sameLine && phoneRow.dropLeft && phoneRow.replyRight <= 1 && phoneRow.doneAbove, phoneRow);
    ok('WT phone: "not checked live" keeps the card\'s right padding', phoneRow.stale && phoneRow.staleGap >= 0 && phoneRow.pad >= 12, phoneRow);
    await click('#card [data-action=back]');
    await waitFor('phone list again', async () => !(await js(`document.body.classList.contains('m-card')`)));
    await send('Emulation.clearDeviceMetricsOverride');
    await sleep(300);
    // Reply on a waiting card reaches the agent.
    await openWaiting(wDue);
    await waitFor(wDue + ' card again', async () => (await card()) === wDue);
    await typeInto('#card .card-composer textarea', 'She signed this morning.');
    await click('#card [data-action=reply]');
    await waitFor('waiting reply', async () => !!findEvent((e) => e.itemId === wDue && e.type === 'message'));
    ok('WT Reply on a waiting card is an event', !!findEvent((e) => e.itemId === wDue && e.type === 'message'), null);
    // Done.
    const dueRev = run(['item', 'show', wDue]).item.contentRev;
    await click('#card [data-action=done]');
    await waitFor(wDue + ' done', async () => run(['item', 'show', wDue]).item.state === 'done');
    const doneW = requests.map((r) => r.body).find((b) => b && b.type === 'done' && b.itemId === wDue);
    ok('WT Done on a waiting card closes it, as an event with the version shown', run(['item', 'show', wDue]).item.state === 'done' && doneW && doneW.seenVersion === dueRev && !!findEvent((e) => e.itemId === wDue && e.type === 'done'), doneW);
    // Bring to queue: open, first in Up next.
    await openWaiting(wCi);
    await waitFor(wCi + ' card', async () => (await card()) === wCi);
    await click('#card [data-action=bring]');
    await waitFor(wCi + ' open', async () => run(['item', 'show', wCi]).item.state === 'open');
    const ciNow = run(['item', 'show', wCi]).item;
    // Slice 7: at the top of its level (today), under any now items, counted at the same moment
    // as the rank was read (the queue's top, for the failure's detail).
    const ciQueue = (runRaw(['snapshot']).queue || []).map((q) => ({ id: q.id, rank: q.rank, level: q.urgencyLevel, state: q.state }));
    const aboveToday = ciQueue.filter((q) => q.level === 'now').length;
    await waitFor(wCi + ' in Up next', async () => js(`[...document.querySelectorAll('#upnext .row-id')].some((x) => x.innerText === ${JSON.stringify(wCi)})`));
    ok('WT Bring to queue puts it at the top of its level in Up next, as a bring event', ciNow.rank === aboveToday + 1 && !!findEvent((e) => e.itemId === wCi && e.type === 'bring') && (await js(`!document.querySelector('#waiting [data-waiting-row="${wCi}"]')`)), { ciNow, aboveToday, queueTop: ciQueue.slice(0, 4), queueTopNow: (runRaw(['snapshot']).queue || []).slice(0, 4).map((q) => ({ id: q.id, rank: q.rank, level: q.urgencyLevel, state: q.state })) });
    const ciCard = await card();
    ok('WT brought back, it keeps its card open', ciCard === wCi, ciCard && ciCard !== wCi ? { card: ciCard, item: run(['item', 'show', ciCard]).item, upnext: await js(`[...document.querySelectorAll('#upnext .row-id')].map((x) => x.innerText)`) } : ciCard);
    // Not mine.
    await openWaiting(wQ);
    await waitFor(wQ + ' card', async () => (await card()) === wQ);
    await click('#card [data-action=drop]');
    await waitFor(wQ + ' dropped', async () => run(['item', 'show', wQ]).item.state === 'dropped');
    ok('WT Not mine on a waiting card drops it, as an event', !!findEvent((e) => e.itemId === wQ && e.type === 'drop'), null);
    // The agent sends an item to waiting: it leaves Up next for Waiting, live.
    const gId = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Ask Priya for the export', why: 'waiting check', urgency: { level: 'today' } })).item;
    await waitFor(gId.id + ' in Up next', async () => js(`[...document.querySelectorAll('#upnext .row-id')].some((x) => x.innerText === ${JSON.stringify(gId.id)})`));
    run(['item', 'wait', gId.id, '--version', String(gId.version)], JSON.stringify({ waitingOn: 'Priya, the export' }));
    await waitFor(gId.id + ' waiting', async () => js(`!!document.querySelector('#waiting [data-waiting-row="${gId.id}"]')`));
    ok('WT mc item wait moves a row from Up next to Waiting, live', (await js(`[...document.querySelectorAll('#upnext .row-id')].every((x) => x.innerText !== ${JSON.stringify(gId.id)})`)), null);
    // A decided question: the agent, how long ago, the decision, Reply and Reopen.
    const dq = run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'Ship the beta on Monday?', why: 'waiting check', urgency: { level: 'today' }, ask: 'Monday or Wednesday?' })).item.id;
    await waitFor(dq + ' in Up next', async () => rowClick(dq));
    await waitFor(dq + ' card', async () => (await card()) === dq);
    await sleep(200);
    await typeInto('#card .card-composer textarea', 'Monday, behind the flag.');
    await click('#card [data-action=decide]');
    await waitFor(dq + ' decided', async () => run(['item', 'show', dq]).item.state === 'decided');
    await waitFor(dq + ' in Waiting', async () => js(`!!document.querySelector('#waiting [data-waiting-row="${dq}"]')`));
    const dRow = await js(`document.querySelector('#waiting [data-waiting-row="${dq}"]').innerText`);
    ok('WT a decided question shows in Waiting: the agent and how long ago it was decided', /on Ada/.test(dRow) && /decided \d+ min ago/.test(dRow), dRow);
    ok('WT and not in Recently closed', (await js(`!!document.querySelector('#closed [data-closed-row="${dq}"]')`)) === false, null);
    await openWaiting(dq);
    await waitFor(dq + ' card from Waiting', async () => (await card()) === dq);
    await sleep(200);
    const dCard = await js(`(() => { const c = document.getElementById('card'); return { acts: [...c.querySelectorAll('.card-composer [data-action]')].filter((b) => !b.hidden).map((b) => b.dataset.action), decision: (c.querySelector('.decision') || {}).innerText || '', text: c.querySelector('.card-main').innerText }; })()`);
    ok('WT the decided card shows the decision, with Reply and Reopen', dCard.acts.includes('reply') && dCard.acts.includes('reopen') && !dCard.acts.includes('decide') && !dCard.acts.includes('done') && /Monday, behind the flag\./.test(dCard.decision) && /Waiting on Ada · decided/.test(dCard.text), dCard);
    // The receipt closes it: it leaves Waiting for Recently closed.
    const dEv = findEvent((e) => e.itemId === dq && e.type === 'decide');
    run(['item', 'close', dq, '--answers', dEv.id], JSON.stringify({ state: 'done', receipt: 'Beta shipped Monday' }));
    await waitFor(dq + ' leaves Waiting', async () => js(`!document.querySelector('#waiting [data-waiting-row="${dq}"]')`));
    ok('WT with its receipt the decided question leaves Waiting for Recently closed', (await js(`!document.querySelector('#waiting [data-waiting-row="${dq}"]')`)) && (await js(`!!document.querySelector('#closed [data-closed-row="${dq}"]')`)), null);
    // The alert rule on a return: an urgent item alerted once, sent to wait, promoted at the top
    // alerts again (banner and notification). Bring to queue, the user's own move, never does.
    await toNext();
    const notes0 = await js('window.__notes.length');
    const hotW = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Prod is down for EU users', why: 'waiting check', urgency: { level: 'now' }, position: 1 })).item;
    await waitFor('first alert ' + hotW.id, async () => js(`!!document.querySelector('#alert [data-alert-open="${hotW.id}"]')`), 8000);
    const notes1 = await js('window.__notes.length');
    await click('#alert button:not(.primary)');
    await waitFor('alert dismissed', async () => js(`!document.querySelector('#alert [data-alert-open="${hotW.id}"]')`));
    const hv = run(['item', 'show', hotW.id]).item;
    run(['item', 'wait', hotW.id, '--version', String(hv.version)], JSON.stringify({ waitingOn: 'the on-call rotation' }));
    await waitFor(hotW.id + ' waiting', async () => js(`!!document.querySelector('#waiting [data-waiting-row="${hotW.id}"]')`));
    run(['item', 'promote', hotW.id], JSON.stringify({ reason: 'on-call handed it back', position: 1 }));
    await waitFor('second alert ' + hotW.id, async () => js(`!!document.querySelector('#alert [data-alert-open="${hotW.id}"]')`), 8000);
    ok('WT promoted at the top, an urgent item alerts again (banner and notification)', notes1 > notes0 && (await js(`!!document.querySelector('#alert [data-alert-open="${hotW.id}"]')`)) && (await js('window.__notes.length')) > notes1, { notes0, notes1, now: await js('window.__notes.length') });
    await click('#alert button:not(.primary)');
    await waitFor('alert dismissed again', async () => js(`!document.querySelector('#alert [data-alert-open="${hotW.id}"]')`));
    const hv2 = run(['item', 'show', hotW.id]).item;
    run(['item', 'wait', hotW.id, '--version', String(hv2.version)], JSON.stringify({ waitingOn: 'the on-call rotation' }));
    await openWaiting(hotW.id);
    await waitFor(hotW.id + ' card', async () => (await card()) === hotW.id);
    const notes2 = await js('window.__notes.length');
    await click('#card [data-action=bring]');
    await waitFor(hotW.id + ' brought', async () => run(['item', 'show', hotW.id]).item.state === 'open');
    await sleep(1200);
    const brought = run(['item', 'show', hotW.id]).item;
    ok('WT Bring to queue on an urgent item: rank 1, no banner, no notification', brought.rank === 1 && (await js(`!document.querySelector('#alert [data-alert-open="${hotW.id}"]')`)) && (await js('window.__notes.length')) === notes2, { rank: brought.rank, notes2, now: await js('window.__notes.length') });
    // A waiting item the agent added with no why and no urgency: its row and card show no why
    // line, and brought back it still has none.
    const bare = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Courier pickup for the returns', state: 'waiting', waitingOn: 'the courier' })).item.id;
    await openWaiting(bare);
    await waitFor(bare + ' card', async () => (await card()) === bare);
    const bareCard = async () => js(`(() => { const c = document.getElementById('card'), row = document.querySelector('#waiting [data-waiting-row="${bare}"]');
      return { why: c.querySelectorAll('.why').length, title: (c.querySelector('h2, .card-title') || {}).innerText || '', on: (c.querySelector('.waiting-on') || {}).innerText || '', row: row ? row.innerText : null }; })()`);
    const bare1 = await bareCard();
    ok('WT a waiting item with no why: no why line on its card, its row and card otherwise whole', bare1.why === 0 && /Courier pickup/.test(bare1.row || '') && /the courier/.test(bare1.row || '') && /the courier/.test(bare1.on), bare1);
    await shot('waiting-no-why-card');
    await click('#card [data-action=bring]');
    await waitFor(bare + ' brought', async () => run(['item', 'show', bare]).item.state === 'open');
    await waitFor(bare + ' in Up next', async () => js(`[...document.querySelectorAll('#upnext .row-id')].some((x) => x.innerText === ${JSON.stringify(bare)})`));
    const bare2 = await bareCard();
    ok('WT brought back with no why: allowed, and the card still has no why line', run(['item', 'show', bare]).item.why === '' && (await card()) === bare && bare2.why === 0, bare2);
    run(['item', 'close', bare], JSON.stringify({ state: 'withdrawn', receipt: 'waiting check' }));
    run(['item', 'close', hotW.id], JSON.stringify({ state: 'done', receipt: 'waiting check' }));
    run(['item', 'close', gId.id], JSON.stringify({ state: 'done', receipt: 'waiting check' }));
    run(['item', 'close', wCi], JSON.stringify({ state: 'done', receipt: 'waiting check' }));
    await click('#waiting-toggle');
  }

  // --- JK: ⌘J/⌘K step through every row shown, across the sections, in display order ---------
  {
    await toNext();
    await click('#filters [data-filter=all]');
    await typeInto('#search', '');
    await js('document.activeElement && document.activeElement.blur()');
    // The rows on screen, in display order (folded Waiting and the closed rows behind Show all
    // are not drawn).
    const shownIds = () => js(`[...document.querySelectorAll('#doing .row, #upnext .row, #deferred .row, #waiting:not([hidden]) .row, #closed .row')].filter((b) => b.getClientRects().length).map((b) => b.querySelector('.row-id').innerText)`);
    const ids = (sel) => js(`[...document.querySelectorAll(${JSON.stringify(sel)})].filter((b) => b.getClientRects().length).map((b) => b.querySelector('.row-id').innerText)`);
    const press = async (k) => {
      const before = await card();
      await key(k, 4, { code: 'Key' + k.toUpperCase(), windowsVirtualKeyCode: k === 'j' ? 74 : 75 });
      // A stop (first or last row) changes nothing: wait a little, quietly, then read.
      for (let t = 0; t < 1200 && (await card()) === before; t += 100) await sleep(100);
      await sleep(150);
      return card();
    };
    const openAny = async (id) => {
      await js(`(() => { const r = [...document.querySelectorAll('#list .row')].find((b) => b.getClientRects().length && b.querySelector('.row-id').innerText === ${JSON.stringify(id)}); r && r.click(); })()`);
      await waitFor('card ' + id, async () => (await card()) === id);
    };
    // Two waiting items and one in Later, so every section has rows.
    const jw1 = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'JK wait one', state: 'waiting', waitingOn: 'Ana' })).item.id;
    const jw2 = run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'JK wait two', why: 'jk', state: 'waiting', waitingOn: 'Bo', ask: 'Which?' })).item.id;
    const jl = run(['item', 'add'], JSON.stringify({ kind: 'review', title: 'JK later', why: 'jk', urgency: { level: 'whenever' } })).item.id;
    await openRow(jl);
    await click('#card .card-composer [data-action=later]');
    await waitFor('later choices', async () => js(`!!document.querySelector('#card .later-choices [data-action=later]')`));
    await click('#card .later-choices [data-action=later]');
    await waitFor('Later row ' + jl, async () => (await ids('#deferred .row')).includes(jl));
    await unfoldWaiting();
    await waitFor('waiting rows', async () => (await ids('#waiting .row')).includes(jw2));
    const up = await ids('#doing .row, #upnext .row');
    const later = await ids('#deferred .row');
    const wait = await ids('#waiting .row');
    // The place on an Up next row is its place in the whole Up next list (no filter, no
    // search), not the stored rank: a Later item ranked between two Up next items leaves no
    // gap. Doing rows show none. The numbers run on across the level headers (slice 7).
    const placeMap = () => js(`Object.fromEntries([...document.querySelectorAll('#upnext .row')].map((b) => [b.querySelector('.row-id').innerText, b.querySelector('.rank').innerText]))`);
    const upRanks = (await ids('#upnext .row')).map((id) => run(['item', 'show', id]).item.rank);
    const laterRanks = later.map((id) => run(['item', 'show', id]).item.rank);
    const between = laterRanks.some((r) => upRanks.some((u) => u < r) && upRanks.some((u) => u > r));
    const pm1 = await placeMap();
    const p1 = Object.values(pm1);
    const doingPlaces = await js(`[...document.querySelectorAll('#doing .row .rank')].map((x) => x.innerText)`);
    ok('JK a Later item ranked between two Up next items: the Up next places read 1..N with no gap; Doing rows show none', between && p1.length > 0 && p1.every((t, i) => t === String(i + 1)) && doingPlaces.every((t) => t === ''), { p1, upRanks, laterRanks, doingPlaces });
    // From the last Up next row, ⌘J opens the first Later row; ⌘K goes back.
    await openAny(up[up.length - 1]);
    const j1 = await press('j');
    ok('JK from the last Up next row, ⌘J opens the first Later row', j1 === later[0], { j1, later });
    ok('JK ⌘K from there returns to the last Up next row', (await press('k')) === up[up.length - 1], await card());
    // ⌘K from the first Waiting row: the last row above it (Later's last).
    await openAny(wait[0]);
    const k1 = await press('k');
    ok('JK ⌘K from the first Waiting row opens the last row above it', k1 === later[later.length - 1], { k1, later });
    // Every stop, top to bottom, is the rows shown, in order, ending at the last. Recently
    // closed shows its latest few (the rest, behind Show all, are not stops).
    if ((await js(`document.getElementById('closed-all').getAttribute('aria-expanded')`)) === 'true') await click('#closed-all');
    const walk = async () => {
      await toGeneral();
      const seen = [await press('j')];
      for (let i = 0; i < 200; i++) {
        const c = await press('j');
        if (c === seen[seen.length - 1]) break;
        seen.push(c);
      }
      return seen;
    };
    const all1 = await shownIds();
    const seen1 = await walk();
    const hiddenClosed = (run(['export']).items || []).filter((it) => ['done', 'dropped', 'withdrawn'].includes(it.state) && !all1.includes(it.id)).length;
    ok('JK from General ⌘J starts at the top and stops at every row shown, in display order, to the last (closed rows behind Show all skipped)', seen1.join() === all1.join() && hiddenClosed > 0, { seen1, all1, hiddenClosed });
    ok('JK at the last row ⌘J stays', (await press('j')) === all1[all1.length - 1], await card());
    await toGeneral();
    await press('j');
    ok('JK at the first row ⌘K stays (General is not a stop)', (await press('k')) === all1[0] && !(await onGeneral()), await card());
    // Later empty (here by a search: the item put back, the other Later rows not matching),
    // Waiting unfolded: the last Up next row goes to the first Waiting row.
    await openAny(jl);
    await click('#card [data-action=putback]');
    await waitFor(jl + ' back in Up next', async () => (await ids('#upnext .row')).includes(jl));
    await typeInto('#search', 'JK');
    await waitFor('search JK', async () => (await ids('#upnext .row')).join() === jl && !(await ids('#deferred .row')).length);
    const waitJK = await ids('#waiting .row');
    await openAny(jl);
    await js('document.activeElement && document.activeElement.blur()');
    const j2 = await press('j');
    ok('JK with Later empty and Waiting unfolded, the last Up next row goes to the first Waiting row', j2 === waitJK[0] && waitJK.length === 2, { j2, waitJK });
    await typeInto('#search', '');
    await js('document.activeElement && document.activeElement.blur()');
    await waitFor('search cleared', async () => (await ids('#upnext .row')).length > 1);
    // Waiting folded: a card left open from it is not a stop, so ⌘J goes to the top; nothing
    // unfolds.
    await unfoldWaiting();
    const w0 = (await ids('#waiting .row'))[0];
    await openAny(w0);
    await click('#waiting-toggle');
    await waitFor('waiting folded', async () => (await js(`document.getElementById('waiting-toggle').getAttribute('aria-expanded')`)) === 'false');
    const pinnedFolded = await card();
    const top = (await shownIds())[0];
    const j3 = await press('j');
    ok('JK a card whose row is not shown (Waiting folded): ⌘J goes to the top', pinnedFolded === w0 && j3 === top, { pinnedFolded, j3, top });
    // With Waiting folded, the row before it goes on to Recently closed.
    const later2 = await ids('#deferred .row');
    const before = later2.length ? later2[later2.length - 1] : (await ids('#doing .row, #upnext .row')).pop();
    await openAny(before);
    const closed = await ids('#closed .row');
    const j4 = await press('j');
    ok('JK with Waiting folded, ⌘J skips it to the first Recently closed row, Waiting still folded', j4 === closed[0] && (await js(`document.getElementById('waiting-toggle').getAttribute('aria-expanded')`)) === 'false', { before, j4, closed: closed.slice(0, 3) });
    // A kind filter: only the rows it shows are stops (Up next and Waiting by kind).
    await unfoldWaiting();
    const pmAll = await placeMap();
    await click('#filters [data-filter=question]');
    await sleep(300);
    const all2 = await shownIds();
    const pm2 = await placeMap();
    const keeps = Object.entries(pm2).every(([id, t]) => pmAll[id] === t);
    const skips = Object.values(pm2).some((t, i) => t !== String(i + 1));
    ok('JK with a kind filter on, each shown Up next row keeps its unfiltered place (the numbers may skip)', Object.keys(pm2).length > 0 && keeps, { pm2, pmAll, skips });
    const seen2 = await walk();
    const queueAndWaiting = [...(await ids('#doing .row, #upnext .row')), ...(await ids('#waiting .row'))];
    const kinds = queueAndWaiting.map((id) => run(['item', 'show', id]).item.kind);
    ok('JK with a kind filter on, the stops are the rows it shows, and Up next and Waiting stops are all of that kind', seen2.join() === all2.join() && seen2.includes(jw2) && !seen2.includes(jw1) && kinds.every((k) => k === 'question'), { seen2, all2, kinds });
    await click('#filters [data-filter=all]');
    await click('#waiting-toggle');
    for (const id of [jw1, jw2, jl]) run(['item', 'close', id], JSON.stringify({ state: 'withdrawn', receipt: 'jk check' }));
  }

  // --- PV: a picture from the agent (slice 6): mc say --image; the thread shows it on the Mac and
  // the phone, fetched with the token as a data: URL; a click opens it full size, Back returns;
  // an expired or missing picture says "picture expired". --------------------------------------
  {
    // Watched from before the item is added: the card on screen may be the new top item and
    // fetch its picture at once.
    await send('Fetch.enable', { patterns: fetchPatterns.concat([{ urlPattern: '*/uploads/*', requestStage: 'Request' }]) });
    const picSrc = path.join(tmp, 'picsrc');
    fs.mkdirSync(picSrc);
    const chart = path.join(picSrc, 'p95-latency.png');
    fs.writeFileSync(chart, chartPng(720, 405, [0.32, 0.35, 0.93, 0.41, 0.36, 0.34, 0.33], [62, 224, 143]));
    const chart2 = path.join(picSrc, 'errors.png');
    fs.writeFileSync(chart2, chartPng(480, 270, [0.2, 0.25, 0.6, 0.22, 0.18], [110, 170, 240]));
    const fake = path.join(picSrc, 'notes.png');
    fs.writeFileSync(fake, 'not a picture');
    const pItem = run(['item', 'add'], JSON.stringify({ kind: 'do', title: "Check the API latency after Tuesday's deploy", why: 'p95 doubled for an hour', urgency: { level: 'today' }, position: 1 })).item.id;
    const say = (args, body) => run(['say'].concat(args), JSON.stringify(body));
    say([], { itemId: pItem, text: 'Pulled the gateway metrics for the last 7 days.' });
    const withPic = say(['--image', chart], { itemId: pItem, text: "p95 latency by day. The spike is Tuesday 14:00-15:00, the hour after the deploy; it is back to normal since." });
    const refused = say(['--image', fake], { itemId: pItem, text: 'Refused' });
    const noWords = say(['--image', chart], { itemId: pItem, text: '' });
    ok('PV mc say --image stores the picture; a non-picture or no words fails and writes nothing', !!(withPic.message && withPic.message.images && withPic.message.images.length === 1) && refused.exit === 2 && noWords.exit === 2 && fs.readdirSync(path.join(state, 'uploads')).length === 1, { withPic, refused, noWords });
    const picName = withPic.message.images[0];
    // General: two pictures in one message. Another item's thread: one past its 7 days (its
    // time moved back 8 days), one whose file is gone.
    const two = say(['--image', chart2, '--image', chart], { text: 'Errors and latency side by side.' });
    const eItem = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Old charts', why: 'expiry', urgency: { level: 'whenever' } })).item.id;
    const old = say(['--image', chart2], { itemId: eItem, text: 'Last week\'s chart.' });
    const gone = say(['--image', chart2], { itemId: eItem, text: 'A chart whose file was removed.' });
    // One the hub would never answer like this (answered by the check): 200, but JSON.
    const odd = say(['--image', chart2], { itemId: eItem, text: 'A picture answered as JSON.' });
    fakeDocs['/uploads/' + odd.message.images[0]] = { html: '<img src=x onerror="window.__pwned = 10">' };
    const oldAt = new Date(Date.now() - 8 * 24 * 3600 * 1000).toISOString().replace(/\.\d+Z$/, '.000Z');
    execFileSync('sqlite3', [state + '/mc.db', `UPDATE messages SET at = '${oldAt}' WHERE id = '${old.message.id}';`]);
    fs.rmSync(path.join(state, 'uploads', gone.message.images[0]));
    await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
    await toNext();
    await click('#filters [data-filter="all"]');
    await waitFor('row ' + pItem, async () => rowClick(pItem));
    const thumbOk = await waitFor('the thumbnail', async () => (await card()) === pItem && js(`(() => { const i = document.querySelector('#card .msg-pic img.pic-thumb'); return !!i && i.src.startsWith('data:image/png;base64,') && i.complete && i.naturalWidth === 720; })()`), 6000);
    await sleep(300);
    const thumb = await js(`(() => {
      const b = document.querySelector('#card .msg-pic');
      const r = b.querySelector('img').getBoundingClientRect();
      const br = b.getBoundingClientRect();
      const msg = b.closest('[data-msg]');
      return { name: b.dataset.pic, w: Math.round(r.width), h: Math.round(r.height), snug: Math.round(br.width - r.width) <= 2 && Math.round(br.height - r.height) <= 2, text: msg.querySelector('.msg-text').innerText, from: msg.classList.contains('from-agent') };
    })()`);
    const upReqs = requests.filter((r) => r.path.startsWith('/uploads/'));
    ok('PV the thread shows the picture as a thumbnail (data: URL) under its words, from the agent', thumbOk && thumb.name === picName && thumb.from && thumb.snug && /Tuesday 14:00/.test(thumb.text) && thumb.w <= 240 && thumb.h <= 180 && thumb.w > 100, thumb);
    ok('PV the picture is fetched with the token', upReqs.length >= 1 && upReqs.every((r) => r.auth), upReqs);
    await shot('pic-wide-thread');
    // Full size in the docs pane, in place of the card; Esc back to the card.
    await click('#card .msg-pic');
    const fullOk = await waitFor('the full picture', async () => js(`(() => { const d = document.getElementById('docs'); const i = d.querySelector('img.pic-full'); return !d.hidden && !!i && i.complete && i.naturalWidth === 720 && d.querySelector('.docs-title').innerText === 'Picture from Ada'; })()`));
    await sleep(200);
    const full = await js(`(() => { const i = document.querySelector('#docs img.pic-full'); const r = i.getBoundingClientRect(); return { w: Math.round(r.width), sub: document.querySelector('#docs .docs-sub').innerText, card: getComputedStyle(document.getElementById('card')).visibility }; })()`);
    ok('PV a click opens the picture full size in place of the card', fullOk && full.w === 720 && full.card === 'hidden' && /kept 7 days/.test(full.sub), full);
    await shot('pic-wide-full');
    await key('Escape', 0, { code: 'Escape', windowsVirtualKeyCode: 27 });
    await waitFor('back to the card', async () => js(`document.getElementById('docs').hidden`));
    ok('PV Esc returns to the card', (await js(`document.getElementById('docs').hidden`)) && (await card()) === pItem, null);
    // The old one and the removed one say "picture expired".
    await waitFor('row ' + eItem, async () => rowClick(eItem));
    const expOk = await waitFor('expired pictures', async () => (await card()) === eItem && js(`(() => {
      const m = (id) => document.querySelector('#card [data-msg="' + id + '"]');
      const old = m(${JSON.stringify(old.message.id)}), gone = m(${JSON.stringify(gone.message.id)});
      return !!old && !!gone && !!old.querySelector('.pic-gone') && old.querySelector('.pic-gone').innerText === 'picture expired' && !old.querySelector('.msg-pic')
        && !!gone.querySelector('.pic-gone') && gone.querySelector('.pic-gone').innerText === 'picture expired' && !gone.querySelector('.msg-pic');
    })()`), 6000);
    ok('PV a picture past its 7 days and a removed one say "picture expired"', expOk, await text('#card .thread'));
    const oddOk = await waitFor('the odd answer', async () => js(`(() => { const m = document.querySelector('#card [data-msg="${odd.message.id}"]'); return !!m && !m.querySelector('.msg-pic') && !!m.querySelector('.pic-note') && m.querySelector('.pic-note').innerText === 'picture could not load'; })()`));
    ok('PV an answer that is not a picture type is not shown: "picture could not load"', oddOk && (await js(`window.__pwned === undefined`)), await text('#card .thread'));
    delete fakeDocs['/uploads/' + odd.message.images[0]];
    ok('PV a picture past its 7 days is not even fetched', !requests.some((r) => r.path === '/uploads/' + old.message.images[0]), requests.filter((r) => r.path.startsWith('/uploads/')).map((r) => r.path));
    await shot('pic-wide-expired');
    // General: two thumbnails in their order.
    await toGeneral();
    const genOk = await waitFor('general pictures', async () => js(`(() => {
      const two = document.querySelector('#general [data-msg="${two.message.id}"]');
      return !!two && two.querySelectorAll('.msg-pic img').length === 2 && [...two.querySelectorAll('.msg-pic img')].every((i) => i.src.startsWith('data:image/png') && i.complete);
    })()`), 6000);
    const order = await js(`[...document.querySelectorAll('#general [data-msg="${two.message.id}"] .msg-pic')].map((b) => b.dataset.pic)`);
    ok('PV General: two pictures in one message, in their order', genOk && JSON.stringify(order) === JSON.stringify(two.message.images), { order, want: two.message.images });
    const atBottom = await js(`(() => { const p = document.querySelector('#general .thread-pane'); return p.scrollHeight - p.scrollTop - p.clientHeight <= 4; })()`);
    ok('PV a thread opened at its newest message stays there once its pictures show', atBottom, null);
    await shot('pic-wide-general');
    // The second of two opens as "2 of 2"; the browser Back returns to General.
    await click(`#general [data-msg="${two.message.id}"] .msg-pic[data-pic="${two.message.images[1]}"]`);
    await waitFor('picture 2 of 2', async () => /^2 of 2/.test((await text('#docs .docs-sub')) || ''));
    const twoOf = await text('#docs .docs-sub');
    await js('history.back()');
    await waitFor('back to General', async () => js(`document.getElementById('docs').hidden`));
    ok('PV the second picture opens as 2 of 2; Back returns to General', /^2 of 2/.test(twoOf || '') && (await onGeneral()), twoOf);

    // The phone: the thumbnail in the card's thread, full screen on a click, back to the card.
    await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
    await sleep(400);
    await js(`window.scrollTo(0, 0)`);
    await waitFor('phone row ' + pItem, async () => rowClick(pItem));
    const phoneThumb = await waitFor('phone thumbnail', async () => (await card()) === pItem && js(`document.body.classList.contains('m-card') && (() => { const i = document.querySelector('#card .msg-pic img'); return !!i && i.complete && i.getBoundingClientRect().width > 100; })()`));
    await js(`(() => { const p = document.querySelector('#card .thread-pane'); p.scrollTop = p.scrollHeight; })()`);
    await sleep(300);
    ok('PV phone: the thumbnail shows in the thread', phoneThumb, null);
    await shot('pic-phone-thread');
    await click('#card .msg-pic');
    await waitFor('phone full picture', async () => js(`(() => { const i = document.querySelector('#docs img.pic-full'); return !document.getElementById('docs').hidden && !!i && i.complete; })()`));
    await sleep(200);
    const phoneFull = await js(`(() => { const r = document.getElementById('docs').getBoundingClientRect(); const i = document.querySelector('#docs img.pic-full').getBoundingClientRect(); return { full: Math.round(r.width) === 390 && Math.round(r.height) === 844, fits: i.width <= 390 && i.width > 300 }; })()`);
    ok('PV phone: the picture opens full screen, fitted to the width', phoneFull.full && phoneFull.fits, phoneFull);
    await shot('pic-phone-full');
    await js('history.back()');
    await waitFor('phone back to the card', async () => js(`document.getElementById('docs').hidden`));
    ok('PV phone: back returns to the card', (await card()) === pItem && (await js(`document.body.classList.contains('m-card')`)), null);
    await js('history.back()');
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));
    await send('Emulation.clearDeviceMetricsOverride');
    await send('Fetch.enable', { patterns: fetchPatterns });
    await sleep(300);
    run(['item', 'close', pItem], JSON.stringify({ state: 'done', receipt: 'pictures check' }));
    run(['item', 'close', eItem], JSON.stringify({ state: 'done', receipt: 'pictures check' }));
  }

  // --- AT: the user's pictures and links in messages (slice 6). Links: https and codex are
  // links showing the whole URL, http, a user name and markdown syntax are not, a local path is
  // text in a tab, HTML is text. Attaching: the paperclip's picker, paste and a drop on the
  // reply box upload at once with the token; thumbnails with remove; the draft keeps them over a
  // reload; refusals say why; Reply waits for uploads; a Reply may be a picture alone. Decide:
  // the pictures go with the words and show under the decision; a quick answer leaves them in
  // the box. --------------------------------------------------------------------------------
  {
    const b64 = (buf) => buf.toString('base64');
    const shotPng = b64(chartPng(640, 360, [0.5, 0.62, 0.48, 0.81, 0.77, 0.9], [245, 179, 66]));
    const smallPng = b64(chartPng(320, 180, [0.3, 0.7, 0.5], [110, 170, 240]));
    // Files made in the page from those bytes; `attachVia` hands them over as the paperclip's
    // picker, a paste or a drop on the box would.
    await js(`window.__files = (list) => list.map(([b, name, type]) => new File([Uint8Array.from(atob(b), (c) => c.charCodeAt(0))], name, { type }));
      window.__dt = (list) => { const dt = new DataTransfer(); for (const f of window.__files(list)) dt.items.add(f); return dt; };
      true`);
    const attachVia = (how, scope, list) => js(`(() => {
      const comp = document.querySelector(${JSON.stringify(scope)} + ' .composer');
      const dt = window.__dt(${JSON.stringify(list)});
      if (${JSON.stringify(how)} === 'pick') { const f = comp.querySelector('input[type=file]'); f.files = dt.files; f.dispatchEvent(new Event('change')); }
      else if (${JSON.stringify(how)} === 'paste') comp.querySelector('textarea').dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
      else comp.dispatchEvent(new DragEvent('drop', { dataTransfer: dt, bubbles: true, cancelable: true }));
      return true;
    })()`);
    const tray = (scope) => js(`[...document.querySelectorAll(${JSON.stringify(scope)} + ' .tray-pic')].map((t) => ({ up: t.classList.contains('is-up'), bad: t.classList.contains('is-bad'), img: !!(t.querySelector('img.tray-img') && t.querySelector('img.tray-img').src.startsWith('data:image/')), name: t.dataset.pic, note: (t.querySelector('.tray-error, .tray-progress') || {}).innerText || '' }))`);
    const trayReady = (scope, n) => waitFor(n + ' ready in the tray', async () => { const t = await tray(scope); return t.length === n && t.every((x) => !x.up && !x.bad && x.img && /^[0-9a-f]{32}\.png$/.test(x.name)); }, 8000);
    await send('Fetch.enable', { patterns: fetchPatterns.concat([{ urlPattern: '*/uploads*', requestStage: 'Request' }]) });
    await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
    await toNext();
    await click('#filters [data-filter="all"]');

    // Links in a message from the agent.
    const lItem = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Review the rollout notes', why: 'links in a message', urgency: { level: 'today' }, position: 1 })).item.id;
    const linkText = 'Rollout notes: https://github.com/acme/app/pull/42. Thread in codex://threads/7f3a-rollout, and the log is at ~/Development/app/logs/rollout.log:120. Not links: http://example.com, https://github.com@evil.example, [the dashboard](https://grafana.example.com/d/abc) and <b>bold</b>.';
    run(['say'], JSON.stringify({ itemId: lItem, text: linkText }));
    await waitFor('row ' + lItem, async () => rowClick(lItem));
    const linksOk = await waitFor('message links', async () => (await card()) === lItem && js(`!!document.querySelector('#card .msg.from-agent .msg-link')`), 6000);
    const links = await js(`(() => { const m = [...document.querySelectorAll('#card .msg.from-agent')].pop(); return { text: m.querySelector('.msg-text').textContent, links: [...m.querySelectorAll('.msg-text a')].map((a) => ({ cls: a.className, href: a.getAttribute('href'), text: a.textContent, target: a.target, rel: a.rel })), bold: !!m.querySelector('.msg-text b') }; })()`);
    const wantLinks = [
      { cls: 'msg-link', href: 'https://github.com/acme/app/pull/42', text: 'https://github.com/acme/app/pull/42', target: '_blank', rel: 'noopener noreferrer' },
      { cls: 'msg-link', href: 'codex://threads/7f3a-rollout', text: 'codex://threads/7f3a-rollout', target: '_blank', rel: 'noopener noreferrer' },
      { cls: 'msg-link', href: 'https://grafana.example.com/d/abc', text: 'https://grafana.example.com/d/abc', target: '_blank', rel: 'noopener noreferrer' },
    ];
    ok('AT https and codex in a message are links showing the whole URL, a trailing . left out, with noreferrer', linksOk && JSON.stringify(links.links) === JSON.stringify(wantLinks), links.links);
    ok('AT http, a user name in the URL, markdown syntax, a local path in a tab and HTML stay text; the text is unchanged', links.text === linkText && !links.bold, links);
    await shot('links-wide');
    // Trailing punctuation (hotfix, as GitHub's autolinker): left out of the link, kept as text
    // after it; a ) only when it has no ( in the link. One case per line.
    const tailCases = [
      ['https://github.com/acme/app/pull/623: the cutover check', 'https://github.com/acme/app/pull/623', ': the cutover check'],
      ['(see https://x.example/y)', 'https://x.example/y', ')'],
      ['https://en.wikipedia.org/wiki/A_(b)', 'https://en.wikipedia.org/wiki/A_(b)', ''],
      ['https://x.example/y?a=1,', 'https://x.example/y?a=1', ','],
      ['https://x.example/y.', 'https://x.example/y', '.'],
      ['https://x.example/y...', 'https://x.example/y', '...'],
      // One backtick (a pair is inline code now, where nothing is a link: block CB).
      ['https://x.example/y`', 'https://x.example/y', '`'],
      ['codex://threads/abc.', 'codex://threads/abc', '.'],
      ['https://x.example/z!?;\'"*>]).', 'https://x.example/z', '!?;\'"*>]).'],
      ['/docs/notes.md: read it', '/docs/notes.md', ': read it'],
    ];
    run(['say'], JSON.stringify({ itemId: lItem, text: tailCases.map((c) => c[0]).join('\n') }));
    const tailOk = await waitFor('the punctuation message', async () => js(`[...document.querySelectorAll('#card .msg.from-agent .msg-text')].some((t) => t.textContent.includes('pull/623: the cutover'))`), 6000);
    const tails = await js(`(() => { const t = [...document.querySelectorAll('#card .msg.from-agent .msg-text')].find((x) => x.textContent.includes('pull/623: the cutover')); return { whole: t.textContent, links: [...t.querySelectorAll('a')].map((a) => { const n = a.nextSibling; return { href: a.getAttribute('href'), text: a.textContent, after: n && n.nodeType === 3 ? n.textContent.split('\\n')[0] : '' }; }) }; })()`);
    const tailWant = tailCases.map((c) => ({ href: c[1], text: c[1], after: c[2] }));
    ok('AT trailing : , . ; ! ? \' " ` * > ] and an unbalanced ) are left out of links and stay as text after them; a balanced ) and a doc link\'s name stay whole', tailOk && JSON.stringify(tails.links) === JSON.stringify(tailWant) && tails.whole === tailCases.map((c) => c[0]).join('\n'), tails.links.filter((l, i) => JSON.stringify(l) !== JSON.stringify(tailWant[i])));

    // Attaching on the Mac: the paperclip's picker, then paste and a drop on the box.
    const aItem = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Fix the empty state on the billing page', why: 'a screenshot from the user', urgency: { level: 'today' }, position: 1 })).item.id;
    await waitFor('row ' + aItem, async () => rowClick(aItem));
    await waitFor('card ' + aItem, async () => (await card()) === aItem);
    const upBefore = requests.filter((r) => r.path === '/uploads').length;
    await attachVia('pick', '#card', [[shotPng, 'billing.png', 'image/png']]);
    const picked = await trayReady('#card', 1);
    const ups = requests.filter((r) => r.path === '/uploads');
    ok('AT a picked picture uploads at once, with the token, and shows as a thumbnail', picked && ups.length === upBefore + 1 && ups.every((r) => r.auth), { tray: await tray('#card'), ups: ups.length - upBefore });
    await attachVia('paste', '#card', [[smallPng, 'image.png', 'image/png']]);
    await trayReady('#card', 2);
    await attachVia('drop', '#card', [[smallPng, 'dropped.png', 'image/png']]);
    const three = await trayReady('#card', 3);
    ok('AT paste and a drop on the reply box attach too', three, await tray('#card'));
    await shot('attach-wide-box');
    // Remove one; the other two stay, in order.
    const names = (await tray('#card')).map((t) => t.name);
    await click('#card .tray-pic:nth-child(2) [data-action="remove-pic"]');
    const afterRemove = (await tray('#card')).map((t) => t.name);
    ok('AT a thumbnail can be removed before sending', JSON.stringify(afterRemove) === JSON.stringify([names[0], names[2]]), { names, afterRemove });
    // A drop outside the reply box does nothing; the page stays.
    const href = await js('location.href');
    await js(`document.getElementById('list').dispatchEvent(new DragEvent('drop', { dataTransfer: window.__dt([[${JSON.stringify(smallPng)}, 'x.png', 'image/png']]), bubbles: true, cancelable: true }))`);
    await sleep(300);
    ok('AT a drop outside the reply box attaches nothing', (await tray('#card')).length === 2 && (await js('location.href')) === href, null);
    // Refusals: not a picture by its type, by its content (the hub's word), a fifth picture.
    await attachVia('pick', '#card', [['aGVsbG8=', 'notes.txt', 'text/plain']]);
    const typeHint = await text('#card .decide-hint');
    await attachVia('pick', '#card', [['aGVsbG8gd29ybGQ=', 'fake.png', 'image/png']]);
    const badOk = await waitFor('the refused upload', async () => (await tray('#card')).some((t) => t.bad && /by its content/.test(t.note)), 6000);
    const replyOff = await js(`(() => { const b = document.querySelector('#card .card-composer [data-action="reply"]'); return b.disabled && document.querySelector('#card .card-composer .sending-note').innerText; })()`);
    ok('AT a file that is not a picture is refused with a reason, by its type or by the hub from its content', /^Not attached: notes\.txt is not a PNG, JPEG, GIF or WebP picture$/.test(typeHint || '') && badOk && replyOff === 'Remove the picture that failed', { typeHint, tray: await tray('#card'), replyOff });
    await click('#card .tray-pic.is-bad [data-action="remove-pic"]');
    await attachVia('pick', '#card', [[smallPng, 'a.png', 'image/png'], [smallPng, 'b.png', 'image/png'], [smallPng, 'c.png', 'image/png']]);
    await waitFor('four in the tray', async () => (await tray('#card')).filter((t) => !t.up).length === 4, 8000);
    const fifthHint = await text('#card .decide-hint');
    ok('AT at most 4 pictures in one message', (await tray('#card')).length === 4 && /at most 4 pictures/.test(fifthHint || ''), { fifthHint, tray: await tray('#card') });
    await click('#card .tray-pic:nth-child(4) [data-action="remove-pic"]');
    await click('#card .tray-pic:nth-child(3) [data-action="remove-pic"]');
    // Reply waits until an upload finishes: held answers.
    await send('Fetch.enable', { patterns: fetchPatterns.concat([{ urlPattern: '*/uploads', requestStage: 'Response' }]) });
    delayAnswers = 1500;
    await attachVia('pick', '#card', [[smallPng, 'slow.png', 'image/png']]);
    await sleep(300);
    const waiting = await js(`(() => { const b = document.querySelector('#card .card-composer [data-action="reply"]'); return { off: b.disabled, note: document.querySelector('#card .card-composer .sending-note').innerText }; })()`);
    // Enter while it uploads: nothing sent.
    const upMsgs = requests.filter((r) => r.path === '/events' && r.body && r.body.type === 'message').length;
    await js(`document.querySelector('#card .card-composer textarea').focus()`);
    await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
    await sleep(200);
    waiting.enterSent = requests.filter((r) => r.path === '/events' && r.body && r.body.type === 'message').length - upMsgs;
    await waitFor('the slow upload', async () => (await tray('#card')).length === 3 && (await tray('#card')).every((t) => !t.up), 8000);
    delayAnswers = 0;
    await send('Fetch.enable', { patterns: fetchPatterns.concat([{ urlPattern: '*/uploads*', requestStage: 'Request' }]) });
    ok('AT Reply and Enter wait while a picture uploads', waiting.off && waiting.note === 'Uploading pictures…' && waiting.enterSent === 0, waiting);
    await click('#card .tray-pic:nth-child(3) [data-action="remove-pic"]');
    // The draft keeps its pictures over a reload.
    const kept = (await tray('#card')).map((t) => t.name);
    await send('Page.reload');
    await waitFor('rows after reload', async () => js(`!!document.querySelector('#list .row')`), 8000);
    await waitFor('row ' + aItem, async () => rowClick(aItem));
    const restored = await waitFor('the tray after reload', async () => { const t = await tray('#card'); return t.length === 2 && t.every((x) => x.img); }, 8000);
    ok('AT the draft keeps its pictures across a reload', restored && JSON.stringify((await tray('#card')).map((t) => t.name)) === JSON.stringify(kept), { kept, now: await tray('#card') });
    // A Reply with pictures and no words reaches the thread and the agent.
    await js(`window.__dt = (list) => { const dt = new DataTransfer(); for (const f of list.map(([b, name, type]) => new File([Uint8Array.from(atob(b), (c) => c.charCodeAt(0))], name, { type }))) dt.items.add(f); return dt; }; true`);
    // Sent with Enter: pictures and no words.
    await js(`document.querySelector('#card .card-composer textarea').focus()`);
    await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
    const sentOk = await waitFor('the sent pictures', async () => js(`(() => { const m = [...document.querySelectorAll('#card .msg.from-user')].pop(); return !!m && m.querySelectorAll('.msg-pic img').length === 2 && [...m.querySelectorAll('.msg-pic img')].every((i) => i.complete && i.naturalWidth > 0) && !m.querySelector('.msg-text'); })()`), 8000);
    const ev = findEvent((e) => e.type === 'message' && e.itemId === aItem);
    const paths = ev && ev.payload.images;
    ok('AT Enter sends a Reply with only pictures; it reaches the thread, the box is empty after', sentOk && (await tray('#card')).length === 0 && (await js(`document.querySelector('#card .card-composer textarea').value`)) === '', await tray('#card'));
    ok('AT the agent gets the full paths of the pictures, files that are there', Array.isArray(paths) && paths.length === 2 && paths.every((p, i) => p === path.join(fs.realpathSync(state), 'uploads', kept[i]) || p === path.join(state, 'uploads', kept[i])) && paths.every((p) => fs.existsSync(p)) && ev.payload.text === '', ev);
    await js(`(() => { const p = document.querySelector('#card .thread-pane'); p.scrollTop = p.scrollHeight; })()`);
    await sleep(300);
    await shot('attach-wide-thread');
    // The user's picture opens full size as "Your picture".
    await click('#card .msg.from-user .msg-pic');
    await waitFor('your picture', async () => (await text('#docs .docs-title')) === 'Your picture');
    ok('AT the user\'s picture opens full size as "Your picture"', (await text('#docs .docs-title')) === 'Your picture', null);
    await key('Escape', 0, { code: 'Escape', windowsVirtualKeyCode: 27 });
    await waitFor('back to the card', async () => js(`document.getElementById('docs').hidden`));

    // General: a message with a picture and words.
    await toGeneral();
    await attachVia('pick', '#general', [[smallPng, 'general.png', 'image/png']]);
    await trayReady('#general', 1);
    await typeInto('#general textarea', 'This one is for the weekly notes.');
    await click('#general [data-action="reply"]');
    const genSent = await waitFor('the general picture', async () => js(`(() => { const m = [...document.querySelectorAll('#general .msg.from-user')].pop(); return !!m && m.querySelectorAll('.msg-pic img').length === 1 && /weekly notes/.test(m.innerText); })()`), 8000);
    ok('AT a General message carries a picture with its words', genSent && (await tray('#general')).length === 0, null);
    await toNext();

    // Decide with a picture: shown under the decision on the card and on the "Decided" message.
    const qItem = run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'Which empty state for billing?', why: 'design call', urgency: { level: 'today' }, ask: 'Ship the illustration or the plain text version?', options: [{ id: 'illustration', label: 'Illustration' }, { id: 'plain', label: 'Plain text' }], position: 1 })).item.id;
    const q2 = run(['item', 'add'], JSON.stringify({ kind: 'question', title: 'Keep the old export?', why: 'cleanup', urgency: { level: 'today' }, ask: 'Delete the CSV export?', options: [{ id: 'yes', label: 'Delete it' }], position: 2 })).item.id;
    await waitFor('row ' + qItem, async () => rowClick(qItem));
    await waitFor('card ' + qItem, async () => (await card()) === qItem);
    await attachVia('pick', '#card', [[shotPng, 'mock.png', 'image/png']]);
    await trayReady('#card', 1);
    await typeInto('#card .card-composer textarea', 'Plain text, like this mock.');
    // ⌘↩ decides with the words and the pictures.
    await key('Enter', 2, { code: 'Enter', windowsVirtualKeyCode: 13 });
    // Decided, it leaves the queue for Waiting: opened from there.
    await waitFor('the decide event', async () => !!findEvent((e) => e.type === 'decide' && e.itemId === qItem), 8000);
    await openWaiting(qItem);
    await waitFor('card ' + qItem, async () => (await card()) === qItem);
    // A decided card starts folded: unfold its details to see the decision.
    if (await js(`document.getElementById('card').classList.contains('folded')`)) await click('#card .card-fold');
    const decOk = await waitFor('the decision with its count', async () => js(`(() => { const d = document.querySelector('#card .decision'); return !!d && d.innerText.includes('Plain text, like this mock.') && /· 1 picture$/.test(d.innerText) && !document.querySelector('#card .card-main .msg-pic, #card .card-main img.pic-thumb'); })()`), 8000);
    const dEv = findEvent((e) => e.type === 'decide' && e.itemId === qItem);
    ok('AT the card\'s decision line gives the words and "· 1 picture", with no thumbnail in the header', decOk, await text('#card .decision'));
    // The "Decided" message carries the same picture (the same name: one file) as a thumbnail.
    await waitFor('the decided message picture', async () => js(`(() => { const m = [...document.querySelectorAll('#card .msg.from-user')].pop(); const p = m && m.querySelector('.msg-pic img'); return !!p && p.complete && p.naturalWidth > 0; })()`), 8000);
    const decMsg = await js(`(() => { const m = [...document.querySelectorAll('#card .msg.from-user')].pop(); return { text: m.querySelector('.msg-text').innerText, pics: [...m.querySelectorAll('.msg-pic')].map((b) => b.dataset.pic), }; })()`);
    ok('AT the "Decided" message shows the picture, the same name as the decide event\'s; the agent gets the words and the path', decMsg.text === 'Decided: Plain text, like this mock.' && decMsg.pics.length === 1 && !!dEv && dEv.payload.text === 'Plain text, like this mock.' && Array.isArray(dEv.payload.images) && dEv.payload.images.length === 1 && dEv.payload.images[0].endsWith('/uploads/' + decMsg.pics[0]), { decMsg, dEv });
    await shot('decision-pic-wide');
    // A quick answer sends no pictures and leaves them in the box.
    await waitFor('row ' + q2, async () => rowClick(q2));
    await waitFor('card ' + q2, async () => (await card()) === q2);
    await attachVia('pick', '#card', [[smallPng, 'kept.png', 'image/png']]);
    await trayReady('#card', 1);
    await click('#card .options button');
    const quickOk = await waitFor('the quick answer', async () => !!findEvent((e) => e.type === 'decide' && e.itemId === q2));
    const qEv = findEvent((e) => e.type === 'decide' && e.itemId === q2);
    await sleep(300);
    const left = await js(`JSON.parse(localStorage.getItem('pics:${q2}') || '[]').length`);
    ok('AT a quick answer sends no pictures and leaves them in the reply box', quickOk && !qEv.payload.images && left === 1, { qEv, left });
    // Done with a picture and no words: the picture goes first as a pictures-only Reply, then Done
    // (TDD "Typed text is never lost to a button"; nothing attached is dropped).
    const dnItem = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Done with a picture', why: 'attach', urgency: { level: 'whenever' }, position: 1 })).item.id;
    await waitFor('row ' + dnItem, async () => rowClick(dnItem));
    await waitFor('card ' + dnItem, async () => (await card()) === dnItem);
    await attachVia('pick', '#card', [[smallPng, 'done.png', 'image/png']]);
    await trayReady('#card', 1);
    await click('#card .card-composer [data-action="done"]');
    await waitFor(dnItem + ' done', async () => (run(['export']).items || []).find((x) => x.id === dnItem).state === 'done', 8000);
    const dnEvs = (run(['export']).events || []).filter((e) => e.itemId === dnItem).map((e) => ({ type: e.type, images: (e.payload && e.payload.images || []).length, text: e.payload && e.payload.text }));
    ok('AT Done with a picture and no words sends it first as a pictures-only Reply, then Done', dnEvs.length === 2 && dnEvs[0].type === 'message' && dnEvs[0].images === 1 && dnEvs[0].text === '' && dnEvs[1].type === 'done', dnEvs);

    // The phone: the paperclip's photo picker, the thumbnail in the box, the sent picture.
    await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
    await sleep(400);
    await js(`window.scrollTo(0, 0)`);
    if (await js(`document.body.classList.contains('m-card')`)) {
      await js('history.back()');
      await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));
    }
    await waitFor('phone row ' + aItem, async () => rowClick(aItem));
    await waitFor('phone card', async () => (await card()) === aItem && js(`document.body.classList.contains('m-card')`));
    const accept = await js(`document.querySelector('#card .card-composer input[type=file]').accept`);
    await attachVia('pick', '#card', [[shotPng, 'IMG_0412.png', 'image/png']]);
    await trayReady('#card', 1);
    const clip = await js(`(() => { const b = document.querySelector('#card .card-composer [data-action="attach"]'); const r = b.getBoundingClientRect(); return { w: Math.round(r.width), h: Math.round(r.height), inView: r.right <= 390 && r.bottom <= 844 }; })()`);
    ok('AT phone: the paperclip is in reach and picks pictures only (the photo picker)', clip.inView && clip.h >= 36 && accept === 'image/png,image/jpeg,image/gif,image/webp', { clip, accept });
    await shot('attach-phone-box');
    await click('#card .card-composer [data-action="reply"]');
    const phoneSent = await waitFor('the phone picture sent', async () => js(`(() => { const m = [...document.querySelectorAll('#card .msg.from-user')].pop(); return !!m && m.querySelectorAll('.msg-pic img').length === 1; })()`), 8000);
    await js(`(() => { const p = document.querySelector('#card .thread-pane'); p.scrollTop = p.scrollHeight; })()`);
    await sleep(300);
    ok('AT phone: a picture sent from the phone shows in the thread', phoneSent, null);
    await shot('attach-phone-thread');
    await js('history.back()');
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));
    await send('Emulation.clearDeviceMetricsOverride');
    await send('Fetch.enable', { patterns: fetchPatterns });
    await sleep(300);

    // --- KO: the open card stays open (hotfix 2): only this page's own action moves on. The agent's
    // wait, close or rank change leaves the card in its new state, pinned, with the thread, the
    // draft, the picture, the focus, the caret and an input method's half-typed character. ------
    {
      await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
      await toNext();
      await click('#filters [data-filter="all"]');
      const koPng = b64(chartPng(320, 180, [0.4, 0.6, 0.8], [110, 170, 240]));
      const koAttach = (list) => js(`(() => { const input = document.querySelector('#card .card-composer input[type=file]'); const dt = new DataTransfer(); for (const [b, name, type] of ${JSON.stringify(list)}) dt.items.add(new File([Uint8Array.from(atob(b), (c) => c.charCodeAt(0))], name, { type })); input.files = dt.files; input.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`);
      const koTray = () => js(`[...document.querySelectorAll('#card .tray-pic')].map((t) => ({ name: t.dataset.pic || null, up: t.classList.contains('is-up') }))`);
      const koBox = '#card .card-composer textarea';
      const koOpen = async (title) => {
        const id = run(['item', 'add'], JSON.stringify({ kind: 'do', title, why: 'keep the card open', urgency: { level: 'whenever' }, position: 1 })).item.id;
        await waitFor('row ' + id, async () => rowClick(id));
        await waitFor('card ' + id, async () => (await card()) === id);
        await koAttach([[koPng, 'ko.png', 'image/png']]);
        await waitFor('ko picture', async () => { const t = await koTray(); return t.length === 1 && !!t[0].name && !t[0].up; }, 8000);
        await typeInto(koBox, 'half of a sentence');
        // The caret mid-text, and blur counted from here.
        await js(`(() => { const t = document.querySelector('${koBox}'); t.focus(); t.setSelectionRange(7, 7); window.__ko = { ta: t, blur: 0 }; t.addEventListener('blur', () => window.__ko.blur++); return true; })()`);
        return id;
      };
      const koState = () => js(`(() => { const t = document.querySelector('${koBox}'); return { card: document.getElementById('card').dataset.item, sameBox: t === window.__ko.ta, focused: document.activeElement === window.__ko.ta, blur: window.__ko.blur, value: t.value, caret: [t.selectionStart, t.selectionEnd], tag: (document.querySelector('#card .card-head .tag') || {}).innerText || null, actions: [...document.querySelectorAll('#card .card-composer .lead-actions button, #card .card-composer .tail-actions button')].map((b) => b.dataset.action) }; })()`);
      const idOf = (id) => run(['item', 'show', id]).item;

      // 1. A rank change: the same card, nothing in the box moved.
      const koA = await koOpen('Keep me open');
      const pics0 = (await koTray()).map((t) => t.name);
      // The open queue in its order (an exported item has no `ranked` field: filtering on it left
      // only koA, already first in its level, so nothing moved).
      const queueIds = (run(['export']).items || []).filter((x) => x.state === 'open' || x.state === 'doing').sort((a, b) => a.rank - b.rank).map((x) => x.id);
      // Where koA is, in the store and on the page, before the hub moves it.
      const koIdx = () => js(`[...document.querySelectorAll('#upnext .row')].findIndex((r) => r.querySelector('.row-id').innerText === ${JSON.stringify(koA)})`);
      const koRank0 = idOf(koA).rank;
      const koIdx0 = await koIdx();
      run(['queue', 'rank'], JSON.stringify({ ids: queueIds.filter((x) => x !== koA).concat([koA]) }));
      // The move must reach the page, or the case proves nothing: it is part of the check.
      const koMoved = await waitFor('the rank change', async () => idOf(koA).rank !== koRank0 && (await koIdx()) >= 0 && (await koIdx()) !== koIdx0, 6000);
      await sleep(300);
      let st = await koState();
      ok('KO a rank change from the hub leaves the card open: the draft, the picture, the focus and the caret unchanged', koMoved && st.card === koA && st.sameBox && st.focused && st.blur === 0 && st.value === 'half of a sentence' && st.caret.join() === '7,7' && JSON.stringify((await koTray()).map((t) => t.name)) === JSON.stringify(pics0) && st.actions.includes('done'), st);

      // 2. The agent sends it to wait while an input method is composing at the caret.
      await send('Input.imeSetComposition', { text: 'か', selectionStart: 1, selectionEnd: 1 });
      run(['item', 'wait', koA, '--version', String(idOf(koA).version)], JSON.stringify({ waitingOn: 'Ada, the cutover' }));
      await waitFor('the waiting card', async () => (await koState()).tag === 'waiting', 6000);
      await sleep(300);
      await send('Input.insertText', { text: 'か' });
      await sleep(200);
      st = await koState();
      ok('KO mc item wait leaves the card open as a waiting card (Done, Bring to queue, Not mine), the same reply box focused', st.card === koA && st.tag === 'waiting' && st.actions.includes('done') && st.actions.includes('bring') && st.actions.includes('drop') && st.sameBox && st.focused && st.blur === 0, st);
      ok('KO the half-typed character is kept, at the caret, and the caret after it; the picture stays', st.value === 'half ofか a sentence' && st.caret.join() === '8,8' && JSON.stringify((await koTray()).map((t) => t.name)) === JSON.stringify(pics0), st);
      await shot('keep-open-wait-wide');
      // A Reply sent now is saved, with the picture.
      await js(`document.querySelector('${koBox}').focus()`);
      await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
      const koSent = await waitFor('the reply after the wait', async () => (run(['export']).messages || []).some((m) => m.itemId === koA && m.text === 'half ofか a sentence' && (m.images || []).length === 1), 8000);
      ok('KO a Reply sent after the wait is saved, words and picture', koSent && (await card()) === koA, await card());
      // Done from this page moves on, as always.
      await click('#card .card-composer [data-action="done"]');
      await waitFor(koA + ' done', async () => idOf(koA).state === 'done', 6000);
      const koNext = await waitFor('the next card', async () => (await card()) !== koA, 6000);
      ok('KO Done from the page still moves on to the next card', koNext && idOf(koA).state === 'done', await card());

      // 3. The agent closes it: the card stays, closed, with Reopen.
      const koB = await koOpen('Close me elsewhere');
      const picsB = (await koTray()).map((t) => t.name);
      run(['item', 'close', koB], JSON.stringify({ state: 'done', receipt: 'closed by Ada' }));
      await waitFor('the closed card', async () => (await koState()).tag === 'done', 6000);
      await sleep(300);
      st = await koState();
      ok('KO mc item close leaves the card open as a closed card (Reopen), the draft, picture, focus and caret unchanged', st.card === koB && st.actions.includes('reopen') && st.sameBox && st.focused && st.blur === 0 && st.value === 'half of a sentence' && st.caret.join() === '7,7' && JSON.stringify((await koTray()).map((t) => t.name)) === JSON.stringify(picsB), st);
      // Pinned from now on: ⌘J goes on from its row (the first Recently closed row) to the next one.
      await js('document.activeElement && document.activeElement.blur()');
      const closedRows = await js(`[...document.querySelectorAll('#closed .row .row-id')].map((x) => x.innerText)`);
      await key('j', 2, { code: 'KeyJ', windowsVirtualKeyCode: 74 });
      await sleep(400);
      const afterJ = await card();
      ok('KO pinned: ⌘J carries on from its row', closedRows[0] === koB && afterJ === closedRows[1], { closedRows, afterJ });
      await typeInto(koBox, '');

      // 4. The phone layout: the agent withdraws the open card; it stays, not back to the list.
      await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
      await sleep(300);
      const koC = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Stay on the phone', why: 'keep the card open', urgency: { level: 'whenever' }, position: 1 })).item.id;
      await waitFor('phone row ' + koC, async () => rowClick(koC));
      await waitFor('phone card ' + koC, async () => (await card()) === koC && js(`document.body.classList.contains('m-card')`));
      await typeInto(koBox, 'phone draft');
      run(['item', 'close', koC], JSON.stringify({ state: 'withdrawn', receipt: 'not needed' }));
      await waitFor('withdrawn', async () => idOf(koC).state === 'withdrawn' && (await js(`((document.querySelector('#card .card-head .tag') || {}).innerText || '')`)) === 'withdrawn', 6000);
      await sleep(400);
      const ph = await js(`({ card: document.getElementById('card').dataset.item, onCard: document.body.classList.contains('m-card'), value: document.querySelector('${koBox}').value })`);
      ok('KO phone: a withdraw from the agent leaves the card on screen, not the list, with its draft', ph.card === koC && ph.onCard && ph.value === 'phone draft', ph);
      await typeInto(koBox, '');
      await js('history.back()');
      await send('Emulation.clearDeviceMetricsOverride');
      await sleep(300);
    }
    for (const id of [lItem, aItem]) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'attach check' }));
  }

  // --- LV: the queue grouped by level (slice 7): a header per level with rows, eventually last
  // and quiet, the user's Add at the top of Whenever, the level menu (Mac and phone), "set by
  // you", drops under another header and at the very top, Alt+↑/↓ past a header, no alerts --
  {
    await toNext();
    await click('#filters [data-filter=all]');
    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
    // Added without a position (runRaw): each lands at the top of its level.
    const lvAdd = (title, level) => runRaw(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Zebra ' + title, why: 'levels', urgency: { level: level, reason: 'levels check' } })).item.id;
    const lvT1 = lvAdd('today one', 'today');
    const lvT2 = lvAdd('today two', 'today');
    const lvW1 = lvAdd('whenever one', 'whenever');
    const lvW2 = lvAdd('whenever two', 'whenever');
    const lvE = lvAdd('eventually', 'eventually');
    const lvRank = (id) => runRaw(['item', 'show', id]).item.rank;
    const lvItem = (id) => runRaw(['item', 'show', id]).item;
    ok('LV an add without a position lands at the top of its level', lvRank(lvT2) < lvRank(lvT1) && lvRank(lvW2) < lvRank(lvW1) && lvRank(lvT1) < lvRank(lvW2) && lvRank(lvW1) < lvRank(lvE), [lvT2, lvT1, lvW2, lvW1, lvE].map(lvRank));
    await typeInto('#search', 'zebra');
    await js('window.scrollTo(0, 0)');
    const heads = () => js(`[...document.querySelectorAll('#upnext > li.level-head')].map((h) => h.textContent.trim())`);
    const firstIn = (lvl) => js(`(() => { const r = document.querySelector('#upnext li.level-head-' + ${JSON.stringify(lvl)} + ' + li'); return r ? r.dataset.item || null : null; })()`);
    const groupOf = (id) => js(`(() => { let h = null; for (const li of document.querySelectorAll('#upnext > li')) { if (li.dataset.head) h = li.dataset.head; if (li.dataset.item === ${JSON.stringify(id)}) return h; } return null; })()`);
    const lastIn = (lvl) => js(`(() => { let h = null, last = null; for (const li of document.querySelectorAll('#upnext > li')) { if (li.dataset.head) h = li.dataset.head; else if (h === ${JSON.stringify(lvl)}) last = li.dataset.item; } return last; })()`);
    const noAlert = (id) => js(`!document.querySelector('#alert [data-alert-open="${id}"]') && !document.querySelector('.card-alert [data-strip-open="${id}"]')`);
    await waitFor('the zebra rows', async () => (await heads()).join() === 'Today,Whenever,Eventually');
    ok('LV under a search, a header shows only for the levels with rows shown: Today, Whenever, Eventually', (await heads()).join() === 'Today,Whenever,Eventually', await heads());
    // The user's own Add: the top of Whenever, ready to drag.
    await click('#add-fab');
    await typeInto('#add-title', 'Zebra mine');
    await js(`document.getElementById('add').requestSubmit()`);
    await waitFor('the add saved', async () => !!(run(['export']).items || []).find((i) => i.title === 'Zebra mine'), 6000);
    const lvMine = (run(['export']).items || []).find((i) => i.title === 'Zebra mine').id;
    await js(`(() => { const b = document.getElementById('add-title'); if (b) b.blur(); })()`);
    if (await js(`getComputedStyle(document.getElementById('add')).display !== 'none'`)) await click('#add-fab');
    await waitFor('mine first under Whenever', async () => (await firstIn('whenever')) === lvMine);
    const firstWhen = await js(`(() => { const r = document.querySelector('#upnext li.level-head-whenever + li'); return r ? r.dataset.item : null; })()`);
    ok('LV the user\'s Add lands at the top of the Whenever group, movable', firstWhen === lvMine && (await js(`!!document.querySelector('#upnext li.movable[data-item="${lvMine}"]')`)) && lvItem(lvMine).urgency.level === 'whenever', { firstWhen, lvMine, ranks: [lvMine, lvW2].map(lvRank) });

    // The level menu on the card: T1 to now, from the card. No alert; "set by you".
    await openRow(lvT1);
    ok('LV the urgency label on an Up next card is a button for the level menu', await js(`(() => { const b = document.querySelector('#card [data-action=level]'); return !!b && b.getAttribute('aria-haspopup') === 'menu' && b.getAttribute('aria-expanded') === 'false'; })()`), null);
    await click('#card [data-action=level]');
    const menu = await js(`(() => { const m = document.querySelector('#card .level-menu'); return m ? [...m.querySelectorAll('button')].map((b) => b.innerText + ':' + b.getAttribute('aria-checked')) : null; })()`);
    ok('LV the level menu lists the four levels, the current one checked', !!menu && menu.join() === 'Now:false,Today:true,Whenever:false,Eventually:false', menu);
    // The menu opening redraws the card head. The rebuilt chevron starts in its final state, so it
    // does not turn (a turn caught mid-way looked like "L"). The second half shows that a real
    // attribute change does start a turn, so the first half can tell the difference.
    const chev = await js(`(() => { const b = document.querySelector('#card .card-fold'); const c = b && b.querySelector('.chev'); if (!c) return null; const still = c.getAnimations().length; const v = b.getAttribute('aria-expanded'); b.setAttribute('aria-expanded', v === 'true' ? 'false' : 'true'); getComputedStyle(c).transform; const turning = c.getAnimations().length; b.setAttribute('aria-expanded', v); c.getAnimations().forEach((x) => x.finish()); return { v, still, turning }; })()`);
    ok('LV the card chevron is drawn still on a redraw (no turn when the level menu opens)', !!chev && chev.v === 'true' && chev.still === 0 && chev.turning > 0, chev);
    await shot('level-menu');
    await click('#card .level-menu [data-level=now]');
    await waitFor('T1 now', async () => lvItem(lvT1).urgency.level === 'now');
    const t1 = lvItem(lvT1);
    await waitFor('T1 under Now', async () => (await firstIn('now')) === lvT1);
    const menuEv = findEvent((e) => e.type === 'rank' && e.itemId === lvT1 && e.payload.level === 'now');
    ok('LV choosing Now moves it to the top of the Now group, marked set by the user, as one rank event with the level', t1.urgency.setBy === 'user' && (await firstIn('now')) === lvT1 && !!menuEv && menuEv.payload.levelFrom === 'today' && !('position' in menuEv.payload) && !('before' in menuEv.payload) && !('after' in menuEv.payload), { urgency: t1.urgency, menuEv });
    await waitFor('the label', async () => /set by you/.test((await text('#card .urgency')) || ''));
    ok('LV the card says "set by you" in place of the reason', (await text('#card .urgency')) === 'NOW: set by you', await text('#card .urgency'));
    ok('LV the flash names the level', (await text('#flash')) === 'Moved ' + lvT1 + ' to Now · saved', await text('#flash'));
    ok('LV the user setting now raises no alert', !t1.alertedAt && (await noAlert(lvT1)), t1.alertedAt);
    await shot('level-set-by-you');
    await waitFor('four headers', async () => (await heads()).join() === 'Now,Today,Whenever,Eventually');
    ok('LV Up next shows a header for each level with rows, in order: Now, Today, Whenever, Eventually', (await heads()).join() === 'Now,Today,Whenever,Eventually', await heads());
    const eStyle = await js(`(() => { const r = document.querySelector('#upnext li[data-item="${lvE}"] .row'); const t = r.querySelector('.row-title'); const w = document.querySelector('#upnext li[data-item="${lvW1}"] .row-title'); const s = getComputedStyle(r); return { stripe: s.borderLeftColor, width: s.borderLeftWidth, title: getComputedStyle(t).color, weight: getComputedStyle(t).fontWeight, wTitle: getComputedStyle(w).color, wWeight: getComputedStyle(w).fontWeight, last: [...document.querySelectorAll('#upnext > li')].pop().dataset.item }; })()`);
    ok('LV eventually rows are the last group, with a dark stripe and a lighter title', eStyle.last === lvE && eStyle.stripe === 'rgb(113, 127, 131)' && eStyle.width === '3px' && eStyle.title !== eStyle.wTitle && Number(eStyle.weight) < Number(eStyle.wWeight), eStyle);
    await shot('levels-mac');
    // The places run on across the headers, from the whole Up next list.
    const lvPlaces = await js(`[...document.querySelectorAll('#upnext .row .rank')].map((x) => Number(x.innerText))`);
    ok('LV the place numbers do not restart under a header', lvPlaces.every((n, i) => i === 0 || n > lvPlaces[i - 1]) && new Set(lvPlaces).size === lvPlaces.length, lvPlaces);

    // A drag under another header: Mine (whenever) dropped under Today, above T2.
    const lvDrag = async (id, toY) => {
      const r = await js(`(() => { const li = document.querySelector('#upnext li[data-item="${id}"]'); li.scrollIntoView({ block: 'nearest' }); const b = li.getBoundingClientRect(); return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2) }; })()`);
      await mouse('mouseMoved', r.x, r.y, { buttons: 0 });
      await mouse('mousePressed', r.x, r.y);
      const y = await toY();
      for (let i = 1; i <= 6; i++) await mouse('mouseMoved', r.x, Math.round(r.y + ((y - r.y) * i) / 6));
      await mouse('mouseReleased', r.x, y);
    };
    const topOfSel = (sel) => () => js(`Math.round(document.querySelector(${JSON.stringify(sel)}).getBoundingClientRect().top) + 2`);
    const t2Before = lvRank(lvT2);
    await lvDrag(lvMine, topOfSel('#upnext li.level-head-today + li'));
    await waitFor('mine today', async () => lvItem(lvMine).urgency.level === 'today');
    const mine = lvItem(lvMine);
    const dropEv = findEvent((e) => e.type === 'rank' && e.itemId === lvMine);
    await waitFor('mine under Today', async () => (await firstIn('today')) === lvMine);
    ok('LV a whenever row dropped under the Today header becomes today, at the place it was dropped (above T2)', mine.urgency.level === 'today' && mine.urgency.setBy === 'user' && mine.rank === t2Before && (await firstIn('today')) === lvMine, { mine, t2Before });
    ok('LV the drop reaches the agent as one rank event with the level and the row it goes above, and raises no alert', (inbox().events || []).filter((e) => e.itemId === lvMine && e.type === 'rank').length === 1 && dropEv.payload.level === 'today' && dropEv.payload.levelFrom === 'whenever' && dropEv.payload.before === lvT2 && !mine.alertedAt && (await noAlert(lvMine)), dropEv);
    await openRow(lvMine);
    ok('LV its card shows "set by you"', (await text('#card .urgency')) === 'TODAY: set by you', await text('#card .urgency'));
    // Dropped at the very top (above the first header): first, with the top group's level.
    await lvDrag(lvE, topOfSel('#upnext > li:first-child'));
    await waitFor('E now', async () => lvItem(lvE).urgency.level === 'now');
    await waitFor('E first', async () => (await js(`document.querySelector('#upnext > li.level-head + li').dataset.item`)) === lvE);
    ok('LV dropped at the very top, a row takes the top group\'s level (now) and is first', lvItem(lvE).urgency.level === 'now' && lvItem(lvE).urgency.setBy === 'user' && (await firstIn('now')) === lvE && (await noAlert(lvE)), lvItem(lvE));
    ok('LV with nothing left at eventually, its header is gone', !(await heads()).includes('Eventually'), await heads());

    // Alt+↑ on the first Whenever row: past the header, the last of Today; Alt+↓ brings it back.
    const lvDown = { code: 'ArrowDown', windowsVirtualKeyCode: 40 };
    const lvUp = { code: 'ArrowUp', windowsVirtualKeyCode: 38 };
    await openRow(lvW2);
    await js(`document.activeElement && document.activeElement.blur && document.activeElement.blur()`);
    await key('ArrowUp', 1, lvUp);
    await waitFor('W2 today', async () => lvItem(lvW2).urgency.level === 'today');
    await waitFor('W2 last of Today', async () => (await lastIn('today')) === lvW2);
    const altEv = findEvent((e) => e.type === 'rank' && e.itemId === lvW2 && e.payload.level === 'today');
    ok('LV Alt+↑ past a header moves the item into the level above, as its last row', (await lastIn('today')) === lvW2 && lvItem(lvW2).urgency.setBy === 'user' && !!altEv, { altEv, group: await groupOf(lvW2) });
    await key('ArrowDown', 1, lvDown);
    await waitFor('W2 whenever', async () => lvItem(lvW2).urgency.level === 'whenever');
    await waitFor('W2 first of Whenever', async () => (await firstIn('whenever')) === lvW2);
    ok('LV Alt+↓ past a header moves it into the level below, as its first row', (await firstIn('whenever')) === lvW2, await groupOf(lvW2));

    // The phone: the same groups, and the level menu on the card.
    await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
    await sleep(400);
    await js(`history.state && history.state.mc === 'card' ? history.back() : null`);
    await sleep(300);
    // Back to all four groups for the phone picture: W1 to eventually from its card.
    await openRow(lvW1);
    await waitFor('phone card', async () => js(`document.body.classList.contains('m-card')`));
    await click('#card [data-action=level]');
    const pMenu = await js(`(() => { const m = document.querySelector('#card .level-menu'); if (!m) return null; const b = m.querySelector('button').getBoundingClientRect(); return { n: m.querySelectorAll('button').length, h: Math.round(b.height) }; })()`);
    ok('LV the phone card opens the level menu too, with 44 px buttons', !!pMenu && pMenu.n === 4 && pMenu.h >= 44, pMenu);
    await shot('phone-level-menu');
    await click('#card .level-menu [data-level=eventually]');
    await waitFor('W1 eventually', async () => lvItem(lvW1).urgency.level === 'eventually');
    ok('LV set from the phone, the item moves to its new level, marked set by you', lvItem(lvW1).urgency.setBy === 'user' && !!findEvent((e) => e.type === 'rank' && e.itemId === lvW1 && e.payload.level === 'eventually'), lvItem(lvW1));
    await js('history.back()');
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));
    await waitFor('four headers on the phone', async () => (await heads()).join() === 'Now,Today,Whenever,Eventually');
    ok('LV the phone list shows the four headers', (await heads()).join() === 'Now,Today,Whenever,Eventually', await heads());
    await js('window.scrollTo(0, 0)');
    await shot('phone-levels');
    cr = await contrast();
    ok('LV contrast holds on the phone list with the four groups (' + cr.checked + ' texts)', !cr.text.length && !cr.ui.length, cr);
    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
    await sleep(300);
    await typeInto('#search', '');
    for (const id of [lvT1, lvT2, lvW1, lvW2, lvE, lvMine]) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'levels check' }));
    await sleep(300);
  }

  // --- PD: hold and drag on the phone (touch events): a hold of 400 ms picks a row up (it
  // lifts, the list stops scrolling under the finger, a buzz where allowed), a line shows where
  // it lands, a drop is the Mac's (one rank event, across a header with its level, at the very
  // top); a move before the hold scrolls, a tap opens the card, touchcancel and a release outside
  // Up next send nothing; held near the top edge the list scrolls, so a row at the bottom of a
  // long list reaches the top --
  {
    await toNext();
    await click('#filters [data-filter=all]');
    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
    const pdAdd = (title, level) => runRaw(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Yak ' + title, why: 'phone drag', urgency: { level: level, reason: 'phone drag check' } })).item.id;
    // Each add lands at the top of its level: Whenever reads A, B, then the fillers 20..1.
    const pdFill = [];
    for (let i = 1; i <= 20; i++) pdFill.push(pdAdd('filler ' + String(i).padStart(2, '0'), 'whenever'));
    const pdB = pdAdd('whenever b', 'whenever');
    const pdA = pdAdd('whenever a', 'whenever');
    const pdT = pdAdd('today', 'today');
    const pdAll = [pdT, pdA, pdB].concat(pdFill);
    const pdItem = (id) => runRaw(['item', 'show', id]).item;
    const pdRanks = (id) => savedOn(id).evs.filter((e) => e.type === 'rank');
    const pdAllRanks = () => pdAll.reduce((n, id) => n + pdRanks(id).length, 0);
    await typeInto('#search', 'yak');
    await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
    await send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 1 });
    await sleep(400);
    await js(`history.state && history.state.mc === 'card' ? history.back() : null`);
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));
    await waitFor('the yak rows', async () => (await js(`document.querySelectorAll('#upnext li.movable').length`)) === 23);
    // Buzzes counted (the page's own navigator.vibrate is not reachable here).
    await js(`(() => { window.__buzz = 0; Object.defineProperty(navigator, 'vibrate', { configurable: true, value: () => { window.__buzz++; return true; } }); })()`);
    const touch = (type, x, y) => send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' || type === 'touchCancel' ? [] : [{ x, y, id: 1, radiusX: 4, radiusY: 4, force: 1 }] });
    const rowPt = (id, block) => js(`(() => { const li = document.querySelector('#upnext li[data-item="${id}"]'); li.scrollIntoView({ block: '${block || 'center'}' }); const b = li.getBoundingClientRect(); return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2) }; })()`);
    const glide = async (x, y0, y1, n) => {
      for (let i = 1; i <= (n || 8); i++) {
        await touch('touchMove', x, Math.round(y0 + ((y1 - y0) * i) / (n || 8)));
        await sleep(16);
      }
    };
    const hold = async (id, block) => {
      const p = await rowPt(id, block);
      await sleep(100);
      await touch('touchStart', p.x, p.y);
      await sleep(550);
      return p;
    };
    const rectOf = (sel) => js(`(() => { const e = document.querySelector(${JSON.stringify(sel)}); if (!e) return null; const r = e.getBoundingClientRect(); return { top: Math.round(r.top), bottom: Math.round(r.bottom) }; })()`);
    const order = () => js(`[...document.querySelectorAll('#upnext > li')].map((li) => li.dataset.item || '#' + li.dataset.head)`);
    const pdFirstIn = (lvl) => js(`(() => { const r = document.querySelector('#upnext li.level-head-' + ${JSON.stringify(lvl)} + ' + li'); return r ? r.dataset.item || null : null; })()`);
    const lifted = () => js(`(() => { const l = document.querySelector('#upnext li.lifted'); return l ? { id: l.dataset.item, transform: l.style.transform, shadow: getComputedStyle(l.querySelector('.row')).boxShadow } : null; })()`);
    const onCard = () => js(`document.body.classList.contains('m-card')`);

    // A tap opens the card.
    let p = await rowPt(pdA);
    await touch('touchStart', p.x, p.y);
    await sleep(60);
    await touch('touchEnd', p.x, p.y);
    await waitFor('the tapped card', async () => (await onCard()) && (await card()) === pdA);
    ok('PD a tap on a row opens its card', (await onCard()) && (await card()) === pdA && pdAllRanks() === 0, await card());
    await js('history.back()');
    await waitFor('phone list again', async () => !(await onCard()));

    // A move before the hold is a scroll: the page scrolls, nothing is picked up or sent.
    await js('window.scrollTo(0, 0)');
    await sleep(150);
    p = await rowPt(pdB);
    await sleep(100);
    const y0 = await js('window.scrollY');
    const onRow = await js(`(() => { const e = document.elementFromPoint(${p.x}, ${p.y + 20}); return !!e && !!e.closest('#upnext li[data-item="${pdB}"]'); })()`);
    await touch('touchStart', p.x, p.y + 20);
    for (let i = 1; i <= 10; i++) {
      await touch('touchMove', p.x, p.y + 20 - i * 25);
      await sleep(10);
    }
    // The finger stays down, still, past the hold: a scroll that stopped is not a pick-up.
    await sleep(600);
    const stillLifted = await lifted();
    await touch('touchEnd', p.x, p.y + 20 - 250);
    await sleep(300);
    const y1 = await js('window.scrollY');
    ok('PD a move before 400 ms scrolls the list and picks nothing up, even held still after, and sends nothing', onRow && y1 > y0 + 50 && !stillLifted && !(await lifted()) && pdAllRanks() === 0 && !(await onCard()), { onRow, y0, y1, stillLifted });

    // Hold, then drag inside a level: A below B. The row lifts, a buzz, no system menu, no text
    // selection, the list holds still; a line shows where it lands.
    await js('window.scrollTo(0, 0)');
    await sleep(150);
    const bRank = pdItem(pdB).rank;
    p = await hold(pdA);
    const lift = await lifted();
    const menuOff = await js(`(() => { const b = document.querySelector('#upnext li[data-item="${pdA}"] .row'); const e = new MouseEvent('contextmenu', { bubbles: true, cancelable: true }); b.dispatchEvent(e); const s = getComputedStyle(b); return { prevented: e.defaultPrevented, select: s.userSelect || s.webkitUserSelect, callout: s.webkitTouchCallout || null }; })()`);
    ok('PD a hold of 400 ms picks the row up: it lifts (larger, a shadow) and buzzes', !!lift && lift.id === pdA && /scale\(1\.03\)/.test(lift.transform) && lift.shadow !== 'none' && (await js('window.__buzz')) === 1, { lift, buzz: await js('window.__buzz') });
    ok('PD a held row has no system long-press menu and no text selection', menuOff.prevented && menuOff.select === 'none' && (menuOff.callout === null || menuOff.callout === 'none'), menuOff);
    // While held: the rows part to open a gap one row high where it will land; no row overlaps
    // another; the held row is opaque; no line; the list holds still under the finger.
    const gapInfo = () => js(`(() => {
      const lis = [...document.querySelectorAll('#upnext > li')], held = document.querySelector('#upnext li.lifted');
      const rs = lis.filter((l) => l !== held).map((l) => { const r = l.getBoundingClientRect(); return { id: l.dataset.item || '#' + l.dataset.head, top: r.top, bottom: r.bottom, shifted: !!l.style.transform }; });
      const k = rs.findIndex((r) => r.shifted);
      const at = k < 0 ? rs.length : k;
      let overlaps = 0;
      for (let i = 1; i < rs.length; i++) if (rs[i].top < rs[i - 1].bottom - 0.5) overlaps++;
      const hr = held && held.querySelector('.row'), hs = hr && getComputedStyle(hr);
      return { before: at > 0 ? rs[at - 1].id : null, after: at < rs.length ? rs[at].id : null, gapPx: at > 0 && at < rs.length ? Math.round(rs[at].top - rs[at - 1].bottom) : null,
        h: held ? Math.round(held.getBoundingClientRect().height / 1.03) : null, overlaps, lines: document.querySelectorAll('#upnext .drop-before, #upnext .drop-after').length,
        bg: hs ? hs.backgroundColor : null, stripe: hs ? hs.borderLeftColor : null, dur: k >= 0 ? getComputedStyle(lis.find((l) => (l.dataset.item || '#' + l.dataset.head) === rs[k].id)).transitionDuration : null };
    })()`);
    const opaque = (c) => /^rgb\(/.test(c || '') || /^rgba\(.*, 1\)$/.test(c || '');
    const gapOk = (g) => !!g && g.overlaps === 0 && g.lines === 0 && opaque(g.bg) && (g.gapPx === null || Math.abs(g.gapPx - g.h) <= 2);
    // Where it landed: between the rows the gap was between.
    const landedAt = async (id, g) => { const o = await order(); const k = o.indexOf(id); return k > 0 && o[k - 1] === g.before && (g.after === null || o[k + 1] === g.after); };
    const bBox = await rectOf(`#upnext li[data-item="${pdB}"]`);
    const sy = await js('window.scrollY');
    await glide(p.x, p.y, bBox.bottom - 4);
    await sleep(250);
    const g1 = await gapInfo();
    const follow = await lifted();
    ok('PD while held the rows part to open a gap one row high (no line), no row overlaps another, the held row is opaque', gapOk(g1) && g1.gapPx !== null && g1.before !== null, g1);
    ok('PD while held the row follows the finger and the list does not scroll', (await js('window.scrollY')) === sy && /translateY\((\d+)px\)/.test(follow.transform) && Number(/translateY\((\d+)px\)/.exec(follow.transform)[1]) > 20, { follow, sy });
    ok('PD the gap slides (120 ms)', g1.dur === '0.12s', g1.dur);
    await shot('phone-drag');
    await touch('touchEnd', p.x, bBox.bottom - 4);
    await waitFor('A moved', async () => pdRanks(pdA).length === 1);
    await waitFor('A drawn at the gap', async () => landedAt(pdA, g1));
    const evA = pdRanks(pdA)[0];
    const aRank = pdItem(pdA).rank;
    // The row below the gap when it is one, else (the end of the group) the row above it.
    const nbA = g1.after && !g1.after.startsWith('#') ? { before: g1.after } : { after: g1.before };
    ok('PD dropped inside its level: one rank event naming the row below the gap (or above it, at the end of the group) and no level, landing where the gap was', !!evA && evA.payload.before === nbA.before && evA.payload.after === nbA.after && !('level' in evA.payload) && pdItem(pdA).urgency.level === 'whenever' && (await landedAt(pdA, g1)), { evA, g1, order: await order() });
    ok('PD the release does not open the card, and the flash is the Mac\'s', !(await onCard()) && (await text('#flash')) === 'Moved ' + pdA + ' to ' + aRank + ' · saved', { card: await onCard(), flash: await text('#flash') });

    // Across a header: B (first of Whenever) held over the first Today row: the gap opens under
    // the Today header and the held row's stripe turns today's colour before the drop.
    const tRank = pdItem(pdT).rank;
    p = await hold(pdB);
    const tBox = await rectOf(`#upnext li.level-head-today + li`);
    await glide(p.x, p.y, tBox.top + 4);
    await sleep(250);
    const g2 = await gapInfo();
    const amber = await js(`(() => { const i = document.createElement('i'); i.style.color = 'var(--amber)'; document.body.appendChild(i); const c = getComputedStyle(i).color; i.remove(); return c; })()`);
    ok('PD across a header: the gap opens under the Today header, the held row\'s stripe is today\'s colour', gapOk(g2) && g2.before === '#today' && g2.after === pdT && g2.stripe === amber, { g2, amber });
    await shot('phone-drag-header');
    await touch('touchEnd', p.x, tBox.top + 4);
    await waitFor('B today', async () => pdItem(pdB).urgency.level === 'today');
    await waitFor('B first under Today', async () => (await pdFirstIn('today')) === pdB);
    const evB = pdRanks(pdB)[0];
    const b = pdItem(pdB);
    ok('PD dropped under another header: one rank event with the level and the row it goes above, set by you, no alert, where the gap was', pdRanks(pdB).length === 1 && evB.payload.level === 'today' && evB.payload.levelFrom === 'whenever' && evB.payload.before === pdT && b.urgency.setBy === 'user' && !b.alertedAt && (await landedAt(pdB, g2)) && (await text('#flash')) === 'Moved ' + pdB + ' to Today · saved', { evB, tRank, flash: await text('#flash') });

    // At the very top, above the first header: the gap opens under the top header; first, with
    // the top group's level.
    p = await hold(pdA);
    const topBox = await rectOf('#upnext > li:first-child');
    await glide(p.x, p.y, topBox.top + 3);
    await sleep(250);
    const g3 = await gapInfo();
    await touch('touchEnd', p.x, topBox.top + 3);
    await waitFor('A today', async () => pdItem(pdA).urgency.level === 'today');
    await waitFor('A first', async () => (await order())[1] === pdA);
    ok('PD at the very top: the gap is under the top header, and the row lands there, first, with the top group\'s level (today)', gapOk(g3) && g3.before === '#today' && pdRanks(pdA).length === 2 && pdItem(pdA).urgency.level === 'today' && (await order())[0] === '#today' && (await order())[1] === pdA && (await landedAt(pdA, g3)), { g3, order: await order() });

    // Reduced motion: no slide, and it still lands at the gap.
    await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
    await js('window.scrollTo(0, 0)');
    await sleep(150);
    p = await hold(pdFill[19]);
    const fBox = await rectOf(`#upnext li[data-item="${pdFill[16]}"]`);
    await glide(p.x, p.y, fBox.top + 6);
    await sleep(100);
    const g4 = await gapInfo();
    await touch('touchEnd', p.x, fBox.top + 6);
    await waitFor('the reduced-motion drop', async () => pdRanks(pdFill[19]).length === 1);
    await waitFor('drawn at the gap', async () => landedAt(pdFill[19], g4));
    ok('PD with reduced motion the rows part without a slide, and the row lands where the gap was', gapOk(g4) && g4.dur === '0s' && pdRanks(pdFill[19]).length === 1 && (await landedAt(pdFill[19], g4)), { g4, order: await order() });
    await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }] });

    // touchcancel: put back, nothing sent.
    let before = await order();
    let sent = pdAllRanks();
    p = await hold(pdFill[10]);
    await glide(p.x, p.y, p.y + 140);
    await touch('touchCancel', p.x, p.y + 140);
    await sleep(600);
    ok('PD a touchcancel puts the row back and sends nothing', pdAllRanks() === sent && !(await lifted()) && (await order()).join() === before.join() && !(await js(`document.querySelector('#upnext li[data-item="${pdFill[10]}"]').style.transform`)), { sent, now: pdAllRanks() });

    // A release outside Up next (over the General row above it): put back, nothing sent.
    await js('window.scrollTo(0, 0)');
    await sleep(150);
    before = await order();
    p = await hold(pdT);
    const gen = await rectOf('.general-row');
    const outY = Math.round((gen.top + gen.bottom) / 2);
    await glide(p.x, p.y, outY);
    await touch('touchEnd', p.x, outY);
    await sleep(600);
    ok('PD a release outside Up next puts the row back and sends nothing', pdAllRanks() === sent && !(await lifted()) && (await order()).join() === before.join() && !(await onCard()), { outY, sent, now: pdAllRanks() });

    // Auto-scroll: the last row of a long list, held near the top edge, reaches the top.
    const last = pdFill[0];
    const firstW = await pdFirstIn('whenever');
    await js('window.scrollTo(0, document.documentElement.scrollHeight)');
    await sleep(200);
    p = await hold(last, 'nearest');
    const syBottom = await js('window.scrollY');
    const edge = (await rectOf('.general-row')).bottom + 12;
    await glide(p.x, p.y, edge, 12);
    // It scrolls until the top of the list is in sight (under the sticky General row).
    const listTop = () => js(`Math.round(document.getElementById('upnext').getBoundingClientRect().top) >= Math.round(document.querySelector('.general-row').getBoundingClientRect().bottom) - 1`);
    const scrolled = await waitFor('the list scrolled to its top', listTop, 8000);
    const syTop = await js('window.scrollY');
    // The first Whenever row where it sits without the gap (it may be slid down by it).
    const wTop = await js(`(() => { const li = document.querySelector('#upnext li.level-head-whenever + li'); const t = getComputedStyle(li).transform; return Math.round(li.getBoundingClientRect().top - (t && t !== 'none' ? new DOMMatrixReadOnly(t).m42 : 0)); })()`);
    await glide(p.x, edge, wTop + 4, 4);
    await sleep(250);
    const g5 = await gapInfo();
    await touch('touchEnd', p.x, wTop + 4);
    await waitFor('the last row first of Whenever', async () => (await pdFirstIn('whenever')) === last);
    // The page draws the move before the hub has saved it.
    await waitFor('the move saved', async () => pdRanks(last).length === 1, 10000);
    await settled('the step after the move');
    ok('PD held near the top edge, the list scrolls, and a row from the bottom of a long list reaches the top, where the gap was', syBottom > 500 && scrolled && syTop < syBottom - 500 && gapOk(g5) && g5.before === '#whenever' && (await landedAt(last, g5)) && (await pdFirstIn('whenever')) === last && pdRanks(last).length === 1 && pdRanks(last)[0].payload.before === firstW && pdItem(last).urgency.level === 'whenever', { syBottom, syTop, scrolled, g5, ev: pdRanks(last)[0], firstW, n: pdRanks(last).length, level: pdItem(last).urgency.level, first: await pdFirstIn('whenever'), landed: await landedAt(last, g5), order: (await order()).slice(0, 8) });

    await send('Emulation.setTouchEmulationEnabled', { enabled: false });
    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
    await sleep(300);
    await typeInto('#search', '');
    for (const id of pdAll) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'phone drag check' }));
    await sleep(300);
  }

  // --- PT: the phone card's title follows the fold: whole while the details show, 2 lines
  // folded (a title tap, the reply box taking focus, a closed item); a long title scrolls with
  // the details under the head row, the reply box stays on screen; the details' cap follows the
  // head; a short title looks the same both ways; the Mac shows the whole title always --
  {
    await toNext();
    await click('#filters [data-filter=all]');
    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
    const ptAdd = (title, why) => runRaw(['item', 'add'], JSON.stringify({ kind: 'do', title: title, why: why || 'A why of a few words, so the details have something in them under the title.', urgency: { level: 'whenever', reason: 'title check' } })).item.id;
    const ptLongTitle = 'Owl long: the passthrough rollout for the second plant waits on the vendor answer about the firmware window and the badge readers';
    const ptLong = ptAdd(ptLongTitle);
    const pt200Title = ('Owl 200: ' + 'the migration of every saved filter to the new schema, with the old ones kept readable until the last client moves over, '.repeat(2)).slice(0, 200);
    // A long why, so its details scroll on the full screen too (the user can scroll them before the keyboard).
    // (A why is at most 300 characters: validate::WHY_MAX.)
    const pt200 = ptAdd(pt200Title, ('Why, at length: ' + 'every saved filter has to keep working through the move, and the old readers stay until the last client has the new schema. '.repeat(3)).slice(0, 299));
    const ptShort = ptAdd('Owl short: rename the nightly export job');
    const ptClosed = ptAdd('Owl closed: ' + ptLongTitle.slice(10));
    run(['item', 'close', ptClosed], JSON.stringify({ state: 'done', receipt: 'title check' }));
    await typeInto('#search', 'owl');
    // The title: lines in all, lines shown, whole or clamped; the fold; where it sits.
    const ti = () => js(`(() => {
      const c = document.getElementById('card'), t = c.querySelector('.card-title'), r = document.createRange();
      r.selectNodeContents(t);
      const total = new Set([...r.getClientRects()].map((x) => Math.round(x.top))).size;
      const lh = t.scrollHeight / total, b = t.getBoundingClientRect();
      const lead = c.querySelector(':scope > .card-main > .card-lead'), top = c.querySelector(':scope > .card-top');
      const rule = lead ? lead.getBoundingClientRect().bottom : top.getBoundingClientRect().bottom;
      return { total, shown: Math.round(t.clientHeight / lh), whole: t.scrollHeight <= t.clientHeight + 1, folded: c.classList.contains('folded'), inDetails: !!lead && lead.contains(t),
        top: Math.round(b.top), h: Math.round(b.height), rule: Math.round(rule) };
    })()`);
    const ptOpen = async (id) => {
      await waitFor('row ' + id, async () => rowClick(id));
      await waitFor('card ' + id, async () => (await card()) === id);
      await sleep(200);
    };

    // The Mac: the whole title, open and folded.
    await ptOpen(ptLong);
    const macOpen = await ti();
    await click('#card .card-title');
    await sleep(150);
    const macFolded = await ti();
    ok('PT the Mac shows the whole title, open and folded', !macOpen.folded && macOpen.whole && macFolded.folded && macFolded.whole && macOpen.shown === macOpen.total && macFolded.shown === macFolded.total && !macOpen.inDetails && !macFolded.inDetails, { macOpen, macFolded });
    // The details' cap follows the head with the title in it: nothing clipped or overlapped.
    await click('#card .card-title');
    await sleep(150);
    const capInfo = () => js(`(() => {
      const c = document.getElementById('card'), top = c.querySelector(':scope > .card-top'), m = c.querySelector(':scope > .card-main'), th = c.querySelector(':scope > .card-thread'), cp = c.querySelector(':scope > .card-composer');
      const r = (n) => n.getBoundingClientRect();
      return { topH: Math.round(top.offsetHeight), var: c.style.getPropertyValue('--card-top-h'), topBottom: Math.round(r(top).bottom), mainTop: Math.round(r(m).top), mainBottom: Math.round(r(m).bottom), threadTop: Math.round(r(th).top), composerTop: Math.round(r(cp).top),
        share: (top.offsetHeight + m.offsetHeight) / c.clientHeight, cardBottom: Math.round(r(c).bottom), replyBottom: Math.round(r(c.querySelector('.card-composer [data-action=reply]')).bottom) };
    })()`);
    const capOk = (k) => k.var === k.topH + 'px' && k.mainTop >= k.topBottom && k.threadTop >= k.mainBottom && k.composerTop >= k.mainBottom && k.share <= 0.46 && k.replyBottom <= k.cardBottom;
    const macCap = await capInfo();
    ok('PT the Mac: the details\' cap follows the head with a long title (nothing clipped or overlapped)', capOk(macCap) && macOpen.total >= 2, macCap);

    // The phone.
    await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
    await sleep(400);
    await js(`history.state && history.state.mc === 'card' ? history.back() : null`);
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));
    // An open item opens unfolded: the whole title (4 lines or more), at the top of the details.
    const ptFresh = ptAdd(ptLongTitle.replace('Owl long', 'Owl fresh'));
    await waitFor('the fresh row', async () => js(`!!document.querySelector('#upnext li[data-item="${ptFresh}"]')`));
    await ptOpen(ptFresh);
    const pOpen = await ti();
    ok('PT phone: an open item opens unfolded with the whole title (4+ lines), at the top of the details', !pOpen.folded && pOpen.whole && pOpen.total >= 4 && pOpen.shown === pOpen.total && pOpen.inDetails, pOpen);
    const pCap = await capInfo();
    ok('PT phone: the details\' cap follows the head; the title and details take at most 45%, nothing overlapped', capOk(pCap), pCap);
    await shot('phone-title-open');
    // The reply box taking focus folds it: 2 lines.
    await js(`document.querySelector('#card .card-composer textarea').focus()`);
    await sleep(150);
    const pFocus = await ti();
    ok('PT phone: the reply box taking focus folds it, and the title shows 2 lines', pFocus.folded && pFocus.shown === 2 && !pFocus.whole && !pFocus.inDetails, pFocus);
    await js('document.activeElement.blur()');
    // A tap on the title unfolds it: whole again. Another folds it: 2 lines.
    await click('#card .card-title');
    await sleep(150);
    const pTap1 = await ti();
    await click('#card .card-title');
    await sleep(150);
    const pTap2 = await ti();
    ok('PT phone: a title tap unfolds it (the whole title) and another folds it (2 lines)', !pTap1.folded && pTap1.whole && pTap1.inDetails && pTap2.folded && pTap2.shown === 2 && !pTap2.whole, { pTap1, pTap2 });
    await shot('phone-title-folded');
    // The chevron keeps the focus as the title moves.
    await js(`document.querySelector('#card .card-fold').focus()`);
    await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
    await sleep(150);
    const chevFocus = await js(`(() => { const a = document.activeElement; return { fold: !!a && a.classList.contains('card-fold'), folded: document.getElementById('card').classList.contains('folded') }; })()`);
    ok('PT phone: the chevron keeps the focus as the title moves into the details', chevFocus.fold && !chevFocus.folded, chevFocus);
    await js('document.activeElement.blur()');
    await js('history.back()');
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));

    // 200 characters, unfolded by the user's own taps (a manual choice wins over fold-on-focus),
    // then the reply box focused and the keyboard up (420 px): the details sit at the top with
    // the title's first line showing; the head row, the reply box and Reply stay on screen; the
    // title and the details scroll together.
    await ptOpen(pt200);
    await click('#card .card-title');
    await sleep(150);
    await click('#card .card-title');
    await sleep(150);
    await js(`document.querySelector('#card .card-composer textarea').focus()`);
    // Each keyboard step waits until the card has the new height (the page fits it in a frame).
    const cardH = () => js(`Math.round(document.getElementById('card').getBoundingClientRect().height)`);
    const kbUp = async () => {
      await js(`(() => { Object.defineProperty(visualViewport, 'height', { configurable: true, get: () => 420 }); visualViewport.dispatchEvent(new Event('resize')); })()`);
      await sleep(250);
      await waitFor('the card at the keyboard\'s height', async () => (await cardH()) === 420, 6000);
    };
    const kbDown = async () => {
      await js(`(() => { delete visualViewport.height; visualViewport.dispatchEvent(new Event('resize')); })()`);
      await sleep(250);
      await waitFor('the card at the full height', async () => (await cardH()) === (await js('Math.round(visualViewport.height)')), 6000);
    };
    await kbUp();
    const kbInfo = () => js(`(() => {
      const c = document.getElementById('card'), r = (s) => c.querySelector(s).getBoundingClientRect(), m = c.querySelector(':scope > .card-main');
      return { card: Math.round(c.getBoundingClientRect().height), headTop: Math.round(r('.card-head').top), headBottom: Math.round(r('.card-head').bottom), box: [Math.round(r('.card-composer textarea').top), Math.round(r('.card-composer textarea').bottom)],
        reply: [Math.round(r('.card-composer [data-action=reply]').top), Math.round(r('.card-composer [data-action=reply]').bottom)], focus: document.activeElement === c.querySelector('.card-composer textarea'),
        mainScrolls: m.scrollHeight > m.clientHeight + 1, mainTop: Math.round(m.getBoundingClientRect().top), mainScroll: Math.round(m.scrollTop), cardScroll: c.scrollTop, title: Math.round(r('.card-title').top) };
    })()`);
    const kb1 = await kbInfo();
    const kbT = await ti();
    const onScreen = (k) => k.card === 420 && k.headTop >= 0 && k.box[0] >= k.headBottom && k.box[1] <= 420 && k.reply[1] <= 420 && k.cardScroll === 0;
    ok('PT phone: a 200-character title with the keyboard up, unfolded by a tap: whole, the reply box and Reply on screen', !kbT.folded && kbT.whole && kbT.inDetails && onScreen(kb1) && kb1.focus, { kbT, kb1 });
    ok('PT phone: as the keyboard comes up the details sit at the top, the title\'s first line showing under the head row', kb1.mainScroll === 0 && kb1.title >= kb1.mainTop && kb1.title >= kb1.headBottom, kb1);
    await shot('phone-title-keyboard');
    await js(`document.querySelector('#card > .card-main').scrollTop = 100000`);
    await sleep(100);
    const kb2 = await kbInfo();
    ok('PT phone: the title and the details scroll together under the head row; the reply box stays', kb1.mainScrolls && kb2.title < kb1.title && kb2.headTop === kb1.headTop && kb2.mainTop === kb1.mainTop && onScreen(kb2), { kb1, kb2 });
    // Scrolled by the user before the keyboard comes up: it stays where they left it.
    await kbDown();
    // Every change to the details' scroll from here, for the failure's detail.
    await js(`(() => { const m = document.querySelector('#card > .card-main'); window.__ptScrolls = []; m.addEventListener('scroll', () => window.__ptScrolls.push([Math.round(performance.now()), Math.round(m.scrollTop), Math.round(m.clientHeight), Math.round(m.scrollHeight)])); return true; })()`);
    await js(`document.querySelector('#card > .card-main').scrollTop = 40`);
    await sleep(100);
    // As far as 40 px goes on the full screen (the details may scroll less there).
    const before40 = Math.round(await js(`document.querySelector('#card > .card-main').scrollTop`));
    await kbUp();
    const kb3 = await kbInfo();
    ok('PT phone: details the user scrolled before the keyboard came up stay where they were', before40 > 0 && kb3.mainScroll === before40 && onScreen(kb3), { before40, kb3, scrolls: await js('window.__ptScrolls'), main: await js(`(() => { const m = document.querySelector('#card > .card-main'); return { connected: m.isConnected, same: !!m && m === document.querySelector('#card > .card-main'), cls: document.getElementById('card').className }; })()`) });
    // A redraw (a new state) while the details are scrolled leaves them where they were. The
    // item is an Owl, so the search shows its row.
    const ptBefore = Math.round(await js(`document.querySelector('#card > .card-main').scrollTop`));
    const ptRedraw = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'Owl redraw: a new state under the scrolled details', why: 'redraw', urgency: { level: 'whenever' } })).item.id;
    await waitFor('the redraw', async () => (await rowBadge(ptRedraw)) !== null, 6000);
    const ptAfter = Math.round(await js(`document.querySelector('#card > .card-main').scrollTop`));
    ok('PT phone: a redraw (a new state) leaves the scrolled details where they were', ptBefore > 0 && ptAfter === ptBefore, { ptBefore, ptAfter });
    run(['item', 'close', ptRedraw], JSON.stringify({ state: 'done', receipt: 'redraw check' }));
    await kbDown();
    await js('document.activeElement.blur()');
    await sleep(100);
    await js('history.back()');
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));

    // A title that fits in 2 lines looks the same folded and unfolded.
    await ptOpen(ptShort);
    const sOpen = await ti();
    await click('#card .card-title');
    await sleep(150);
    const sFold = await ti();
    ok('PT phone: a title that fits in 2 lines sits in the same place, the same size, with the rule under it, folded and unfolded', !sOpen.folded && sFold.folded && sOpen.total <= 2 && sOpen.top === sFold.top && sOpen.h === sFold.h && sOpen.rule === sFold.rule && sFold.whole, { sOpen, sFold });
    await js('history.back()');
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));

    // A closed item opens folded: 2 lines; a tap shows the whole title.
    await js(`(() => { const b = document.getElementById('closed-all'); if (!document.querySelector('#closed [data-closed-row="${ptClosed}"]') && b && !b.hidden) b.click(); })()`);
    await waitFor('closed row ' + ptClosed, async () => js(`!!document.querySelector('#closed [data-closed-row="${ptClosed}"]')`));
    await click(`#closed [data-closed-row="${ptClosed}"]`);
    await waitFor('card ' + ptClosed, async () => (await card()) === ptClosed && (await js(`document.body.classList.contains('m-card')`)));
    await sleep(200);
    const cFold = await ti();
    await click('#card .card-title');
    await sleep(150);
    const cOpen = await ti();
    ok('PT phone: a closed item opens folded with 2 lines of its title; a tap shows it whole', cFold.folded && cFold.shown === 2 && !cFold.whole && cFold.total >= 3 && !cOpen.folded && cOpen.whole && cOpen.inDetails, { cFold, cOpen });
    await js('history.back()');
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));
    // List rows stay at one line with an ellipsis.
    const rowLine = await js(`(() => { const t = document.querySelector('#upnext li[data-item="${ptFresh}"] .row-title'); const s = getComputedStyle(t); return { ws: s.whiteSpace, to: s.textOverflow, one: t.scrollWidth > t.clientWidth }; })()`);
    ok('PT phone: list rows stay one line with an ellipsis', rowLine.ws === 'nowrap' && rowLine.to === 'ellipsis', rowLine);

    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
    await sleep(300);
    await typeInto('#search', '');
    for (const id of [ptLong, pt200, ptShort, ptFresh]) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'title check' }));
    await sleep(300);
  }

  // --- UF: the Unread filter (slice 12). Its chip counts the threads with messages from the
  // agent this device has not seen, General and old closed items included; the title sums
  // their messages. Under it every section lists only those rows (General stays pinned on
  // top); the open card's row stays while it is read; ⌘J and the next card after Done follow
  // the rows shown; an old closed item's row comes from GET /items/:id, and one the hub no
  // longer has is marked seen. ------------------------------------------------------------------
  {
    await toNext();
    await click('#filters [data-filter=all]');
    await typeInto('#search', '');
    const chipN = () => js(`(() => { const c = document.querySelector('#filters [data-filter=unread] .chip-count'); return c.hidden ? 0 : Number(c.innerText); })()`);
    const shown = (sel) => js(`[...document.querySelectorAll(${JSON.stringify(sel)})].filter((b) => b.getClientRects().length).map((b) => b.querySelector('.row-id').innerText)`);
    const ufAdd = (title, extra) => run(['item', 'add'], JSON.stringify(Object.assign({ kind: 'do', title: 'UF12 ' + title, why: 'unread filter', urgency: { level: 'whenever' } }, extra || {}))).item.id;
    const ufN = ufAdd('nothing unread');
    const uf1 = ufAdd('one');
    const uf2 = ufAdd('two');
    const ufW = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'UF12 waiting', state: 'waiting', waitingOn: 'Ana' })).item.id;
    const ufC = ufAdd('closed this week');
    const ufO = ufAdd('closed long ago');
    for (const id of [ufC, ufO]) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'closed for the unread filter' }));
    execFileSync('sqlite3', [state + '/mc.db', `UPDATE items SET created_at = '${old}', updated_at = '${old}', closed_at = '${old}' WHERE id = '${ufO}';`]);
    await waitFor('row ' + ufN, async () => rowClick(ufN));
    await waitFor('card ' + ufN, async () => (await card()) === ufN);
    await sleep(300);
    const c0 = await chipN();
    const t0 = await tCount();
    // Waiting and closed threads take a note (slice 19); the queue's take a plain say.
    for (const id of [uf1, uf2, ufW, ufC]) run(['say'].concat([ufW, ufC].includes(id) ? ['--note'] : []), JSON.stringify({ itemId: id, text: 'New for the unread filter' }));
    run(['say', '--note'], JSON.stringify({ itemId: ufO, text: 'Long after the close' }));
    run(['say', '--note'], JSON.stringify({ itemId: ufO, text: 'And again' }));
    run(['say'], JSON.stringify({ text: 'New in General for the unread filter' }));
    await waitFor('the chip counts six more', async () => (await chipN()) === c0 + 6);
    ok('UF the chip counts the threads with unread messages, General and an old closed item included', (await chipN()) === c0 + 6, { before: c0, now: await chipN() });
    ok('UF the title sums their messages, the old closed item\'s too', (await tCount()) === t0 + 7, { before: t0, title: await title() });
    await typeInto('#search', 'UF12');
    await click('#filters [data-filter=unread]');
    await waitFor('the old closed row', async () => (await shown('#closed .row')).includes(ufO), 6000);
    const uq = await shown('#doing .row, #upnext .row');
    const ufFirst = await card();
    const uView = { queue: uq, waiting: await shown('#waiting .row'), closed: await shown('#closed .row'), later: await js(`document.getElementById('later-title').hidden && document.getElementById('deferred').hidden`), general: await js(`!!document.getElementById('general-row').getClientRects().length`), pressed: await js(`document.querySelector('#filters [data-filter=unread]').getAttribute('aria-pressed')`) };
    ok('UF Unread lists only the unread rows: the queue\'s, Waiting open, Recently closed with the old closed item; Later hidden; General pinned', uView.pressed === 'true' && uq.length === 2 && uq.includes(uf1) && uq.includes(uf2) && JSON.stringify(uView.waiting) === JSON.stringify([ufW]) && JSON.stringify(uView.closed) === JSON.stringify([ufC, ufO]) && uView.later && uView.general, uView);
    ok('UF the open card\'s row stays while it is read', ufFirst === uq[0] && (await rowBadge(ufFirst)) === '' && (await shown('#upnext .row')).includes(ufFirst), { card: ufFirst, badge: await rowBadge(ufFirst) });
    // ⌘J: the next row shown; the card read before leaves the list.
    await js('document.activeElement && document.activeElement.blur()');
    await key('j', 4, { code: 'KeyJ', windowsVirtualKeyCode: 74 });
    await waitFor('⌘J to ' + uq[1], async () => (await card()) === uq[1]);
    await waitFor('the first row gone', async () => !(await shown('#upnext .row')).includes(ufFirst));
    ok('UF ⌘J opens the next row shown, and the card read before leaves the list', (await card()) === uq[1] && !(await shown('#upnext .row')).includes(ufFirst), { card: await card(), queue: await shown('#upnext .row') });
    // Done on the last queue row: the next row shown is Waiting's, opened pinned.
    await pointerClick('#card .card-composer [data-action=done]');
    await waitFor(uq[1] + ' done', async () => stateOf(uq[1]) === 'done');
    await waitFor('card ' + ufW, async () => (await card()) === ufW);
    ok('UF Done under Unread opens the next row shown (Waiting\'s)', (await card()) === ufW, { card: await card() });
    // A reload: the old closed item, never opened, is still counted and listed.
    await send('Page.reload');
    await sleep(800);
    await waitFor('live after reload', async () => (await connTone()) === 'ok');
    await waitFor('the title after reload', async () => (await tCount()) === t0 + 4);
    ok('UF first load: the title counts the old closed item\'s unseen messages', (await tCount()) === t0 + 4, { before: t0, title: await title() });
    await typeInto('#search', 'UF12');
    await click('#filters [data-filter=unread]');
    await waitFor('the old closed row after reload', async () => (await shown('#closed .row')).includes(ufO), 6000);
    ok('UF first load: the old closed item with an unseen message is listed under Unread', (await shown('#closed .row')).includes(ufO) && (await rowBadge(ufO)) === '2', { closed: await shown('#closed .row'), badge: await rowBadge(ufO) });
    // The phone: the chip, and back from a card read under Unread its row is gone.
    await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
    await sleep(400);
    await js(`history.state && history.state.mc === 'card' ? history.back() : null`);
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));
    const pChip = await js(`(() => { const b = document.querySelector('#filters [data-filter=unread]'); const c = b.querySelector('.chip-count'); return { shown: !!b.getClientRects().length, pressed: b.getAttribute('aria-pressed'), count: c.hidden ? 0 : Number(c.innerText) }; })()`);
    ok('UF phone: the Unread chip shows, pressed, with its count', pChip.shown && pChip.pressed === 'true' && pChip.count === (await chipN()) && pChip.count > 0, pChip);
    const pUnread = await tCount();
    await click(`#closed [data-closed-row="${ufO}"]`);
    await waitFor('phone card ' + ufO, async () => (await js(`document.body.classList.contains('m-card')`)) && (await card()) === ufO);
    // Read only once its thread has loaded: leaving before that leaves it unread, rightly.
    await waitFor('the thread read', async () => (await tCount()) < pUnread);
    await js('history.back()');
    await waitFor('phone list again', async () => !(await js(`document.body.classList.contains('m-card')`)));
    await waitFor('the read row gone', async () => !(await shown('#closed .row')).includes(ufO));
    ok('UF phone: back from a card read under Unread, its row has left the list', !(await shown('#closed .row')).includes(ufO), await shown('#closed .row'));
    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
    await sleep(300);

    // UF-gone: an unread item the hub no longer has (deleted under the page) is marked read on
    // this page (the hub cannot take a mark for it).
    // On General, so no card is open to read it.
    await typeInto('#search', '');
    await toGeneral();
    const ufG = ufAdd('gone');
    run(['say'], JSON.stringify({ itemId: ufG, text: 'Soon gone' }));
    await waitFor('row ' + ufG, async () => (await rowBadge(ufG)) === '1');
    // Closed first: a queue item deleted would leave a gap in the ranks, which fails the store's
    // write gate.
    run(['item', 'close', ufG], JSON.stringify({ state: 'done', receipt: 'soon gone' }));
    await waitFor('closed row ' + ufG, async () => js(`!!document.querySelector('#closed [data-closed-row="${ufG}"]')`));
    const goneChip = await chipN();
    const goneTitle = await tCount();
    execFileSync('sqlite3', [state + '/mc.db', `DELETE FROM items WHERE id = '${ufG}';`]);
    await click('#filters [data-filter=unread]');
    await waitFor('no longer counted', async () => (await rowBadge(ufG)) === null && !(await js(`[...document.querySelectorAll('#closed [data-closed-row]')].some((b) => b.dataset.closedRow === ${JSON.stringify(ufG)})`)), 6000);
    await waitFor('the chip and the title drop it', async () => (await chipN()) === goneChip - 1 && (await tCount()) === goneTitle - 1);
    ok('UF-gone an unread item the hub no longer has (404) is marked read on the page: no longer listed, and the chip and the title stop counting it', (await rowBadge(ufG)) === null && (await chipN()) === goneChip - 1 && (await tCount()) === goneTitle - 1 && !run(['export']).readMarks.some((m) => m.thread === ufG), { badge: await rowBadge(ufG), chip: [goneChip, await chipN()], title: [goneTitle, await tCount()], marks: run(['export']).readMarks });
    // Its messages and events go too, so the store stays whole for mc check.
    execFileSync('sqlite3', [state + '/mc.db', `DELETE FROM messages WHERE item_id = '${ufG}'; DELETE FROM events WHERE item_id = '${ufG}';`]);
    await click('#filters [data-filter=all]');
    for (const id of [ufN, uf1, uf2, ufW]) if (stateOf(id) !== 'done') run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'unread filter check' }));
    await toGeneral();
    await toNext();
    await sleep(300);
  }

  // --- RM: read marks kept by the hub (slice 19). A thread on screen in the focused window is
  // marked read in the hub (POST /events type read, at the newest message on screen); every
  // device counts from that mark, so a read elsewhere clears this page with no reload. A hidden
  // or unfocused window sends nothing; a mark never moves back; a send that fails is sent again.
  {
    await toNext();
    await click('#filters [data-filter=all]');
    await typeInto('#search', '');
    const hub = `http://127.0.0.1:${port}`;
    // Another device: its own session, paired as `mc open` pairs a browser.
    const otherCode = new URL(run(['open', '--print']).url).hash.replace('#pair=', '');
    const otherTok = (await (await fetch(hub + '/pair', { method: 'POST', headers: { 'Content-Type': 'application/json', Origin: hub }, body: JSON.stringify({ code: otherCode, label: 'RM other device' }) })).json()).token;
    let rmN = 0;
    const otherRead = async (itemId, at) => (await fetch(hub + '/events', { method: 'POST', headers: { 'Content-Type': 'application/json', Origin: hub, Authorization: 'Bearer ' + otherTok }, body: JSON.stringify({ id: 'rm-other-' + ++rmN, type: 'read', itemId, payload: { at } }) })).status;
    const markOf = (id) => (run(['export']).readMarks.find((m) => m.thread === id) || {}).at || null;
    const msgAt = (id, text) => (run(['export']).messages.find((m) => m.itemId === id && m.text === text) || {}).at;
    // A closed or waiting thread takes a note (slice 19, piece 1); the queue's a plain say.
    const say = (id, text, note) => { run(['say'].concat(note ? ['--note'] : []), JSON.stringify({ itemId: id, text })); return msgAt(id, text); };
    const postsFor = (id, at) => readPosts.filter((r) => r.body.itemId === id && (!at || r.body.payload.at === at));
    const rmCount = async () => { const m = /^\((\d+)\+?\) /.exec(await js('document.title')); return m ? Number(m[1]) : 0; };
    const rmAdd = (title, extra) => run(['item', 'add'], JSON.stringify(Object.assign({ kind: 'do', title: 'RM19 ' + title, why: 'read marks', urgency: { level: 'today' }, position: 1 }, extra || {}))).item.id;
    const rmA = rmAdd('read elsewhere');
    const rmB = rmAdd('open here');
    await waitFor('row ' + rmB, async () => rowClick(rmB));
    await waitFor('card ' + rmB, async () => (await card()) === rmB);
    const t0 = await rmCount();

    // Read on another device: this page clears with no reload.
    const aAt = say(rmA, 'For the other device');
    await waitFor('RM ' + rmA + ' unread', async () => (await rowBadge(rmA)) === '1');
    ok('RM (setup) a message in a thread not on screen counts here', (await rowBadge(rmA)) === '1' && (await rmCount()) === t0 + 1, { row: await rowBadge(rmA), title: await js('document.title') });
    ok('RM another device marks it read (200)', (await otherRead(rmA, aAt)) === 200, null);
    await waitFor('RM cleared here', async () => (await rowBadge(rmA)) === '' && (await rmCount()) === t0);
    ok('RM a read on another device clears the row and the title here, with no reload', (await rowBadge(rmA)) === '' && (await rmCount()) === t0, { row: await rowBadge(rmA), title: await js('document.title') });

    // Read here: the open card's thread, in the focused window, marked at its newest message.
    const bAt = say(rmB, 'In the open card');
    await waitFor('RM marked in the hub', async () => markOf(rmB) === bAt);
    ok('RM the open card\'s thread is marked read in the hub at its newest message, not the time of the read', markOf(rmB) === bAt && postsFor(rmB, bAt).length === 1 && (await rowBadge(rmB)) === '', { mark: markOf(rmB), at: bAt, posts: postsFor(rmB).map((r) => r.body) });

    // Unfocused, then hidden: a message in the open card counts and no mark is sent.
    await js(`window.__focused = false; window.dispatchEvent(new Event('blur'))`);
    const b2 = say(rmB, 'While unfocused');
    await waitFor('RM shown while unfocused', async () => /While unfocused/.test((await text('#card .card-thread')) || ''));
    await waitFor('RM counted while unfocused', async () => (await rowBadge(rmB)) === '1');
    await sleep(600);
    ok('RM an unfocused window sends no mark: the hub keeps the old one and the row counts 1', postsFor(rmB, b2).length === 0 && markOf(rmB) === bAt && (await rowBadge(rmB)) === '1', { posts: postsFor(rmB).map((r) => r.body), mark: markOf(rmB) });
    await js(`Object.defineProperty(document, 'visibilityState', { get: () => 'hidden', configurable: true }); window.__focused = true; document.dispatchEvent(new Event('visibilitychange')); window.dispatchEvent(new Event('focus'))`);
    const b3 = say(rmB, 'While hidden');
    await waitFor('RM shown while hidden', async () => /While hidden/.test((await text('#card .card-thread')) || ''));
    await waitFor('RM counted while hidden', async () => (await rowBadge(rmB)) === '2');
    await sleep(600);
    ok('RM a hidden window sends no mark either: the row counts 2', postsFor(rmB, b2).length === 0 && postsFor(rmB, b3).length === 0 && markOf(rmB) === bAt && (await rowBadge(rmB)) === '2', { posts: postsFor(rmB).map((r) => r.body), mark: markOf(rmB) });
    await js(`delete document.visibilityState; document.dispatchEvent(new Event('visibilitychange'))`);
    await waitFor('RM read on return', async () => markOf(rmB) === b3 && (await rowBadge(rmB)) === '');
    ok('RM back in front, one mark at the newest message', markOf(rmB) === b3 && postsFor(rmB, b3).length === 1 && postsFor(rmB, b2).length === 0 && (await rowBadge(rmB)) === '', { posts: postsFor(rmB).map((r) => r.body), mark: markOf(rmB) });

    // Never back: an older time from another device leaves the mark, and this page, as they are.
    ok('RM an older mark from another device is answered with the stored one', (await otherRead(rmB, bAt)) === 200 && markOf(rmB) === b3, markOf(rmB));
    await sleep(600);
    ok('RM and nothing counts again here', (await rowBadge(rmB)) === '' && (await rmCount()) === t0, { row: await rowBadge(rmB), title: await js('document.title') });

    // A send that fails is sent again, and the count does not come back meanwhile.
    failReads = true;
    const b4 = say(rmB, 'While the hub is out of reach');
    await waitFor('RM the failed send', async () => postsFor(rmB, b4).some((r) => r.failed));
    await sleep(300);
    ok('RM a failed send: the hub has the old mark, and the row stays read on this page', markOf(rmB) === b3 && (await rowBadge(rmB)) === '', { mark: markOf(rmB), row: await rowBadge(rmB) });
    failReads = false;
    await waitFor('RM sent again', async () => markOf(rmB) === b4, 6000);
    ok('RM it is sent again, and the hub takes it', markOf(rmB) === b4 && postsFor(rmB, b4).length >= 2 && postsFor(rmB, b4).some((r) => !r.failed), { mark: markOf(rmB), posts: postsFor(rmB, b4).length });

    // A send the hub could not take, then the window goes behind before the retry: no retry is
    // sent, and the row counts what the hub has; back in front, it is marked.
    failReads = true;
    const b5 = say(rmB, 'Failed, then left behind');
    await waitFor('RM the failed send before leaving', async () => postsFor(rmB, b5).some((r) => r.failed));
    await js(`window.__focused = false; window.dispatchEvent(new Event('blur'))`);
    failReads = false;
    await sleep(2500);
    ok('RM a window gone behind gets no retry: one failed send, the hub keeps the old mark, and the row counts 1', postsFor(rmB, b5).length === 1 && markOf(rmB) === b4 && (await rowBadge(rmB)) === '1', { posts: postsFor(rmB, b5).length, mark: markOf(rmB), row: await rowBadge(rmB) });
    await js(`window.__focused = true; window.dispatchEvent(new Event('focus'))`);
    await waitFor('RM marked once in front', async () => markOf(rmB) === b5 && (await rowBadge(rmB)) === '');
    ok('RM back in front it is marked', markOf(rmB) === b5 && (await rowBadge(rmB)) === '', { mark: markOf(rmB), row: await rowBadge(rmB) });

    // A 408 (the hub's body deadline) is sent again, like a 5xx.
    fakeReads = { status: 408, n: 1 };
    const b6 = say(rmB, 'Answered 408 first');
    await waitFor('RM sent again after a 408', async () => markOf(rmB) === b6, 6000);
    ok('RM a 408 is sent again, and the hub takes it', markOf(rmB) === b6 && postsFor(rmB, b6).length === 2 && postsFor(rmB, b6)[0].failed, { mark: markOf(rmB), posts: postsFor(rmB, b6).length });
    fakeReads = null;

    // Covered by the docs viewer: the card is not on screen, so nothing is marked until it
    // closes.
    await click('#docs-btn');
    await waitFor('RM the docs open', async () => js(`!document.getElementById('docs').hidden`));
    const b7 = say(rmB, 'Behind the docs');
    await waitFor('RM counted behind the docs', async () => (await rowBadge(rmB)) === '1');
    await sleep(600);
    ok('RM behind the docs viewer no mark is sent, and the row counts 1', postsFor(rmB, b7).length === 0 && markOf(rmB) === b6 && (await rowBadge(rmB)) === '1', { posts: postsFor(rmB, b7).length, mark: markOf(rmB), row: await rowBadge(rmB) });
    await click('#docs-btn');
    await waitFor('RM marked once the docs close', async () => markOf(rmB) === b7 && (await rowBadge(rmB)) === '');
    ok('RM once the docs close, the card\'s thread is marked', markOf(rmB) === b7 && (await card()) === rmB, { mark: markOf(rmB), card: await card() });

    // A new message whose thread fetch fails was never on screen: no mark for it.
    await js(`(() => { window.__fetchBeforeRM = window.fetch; const bad = '/items/' + ${JSON.stringify(rmB)}; window.fetch = (u, o) => (String(u).includes(bad) ? Promise.reject(new TypeError('failed by the check')) : window.__fetchBeforeRM(u, o)); return true; })()`);
    const b8 = say(rmB, 'Its thread fetch fails');
    await waitFor('RM counted when the fetch fails', async () => (await rowBadge(rmB)) === '1');
    await sleep(800);
    ok('RM a message announced by a frame whose thread fetch fails is not marked read', postsFor(rmB, b8).length === 0 && markOf(rmB) === b7 && (await rowBadge(rmB)) === '1' && !/Its thread fetch fails/.test((await text('#card .card-thread')) || ''), { posts: postsFor(rmB, b8).length, mark: markOf(rmB), row: await rowBadge(rmB) });
    await js(`(() => { window.fetch = window.__fetchBeforeRM; delete window.__fetchBeforeRM; return true; })()`);
    await rowClick(rmA);
    await waitFor('card ' + rmA, async () => (await card()) === rmA);
    await rowClick(rmB);
    await waitFor('RM marked once it loads', async () => markOf(rmB) === b8 && (await rowBadge(rmB)) === '', 6000);

    // A refusal (409, as for an item pruned under its open card) is sent once, not on every
    // render while the thread stays on screen.
    fakeReads = { status: 409, n: 1000 };
    const b9 = say(rmB, 'Refused by the hub');
    await waitFor('RM the refused send', async () => postsFor(rmB, b9).length > 0);
    await sleep(1500);
    ok('RM a refused mark is sent once, not again and again', postsFor(rmB, b9).length === 1 && markOf(rmB) === b8, { posts: postsFor(rmB, b9).length, mark: markOf(rmB) });
    fakeReads = null;
    // Opened again, it is sent again (and taken).
    await rowClick(rmA);
    await waitFor('card ' + rmA, async () => (await card()) === rmA);
    await rowClick(rmB);
    await waitFor('RM sent again once opened again', async () => markOf(rmB) === b9, 6000);
    ok('RM opened again, the held-back mark is sent and taken', markOf(rmB) === b9 && (await rowBadge(rmB)) === '', { mark: markOf(rmB), row: await rowBadge(rmB) });

    // The hub stores an earlier mark than sent (its clock behind): that time is held back while
    // the card stays open, and sent again once it is opened again.
    fakeReads = { status: 200, n: 1, body: { read: { itemId: rmB, at: b9 } } };
    const b10 = say(rmB, 'Clamped by a clock behind');
    await waitFor('RM the clamped answer', async () => postsFor(rmB, b10).length > 0);
    await sleep(1200);
    ok('RM a clamped mark: held back while the card stays open (1 post)', postsFor(rmB, b10).length === 1 && markOf(rmB) === b9, { posts: postsFor(rmB, b10).length, mark: markOf(rmB) });
    await rowClick(rmA);
    await waitFor('card ' + rmA, async () => (await card()) === rmA);
    await rowClick(rmB);
    await waitFor('RM the clamped time sent again once opened again', async () => markOf(rmB) === b10, 6000);
    ok('RM opened again, the clamped time is sent again and taken', markOf(rmB) === b10 && postsFor(rmB, b10).length === 2, { mark: markOf(rmB), posts: postsFor(rmB, b10).length });

    // More new messages than a page holds, and the fetch of the pages between fails: nothing
    // past the hole shows or is marked read.
    const gapHook = (mode) => js(`(() => { if (!window.__fetchBeforeGap) window.__fetchBeforeGap = window.fetch; const real = window.__fetchBeforeGap; const p = '/items/' + ${JSON.stringify(rmB)}; const mode = ${JSON.stringify(mode)}; window.fetch = mode === 'off' ? real : (u, o) => { const s = String(u); if (!s.includes(p)) return real(u, o); if (mode === 'all' || s.includes('before=')) return Promise.resolve(new Response('{"error":"failed by the check"}', { status: 503, headers: { 'Content-Type': 'application/json' } })); return real(u, o); }; if (mode === 'off') delete window.__fetchBeforeGap; return true; })()`);
    await gapHook('all');
    let gapFirst = null;
    for (let i = 0; i < 54; i++) {
      if (i === 0) gapFirst = say(rmB, 'Past the hole 0');
      else run(['say'], JSON.stringify({ itemId: rmB, text: 'Past the hole ' + i }));
    }
    await gapHook('between');
    const gapLast = say(rmB, 'The newest, past the hole');
    await waitFor('RM counted past the hole', async () => (await rowBadge(rmB)) === '20+', 8000);
    await sleep(1500);
    const pastHole = readPosts.filter((r) => r.body.itemId === rmB && r.body.payload.at >= gapFirst);
    ok('RM a hole the page could not fill: no mark past it, nothing past it shown, and the row counts 20+', pastHole.length === 0 && markOf(rmB) === b10 && (await rowBadge(rmB)) === '20+' && !/The newest, past the hole/.test((await text('#card .card-thread')) || ''), { posts: pastHole.map((r) => r.body.payload.at), mark: markOf(rmB), row: await rowBadge(rmB) });
    await gapHook('off');
    await rowClick(rmA);
    await waitFor('card ' + rmA, async () => (await card()) === rmA);
    await rowClick(rmB);
    await waitFor('RM marked once the hole is filled', async () => markOf(rmB) === gapLast && (await rowBadge(rmB)) === '', 8000);
    ok('RM once the pages between load, it is marked at the newest', markOf(rmB) === gapLast, markOf(rmB));

    // A message in a done thread and in a waiting thread, never opened on this page: listed
    // under Unread, and still after a reload, since the counts are the hub's.
    const rmD = rmAdd('done');
    run(['item', 'close', rmD], JSON.stringify({ state: 'done', receipt: 'read marks' }));
    const rmW = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'RM19 waiting', state: 'waiting', waitingOn: 'Ana' })).item.id;
    say(rmD, 'A note after the close', true);
    say(rmW, 'A note while it waits', true);
    await typeInto('#search', 'RM19');
    await click('#filters [data-filter=unread]');
    const listedUnread = async () => ({
      closed: await js(`[...document.querySelectorAll('#closed [data-closed-row]')].filter((b) => b.getClientRects().length).map((b) => b.dataset.closedRow)`),
      waiting: await js(`[...document.querySelectorAll('#waiting .row')].filter((b) => b.getClientRects().length).map((b) => b.querySelector('.row-id').innerText)`),
    });
    await waitFor('RM listed under Unread', async () => { const l = await listedUnread(); return l.closed.includes(rmD) && l.waiting.includes(rmW); });
    const l1 = await listedUnread();
    ok('RM a note in a done thread and in a waiting thread, never opened here, are listed under Unread with 1 each', l1.closed.includes(rmD) && l1.waiting.includes(rmW) && (await rowBadge(rmD)) === '1' && (await rowBadge(rmW)) === '1', l1);
    await send('Page.reload');
    await sleep(800);
    await waitFor('live after reload', async () => (await connTone()) === 'ok');
    await typeInto('#search', 'RM19');
    await click('#filters [data-filter=unread]');
    await waitFor('RM listed after the reload', async () => { const l = await listedUnread(); return l.closed.includes(rmD) && l.waiting.includes(rmW); });
    ok('RM after a reload they are still listed, and the threads read before still read', (await rowBadge(rmD)) === '1' && (await rowBadge(rmW)) === '1' && (await rowBadge(rmA)) === null && (await rowBadge(rmB)) === null, { d: await rowBadge(rmD), w: await rowBadge(rmW), a: await rowBadge(rmA), b: await rowBadge(rmB) });

    // Tidy: read the two, close the rest.
    for (const id of [rmD, rmW]) ok('RM (tidy) ' + id + ' read', (await otherRead(id, new Date().toISOString())) === 200, null);
    await click('#filters [data-filter=all]');
    await typeInto('#search', '');
    for (const id of [rmA, rmB, rmW]) if (stateOf(id) !== 'done') run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'read marks check' }));
    await toNext();
    await sleep(300);
  }

  // --- RS: the sort beside the filter chips, Priority (the sections) or Recent: one flat list
  // of every row the filter shows, newest message from anyone first, each row with that time
  // ("YYYY-MM-DD HH:MM"); items with no messages last, in priority order; no headers, no Add,
  // no reordering. The filter narrows it as it narrows the sections. -----------------------------
  {
    await toNext();
    await click('#filters [data-filter=all]');
    await typeInto('#search', '');
    const rsShown = () => js(`[...document.querySelectorAll('#list .row:not(.general-row)')].filter((b) => b.getClientRects().length).map((b) => b.querySelector('.row-id').innerText)`);
    const rsAdd = (title, extra) => run(['item', 'add'], JSON.stringify(Object.assign({ kind: 'do', title: 'RS13 ' + title, why: 'recent sort', urgency: { level: 'whenever' } }, extra || {}))).item.id;
    const rsQ1 = rsAdd('queue one');
    const rsQ2 = rsAdd('queue two');
    const rsN = rsAdd('no messages');
    const rsW = rsAdd('waiting', { state: 'waiting', waitingOn: 'Ana' });
    const rsWN = rsAdd('waiting, no messages', { state: 'waiting', waitingOn: 'Ana' });
    const rsT = rsAdd('the time fixture');
    const rsC = rsAdd('closed this week');
    run(['item', 'close', rsC], JSON.stringify({ state: 'done', receipt: 'closed for the recent sort' }));
    // A closed question with no messages: last (closed after Waiting in priority order), and
    // gone under Recent + To do.
    const rsQC = rsAdd('closed question', { kind: 'question', ask: 'Which?' });
    run(['item', 'close', rsQC], JSON.stringify({ state: 'done', receipt: 'closed for the recent sort' }));
    // The fixture's message at a fixed local time, older than the others.
    run(['say'], JSON.stringify({ itemId: rsT, text: 'At a fixed time' }));
    const rsFixed = new Date(2026, 11, 8, 19, 4, 0).toISOString();
    execFileSync('sqlite3', [state + '/mc.db', `UPDATE messages SET at = '${rsFixed}' WHERE item_id = '${rsT}';`]);
    // Read (a mark in the hub, as another device would set it), so Recent + Unread leaves it out.
    execFileSync('sqlite3', [state + '/mc.db', `INSERT INTO read_marks (thread, at, updated_at) VALUES ('${rsT}', '${rsFixed}', '${rsFixed}');`]);
    // Waiting and closed threads take a note (slice 19); the queue's take a plain say.
    for (const id of [rsW, rsC, rsQ2, rsQ1]) run(['say'].concat([rsW, rsC].includes(id) ? ['--note'] : []), JSON.stringify({ itemId: id, text: 'New for the recent sort' }));
    // The user's own reply last, on queue two: the newest message from anyone.
    await waitFor('row ' + rsQ2, async () => rowClick(rsQ2));
    await waitFor('card ' + rsQ2, async () => (await card()) === rsQ2);
    await typeInto('#card .card-composer textarea', 'Mine, the newest');
    await click('#card .card-composer [data-action=reply]');
    await waitFor('the reply saved', async () => (run(['export']).messages || []).some((m) => m.itemId === rsQ2 && m.text === 'Mine, the newest'));
    await typeInto('#search', 'RS13');
    const prioOrder = await rsShown();
    await click('#sorts [data-sort=recent]');
    // The whole order, not just the first row: queue two's own say already puts it first in a
    // frame from before queue one's say and the reply, and the poller can deliver those late.
    await waitFor('the recent order', async () => JSON.stringify(await rsShown()) === JSON.stringify([rsQ2, rsQ1, rsC, rsW, rsT, rsN, rsWN, rsQC]));
    const rView = {
      order: await rsShown(),
      pressed: await js(`[...document.querySelectorAll('#sorts button')].map((b) => b.dataset.sort + ':' + b.getAttribute('aria-pressed')).join()`),
      heads: await js(`[...document.querySelectorAll('#later-title, #waiting-title, #closed-title, #upnext-title, #upnext li.level-head, #fresh, #add-fab')].filter((x) => x.getClientRects().length).length`),
      sections: await js(`['doing', 'deferred', 'waiting', 'closed'].map((id) => document.getElementById(id)).filter((x) => x.getClientRects().length && x.querySelector('.row')).length`),
      general: await js(`!!document.getElementById('general-row').getClientRects().length`),
    };
    ok('RS Recent under All: one flat list, newest message from anyone first (the user\'s reply too), Waiting\'s and the week\'s closed one in time order, items with no messages last in priority order; no headers, no Add; General pinned', JSON.stringify(rView.order) === JSON.stringify([rsQ2, rsQ1, rsC, rsW, rsT, rsN, rsWN, rsQC]) && rView.pressed === 'priority:false,recent:true' && rView.heads === 0 && rView.sections === 0 && rView.general, Object.assign({ priority: prioOrder }, rView));
    const rsTime = (id) => js(`(() => { const b = [...document.querySelectorAll('#list .row')].find((x) => x.querySelector('.row-id').innerText === ${JSON.stringify(id)}); const t = b && b.querySelector('.recent-when'); return { text: t ? t.textContent : null, label: b ? b.getAttribute('aria-label') : null }; })()`);
    const tW = await rsTime(rsT);
    const tN = await rsTime(rsN);
    ok('RS each row shows its newest message\'s time as YYYY-MM-DD HH:MM, local, in its label too; a row with no messages shows none', tW.text === '2026-12-08 19:04' && tW.label.includes('2026-12-08 19:04') && tN.text === null && !/\d{4}-\d\d-\d\d \d\d:\d\d/.test(tN.label), { fixture: tW, none: tN });
    // No reordering: nothing draggable, Alt+↑ moves nothing.
    const rsRank0 = run(['item', 'show', rsQ2]).item.rank;
    const rsSent0 = requests.filter((r) => r.path === '/events' && r.body && r.body.type === 'rank').length;
    await js('document.activeElement && document.activeElement.blur()');
    await key('ArrowUp', 1, { code: 'ArrowUp', windowsVirtualKeyCode: 38 });
    await sleep(400);
    const rsMove = { movable: await js(`document.querySelectorAll('#list li.movable').length`), sent: requests.filter((r) => r.path === '/events' && r.body && r.body.type === 'rank').length - rsSent0, rank: run(['item', 'show', rsQ2]).item.rank, rank0: rsRank0 };
    ok('RS no reordering under Recent: no row can be dragged, and Alt+↑ moves nothing', rsMove.movable === 0 && rsMove.sent === 0 && rsMove.rank === rsRank0, rsMove);
    // Recent + To do: a kind filter narrows every row, the closed ones too. From General, so
    // the filter's change opens no card (and reads none).
    await toGeneral();
    await click('#filters [data-filter=do]');
    await waitFor('the to-do rows', async () => !(await rsShown()).includes(rsQC));
    ok('RS Recent + To do: the kind filter narrows every row, closed ones included', JSON.stringify(await rsShown()) === JSON.stringify([rsQ2, rsQ1, rsC, rsW, rsT, rsN, rsWN]), await rsShown());
    // Recent + Unread: only the unread rows, in the same time order. Queue one opened and held;
    // Done moves on to the next row in time (the closed one), not the next section's
    // (Waiting's); ⌘J then goes on in display order.
    await click('#filters [data-filter=unread]');
    await waitFor('the unread recent rows', async () => JSON.stringify(await rsShown()) === JSON.stringify([rsQ1, rsC, rsW]));
    ok('RS Recent + Unread: only the unread rows, newest first, whatever the section', JSON.stringify(await rsShown()) === JSON.stringify([rsQ1, rsC, rsW]), await rsShown());
    await rowClick(rsQ1);
    await waitFor('card ' + rsQ1, async () => (await card()) === rsQ1);
    await pointerClick('#card .card-composer [data-action=done]');
    await waitFor(rsQ1 + ' done', async () => stateOf(rsQ1) === 'done');
    await waitFor('card ' + rsC, async () => (await card()) === rsC);
    ok('RS Recent + Unread: Done opens the next row in time order (the closed one), not the next section\'s', (await card()) === rsC, { card: await card(), order: await rsShown() });
    await js('document.activeElement && document.activeElement.blur()');
    await key('j', 4, { code: 'KeyJ', windowsVirtualKeyCode: 74 });
    await waitFor('⌘J to ' + rsW, async () => (await card()) === rsW);
    ok('RS Recent: ⌘J follows the display order', (await card()) === rsW, { card: await card(), order: await rsShown() });
    // Priority again: the sections, their headers and the drag are back.
    await click('#filters [data-filter=all]');
    await click('#sorts [data-sort=priority]');
    await waitFor('the sections back', async () => js(`!document.getElementById('waiting-title').hidden && !document.getElementById('closed-title').hidden`));
    const pView = { upnext: await js(`!!document.getElementById('upnext-title').getClientRects().length`), heads: await js(`document.querySelectorAll('#upnext li.level-head').length`), movable: await js(`document.querySelectorAll('#list li.movable').length`), time: await js(`document.querySelectorAll('#list .recent-when').length`), closed: await js(`!!document.querySelector('#closed [data-closed-row="${rsC}"]')`) };
    ok('RS Priority: the sections as before, with their headers, Up next\'s drag, and no times', pView.upnext && pView.heads > 0 && pView.movable > 0 && pView.time === 0 && pView.closed, pView);
    // A reload returns to Priority, as the filter returns to All.
    await click('#sorts [data-sort=recent]');
    await waitFor('recent again', async () => js(`document.querySelector('#sorts [data-sort=recent]').getAttribute('aria-pressed') === 'true'`));
    await send('Page.reload');
    await sleep(800);
    await waitFor('live after reload', async () => (await connTone()) === 'ok');
    ok('RS a reload returns to Priority', (await js(`document.querySelector('#sorts [data-sort=priority]').getAttribute('aria-pressed')`)) === 'true' && (await js(`document.querySelectorAll('#list .recent-when').length`)) === 0, await js(`[...document.querySelectorAll('#sorts button')].map((b) => b.getAttribute('aria-pressed')).join()`));
    await typeInto('#search', '');
    for (const id of [rsQ2, rsN, rsW, rsWN, rsT]) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'recent sort check' }));
    await toNext();
    await sleep(300);
  }

  // --- SN: the sound for a message from the agent (slice 12). The page calls the window's
  // play_sound; here, a plain tab, it calls window.__mcSoundProbe instead (the stand-in), and a
  // counting __TAURI_INTERNALS__.invoke proves it never calls the window's. One per message, one
  // per burst (5 s), none for the thread on screen in the focused window, none for the user's
  // own, none on a reload's first state; a lost connection (the hub stopped and started again)
  // sounds once when it comes back. -------------------------------------------------------------
  {
    await send('Page.addScriptToEvaluateOnNewDocument', { source: `window.__snd = 0; window.__mcSoundProbe = function () { window.__snd++; }; window.__tauriCalls = []; window.__TAURI_INTERNALS__ = { invoke: function (c) { window.__tauriCalls.push(c); return Promise.resolve(); } };` });
    // An add that fails says why, rather than breaking the run on a missing item.
    const snAdd = (title, level) => {
      const r = run(['item', 'add'], JSON.stringify({ kind: 'do', title, why: 'sound', urgency: { level } }));
      if (!r.item) throw new Error('mc item add ' + title + ': ' + JSON.stringify(r));
      return r.item.id;
    };
    const snA = snAdd('SN12 on screen', 'today');
    const snB = snAdd('SN12 elsewhere', 'whenever');
    run(['say'], JSON.stringify({ itemId: snB, text: 'Before the reload' }));
    // The hub's state has it before the reload (its poller may not have seen it yet, and the
    // reloaded page's first state would then not hold it).
    await waitFor('the message before the reload', async () => (await rowBadge(snB)) === '1');
    await send('Page.reload');
    await sleep(800);
    await waitFor('live after reload', async () => (await connTone()) === 'ok');
    await waitFor('row ' + snA, async () => rowClick(snA));
    await waitFor('card ' + snA, async () => (await card()) === snA);
    await sleep(1500);
    const snd = () => js('window.__snd');
    ok('SN-reload a reload\'s first state sounds nothing', (await snd()) === 0, await snd());
    // Waits until SOUND_GAP_MS (5 s) has passed since `at`.
    const pastGap = async (at) => sleep(Math.max(0, 5300 - (Date.now() - at)));
    run(['say'], JSON.stringify({ itemId: snB, text: 'One' }));
    await waitFor('one sound', async () => (await snd()) === 1);
    let at = Date.now();
    ok('SN a message from the agent sounds once', (await snd()) === 1, await snd());
    run(['say'], JSON.stringify({ itemId: snB, text: 'Two' }));
    run(['say'], JSON.stringify({ text: 'Three, in General' }));
    await sleep(1500);
    ok('SN a burst within 5 s sounds once', (await snd()) === 1, await snd());
    await pastGap(at);
    run(['say'], JSON.stringify({ itemId: snA, text: 'In the thread on screen' }));
    await sleep(1500);
    const snShown = await snd();
    run(['say'], JSON.stringify({ itemId: snB, text: 'Elsewhere again' }));
    await waitFor('the sound after', async () => (await snd()) === 2);
    at = Date.now();
    ok('SN the thread on screen in the focused window sounds nothing (and the next elsewhere does)', snShown === 1 && (await snd()) === 2, { shown: snShown, after: await snd() });
    await pastGap(at);
    await typeInto('#card .card-composer textarea', 'SN12 mine');
    await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
    await waitFor('own message saved', async () => (run(['export']).messages || []).some((m) => m.itemId === snA && m.text === 'SN12 mine'));
    await sleep(1500);
    ok('SN the user\'s own message sounds nothing', (await snd()) === 2, await snd());
    // A plain tab with no stand-in: a message the page would sound for calls nothing.
    await pastGap(at);
    await js('delete window.__mcSoundProbe');
    run(['say'], JSON.stringify({ itemId: snB, text: 'In a plain tab' }));
    await sleep(1500);
    ok('SN in a plain tab (no stand-in) the window\'s play_sound is never called', (await js(`window.__tauriCalls.filter((c) => c === 'play_sound').length`)) === 0 && (await snd()) === 2, await js('window.__tauriCalls'));
    await js('window.__mcSoundProbe = function () { window.__snd++; }');
    at = Date.now();
    // SN-gap: messages while the connection is lost sound once when it is back. The hub stops
    // (its stream ends; CDP's offline mode leaves an open stream to 127.0.0.1 alone), the agent
    // writes to the store meanwhile, and a new hub starts on the same port and store.
    await pastGap(at);
    await stop(hub);
    await waitFor('the connection lost', async () => (await connTone()) !== 'ok', 10000);
    run(['say'], JSON.stringify({ itemId: snB, text: 'While away' }));
    run(['say'], JSON.stringify({ text: 'While away, in General' }));
    const hub2 = start(mc, ['serve'], env);
    let hub2Out = '';
    hub2.stdout.on('data', (d) => (hub2Out += d));
    hub2.stderr.on('data', (d) => (hub2Out += d));
    await until('the hub to listen again', () => hub2Out.includes('"listening"') || hub2.exitCode !== null, 10000);
    if (hub2.exitCode !== null) throw new Error('mc serve exited on its restart: ' + hub2Out.trim());
    liveHub = hub2;
    await waitFor('live again', async () => (await connTone()) === 'ok', 30000);
    await waitFor('the sound for the gap', async () => (await snd()) === 3, 6000);
    await sleep(1500);
    ok('SN-gap messages while the connection was lost sound exactly once when it is back', (await snd()) === 3, await snd());
    for (const id of [snA, snB]) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'sound check' }));
    await sleep(300);
  }

  // --- VO: Voice (slice 15). The page reads through its engine; here, a plain tab, it uses
  // window.__mcSpeechProbe (the stand-in): what was said is recorded, and the check ends each
  // speech itself. The window is behind (document.hasFocus false) for the whole block. ---------
  {
    await js(`(() => {
      window.__said = []; window.__spOpts = []; window.__spStops = 0; window.__spEnd = null;
      window.__mcSpeechProbe = {
        speak(t, o) { window.__said.push(t); window.__spOpts.push(o || null); return new Promise((r) => { window.__spEnd = r; }); },
        stop() { window.__spStops++; const e = window.__spEnd; window.__spEnd = null; if (e) e(false); },
      };
      document.hasFocus = () => false;
      return true;
    })()`);
    const said = () => js('window.__said.slice()');
    const stops = () => js('window.__spStops');
    const endSpeech = () => js(`(() => { const e = window.__spEnd; window.__spEnd = null; if (e) e(true); return !!e; })()`);
    const playOf = (sel, words) => `[...document.querySelectorAll(${JSON.stringify(sel + ' .msg')})].find((m) => m.querySelector('.msg-text') && m.querySelector('.msg-text').textContent.includes(${JSON.stringify(words)}))`;
    const pressPlay = (sel, words) => js(`(() => { const m = ${playOf(sel, words)}; const b = m && m.querySelector('.msg-head .msg-play'); if (!b) return false; b.click(); return true; })()`);
    const buttons = (sel) => js(`[...document.querySelectorAll(${JSON.stringify(sel + ' .msg-play')})].map((b) => b.textContent)`);
    const voAdd = (title, level) => run(['item', 'add'], JSON.stringify({ kind: 'do', title, why: 'voice', urgency: { level }, position: 1 })).item.id;
    const voA = voAdd('VO the thread read aloud', 'today');
    const voB = voAdd('VO another thread', 'whenever');
    run(['say'], JSON.stringify({ itemId: voA, text: 'Old news, from before Voice.' }));
    await click('#filters [data-filter="all"]');
    await waitFor('row ' + voA, async () => rowClick(voA));
    await waitFor('card ' + voA + ' with its message', async () => (await card()) === voA && js(`!!(${playOf('#card', 'Old news')})`), 6000);
    const first = { pressed: await js(`document.getElementById('voice-btn').getAttribute('aria-pressed')`), plays: await buttons('#card'), inHead: await js(`!!(${playOf('#card', 'Old news')}).querySelector('.msg-head .msg-play')`) };
    ok('VO Voice is off after a load; a message has Play in its head line', first.pressed === 'false' && first.plays.length >= 1 && first.plays.every((p) => p === 'Play') && first.inHead, first);

    await click('#voice-btn');
    await sleep(800);
    const on = { pressed: await js(`document.getElementById('voice-btn').getAttribute('aria-pressed')`), said: await said() };
    ok('VO Voice on reads nothing that came before it', on.pressed === 'true' && on.said.length === 0, on);

    // The last sound (SN) was over 5 s ago, so a chirp here would sound.
    await sleep(5300);
    const snd0 = await js('window.__snd');
    run(['say'], JSON.stringify({ itemId: voA, text: 'The deploy is done. See https://github.com/acme/pr/1 for it.\n```sh\nmake deploy\n```\nRun `make check` next.' }));
    await waitFor('the message read aloud', async () => (await said()).length === 1, 8000);
    await sleep(1200);
    const r1 = { said: await said(), stopShown: await buttons('#card'), snd: await js('window.__snd') };
    const t1 = r1.said[0] || '';
    ok('VO a message from the agent in the open thread is read by itself, with the window behind, and plays no chirp', t1.includes('The deploy is done.') && r1.snd === snd0, r1);
    ok('VO what is read leaves out links and code blocks; inline code is read as words', !t1.includes('https') && !t1.includes('github') && !t1.includes('make deploy') && t1.includes('Run make check next.'), t1);
    ok('VO the message being read shows Stop, the others Play', r1.stopShown.filter((b) => b === 'Stop').length === 1, r1.stopShown);

    run(['say'], JSON.stringify({ itemId: voA, text: 'Second message.' }));
    run(['say'], JSON.stringify({ itemId: voA, text: 'Third message.' }));
    await waitFor('both in the thread', async () => js(`!!(${playOf('#card', 'Third message.')})`), 8000);
    await sleep(800);
    const oneAtATime = (await said()).length;
    await endSpeech();
    await waitFor('the second read', async () => (await said()).length === 2, 4000);
    await endSpeech();
    await waitFor('the third read', async () => (await said()).length === 3, 4000);
    const s3 = await said();
    ok('VO one at a time, then the next in the order they came', oneAtATime === 1 && s3[1] === 'Second message.' && s3[2] === 'Third message.', { oneAtATime, s3 });
    await endSpeech();
    await sleep(400);
    ok('VO when the speech ends, Stop is Play again', (await buttons('#card')).every((b) => b === 'Play'), await buttons('#card'));

    run(['say'], JSON.stringify({ itemId: voB, text: 'VO elsewhere' }));
    await waitFor('the chirp for another thread', async () => (await js('window.__snd')) === snd0 + 1, 6000);
    await sleep(500);
    ok('VO a message in another thread is not read and still chirps', (await said()).length === 3 && (await js('window.__snd')) === snd0 + 1, { said: await said(), snd: await js('window.__snd') });

    // Stop on the message: at once, and the one waiting behind it is not read.
    run(['say'], JSON.stringify({ itemId: voA, text: 'Fourth, to stop.' }));
    await waitFor('the fourth read', async () => (await said()).length === 4, 8000);
    run(['say'], JSON.stringify({ itemId: voA, text: 'Fifth, dropped by the stop.' }));
    await waitFor('the fifth in the thread', async () => js(`!!(${playOf('#card', 'Fifth, dropped')})`), 8000);
    await sleep(500);
    let st = await stops();
    await pressPlay('#card', 'Fourth, to stop.');
    await sleep(800);
    const r4 = { stops: (await stops()) - st, said: (await said()).length, buttons: await buttons('#card') };
    ok('VO Stop on the message stops it at once; the one waiting is not read', r4.stops === 1 && r4.said === 4 && r4.buttons.every((b) => b === 'Play'), r4);

    // Play on any message, an old one too; Play on another stops the one being read.
    await pressPlay('#card', 'Old news');
    await waitFor('the old one read', async () => (await said()).length === 5, 4000);
    st = await stops();
    await pressPlay('#card', 'Fifth, dropped');
    await waitFor('the fifth read', async () => (await said()).length === 6, 4000);
    const s6 = await said();
    ok('VO Play reads any message, an old one too; Play on another stops the one being read', s6[4] === 'Old news, from before Voice.' && s6[5] === 'Fifth, dropped by the stop.' && (await stops()) - st === 1, { s6, stops: (await stops()) - st });

    // Typing in the reply box stops it; a message that arrives meanwhile waits for Play.
    st = await stops();
    await typeInto('#card .card-composer textarea', 'VO typed with Voice on');
    await sleep(300);
    ok('VO typing in the reply box stops the voice', (await stops()) - st === 1 && (await buttons('#card')).every((b) => b === 'Play'), await stops());
    run(['say'], JSON.stringify({ itemId: voA, text: 'Sixth, held while typing.' }));
    await waitFor('the sixth in the thread', async () => js(`!!(${playOf('#card', 'Sixth, held')})`), 8000);
    await sleep(1200);
    ok('VO a message that arrives while the box holds text is not read', (await said()).length === 6, await said());
    await pressPlay('#card', 'Sixth, held');
    await waitFor('the sixth on Play', async () => (await said()).length === 7, 4000);
    ok('VO it is read on Play', (await said())[6] === 'Sixth, held while typing.', await said());

    // Sending stops it, and the message carries voice: true.
    st = await stops();
    await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
    await waitFor('the voice message saved', async () => (run(['export']).events || []).some((e) => e.payload && e.payload.text === 'VO typed with Voice on'), 8000);
    const sentEv = (run(['export']).events || []).find((e) => e.payload && e.payload.text === 'VO typed with Voice on');
    ok('VO sending stops the voice, and a message sent with Voice on carries voice: true', (await stops()) - st === 1 && !!sentEv && sentEv.payload.voice === true, { stops: (await stops()) - st, payload: sentEv && sentEv.payload });
    await waitFor('my message in the thread', async () => js(`!!(${playOf('#card', 'VO typed with Voice on')})`), 6000);
    await sleep(800);
    ok('VO the user\'s own message is not read by itself', (await said()).length === 7, await said());
    await pressPlay('#card', 'VO typed with Voice on');
    await waitFor('my message on Play', async () => (await said()).length === 8, 4000);
    ok('VO Play reads the user\'s own message too', (await said())[7] === 'VO typed with Voice on', await said());

    // Opening another thread stops it; General is read as an item's thread is.
    st = await stops();
    await toGeneral();
    await sleep(500);
    ok('VO opening another thread stops the voice', (await stops()) - st >= 1 && !(await js('!!window.__spEnd')), await stops());
    run(['say'], JSON.stringify({ text: 'VO read in General.' }));
    await waitFor('General read aloud', async () => (await said()).length === 9, 8000);
    ok('VO a message from the agent in General, open, is read by itself', (await said())[8] === 'VO read in General.', await said());

    // Voice off: stops at once; a new message is not read; Play still works; no flag is sent.
    st = await stops();
    await click('#voice-btn');
    await sleep(300);
    ok('VO Voice off stops the voice', (await stops()) - st === 1 && (await js(`document.getElementById('voice-btn').getAttribute('aria-pressed')`)) === 'false', await stops());
    run(['say'], JSON.stringify({ text: 'VO after Voice off.' }));
    await waitFor('the message after Voice off', async () => js(`!!(${playOf('#general', 'VO after Voice off.')})`), 8000);
    await sleep(1200);
    const offSaid = (await said()).length;
    await pressPlay('#general', 'VO after Voice off.');
    await waitFor('Play with Voice off', async () => (await said()).length === 10, 4000);
    ok('VO with Voice off nothing is read by itself, and Play still reads', offSaid === 9 && (await said())[9] === 'VO after Voice off.', { offSaid, said: await said() });
    await endSpeech();
    await typeInto('#general-composer textarea', 'VO quiet');
    await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
    await waitFor('the quiet message saved', async () => (run(['export']).events || []).some((e) => e.payload && e.payload.text === 'VO quiet'), 8000);
    const quietEv = (run(['export']).events || []).find((e) => e.payload && e.payload.text === 'VO quiet');
    ok('VO a message sent with Voice off carries no voice flag', !!quietEv && !('voice' in quietEv.payload), quietEv && quietEv.payload);

    // Esc while reading stops the voice and drops the waiting messages, from a reply box too;
    // it does nothing else. With nothing reading, Esc is as before.
    const escKey = () => key('Escape', 0, { code: 'Escape', windowsVirtualKeyCode: 27 });
    const levelMenu = () => js(`!!document.querySelector('#card .level-menu')`);
    await click('#voice-btn');
    await sleep(300);
    let n0 = (await said()).length;
    run(['say'], JSON.stringify({ text: 'VO esc one.' }));
    await waitFor('the first read', async () => (await said()).length === n0 + 1, 8000);
    run(['say'], JSON.stringify({ text: 'VO esc two, waiting.' }));
    await waitFor('the second in General', async () => js(`!!(${playOf('#general', 'VO esc two')})`), 8000);
    await sleep(800);
    st = await stops();
    n0 = (await said()).length;
    await js(`(() => { document.querySelector('#general-composer textarea').focus(); return true; })()`);
    await escKey();
    await sleep(600);
    const esc1 = { stops: (await stops()) - st, said: (await said()).length - n0, buttons: await buttons('#general'), on: await js(`document.getElementById('voice-btn').getAttribute('aria-pressed')`) };
    ok('VO Esc while reading stops it, from the reply box, and the waiting message is not read', esc1.stops === 1 && esc1.said === 0 && esc1.buttons.every((b) => b === 'Play') && esc1.on === 'true', esc1);
    await toNext();
    await waitFor('row ' + voA, async () => rowClick(voA));
    await waitFor('card ' + voA, async () => (await card()) === voA);
    await pressPlay('#card', 'Old news');
    await waitFor('reading on the card', async () => (await buttons('#card')).includes('Stop'), 4000);
    await click('#card [data-action=level]');
    await waitFor('the level menu', levelMenu);
    st = await stops();
    await escKey();
    await sleep(400);
    const esc2 = { stops: (await stops()) - st, menu: await levelMenu() };
    await escKey();
    await sleep(400);
    esc2.menuAfter = await levelMenu();
    esc2.stopsAfter = (await stops()) - st;
    ok('VO with a menu open while reading, the first Esc stops the voice and leaves the menu; the second closes it', esc2.stops === 1 && esc2.menu === true && esc2.menuAfter === false && esc2.stopsAfter === 1, esc2);
    await click('#card [data-action=level]');
    await waitFor('the level menu again', levelMenu);
    st = await stops();
    await escKey();
    await sleep(400);
    const esc3 = { menu: await levelMenu(), stops: (await stops()) - st };
    ok('VO with nothing reading, Esc closes the menu as before', esc3.menu === false && esc3.stops === 0, esc3);
    await click('#voice-btn');
    await sleep(200);

    // The speed: 1.25× on a device with none saved; the button cycles and wraps.
    const rateLabel = () => js(`(() => { const b = document.getElementById('voice-rate'); return b ? b.textContent : null; })()`);
    const toRate = async (want) => {
      for (let i = 0; i < 4 && (await rateLabel()) !== want; i++) await click('#voice-rate');
    };
    const freshRate = await rateLabel();
    const cycle = [];
    for (let i = 0; i < 4; i++) {
      await click('#voice-rate');
      cycle.push(await rateLabel());
    }
    ok('VO a device with no speed saved reads at 1.25×, and the button goes 1.5×, 2×, 1× and wraps to 1.25×', freshRate === '1.25×' && cycle.join(' ') === '1.5× 2× 1× 1.25×', { freshRate, cycle });
    // What the window's say would be given, at each speed: [[ and ]] taken out of the message,
    // and above 1× the page's [[rate N]] first.
    run(['say'], JSON.stringify({ itemId: voA, text: 'Say [[slnc 900]] this ]] now.' }));
    await waitFor('the bracket message', async () => js(`!!(${playOf('#card', 'Say [[slnc')})`), 8000);
    const sayAt = {};
    for (const want of ['1×', '1.25×', '1.5×', '2×']) {
      await toRate(want);
      const n = await js('window.__spOpts.length');
      await pressPlay('#card', 'Say [[slnc');
      await waitFor('read at ' + want, async () => (await js('window.__spOpts.length')) === n + 1, 4000);
      sayAt[want] = { text: (await said()).pop(), opts: await js('window.__spOpts[window.__spOpts.length - 1]') };
      await endSpeech();
      await sleep(200);
    }
    const sayOf = (w) => ((sayAt[w] || {}).opts || {}).say;
    const plainSay = ((sayAt['1×'] || {}).text || '').replace(/\[\[|\]\]/g, '');
    ok('VO the window\'s say gets the message with [[ and ]] taken out: no prefix at 1×, then [[rate 206]], [[rate 248]], [[rate 330]]', plainSay.includes('slnc 900 this') && !plainSay.includes('[[') && sayOf('1×') === plainSay && sayOf('1.25×') === '[[rate 206]] ' + plainSay && sayOf('1.5×') === '[[rate 248]] ' + plainSay && sayOf('2×') === '[[rate 330]] ' + plainSay, sayAt);
    // A change of speed while a message is read does not restart it.
    await pressPlay('#card', 'Old news');
    await waitFor('reading before the change', async () => (await buttons('#card')).includes('Stop'), 4000);
    st = await stops();
    n0 = (await said()).length;
    const rateBefore = await rateLabel();
    await click('#voice-rate');
    await sleep(500);
    const mid = { stops: (await stops()) - st, said: (await said()).length - n0, reading: (await buttons('#card')).includes('Stop'), before: rateBefore, after: await rateLabel() };
    ok('VO a change of speed mid-message does not restart it', mid.stops === 0 && mid.said === 0 && mid.reading && mid.before !== mid.after && !!mid.after, mid);
    await endSpeech();
    // The browser's own engine: the utterance's rate is the speed.
    const fake = await js(`(() => {
      window.__utt = [];
      window.__keepProbe = window.__mcSpeechProbe;
      delete window.__mcSpeechProbe;
      try {
        Object.defineProperty(window, 'speechSynthesis', { configurable: true, value: { speak(u) { window.__utt.push({ text: u.text, rate: u.rate }); setTimeout(() => u.onend && u.onend(), 0); }, cancel() {} } });
        return true;
      } catch (e) { return String(e); }
    })()`);
    await toRate('1.5×');
    await pressPlay('#card', 'Old news');
    await sleep(500);
    const utt = await js('window.__utt.slice()');
    await js(`(() => { window.__mcSpeechProbe = window.__keepProbe; return true; })()`);
    ok('VO in a browser the utterance\'s rate is the speed (1.5×)', fake === true && utt.length === 1 && utt[0].rate === 1.5 && utt[0].text === 'Old news, from before Voice.', { fake, utt });

    // The phone: the switch in the bar, a full tap target, nothing overflowing.
    await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
    await sleep(500);
    const ph = await js(`(() => { const b = document.getElementById('voice-btn').getBoundingClientRect(); const r = document.getElementById('voice-rate'); const q = r ? r.getBoundingClientRect() : { width: 0, height: 0, right: 0 }; return { w: Math.round(b.width), h: Math.round(b.height), right: Math.round(b.right), rateW: Math.round(q.width), rateH: Math.round(q.height), rateRight: Math.round(q.right), inner: innerWidth, page: document.documentElement.scrollWidth }; })()`);
    ok('VO on the phone the Voice switch is in the bar, 44 px tall, and the page does not overflow', ph.w > 0 && ph.h >= 44 && ph.right <= ph.inner && ph.page <= ph.inner, ph);
    ok('VO on the phone the speed button is in the bar beside it, 44 px tall', ph.rateW > 0 && ph.rateH >= 44 && ph.rateRight <= ph.inner, ph);
    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
    await sleep(300);

    await js('delete document.hasFocus; delete window.__mcSpeechProbe; true');
    for (const id of [voA, voB]) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'voice check' }));
    // General read with the window in front again, so its messages here count as seen.
    await toGeneral();
    await sleep(800);
    await toNext();
    await sleep(300);
    // The speed is kept per device: it survives a reload (Voice itself does not).
    await toRate('2×');
    await send('Page.reload');
    await sleep(800);
    await waitFor('live after the reload', async () => (await connTone()) === 'ok');
    const kept = { rate: await rateLabel(), voice: await js(`(() => { const b = document.getElementById('voice-btn'); return b ? b.getAttribute('aria-pressed') : null; })()`) };
    ok('VO the speed survives a reload, and Voice is off again', kept.rate === '2×' && kept.voice === 'false', kept);
    await js(`(() => { localStorage.removeItem('voice:rate'); return true; })()`);
    await toNext();
    await sleep(300);
  }

  // --- GS: one selected row at a time. General selected leaves no item row drawn as selected
  // (an Up next row, or a muted Later, Waiting or Recently closed row), and the reverse. -----
  {
    const gsQ = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'GS an Up next row', why: 'selection', urgency: { level: 'today' }, position: 1 })).item.id;
    const gsC = run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'GS a closed row', why: 'selection', urgency: { level: 'whenever' } })).item.id;
    run(['item', 'close', gsC], JSON.stringify({ state: 'done', receipt: 'selection check' }));
    await toNext();
    await click('#filters [data-filter=all]');
    const selected = () => js(`[...document.querySelectorAll('.row.current, .general-row.current')].map((r) => r.id === 'general-row' ? 'General' : (r.dataset.closedRow || r.dataset.item || (r.closest('[data-item]') || {}).dataset?.item || (r.querySelector('.row-id') || {}).innerText))`);
    const openClosed = (id) => js(`(() => { const b = document.querySelector('#closed [data-closed-row="${id}"]'); if (!b) return false; b.click(); return true; })()`);
    await waitFor('the closed row', async () => openClosed(gsC), 6000);
    await waitFor('card ' + gsC, async () => (await card()) === gsC);
    const onClosed = await selected();
    await toGeneral();
    await sleep(300);
    const thenGeneral = await selected();
    ok('GS a Recently closed row, then General: only General is drawn as selected', onClosed.length === 1 && onClosed[0] === gsC && thenGeneral.length === 1 && thenGeneral[0] === 'General', { onClosed, thenGeneral });
    await waitFor('the closed row from General', async () => openClosed(gsC), 6000);
    await waitFor('card ' + gsC + ' from General', async () => (await card()) === gsC && js(`document.getElementById('general').hidden`));
    await sleep(300);
    const back = await selected();
    ok('GS from General, a Recently closed row: only that row is drawn as selected', back.length === 1 && back[0] === gsC, back);
    await waitFor('row ' + gsQ, async () => rowClick(gsQ));
    await waitFor('card ' + gsQ, async () => (await card()) === gsQ);
    const onQueue = await selected();
    await toGeneral();
    await sleep(300);
    const queueThenGeneral = await selected();
    ok('GS an Up next row, then General: only General is drawn as selected', onQueue.length === 1 && queueThenGeneral.length === 1 && queueThenGeneral[0] === 'General', { onQueue, queueThenGeneral });
    run(['item', 'close', gsQ], JSON.stringify({ state: 'done', receipt: 'selection check' }));
    await toNext();
    await sleep(300);
  }

  // --- BN: an action asked for while the last one saves is not taken, and the note says so,
  // once per save: "Still saving the last action. Try again." The save's own note, when it
  // ends well, says so again after its progress; a refusal shows only the refusal. Enter in a
  // box kept from sending keeps its text. A plain click still opens a card (no note); a drag
  // or a finger hold gets the note and moves nothing. ------------------------------------------
  {
    const note = 'Still saving the last action. Try again.';
    const flashNow = () => js(`document.getElementById('flash').textContent`);
    const tone = () => js(`document.getElementById('flash').dataset.tone`);
    const blur = () => js('document.activeElement && document.activeElement.blur()');
    const Z = async () => { await blur(); return key('z', 4, { code: 'KeyZ', windowsVirtualKeyCode: 90 }); };
    const bnAdd = (t) => run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'BN12 ' + t, why: 'busy note', urgency: { level: 'today' } })).item.id;
    const bn = ['one', 'two', 'three', 'four', 'five', 'six', 'seven'].map(bnAdd);
    const ranks = () => requests.filter((r) => r.path === '/events' && r.body && r.body.type === 'rank').length;
    await typeInto('#search', 'BN12');
    await waitFor('row ' + bn[0], async () => rowClick(bn[0]));
    await waitFor('card ' + bn[0], async () => (await card()) === bn[0]);
    // ⌘Z while Done saves (the hub unreachable, so it retries): the note, once per save.
    failEvents = true;
    await pointerClick('#card .card-composer [data-action=done]');
    await waitFor('retrying', async () => /unknown, retrying/.test(await flashNow()));
    await Z();
    await waitFor('the note', async () => (await flashNow()) === note);
    ok('BN ⌘Z while the last action saves: not taken, and the note says so', (await flashNow()) === note && (await tone()) === 'warn', await flashNow());
    await waitFor('retrying again', async () => /unknown, retrying/.test(await flashNow()), 6000);
    await Z();
    await key('Enter', 2, { code: 'Enter', windowsVirtualKeyCode: 13 });
    await sleep(400);
    ok('BN the note comes once per save', /unknown, retrying/.test(await flashNow()), await flashNow());
    failEvents = false;
    await waitFor(bn[0] + ' done', async () => stateOf(bn[0]) === 'done', 20000);
    await waitFor('the ending', async () => / · your next action was not taken, try again$/.test(await flashNow()), 20000);
    const ending = await flashNow();
    ok('BN the save ends with its own note, its progress, and that the next action was not taken', new RegExp('^Done on ' + bn[0] + ' · [a-z, ]+ · your next action was not taken, try again$').test(ending) && (await tone()) === 'warn' && stateOf(bn[1]) === 'open', { ending, tone: await tone() });
    // A refusal: only the refusal.
    await waitFor('row ' + bn[1], async () => rowClick(bn[1]));
    await waitFor('card ' + bn[1], async () => (await card()) === bn[1]);
    fakeEvents = { status: 409, body: { refused: true, reason: 'test refusal' }, when: (b) => b && b.type === 'done', after: 1500 };
    await pointerClick('#card .card-composer [data-action=done]');
    await sleep(200);
    await Z();
    await waitFor('the note before the refusal', async () => (await flashNow()) === note);
    await waitFor('the refusal', async () => /test refusal/.test(await flashNow()));
    ok('BN a refused save shows the refusal only', /test refusal/.test(await flashNow()) && !/not taken/.test(await flashNow()), await flashNow());
    fakeEvents = null;
    // Enter in a reply box kept from sending by another save: the note, and the text stays.
    delayEvents = 2500;
    await pointerClick('#card .card-composer [data-action=done]');
    await sleep(200);
    const bnMsgs = (run(['export']).messages || []).length;
    await typeIntoNow('#card .card-composer textarea', 'BN12 typed while saving');
    await key('Enter', 0, { code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
    await sleep(200);
    ok('BN Enter in a box while another save runs: the note, the text kept, nothing sent', (await flashNow()) === note && (await js(`document.querySelector('#card .card-composer textarea').value`)) === 'BN12 typed while saving' && (run(['export']).messages || []).length === bnMsgs, { flash: await flashNow(), value: await js(`document.querySelector('#card .card-composer textarea').value`) });
    await waitFor(bn[1] + ' done', async () => stateOf(bn[1]) === 'done', 8000);
    await sleep(500);
    // A plain click while saving opens the card, with no note; a 6 px drag gets the note and
    // neither moves nor opens anything.
    await waitFor('row ' + bn[2], async () => rowClick(bn[2]));
    await waitFor('card ' + bn[2], async () => (await card()) === bn[2]);
    await pointerClick('#card .card-composer [data-action=done]');
    await sleep(200);
    await rowClick(bn[3]);
    await waitFor('card ' + bn[3], async () => (await card()) === bn[3]);
    ok('BN a plain click on a row while saving opens its card, with no note', (await card()) === bn[3] && (await flashNow()) !== note, await flashNow());
    const r0 = ranks();
    const pt = await js(`(() => { const r = document.querySelector('#upnext li[data-item="${bn[4]}"] .row').getBoundingClientRect(); return { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) }; })()`);
    const mouse = (type, y, buttons) => send('Input.dispatchMouseEvent', { type, x: pt.x, y, button: 'left', buttons, clickCount: 1, pointerType: 'mouse' });
    await mouse('mouseMoved', pt.y, 0);
    await mouse('mousePressed', pt.y, 1);
    await mouse('mouseMoved', pt.y + 3, 1);
    await mouse('mouseMoved', pt.y + 6, 1);
    await mouse('mouseReleased', pt.y + 6, 0);
    await sleep(300);
    ok('BN a 6 px drag while saving: the note, no move, and no card opened', (await flashNow()) === note && ranks() === r0 && (await card()) === bn[3], { flash: await flashNow(), ranks: ranks() - r0, card: await card() });
    await waitFor(bn[2] + ' done', async () => stateOf(bn[2]) === 'done', 8000);
    // A finger hold while saving (the phone): the note, nothing picked up.
    delayEvents = 6000;
    await pointerClick('#card .card-composer [data-action=done]');
    await sleep(200);
    await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
    await send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 1 });
    await sleep(400);
    await js(`history.state && history.state.mc === 'card' ? history.back() : null`);
    await waitFor('phone list', async () => !(await js(`document.body.classList.contains('m-card')`)));
    const tp = await js(`(() => { const li = document.querySelector('#upnext li[data-item="${bn[5]}"]'); li.scrollIntoView({ block: 'center' }); const b = li.getBoundingClientRect(); return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2) }; })()`);
    const touch = (type) => send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [{ x: tp.x, y: tp.y, id: 1, radiusX: 4, radiusY: 4, force: 1 }] });
    await sleep(100);
    await touch('touchStart');
    await sleep(550);
    const held = { flash: await flashNow(), lifted: await js(`!!document.querySelector('#upnext li.lifted')`) };
    await touch('touchEnd');
    ok('BN a finger hold while saving: the note, nothing picked up', held.flash === note && !held.lifted, held);
    await waitFor(bn[3] + ' done', async () => stateOf(bn[3]) === 'done', 10000);
    delayEvents = 0;
    await send('Emulation.setTouchEmulationEnabled', { enabled: false });
    await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
    await sleep(300);
    await typeInto('#search', '');
    for (const id of bn) if (stateOf(id) !== 'done') run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'busy note check' }));
    await toNext();
    await sleep(300);
  }

  // --- FM: focus mode (slice 18). The agent registers a block (mc focus set); the hub turns
  // it on and off on its clock and pushes a frame each time, and the page follows the frames.
  // While it is on: the Focus chip on by itself, the start notice once per block per device
  // (not again after a reload or a hub restart), the strip, quiet outside the block (no chirp,
  // no "+N new", under any chip) while block threads and `now` items still sound and a `now`
  // alert still banners and notifies; the next card after a close is the next block item, also
  // after a card opened from the banner; add and drop on the card. It ends on the clock with
  // the page in a background tab; the end strip counts what came in, Show opens Unread under
  // Recent; a block ended by hand does not start again. -------------------------------------
  {
    await js('window.__snd = 0; window.__mcSoundProbe = function () { window.__snd++; }');
    const snd = () => js('window.__snd');
    const pastGap = async (at) => sleep(Math.max(0, 5300 - (Date.now() - at)));
    const fmAdd = (title, level) => {
      const r = run(['item', 'add'], JSON.stringify({ kind: 'do', title, why: 'focus', urgency: { level } }));
      if (!r.item) throw new Error('mc item add ' + title + ': ' + JSON.stringify(r));
      return r.item.id;
    };
    const iso = (ms) => new Date(Date.now() + ms).toISOString();
    const fmSet = (id, body) => {
      const r = run(id ? ['focus', 'set', id] : ['focus', 'set'], JSON.stringify(body));
      if (!r.focus) throw new Error('mc focus set: ' + JSON.stringify(r));
      return r.focus.id;
    };
    const blockOf = (id) => (run(['export']).focusBlocks || []).find((b) => b.id === id);
    const focusEvents = (id) => (run(['export']).events || []).filter((e) => e.type === 'focus' && e.payload.block === id);
    const chip = () => js(`(() => { const b = document.querySelector('#filters [data-filter=focus]'); return { shown: !b.hidden, pressed: b.getAttribute('aria-pressed'), text: b.textContent }; })()`);
    const pressed = (f) => js(`document.querySelector('#filters [data-filter=${f}]').getAttribute('aria-pressed') === 'true'`);
    const strip = () => text('#focus-strip');
    const notice = () => text('#alert .focus-notice');
    const listIds = () => js(`[...document.querySelectorAll('#doing .row, #upnext .row')].map((b) => b.querySelector('.row-id').innerText)`);
    const fmRestart = async () => {
      await stop(liveHub);
      await waitFor('the connection lost (FM)', async () => (await connTone()) !== 'ok', 10000);
      const h = start(mc, ['serve'], env);
      let out = '';
      h.stdout.on('data', (d) => (out += d));
      h.stderr.on('data', (d) => (out += d));
      await until('the hub to listen (FM)', () => out.includes('"listening"') || h.exitCode !== null, 10000);
      if (h.exitCode !== null) throw new Error('mc serve exited on its FM restart: ' + out.trim());
      liveHub = h;
      await waitFor('live again (FM)', async () => (await connTone()) === 'ok', 30000);
    };
    const fa = fmAdd('FM block one', 'today');
    const fb = fmAdd('FM block two', 'today');
    const fc = fmAdd('FM outside', 'today');
    await waitFor('row ' + fc, async () => (await listIds()).includes(fc));
    ok('FM no Focus chip before a block', !(await chip()).shown, await chip());
    const f1 = fmSet(null, { start: iso(3000), end: iso(300000), items: [fa, fb] });
    await waitFor('the Focus chip on', async () => (await chip()).shown && (await chip()).pressed === 'true', 10000);
    ok('FM the Focus chip shows at the start and is on by itself', (await chip()).pressed === 'true', await chip());
    ok('FM the start notice: "Focus started: 2 items", with End', /^Focus started:\s*2 items\s*End\s*Dismiss$/.test(((await notice()) || '').trim()), await notice());
    ok('FM the strip: "Focus until HH:MM · 2 of 2 left", with End', /^Focus until \d\d:\d\d · 2 of 2 left\s*End$/.test(((await strip()) || '').trim()), await strip());
    const shown = await listIds();
    ok('FM the Focus list holds only the block items, in queue order', shown.join() === [fa, fb].join(), shown);
    // Once per block per device: not after a reload, nor after a hub restart.
    await send('Page.reload');
    await sleep(800);
    await waitFor('live after reload (FM)', async () => (await connTone()) === 'ok');
    await waitFor('the Focus chip on after reload', async () => (await chip()).pressed === 'true', 8000);
    ok('FM the start notice does not repeat after a reload', (await notice()) === null, await notice());
    await fmRestart();
    await sleep(1500);
    ok('FM the start notice does not repeat after a hub restart mid-block', (await notice()) === null && (await chip()).pressed === 'true', { notice: await notice(), chip: await chip() });
    await waitFor('card ' + fa, async () => (await card()) === fa);
    // Quiet: a message and a new item outside the block, under Focus and under All.
    await sleep(1500);
    let at = Date.now();
    await pastGap(at);
    const s0 = await snd();
    const notes0 = await js('window.__notes.length');
    run(['say'], JSON.stringify({ itemId: fc, text: 'Outside the block' }));
    const fd = fmAdd('FM new outside', 'today');
    await sleep(2000);
    ok('FM quiet: a message and a new item outside the block: no chirp, no banner, no notification, no "+N new"', (await snd()) === s0 && (await text('#alert')) === null && (await js('window.__notes.length')) === notes0 && (await text('#fresh')) === null, { snd: await snd(), alert: await text('#alert'), fresh: await text('#fresh') });
    await click('#filters [data-filter=all]');
    await waitFor('All', async () => pressed('all'));
    await rowClick(fa);
    run(['say'], JSON.stringify({ itemId: fc, text: 'Outside, under All' }));
    await sleep(2000);
    ok('FM quiet under All too while the block is on', (await snd()) === s0 && (await text('#fresh')) === null, { snd: await snd(), fresh: await text('#fresh') });
    // The strip and its End show under every chip and sort, not only under Focus.
    const stripUnder = {};
    stripUnder.all = await strip();
    await click('#filters [data-filter=unread]');
    await click('#sorts [data-sort=recent]');
    await waitFor('Unread under Recent (FM)', async () => (await pressed('unread')) && (await js(`document.querySelector('#sorts [data-sort=recent]').getAttribute('aria-pressed') === 'true'`)));
    stripUnder.unreadRecent = await strip();
    stripUnder.end = await js(`!!document.querySelector('#focus-strip [data-focus-end="${f1}"]')`);
    await click('#sorts [data-sort=priority]');
    await click('#filters [data-filter=all]');
    await waitFor('All again (FM)', async () => pressed('all'));
    ok('FM the strip and its End show under every chip: All, and Unread under Recent', [stripUnder.all, stripUnder.unreadRecent].every((t) => /^Focus until \d\d:\d\d · \d of 2 left\s*End$/.test((t || '').trim())) && stripUnder.end, stripUnder);
    await rowClick(fa);
    // A block thread sounds.
    run(['say'], JSON.stringify({ itemId: fb, text: 'In a block thread' }));
    await waitFor('the block thread sound', async () => (await snd()) === s0 + 1);
    at = Date.now();
    ok('FM a message in a block item thread chirps', (await snd()) === s0 + 1, await snd());
    await click('#filters [data-filter=focus]');
    await waitFor('Focus again', async () => pressed('focus'));
    // A `now` item still banners, notifies and chirps.
    await pastGap(at);
    const fn = fmAdd('FM urgent', 'now');
    await waitFor('the now banner', async () => js(`!!document.querySelector('#alert [data-alert-open="${fn}"]')`), 8000);
    await waitFor('the now notification', async () => (await js('window.__notes.length')) === notes0 + 1);
    run(['say'], JSON.stringify({ itemId: fn, text: 'Urgent, in its thread' }));
    await waitFor('the now thread sound', async () => (await snd()) === s0 + 2);
    ok('FM a now item still banners, notifies and chirps', (await js(`!!document.querySelector('#alert [data-alert-open="${fn}"]')`)) && (await js('window.__notes.length')) === notes0 + 1 && (await snd()) === s0 + 2, { notes: await js('window.__notes'), snd: await snd() });
    // Opened from its banner, closed: the next card is the next block item, focus still on.
    await click(`#alert [data-alert-open="${fn}"]`);
    await waitFor('card ' + fn, async () => (await card()) === fn);
    await click('#card .card-composer [data-action=done]');
    await waitFor('after the banner card, the block item ' + fa, async () => (await card()) === fa, 8000);
    ok('FM after a card opened from the banner closes, the next card is the next block item', (await card()) === fa && (await chip()).pressed === 'true', { card: await card(), chip: await chip() });
    // Done on a block item: the next block item.
    await click('#card .card-composer [data-action=done]');
    await waitFor('the next block item ' + fb, async () => (await card()) === fb, 8000);
    ok('FM after a block card closes, the next card is the next block item', (await card()) === fb, await card());
    await waitFor('strip 1 of 2', async () => /· 1 of 2 left/.test((await strip()) || ''));
    ok('FM the strip counts what is left: 1 of 2', /· 1 of 2 left/.test((await strip()) || ''), await strip());
    // Add and drop on the card.
    ok('FM a block card offers Remove from focus', await js(`!!document.querySelector('#card [data-action=focus-drop]')`), null);
    await click('#filters [data-filter=all]');
    await waitFor('All', async () => pressed('all'));
    await rowClick(fc);
    await waitFor('card ' + fc, async () => (await card()) === fc);
    await click('#card [data-action=focus-add]');
    await waitFor(fc + ' in the block', async () => blockOf(f1).items.includes(fc));
    await waitFor('Remove offered on ' + fc, async () => js(`!!document.querySelector('#card [data-action=focus-drop]')`));
    ok('FM Add to focus on a card puts the item in the block', blockOf(f1).items.join() === [fa, fb, fc].join(), blockOf(f1).items);
    await click('#card [data-action=focus-drop]');
    await waitFor(fc + ' out of the block', async () => !blockOf(f1).items.includes(fc));
    ok('FM Remove from focus on a card takes it out', blockOf(f1).items.join() === [fa, fb].join(), blockOf(f1).items);
    ok('FM add and drop send the agent nothing', focusEvents(f1).length === 1, focusEvents(f1));
    await click('#filters [data-filter=focus]');
    await waitFor('Focus again', async () => pressed('focus'));
    // It ends on the clock with the page in a background tab (another tab in front, and the
    // window not focused): the hub's frame changes the page.
    const sEnd = await snd();
    fmSet(f1, { end: iso(4000) });
    let other = null;
    try {
      other = await (await fetch(`http://127.0.0.1:${cdpPort}/json/new?about:blank`, { method: 'PUT' })).json();
      await fetch(`http://127.0.0.1:${cdpPort}/json/activate/${other.id}`);
    } catch (e) {
      other = null;
    }
    await js('window.__focused = false');
    const vis = await js('document.visibilityState');
    await waitFor('the end on the clock', async () => !(await chip()).shown && /^While you focused/.test((await strip()) || ''), 15000);
    ok('FM focus ends on the clock with the page in a background tab', !(await chip()).shown && (await pressed('all')) && blockOf(f1).endedBy === 'clock', { chip: await chip(), strip: await strip(), vis, block: blockOf(f1) });
    if (other) {
      await fetch(`http://127.0.0.1:${cdpPort}/json/activate/${targets.id}`);
      await fetch(`http://127.0.0.1:${cdpPort}/json/close/${other.id}`);
    }
    await js('window.__focused = true');
    ok('FM the end strip: "While you focused: 2 new items, 3 messages", Show and Dismiss', /^While you focused: 2 new items, 3 messages\s*Show\s*Dismiss$/.test(((await strip()) || '').trim()), await strip());
    await sleep(1500);
    ok('FM no sound is replayed at the end', (await snd()) === sEnd, await snd());
    ok('FM the start and end events were each saved once', focusEvents(f1).map((e) => e.payload.phase).join() === 'start,end', focusEvents(f1));
    await click(`#focus-strip [data-focus-show="${f1}"]`);
    await waitFor('Unread under Recent', async () => (await pressed('unread')) && (await js(`document.querySelector('#sorts [data-sort=recent]').getAttribute('aria-pressed') === 'true'`)));
    ok('FM Show opens Unread under Recent, and the strip goes', (await pressed('unread')) && (await strip()) === null, await strip());
    await send('Page.reload');
    await sleep(800);
    await waitFor('live after reload (FM end)', async () => (await connTone()) === 'ok');
    await sleep(1000);
    ok('FM the end strip shows once per block on a device: not after a reload', (await strip()) === null, await strip());
    await click('#filters [data-filter=all]');
    await click('#sorts [data-sort=priority]');
    // The user's End: over at once, and it does not start again, after a reload either.
    const f2 = fmSet(null, { start: iso(2000), end: iso(120000), items: [fb] });
    await waitFor('the second block on', async () => (await chip()).pressed === 'true', 10000);
    await click(`#focus-strip [data-focus-end="${f2}"]`);
    await waitFor('ended by the user', async () => !(await chip()).shown, 8000);
    ok('FM End on the strip ends the block at once, by the user', blockOf(f2).endedBy === 'user' && !(await chip()).shown, blockOf(f2));
    await click(`#focus-strip [data-focus-dismiss="${f2}"]`);
    await waitFor('the end strip dismissed', async () => (await strip()) === null);
    await sleep(2500);
    await send('Page.reload');
    await sleep(800);
    await waitFor('live after reload (FM End)', async () => (await connTone()) === 'ok');
    await sleep(1500);
    ok('FM a block ended by hand does not start again, after a reload either', !(await chip()).shown && (await notice()) === null && (await strip()) === null && focusEvents(f2).map((e) => e.payload.phase).join() === 'start,end', { chip: await chip(), events: focusEvents(f2) });
    for (const id of [fb, fc, fd]) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'focus check' }));
    await toNext();
    await sleep(300);
  }

  // --- BK: coming back to the page asks the hub for the state again, once for a focus and a
  // visibility change together, with the draft, the caret, the scroll and the open card kept;
  // and a stream with nothing on it for 45 s, not even a heartbeat, is dropped and opened again.
  // The stream is made silent by the check's own hold (its frames are kept from the page). The
  // page's 45 s timer, and only a timer of exactly 45 s, runs as 20 s here (longer than the
  // hub's real 15 s heartbeat), so the case takes under a minute. ------------------------------
  {
    const bkAdd = (t) => run(['item', 'add'], JSON.stringify({ kind: 'do', title: 'BK ' + t, why: 'coming back', urgency: { level: 'today' } })).item.id;
    const bk = [];
    for (let i = 1; i <= 24; i++) bk.push(bkAdd('row ' + i));
    const listed = (id) => js(`[...document.querySelectorAll('#upnext .row-id')].some((x) => x.innerText === ${JSON.stringify(id)})`);
    await typeInto('#search', 'BK');
    await waitFor('row ' + bk[23], async () => listed(bk[23]));
    await rowClick(bk[11]);
    await waitFor('card ' + bk[11], async () => (await card()) === bk[11]);
    await typeInto('#card .card-composer textarea', 'BK half a sentence');
    // The list's own scroller, halfway down, and the caret in the middle of the draft. The
    // page's GET /state and POST /stream are counted; __hangStream: the next one never answers.
    await js(`(() => {
      const t = document.querySelector('#card .card-composer textarea');
      t.focus();
      t.setSelectionRange(5, 5);
      let p = document.getElementById('upnext');
      while (p && !(p.scrollHeight > p.clientHeight + 100 && /auto|scroll/.test(getComputedStyle(p).overflowY))) p = p.parentElement;
      window.__bkScroller = p || document.scrollingElement;
      window.__bkScroller.scrollTop = 200;
      window.__bkStates = 0;
      window.__bkStreams = 0;
      window.__bkFetch = window.fetch;
      window.fetch = function (input, init) {
        if (input === '/state') window.__bkStates++;
        if (input === '/stream') {
          window.__bkStreams++;
          window.__bkStreamAt = performance.now();
          window.__holdStream = false;
          if (window.__hangStream) {
            window.__hangStream = false;
            return new Promise((_, no) => init.signal.addEventListener('abort', () => no(init.signal.reason)));
          }
        }
        return window.__bkFetch.call(window, input, init);
      };
      return true;
    })()`);
    const place = () => js(`(() => { const t = document.querySelector('#card .card-composer textarea'); return { card: document.getElementById('card').dataset.item, draft: t.value, caret: t.selectionStart, focused: document.activeElement === t, scroll: Math.round(window.__bkScroller.scrollTop) }; })()`);
    const states = () => js('window.__bkStates');
    const streams = () => js('window.__bkStreams');
    const leave = () => js(`window.__focused = false; Object.defineProperty(document, 'visibilityState', { get: () => 'hidden', configurable: true }); window.dispatchEvent(new Event('blur')); document.dispatchEvent(new Event('visibilitychange')); true`);
    const comeBack = () => js(`window.__focused = true; delete document.visibilityState; document.dispatchEvent(new Event('visibilitychange')); window.dispatchEvent(new Event('focus')); true`);
    const p0 = await place();
    ok('BK (setup) a draft with the caret inside it, and the list scrolled', p0.card === bk[11] && p0.draft === 'BK half a sentence' && p0.caret === 5 && p0.focused && p0.scroll === 200, p0);

    // Away, with a stream that brings nothing: the page has the old list.
    await js('window.__holdStream = true');
    await leave();
    const b1 = bkAdd('while away');
    run(['say'], JSON.stringify({ itemId: bk[11], text: 'BK said while away' }));
    await sleep(1500);
    ok('BK (setup) away on a dead stream: the new item is not shown, and nothing is asked', !(await listed(b1)) && (await states()) === 0, await states());
    await js(`window.dispatchEvent(new Event('focus'))`);
    await sleep(300);
    ok('BK a focus while still hidden asks nothing', (await states()) === 0, await states());
    await comeBack();
    await waitFor('BK the new item on coming back', async () => listed(b1));
    await waitFor('BK the message on coming back', async () => /BK said while away/.test((await text('#card .card-thread')) || ''));
    await sleep(300);
    ok('BK coming back fetches the state: the new item and the open thread\'s message show', (await listed(b1)) && /BK said while away/.test((await text('#card .card-thread')) || ''), null);
    ok('BK one request for the visibility change and the focus together', (await states()) === 1 && (await streams()) === 0, { states: await states(), streams: await streams() });
    const p1 = await place();
    ok('BK the open card, the draft, the caret, the focus and the scroll are kept', JSON.stringify(p1) === JSON.stringify(p0), { p0, p1 });
    await leave();
    const b2 = bkAdd('away again');
    await sleep(700);
    await comeBack();
    await waitFor('BK the second item', async () => listed(b2));
    ok('BK left and back again at once: asked again', (await listed(b2)) && (await states()) === 2, await states());

    // A quiet hub's heartbeats alone keep the stream: nothing is dropped past the limit. An old
    // frame, which the page ignores, starts the silence over with the scaled timer.
    await js(`(() => { const real = window.setTimeout; window.__bkTimeout = real; window.__bkLimit = 20000; window.setTimeout = (f, ms, ...a) => real(f, ms === 45000 ? window.__bkLimit : ms, ...a); window.__holdStream = false; window.__injectFrame({ seq: 1 }); return true; })()`);
    await sleep(24000);
    ok('BK past the limit with only heartbeats: the same stream, still live', (await streams()) === 0 && (await connTone()) === 'ok', { streams: await streams(), conn: await connTone() });

    // Nothing at all, from a last frame now: dropped at the limit.
    await js(`window.__injectFrame({ seq: 1 }); window.__holdStream = true; window.__bkQuiet = performance.now(); true`);
    const b3 = bkAdd('on the dead stream');
    await sleep(17000);
    ok('BK silence short of the limit: not dropped yet, and the list is old', (await streams()) === 0 && !(await listed(b3)), { streams: await streams() });
    await waitFor('BK a new stream', async () => (await streams()) === 1, 10000);
    const quietFor = await js('Math.round(window.__bkStreamAt - window.__bkQuiet)');
    // The limit, then the reconnect's first wait of 1 s.
    ok('BK silence to the limit (45 s) drops the stream and opens another', quietFor >= 20000 && quietFor < 24000, quietFor);
    await waitFor('BK live again', async () => (await connTone()) === 'ok' && (await listed(b3)));
    const p2 = await place();
    ok('BK the new stream brings the list up to date, with the same card, draft, caret, focus and scroll', (await listed(b3)) && (await streams()) === 1 && JSON.stringify(p2) === JSON.stringify(p0), { p0, p2, streams: await streams() });

    // A new stream the hub never answers is dropped the same way (the limit is 2 s here).
    await js('window.__bkLimit = 2000; window.__hangStream = true; window.__dropStream(); true');
    await waitFor('BK the stream after the hung one', async () => (await streams()) === 3, 10000);
    await js('window.setTimeout = window.__bkTimeout; true');
    await waitFor('BK live after the hung one', async () => (await connTone()) === 'ok', 10000);
    const b4 = bkAdd('after the hung one');
    await waitFor('BK the item after the hung one', async () => listed(b4));
    ok('BK a stream that is never answered is given up too, and the next one is live', (await connTone()) === 'ok' && (await listed(b4)), { streams: await streams(), conn: await connTone() });

    await js('window.fetch = window.__bkFetch; true');
    await typeInto('#card .card-composer textarea', '');
    for (const id of bk.concat([b1, b2, b3, b4])) run(['item', 'close', id], JSON.stringify({ state: 'done', receipt: 'coming back check' }));
    await typeInto('#search', '');
    await sleep(700);
  }

  // --- 5: a damaged store: the header says so ---------------------------------------------------
  execFileSync('sqlite3', [state + '/mc.db', "PRAGMA ignore_check_constraints = ON; UPDATE items SET kind = 'task' WHERE id = 'Q-5';"]);
  await waitFor('degraded', async () => (await text('#degraded')) !== null, 8000);
  ok('5 header warns the store is damaged', /integrity check/.test((await text('#degraded')) || ''), await text('#degraded'));

  // --- A: a 503 is a definite answer: lock released, draft kept, nothing kept to resend -------
  await toGeneral();
  await waitFor('general box on a damaged store', async () => (await js(`!!document.querySelector('#general-composer textarea')`)));
  const refusedText = 'Sent while the store is damaged';
  await typeInto('#general-composer textarea', refusedText);
  await click('#general-composer [data-action=reply]');
  await waitFor('refused', async () => /Not saved/.test((await text('#flash')) || ''));
  const after = await js(`(() => { const t = document.querySelector('#general-composer textarea'); return { value: t.value, readOnly: t.readOnly, replyOff: document.querySelector('#general-composer [data-action=reply]').disabled, pending: Object.keys(localStorage).filter((k) => k.startsWith('pending:')).length, note: document.querySelector('#general-composer .sending-note').innerText }; })()`);
  ok('A 503: the warning shows', /Not saved/.test((await text('#flash')) || '') && (await text('#degraded')) !== null, await text('#flash'));
  ok('A 503: the lock is released', !after.readOnly && !after.replyOff && after.note === '', after);
  ok('A 503: the draft is kept', after.value === refusedText, after);
  ok('A 503: nothing is kept to resend', after.pending === 0, after);
  await sleep(2500);
  ok('A 503: no retry after the refusal', requests.filter((r) => r.path === '/events' && r.body && r.body.payload && r.body.payload.text === refusedText).length === 1, null);


  code = summary() ? 1 : 0;
} catch (e) {
  console.error('browser-check: ' + (e && e.stack ? e.stack : e));
  ok('the run did not break', false, null);
  summary();
  code = 1;
} finally {
  clearTimeout(deadline);
  if (ws) ws.close();
  await cleanup();
}
process.exit(code);
