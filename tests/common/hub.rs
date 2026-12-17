//! A hub under test: the real hub on an ephemeral 127.0.0.1 port (and its Unix socket) against a
//! TempDir store, and a raw HTTP/1.1 client over TcpStream or UnixStream.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use mc::Store;
use mc::auth;
use mc::clock::Timestamp;
use mc::hub::{self, Config};
use mc::model::ClientKind;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UnixStream};

use super::fresh;

pub const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
img-src 'self' data:; font-src 'self'; manifest-src 'self'; base-uri 'none'; \
form-action 'none'; frame-ancestors 'none'";

// ---------------------------------------------------------------------------------------------
// A hub under test

pub struct TestHub {
    pub port: u16,
    pub dir: PathBuf,
    /// Phone access, when the hub was started with it ([`Opts::phone`]).
    pub phone: Option<mc::phone::Phone>,
    /// The phone's own port (where `tailscale serve` forwards), when the hub has phone access;
    /// 0 otherwise.
    pub phone_port: u16,
    /// Added to the real time on the hub's clock, in milliseconds.
    pub offset_ms: Arc<AtomicI64>,
    /// How many passes each of the hub's loops has finished.
    pub passes: Arc<hub::Passes>,
    pub _tmp: TempDir,
}

/// One of the hub's background loops, whose passes a test counts ([`TestHub::after_passes`]).
#[derive(Debug, Clone, Copy)]
pub enum Loop {
    Delivery,
    Poll,
    Status,
    Deferral,
    Focus,
    DocsPurge,
    AdapterWatch,
    AdapterOpens,
    Setups,
    Accepted,
    Served,
    Closed,
    Admitted,
    Writes,
}

/// The bound on a wait for something that must happen. The wait ends as soon as it does; the
/// bound only matters when it never comes.
pub const PATIENT: Duration = Duration::from_secs(60);

impl TestHub {
    pub fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    /// The adapter's socket.
    pub fn sock(&self) -> PathBuf {
        hub::socket_path(&self.dir)
    }
    /// Passes the loop has finished so far.
    pub fn passes(&self, l: Loop) -> u64 {
        let c = match l {
            Loop::Delivery => &self.passes.delivery,
            Loop::Poll => &self.passes.poll,
            Loop::Status => &self.passes.status,
            Loop::Deferral => &self.passes.deferral,
            Loop::Focus => &self.passes.focus,
            Loop::DocsPurge => &self.passes.docs_purge,
            Loop::AdapterWatch => &self.passes.adapter_watch,
            Loop::AdapterOpens => &self.passes.adapter_opens,
            Loop::Setups => &self.passes.setups,
            Loop::Accepted => &self.passes.accepted,
            Loop::Served => &self.passes.served,
            Loop::Closed => &self.passes.closed,
            Loop::Admitted => &self.passes.admitted,
            Loop::Writes => &self.passes.writes,
        };
        c.load(Ordering::SeqCst)
    }
    /// Waits until the loop has finished `n` more passes. The window of a check that nothing
    /// happens is counted in passes, not seconds: with `n` of 2 or more, at least one whole pass
    /// began after the call, so anything that pass would do is done.
    pub async fn after_passes(&self, l: Loop, n: u64) {
        assert!(n >= 2, "one pass may have begun before the call");
        let until = self.passes(l) + n;
        let deadline = std::time::Instant::now() + PATIENT;
        while self.passes(l) < until {
            assert!(
                std::time::Instant::now() < deadline,
                "{l:?}: {} of {n} passes in {PATIENT:?}",
                n - (until - self.passes(l))
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    /// Waits until the count reaches `n` (for counts that are not loop passes: adapter
    /// connections opened, setups ended).
    pub async fn reach(&self, l: Loop, n: u64) {
        let deadline = std::time::Instant::now() + PATIENT;
        while self.passes(l) < n {
            assert!(
                std::time::Instant::now() < deadline,
                "{l:?}: {} of {n} in {PATIENT:?}",
                self.passes(l)
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    pub fn advance(&self, d: Duration) {
        self.offset_ms
            .fetch_add(d.as_millis() as i64, Ordering::SeqCst);
    }
    pub fn store(&self) -> Store {
        Store::open(&self.dir).expect("open store")
    }
    /// A pairing code written at real time now (as `mc open` would).
    pub fn code(&self) -> String {
        self.store()
            .write(|tx, now| auth::create_pair_code(tx, now, ClientKind::Mac))
            .expect("code")
            .code
    }
    /// Pairs and returns `(token, session id)`.
    pub async fn pair(&self) -> (String, String) {
        let code = self.code();
        let r = self.post_pair(&code).await;
        assert_eq!(r.status, 200, "{}", r.body);
        let v = r.json();
        (
            v["token"].as_str().unwrap().to_string(),
            v["session"]["id"].as_str().unwrap().to_string(),
        )
    }
    /// Pairs a session of the given client (mac or phone); returns `(token, session id)`. A
    /// phone pairs on the phone host, so the hub must have been started with phone access.
    pub async fn pair_as(&self, client: ClientKind) -> (String, String) {
        let code = self
            .store()
            .write(|tx, now| auth::create_pair_code(tx, now, client))
            .expect("code")
            .code;
        let r = match client {
            ClientKind::Mac => self.post_pair(&code).await,
            ClientKind::Phone => send(self.phone_port, self.phone_pair_req(&code)).await,
        };
        assert_eq!(r.status, 200, "{}", r.body);
        let v = r.json();
        (
            v["token"].as_str().unwrap().to_string(),
            v["session"]["id"].as_str().unwrap().to_string(),
        )
    }
    /// A same-origin POST with a token and a JSON body.
    /// POSTs `body`. A state action to `/events` without `seenVersion` gets the item's
    /// current `contentRev`, as a page that shows the item would send; [`TestHub::post_raw`]
    /// sends the body as it is.
    pub async fn post(&self, path: &str, token: &str, body: &Value) -> Resp {
        let mut body = body.clone();
        if path == "/events"
            && body.get("seenVersion").is_none()
            && let Some(t) = body["type"].as_str()
            && [
                "start", "putback", "done", "later", "drop", "reopen", "rank", "bring",
            ]
            .contains(&t)
            && let Some(i) = body["itemId"].as_str()
            && let Ok(Some(it)) = mc::store::item(self.store().conn(), i)
        {
            body["seenVersion"] = serde_json::json!(it.content_rev);
        }
        self.post_raw(path, token, &body).await
    }
    pub async fn post_raw(&self, path: &str, token: &str, body: &Value) -> Resp {
        send(
            self.port,
            Req::new("POST", path, &self.host())
                .header("Origin", &self.origin())
                .header("Content-Type", "application/json")
                .token(token)
                .body(&body.to_string()),
        )
        .await
    }
    pub async fn post_pair(&self, code: &str) -> Resp {
        let body = json!({ "code": code, "label": "test browser" }).to_string();
        send(
            self.port,
            Req::new("POST", "/pair", &self.host())
                .header("Origin", &self.origin())
                .header("Content-Type", "application/json")
                .body(&body),
        )
        .await
    }
    pub async fn get(&self, path: &str, token: Option<&str>) -> Resp {
        let mut r = Req::new("GET", path, &self.host());
        if let Some(t) = token {
            r = r.header("Authorization", &format!("Bearer {t}"));
        }
        send(self.port, r).await
    }

    fn phone_cfg(&self) -> &mc::phone::Phone {
        self.phone
            .as_ref()
            .expect("the hub was started with phone access (Opts::phone)")
    }
    /// A request as `tailscale serve` forwards the phone's: the phone host and the user's
    /// tailnet login. A POST also carries the phone page's Origin.
    pub fn phone_req(&self, method: &str, path: &str) -> Req {
        let p = self.phone_cfg();
        let mut r = Req::new(method, path, &p.host).header("Tailscale-User-Login", &p.login);
        if method == "POST" {
            r = r
                .header("Origin", &p.origin())
                .header("Content-Type", "application/json");
        }
        r
    }
    /// `POST /pair` from the phone page.
    pub fn phone_pair_req(&self, code: &str) -> Req {
        let body = json!({ "code": code, "label": "Phone" }).to_string();
        self.phone_req("POST", "/pair").body(&body)
    }
    /// `GET path` from the phone, with a token if given.
    pub async fn phone_get(&self, path: &str, token: Option<&str>) -> Resp {
        let mut r = self.phone_req("GET", path);
        if let Some(t) = token {
            r = r.token(t);
        }
        send(self.phone_port, r).await
    }
    /// `POST path` from the phone, with a token and a JSON body.
    pub async fn phone_post(&self, path: &str, token: &str, body: &Value) -> Resp {
        send(
            self.phone_port,
            self.phone_req("POST", path)
                .token(token)
                .body(&body.to_string()),
        )
        .await
    }
}

/// The phone settings the phone tests use.
pub fn test_phone() -> mc::phone::Phone {
    mc::phone::Phone::new("mac.tail0000.ts.net", "user@example.com").unwrap()
}

pub struct Opts {
    pub poll: Duration,
    pub deferral: Duration,
    /// The focus clock's interval (slice 18). 50 ms by default, so a test that moves the clock
    /// past a block's start or end waits a few passes, not a second.
    pub focus: Duration,
    pub heartbeat: Duration,
    /// The agent status command. Never the real `claude`: tests start no claude process.
    pub status_cmd: String,
    pub status_interval: Duration,
    pub delivery: mc::channel::Timing,
    /// The delivery loop's tick; `None`: the production one (750 ms with the default timing).
    /// 50 ms by default.
    pub delivery_tick: Option<Duration>,
    pub adapter_heartbeat: Duration,
    pub body_timeout: Duration,
    pub max_connections: usize,
    /// How long replay waits for an unclosed ping. Short by default, so tests that do not close
    /// the ping still see the replay soon.
    pub ping_wait: Duration,
    pub integrity: Duration,
    pub docs_purge: Duration,
    pub send_fault: Option<hub::SendFault>,
    /// Phone access; `None` (the default): none, as with the settings unset.
    pub phone: Option<mc::phone::Phone>,
    /// The names, pictures, accent and link hosts for the page shell; `None`: the defaults.
    pub settings: Option<mc::config::Settings>,
}

impl Default for Opts {
    fn default() -> Self {
        // The production poll interval, so the live-update timing is the real one.
        Opts {
            poll: Duration::from_millis(500),
            deferral: Duration::from_secs(30),
            focus: Duration::from_millis(50),
            heartbeat: Duration::from_secs(15),
            status_cmd: "false".into(),
            status_interval: Duration::from_millis(100),
            delivery: mc::channel::Timing::default(),
            // Short, so a test that checks nothing is sent waits for two rounds of 50 ms.
            // The burst test sets `None`, to see the production tick.
            delivery_tick: Some(Duration::from_millis(50)),
            adapter_heartbeat: Duration::from_secs(15),
            body_timeout: Duration::from_secs(10),
            max_connections: 64,
            ping_wait: Duration::from_millis(200),
            integrity: Duration::from_secs(300),
            docs_purge: Duration::from_secs(3600),
            send_fault: None,
            phone: None,
            settings: None,
        }
    }
}

pub async fn start_with(tmp: TempDir, dir: PathBuf, opts: Opts) -> TestHub {
    let offset_ms = Arc::new(AtomicI64::new(0));
    let off = offset_ms.clone();
    let mut cfg = Config::new(dir.clone());
    cfg.clock = Arc::new(move || {
        Timestamp::now().plus(time::Duration::milliseconds(off.load(Ordering::SeqCst)))
    });
    cfg.poll_interval = opts.poll;
    cfg.deferral_interval = opts.deferral;
    cfg.focus_interval = opts.focus;
    cfg.heartbeat_interval = opts.heartbeat;
    cfg.status_cmd = opts.status_cmd;
    cfg.status_interval = opts.status_interval;
    cfg.delivery = opts.delivery;
    cfg.delivery_tick = opts.delivery_tick;
    let passes = cfg.passes.clone();
    cfg.adapter_heartbeat = opts.adapter_heartbeat;
    cfg.session = "ada".into();
    cfg.body_timeout = opts.body_timeout;
    cfg.max_connections = opts.max_connections;
    cfg.ping_wait = opts.ping_wait;
    cfg.integrity_interval = opts.integrity;
    cfg.docs_purge_interval = opts.docs_purge;
    cfg.send_fault = opts.send_fault;
    let phone = opts.phone.clone();
    cfg.phone = opts.phone;
    if let Some(s) = opts.settings {
        cfg.settings = s;
    }
    let listener = tokio::net::TcpListener::bind(hub::bind_addr(0))
        .await
        .expect("bind");
    let port = listener.local_addr().unwrap().port();
    // The phone's own listener, as `mc serve` binds MC_PHONE_PORT.
    let phone_listener = match &phone {
        Some(_) => Some(
            tokio::net::TcpListener::bind(hub::bind_addr(0))
                .await
                .expect("bind the phone port"),
        ),
        None => None,
    };
    let phone_port = phone_listener
        .as_ref()
        .map_or(0, |l| l.local_addr().unwrap().port());
    tokio::spawn(async move {
        hub::serve(listener, phone_listener, cfg)
            .await
            .expect("hub runs");
    });
    // The socket is bound as the hub starts; wait for it so tests can use it at once.
    let sock = hub::socket_path(&dir);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while UnixStream::connect(&sock).await.is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "the hub's socket did not come up"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    TestHub {
        port,
        dir,
        phone,
        phone_port,
        offset_ms,
        passes,
        _tmp: tmp,
    }
}

pub async fn start() -> TestHub {
    let (tmp, dir) = fresh();
    start_with(tmp, dir, Opts::default()).await
}

// ---------------------------------------------------------------------------------------------
// Raw HTTP/1.1

pub struct Req {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

impl Req {
    /// `host` empty: no Host header at all.
    pub fn new(method: &str, path: &str, host: &str) -> Self {
        let mut headers = Vec::new();
        if !host.is_empty() {
            headers.push(("Host".to_string(), host.to_string()));
        }
        Req {
            method: method.into(),
            path: path.into(),
            headers,
            body: None,
        }
    }
    pub fn header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }
    pub fn token(self, t: &str) -> Self {
        self.header("Authorization", &format!("Bearer {t}"))
    }
    pub fn body(mut self, b: &str) -> Self {
        self.body = Some(b.as_bytes().to_vec());
        self
    }
    /// A body of any bytes (a picture).
    pub fn raw_body(mut self, b: &[u8]) -> Self {
        self.body = Some(b.to_vec());
        self
    }
    pub fn bytes(&self) -> Vec<u8> {
        let mut s = format!("{} {} HTTP/1.1\r\n", self.method, self.path);
        for (k, v) in &self.headers {
            s.push_str(&format!("{k}: {v}\r\n"));
        }
        let body = self.body.clone().unwrap_or_default();
        if self.body.is_some() || self.method == "POST" {
            s.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        s.push_str("Connection: close\r\n\r\n");
        let mut out = s.into_bytes();
        out.extend_from_slice(&body);
        out
    }
}

#[derive(Debug)]
pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// The body as sent (for images).
    pub bytes: Vec<u8>,
}

impl Resp {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {:?}", self.body))
    }
}

pub type Headers = Vec<(String, String)>;

/// Splits a response head from its body. `None` until the whole head has arrived.
pub fn parse_head(raw: &[u8]) -> Option<(u16, Headers, usize)> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Some((status, headers, end + 4))
}

/// Decodes as many complete chunks of a chunked body as `raw` holds. Returns the data and the
/// number of bytes consumed.
pub fn dechunk(raw: &[u8]) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(nl) = raw[pos..].windows(2).position(|w| w == b"\r\n") {
        let size_line = String::from_utf8_lossy(&raw[pos..pos + nl]);
        let Ok(size) = usize::from_str_radix(size_line.split(';').next().unwrap().trim(), 16)
        else {
            break;
        };
        let start = pos + nl + 2;
        if size == 0 {
            pos = start;
            break;
        }
        if raw.len() < start + size + 2 {
            break;
        }
        out.extend_from_slice(&raw[start..start + size]);
        pos = start + size + 2;
    }
    (out, pos)
}

/// A connection to the hub: its TCP port or its Unix socket.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

pub async fn tcp(port: u16) -> Box<dyn Io> {
    Box::new(
        TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect"),
    )
}

pub async fn unix(path: &Path) -> Box<dyn Io> {
    Box::new(UnixStream::connect(path).await.expect("connect to socket"))
}

pub async fn send(port: u16, req: Req) -> Resp {
    send_on(tcp(port).await, req).await
}

/// One request over the hub's Unix socket.
pub async fn send_unix(path: &Path, req: Req) -> Resp {
    send_on(unix(path).await, req).await
}

pub async fn send_on(mut s: Box<dyn Io>, req: Req) -> Resp {
    // A server that answers before the whole body is read (413) may stop reading it: the
    // write can fail, and the read can end in a reset after the response.
    let _ = s.write_all(&req.bytes()).await;
    let mut raw = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut raw))
        .await
        .expect("response in time");
    if raw.is_empty() {
        read.expect("read");
    }
    let (status, headers, at) =
        parse_head(&raw).unwrap_or_else(|| panic!("no response head: {raw:?}"));
    let chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.eq_ignore_ascii_case("chunked")
    });
    let body = if chunked {
        dechunk(&raw[at..]).0
    } else {
        raw[at..].to_vec()
    };
    Resp {
        status,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
        bytes: body,
    }
}

/// An open `/stream`, read incrementally.
pub struct Stream {
    pub sock: Box<dyn Io>,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub raw: Vec<u8>,
    pub text: String,
    pub ended: bool,
}

impl Stream {
    pub async fn open(port: u16, req: Req) -> Stream {
        Stream::open_on(tcp(port).await, req).await
    }

    /// A stream over the hub's Unix socket.
    pub async fn open_unix(path: &Path, req: Req) -> Stream {
        Stream::open_on(unix(path).await, req).await
    }

    pub async fn open_on(mut sock: Box<dyn Io>, req: Req) -> Stream {
        sock.write_all(&req.bytes()).await.unwrap();
        let mut raw = Vec::new();
        let (status, headers, at) = loop {
            if let Some(h) = parse_head(&raw) {
                break h;
            }
            let mut buf = [0u8; 4096];
            let n = tokio::time::timeout(Duration::from_secs(5), sock.read(&mut buf))
                .await
                .expect("stream head in time")
                .unwrap();
            assert!(n > 0, "closed before a head: {raw:?}");
            raw.extend_from_slice(&buf[..n]);
        };
        let mut st = Stream {
            sock,
            status,
            headers,
            raw: raw[at..].to_vec(),
            text: String::new(),
            ended: false,
        };
        st.drain();
        st
    }

    pub fn drain(&mut self) {
        let (data, used) = dechunk(&self.raw);
        self.raw.drain(..used);
        self.text.push_str(&String::from_utf8_lossy(&data));
    }

    /// The next SSE frame (comments included), or `None` at the deadline or the stream's end.
    pub async fn next_frame(&mut self, deadline: tokio::time::Instant) -> Option<String> {
        loop {
            if let Some(cut) = self.text.find("\n\n") {
                let frame = self.text[..cut].to_string();
                self.text.drain(..cut + 2);
                return Some(frame);
            }
            if self.ended {
                return None;
            }
            let mut buf = [0u8; 65536];
            match tokio::time::timeout_at(deadline, self.sock.read(&mut buf)).await {
                Err(_) => return None,
                Ok(Ok(0)) | Ok(Err(_)) => self.ended = true,
                Ok(Ok(n)) => {
                    self.raw.extend_from_slice(&buf[..n]);
                    self.drain();
                }
            }
        }
    }

    /// Waits for a `state` event whose body satisfies `pred`.
    pub async fn state_where(&mut self, within: Duration, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + within;
        let mut seen = Vec::new();
        while let Some(frame) = self.next_frame(deadline).await {
            if let Some(data) = frame.strip_prefix("event: state\ndata: ") {
                let v: Value = serde_json::from_str(data).expect("state JSON");
                if pred(&v) {
                    return v;
                }
                seen.push(v);
            }
        }
        panic!("no matching state event within {within:?}; saw {seen:#?}");
    }

    /// True if the server ends the stream before the deadline.
    pub async fn ends_within(&mut self, within: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + within;
        while self.next_frame(deadline).await.is_some() {}
        self.ended
    }
}

pub fn state_queue_ids(v: &Value) -> Vec<String> {
    v["queue"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect()
}

pub fn ids(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect()
}

/// Runs `mc` (in this process) with `MC_PORT` set.
pub fn mc_with_port(dir: &Path, port: u16, args: &[&str]) -> (i32, Value) {
    let port = port.to_string();
    let (code, json, _) = super::mc_run(&super::run_env(dir, &[("MC_PORT", &port)]), args, "");
    (code, json)
}

/// Every data route of Appendix A on the TCP port, as (method, path).
/// (`/adapter*` and `/healthz` are on the Unix socket only.)
pub const DATA_ROUTES: &[(&str, &str)] = &[
    ("GET", "/state"),
    ("GET", "/items/Q-1"),
    ("GET", "/general"),
    ("POST", "/stream"),
    ("POST", "/events"),
    ("POST", "/presence"),
    ("GET", "/uploads/0123456789abcdef0123456789abcdef.png"),
    ("POST", "/uploads"),
];

/// `POST /stream` as the page sends it.
pub fn stream_req(hub: &TestHub, token: &str) -> Req {
    Req::new("POST", "/stream", &hub.host())
        .header("Origin", &hub.origin())
        .header("Content-Type", "application/json")
        .token(token)
        .body("{}")
}

pub fn data_req(hub: &TestHub, method: &str, path: &str) -> Req {
    let mut r = Req::new(method, path, &hub.host());
    if method == "POST" {
        r = r
            .header("Origin", &hub.origin())
            .header("Content-Type", "application/json")
            .body("{}");
    }
    r
}

/// Sends a request that may be a stream; returns only the status and the first body bytes.
pub async fn status_of(port: u16, req: Req) -> (u16, String) {
    status_on(tcp(port).await, req).await
}

pub async fn status_on(mut s: Box<dyn Io>, req: Req) -> (u16, String) {
    s.write_all(&req.bytes()).await.unwrap();
    let mut raw = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some((status, headers, at)) = parse_head(&raw) {
            // A stream never ends; a refusal has a short complete body. Give the body a moment.
            let mut buf = [0u8; 4096];
            if let Ok(Ok(n)) =
                tokio::time::timeout(Duration::from_millis(300), s.read(&mut buf)).await
            {
                raw.extend_from_slice(&buf[..n]);
            }
            let chunked = headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v == "chunked");
            let body = if chunked {
                dechunk(&raw[at..]).0
            } else {
                raw[at..].to_vec()
            };
            return (status, String::from_utf8_lossy(&body).into_owned());
        }
        let mut buf = [0u8; 4096];
        let n = tokio::time::timeout_at(deadline, s.read(&mut buf))
            .await
            .expect("head in time")
            .unwrap();
        if n == 0 {
            let (status, _, at) = parse_head(&raw).expect("a response");
            return (status, String::from_utf8_lossy(&raw[at..]).into_owned());
        }
        raw.extend_from_slice(&buf[..n]);
    }
}
