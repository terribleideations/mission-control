//! A minimal HTTP/1.1 client over the hub's Unix socket: one request per connection
//! (`Connection: close`), with chunked and length-delimited bodies. Enough for the hub, which
//! is the only server it talks to.
//!
//! Before sending anything it checks that the socket's server runs as this user (the hub
//! does): a socket put there by anyone else gets nothing. Answers are bounded ([`MAX_BODY`]),
//! and a body cut short (or framed two ways) is an error, never a shorter success.

use std::io;
use std::path::Path;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixStream;

/// The most an answer (or one stream frame, a whole snapshot) may hold: far above any real
/// state (a few hundred KB with a full queue and a week of closed items), so only a broken or
/// hostile answer reaches it. Over it is [`is_too_large`], and the window says so.
pub const MAX_BODY: usize = 32 * 1024 * 1024;
/// The most a response head may hold.
const MAX_HEAD: usize = 64 * 1024;

pub struct Reply {
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

/// The socket's server is not this user.
#[derive(Debug)]
struct NotVerified;

impl std::fmt::Display for NotVerified {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("hub not verified: the socket's server is not this user")
    }
}

impl std::error::Error for NotVerified {}

/// An answer over [`MAX_BODY`].
#[derive(Debug)]
struct TooLarge(&'static str);

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} too large", self.0)
    }
}

impl std::error::Error for TooLarge {}

fn too_large(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, TooLarge(what))
}

/// Whether `e` is an answer over [`MAX_BODY`].
pub fn is_too_large(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|x| x.is::<TooLarge>())
}

/// Whether `e` is the refusal of a socket whose server is not this user.
pub fn is_not_verified(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|x| x.is::<NotVerified>())
}

/// The socket's server runs as `uid`.
fn peer_is(s: &UnixStream, uid: u32) -> bool {
    s.peer_cred().is_ok_and(|c| c.uid() == uid)
}

fn my_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

/// Connects, checks the server is `uid`, and sends the request.
async fn send(
    sock: &Path,
    uid: u32,
    method: &str,
    path: &str,
    ctype: Option<&str>,
    body: &[u8],
) -> io::Result<UnixStream> {
    check_request(method, path)?;
    let mut s = UnixStream::connect(sock).await?;
    if !peer_is(&s, uid) {
        return Err(io::Error::other(NotVerified));
    }
    write_request(&mut s, "localhost", &[], method, path, ctype, body).await?;
    Ok(s)
}

/// A method and path that cannot split the request head.
fn check_request(method: &str, path: &str) -> io::Result<()> {
    if path.contains(['\r', '\n', ' ']) || !path.starts_with('/') {
        return Err(bad("bad path"));
    }
    if !method.bytes().all(|b| b.is_ascii_uppercase()) || method.is_empty() {
        return Err(bad("bad method"));
    }
    Ok(())
}

/// Writes one request (`Connection: close`) on `s`: `Host: host`, then `extra` headers, then
/// the body's length and type. A header value with a line break is never sent: the request
/// fails (for `extra`) or the type is left out.
pub(crate) async fn write_request<S: AsyncWrite + Unpin>(
    s: &mut S,
    host: &str,
    extra: &[(&str, &str)],
    method: &str,
    path: &str,
    ctype: Option<&str>,
    body: &[u8],
) -> io::Result<()> {
    check_request(method, path)?;
    let line_safe = |v: &str| !v.contains(['\r', '\n']);
    if !line_safe(host) || extra.iter().any(|(k, v)| !line_safe(k) || !line_safe(v)) {
        return Err(bad("a header with a line break"));
    }
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(c) = ctype.filter(|c| line_safe(c)) {
        head.push_str(&format!("Content-Type: {c}\r\n"));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).await?;
    s.write_all(body).await?;
    s.flush().await
}

/// The response's headers, as received.
type Headers = Vec<(String, String)>;

/// Splits off the response head: status, headers, and where the body starts.
fn parse_head(raw: &[u8]) -> Option<(u16, Headers, usize)> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let text = std::str::from_utf8(&raw[..end]).ok()?;
    let mut lines = text.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Some((status, headers, end + 4))
}

/// How the body is delimited.
#[derive(Debug, PartialEq)]
enum Framing {
    Chunked,
    Length(usize),
    /// To the end of the connection.
    Close,
}

/// The body's framing, from exactly one Transfer-Encoding (`chunked` only) or exactly one
/// Content-Length, never both: an answer that could be read two ways is refused.
fn framing(headers: &[(String, String)]) -> io::Result<Framing> {
    let all = |name: &str| -> Vec<&str> {
        headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect()
    };
    let te = all("transfer-encoding");
    let cl = all("content-length");
    match (te.as_slice(), cl.as_slice()) {
        ([], []) => Ok(Framing::Close),
        ([t], []) if t.eq_ignore_ascii_case("chunked") => Ok(Framing::Chunked),
        ([_], []) => Err(bad("transfer-encoding")),
        ([], [n]) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => n
            .parse()
            .map(Framing::Length)
            .map_err(|_| bad("content-length")),
        ([], [_]) => Err(bad("content-length")),
        _ => Err(bad("the body's length is given more than once")),
    }
}

/// Decodes the complete chunks at the front of `raw`: (data, bytes used, whether the body's
/// end was seen: the last chunk and its closing CRLF, after any trailer lines). A malformed
/// chunk (bad size, no CRLF after its data) is an error.
fn dechunk(raw: &[u8]) -> io::Result<(Vec<u8>, usize, bool)> {
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        let Some(nl) = raw[at..].windows(2).position(|w| w == b"\r\n") else {
            if raw.len() - at > 32 {
                return Err(bad("chunk size line"));
            }
            return Ok((out, at, false));
        };
        let line = std::str::from_utf8(&raw[at..at + nl]).map_err(|_| bad("chunk size"))?;
        let digits = line.split(';').next().unwrap_or("").trim();
        if digits.is_empty() || digits.len() > 16 {
            return Err(bad("chunk size"));
        }
        let size = usize::from_str_radix(digits, 16).map_err(|_| bad("chunk size"))?;
        let start = at + nl + 2;
        if size == 0 {
            // Trailer lines, then an empty line: until it has come, the body is not over.
            let mut t = start;
            loop {
                let Some(nl) = raw[t..].windows(2).position(|w| w == b"\r\n") else {
                    if raw.len() - t > 1024 {
                        return Err(bad("trailer"));
                    }
                    return Ok((out, at, false));
                };
                if nl == 0 {
                    return Ok((out, t + 2, true));
                }
                t += nl + 2;
            }
        }
        if size > MAX_BODY {
            return Err(too_large("chunk"));
        }
        let end = start
            .checked_add(size)
            .and_then(|e| e.checked_add(2))
            .ok_or_else(|| bad("chunk size"))?;
        if raw.len() < end {
            return Ok((out, at, false));
        }
        if &raw[end - 2..end] != b"\r\n" {
            return Err(bad("no CRLF after a chunk"));
        }
        out.extend_from_slice(&raw[start..end - 2]);
        at = end;
    }
}

/// The body of a whole answer (`raw` from the end of the head to the end of the connection):
/// chunked to its last chunk, else exactly Content-Length bytes, else all of it.
fn whole_body(headers: &[(String, String)], raw: &[u8]) -> io::Result<Vec<u8>> {
    match framing(headers)? {
        Framing::Chunked => {
            let (data, _, last) = dechunk(raw)?;
            if !last {
                return Err(bad("chunked body cut short"));
            }
            Ok(data)
        }
        Framing::Length(len) => {
            if len > MAX_BODY {
                return Err(too_large("answer"));
            }
            if raw.len() < len {
                return Err(bad("body cut short"));
            }
            Ok(raw[..len].to_vec())
        }
        Framing::Close => Ok(raw.to_vec()),
    }
}

/// One request; the whole answer.
pub async fn request(
    sock: &Path,
    method: &str,
    path: &str,
    ctype: Option<&str>,
    body: &[u8],
) -> io::Result<Reply> {
    request_as(sock, my_uid(), method, path, ctype, body).await
}

/// [`request`] to a server that must run as `uid`.
async fn request_as(
    sock: &Path,
    uid: u32,
    method: &str,
    path: &str,
    ctype: Option<&str>,
    body: &[u8],
) -> io::Result<Reply> {
    let s = send(sock, uid, method, path, ctype, body).await?;
    read_reply(s).await
}

/// Reads a whole answer from `s`, to the end of the connection, within the limits.
pub(crate) async fn read_reply<S: AsyncRead + Unpin>(s: S) -> io::Result<Reply> {
    let mut raw = Vec::new();
    let limit = (MAX_HEAD + MAX_BODY + 1) as u64;
    s.take(limit).read_to_end(&mut raw).await?;
    if raw.len() as u64 >= limit {
        return Err(too_large("answer"));
    }
    let (status, headers, at) = parse_head(&raw).ok_or_else(|| bad("no response head"))?;
    let body = whole_body(&headers, &raw[at..])?;
    if body.len() > MAX_BODY {
        return Err(too_large("answer"));
    }
    Ok(Reply {
        status,
        headers,
        body,
    })
}

/// An open response body, read a piece at a time.
pub struct Body<S = UnixStream> {
    sock: S,
    raw: Vec<u8>,
    chunked: bool,
    /// Decoded bytes not yet handed out (the part after the last whole SSE frame).
    held: Vec<u8>,
    done: bool,
}

impl<S: AsyncRead + Unpin> Body<S> {
    /// The next whole SSE frames (up to and including the last `\n\n` received), or None at
    /// the end. More than [`MAX_BODY`] unread is an error.
    pub async fn next_frames(&mut self) -> io::Result<Option<String>> {
        loop {
            if let Some(cut) = self.held.windows(2).rposition(|w| w == b"\n\n") {
                let rest = self.held.split_off(cut + 2);
                let frames = std::mem::replace(&mut self.held, rest);
                return Ok(Some(String::from_utf8_lossy(&frames).into_owned()));
            }
            if self.done {
                return Ok(None);
            }
            if self.held.len() + self.raw.len() > MAX_BODY {
                return Err(too_large("stream frame"));
            }
            let mut buf = [0u8; 16384];
            let n = self.sock.read(&mut buf).await?;
            if n == 0 {
                self.done = true;
                continue;
            }
            if self.chunked {
                self.raw.extend_from_slice(&buf[..n]);
                let (data, used, last) = dechunk(&self.raw)?;
                self.raw.drain(..used);
                self.held.extend_from_slice(&data);
                if last {
                    self.done = true;
                }
            } else {
                self.held.extend_from_slice(&buf[..n]);
            }
        }
    }
}

/// `POST path` with `{}`; the status, and the body to read as it arrives.
pub async fn open_stream(sock: &Path, path: &str) -> io::Result<(u16, Body)> {
    let s = send(
        sock,
        my_uid(),
        "POST",
        path,
        Some("application/json"),
        b"{}",
    )
    .await?;
    read_stream(s).await
}

/// Reads a stream's response head from `s`: the status, and the body to read as it arrives.
pub(crate) async fn read_stream<S: AsyncRead + Unpin>(mut s: S) -> io::Result<(u16, Body<S>)> {
    let mut raw = Vec::new();
    let (status, headers, at) = loop {
        if let Some(h) = parse_head(&raw) {
            break h;
        }
        if raw.len() > MAX_HEAD {
            return Err(bad("response head too large"));
        }
        let mut buf = [0u8; 4096];
        let n = s.read(&mut buf).await?;
        if n == 0 {
            return Err(bad("closed before a response head"));
        }
        raw.extend_from_slice(&buf[..n]);
    };
    let chunked = match framing(&headers)? {
        Framing::Chunked => true,
        Framing::Close => false,
        // The stream is never length-delimited.
        Framing::Length(_) => return Err(bad("a stream with a length")),
    };
    let rest = raw.split_off(at);
    let mut body = Body {
        sock: s,
        raw: Vec::new(),
        chunked,
        held: Vec::new(),
        done: false,
    };
    if chunked {
        let (data, used, last) = dechunk(&rest)?;
        body.raw = rest[used..].to_vec();
        body.held = data;
        body.done = last;
    } else {
        body.held = rest;
    }
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dechunks_whole_chunks_only() {
        let raw = b"5\r\nhello\r\n3\r\nab";
        let (d, used, last) = dechunk(raw).unwrap();
        assert_eq!((d.as_slice(), used, last), (&b"hello"[..], 10, false));
        let (d, _, last) = dechunk(b"3\r\nabc\r\n0\r\n\r\n").unwrap();
        assert_eq!((d.as_slice(), last), (&b"abc"[..], true));
    }

    #[test]
    fn a_malformed_chunk_is_an_error() {
        // No CRLF after the data.
        assert!(dechunk(b"3\r\nabcX\r\n0\r\n\r\n").is_err());
        // A size that would overflow, or is not hex, or is empty.
        assert!(dechunk(b"fffffffffffffffff\r\n").is_err());
        assert!(dechunk(b"ffffffffffffffff\r\nab").is_err());
        assert!(dechunk(b"zz\r\nab\r\n").is_err());
        assert!(dechunk(b"\r\nab\r\n").is_err());
        // A size line that never ends.
        assert!(dechunk(&[b'1'; 40]).is_err());
        // An unfinished size line is just waiting.
        assert_eq!(dechunk(b"1").unwrap(), (vec![], 0, false));
    }

    #[test]
    fn a_body_cut_short_is_an_error() {
        let cl = |n: &str| vec![("Content-Length".to_string(), n.to_string())];
        assert_eq!(whole_body(&cl("5"), b"hello").unwrap(), b"hello");
        assert_eq!(whole_body(&cl("5"), b"hello, and more").unwrap(), b"hello");
        assert!(whole_body(&cl("5"), b"hell").is_err());
        assert!(whole_body(&cl("x"), b"hello").is_err());
        let ch = vec![("Transfer-Encoding".to_string(), "chunked".to_string())];
        assert_eq!(whole_body(&ch, b"2\r\nhi\r\n0\r\n\r\n").unwrap(), b"hi");
        assert!(whole_body(&ch, b"2\r\nhi\r\n").is_err());
        assert!(whole_body(&ch, b"5\r\nhi").is_err());
        assert_eq!(whole_body(&[], b"all of it").unwrap(), b"all of it");
    }

    #[test]
    fn the_last_chunk_needs_its_closing_crlf() {
        let ch = vec![("Transfer-Encoding".to_string(), "chunked".to_string())];
        // Cut after the last chunk's size line, or inside the closing CRLF: not over.
        for cut in [
            &b"2\r\nhi\r\n0\r\n"[..],
            b"2\r\nhi\r\n0\r\n\r",
            b"2\r\nhi\r\n0\r\nX-T: 1\r\n",
        ] {
            assert!(whole_body(&ch, cut).is_err(), "{cut:?}");
            assert!(!dechunk(cut).unwrap().2, "{cut:?}");
        }
        // With a trailer line and the closing CRLF it is whole, and nothing after it is used.
        let (d, used, last) = dechunk(b"2\r\nhi\r\n0\r\nX-T: 1\r\n\r\nextra").unwrap();
        assert_eq!((d.as_slice(), used, last), (&b"hi"[..], 20, true));
        // A trailer that never ends.
        let mut endless = b"0\r\n".to_vec();
        endless.resize(2000, b'a');
        assert!(dechunk(&endless).is_err());
    }

    #[test]
    fn a_body_framed_two_ways_is_refused() {
        let h = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        for bad in [
            h(&[("Content-Length", "5"), ("Content-Length", "5")]),
            h(&[("Content-Length", "5"), ("content-length", "3")]),
            h(&[
                ("Transfer-Encoding", "chunked"),
                ("Transfer-Encoding", "chunked"),
            ]),
            h(&[("Transfer-Encoding", "chunked"), ("Content-Length", "5")]),
            h(&[("Transfer-Encoding", "gzip, chunked")]),
            h(&[("Content-Length", "+5")]),
            h(&[("Content-Length", "")]),
        ] {
            assert!(framing(&bad).is_err(), "{bad:?}");
            assert!(
                whole_body(&bad, b"5\r\nhello\r\n0\r\n\r\n").is_err(),
                "{bad:?}"
            );
        }
        assert_eq!(
            framing(&h(&[("transfer-encoding", "Chunked")])).unwrap(),
            Framing::Chunked
        );
        assert_eq!(
            framing(&h(&[("Content-Length", "12")])).unwrap(),
            Framing::Length(12)
        );
        assert_eq!(framing(&h(&[("X", "y")])).unwrap(), Framing::Close);
    }

    #[tokio::test]
    async fn a_stream_framed_two_ways_is_refused() {
        let (sock, server) = serve(
            vec![b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n"],
            2,
        )
        .await;
        assert!(open_stream(&sock, "/stream").await.is_err());
        let _ = server.await;
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn too_large_is_its_own_error() {
        assert!(is_too_large(&too_large("answer")));
        assert!(!is_too_large(&bad("answer too large")));
        let cl = vec![("Content-Length".to_string(), (MAX_BODY + 1).to_string())];
        assert!(is_too_large(&whole_body(&cl, b"").unwrap_err()));
        let big = format!("{:x}\r\n", MAX_BODY + 1);
        assert!(is_too_large(&dechunk(big.as_bytes()).unwrap_err()));
    }

    #[tokio::test]
    async fn only_a_server_of_this_user_is_spoken_to() {
        // A server that is someone else gets nothing: the request is refused before a byte.
        let (sock, server) = serve(vec![b"HTTP/1.1 200 OK\r\n\r\nsecret"], 0).await;
        let e = request_as(
            &sock,
            my_uid().wrapping_add(1),
            "POST",
            "/events",
            None,
            b"{}",
        )
        .await
        .err()
        .unwrap();
        assert!(is_not_verified(&e), "{e}");
        server.abort();
        let _ = std::fs::remove_file(&sock);
        let (a, _b) = UnixStream::pair().unwrap();
        assert!(peer_is(&a, my_uid()));
        assert!(!peer_is(&a, my_uid().wrapping_add(1)));
        assert!(is_not_verified(&io::Error::other(NotVerified)));
        assert!(!is_not_verified(&io::Error::new(
            io::ErrorKind::PermissionDenied,
            "x"
        )));
    }

    #[tokio::test]
    async fn a_too_large_answer_is_refused() {
        static BIG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        let big = BIG.get_or_init(|| {
            let mut v = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
            v.resize(v.len() + MAX_BODY + MAX_HEAD + 10, b'x');
            v
        });
        let (sock, server) = serve(vec![big.as_slice()], 0).await;
        let e = request(&sock, "GET", "/state", None, &[])
            .await
            .err()
            .unwrap();
        assert!(is_too_large(&e), "{e}");
        let _ = server.await;
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn parses_a_head() {
        let (s, h, at) = parse_head(b"HTTP/1.1 200 OK\r\nA: b\r\n\r\nbody").unwrap();
        assert_eq!((s, h, at), (200, vec![("A".into(), "b".into())], 25));
    }

    use tokio::net::UnixListener;

    /// A one-connection server on a fresh socket: reads the request head (and `body_len` bytes
    /// of body), then writes `pieces` one at a time, flushed, with a pause between them.
    /// Returns the socket path and what the server received.
    async fn serve(
        pieces: Vec<&'static [u8]>,
        body_len: usize,
    ) -> (std::path::PathBuf, tokio::task::JoinHandle<Vec<u8>>) {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "mcw-http-{}-{}.sock",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let task = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                let n = s.read(&mut buf).await.unwrap();
                got.extend_from_slice(&buf[..n]);
                if let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n")
                    && got.len() >= end + 4 + body_len
                {
                    break;
                }
                if n == 0 {
                    break;
                }
            }
            for p in pieces {
                s.write_all(p).await.unwrap();
                s.flush().await.unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            got
        });
        (path, task)
    }

    #[tokio::test]
    async fn a_request_goes_out_whole_and_a_chunked_answer_comes_back_whole() {
        let (sock, server) = serve(
            vec![
                b"HTTP/1.1 201 Created\r\nContent-Type: application/json\r\n",
                b"Transfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n",
                b"3\r\n:1}\r\n0\r\n\r\n",
            ],
            7,
        )
        .await;
        let r = request(
            &sock,
            "POST",
            "/events?x=1",
            Some("application/json"),
            b"{\"b\":2}",
        )
        .await
        .unwrap();
        assert_eq!(r.status, 201);
        assert_eq!(r.body, b"{\"a\":1}");
        assert!(
            r.headers
                .iter()
                .any(|(k, v)| k == "Content-Type" && v == "application/json")
        );
        let got = String::from_utf8(server.await.unwrap()).unwrap();
        assert_eq!(
            got,
            "POST /events?x=1 HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Length: 7\r\nContent-Type: application/json\r\n\r\n{\"b\":2}"
        );
        let _ = std::fs::remove_file(&sock);
    }

    #[tokio::test]
    async fn a_length_delimited_answer_is_read_to_the_end() {
        let (sock, server) = serve(
            vec![b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhel", b"lo"],
            0,
        )
        .await;
        let r = request(&sock, "GET", "/state", None, &[]).await.unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, &b"hello"[..]));
        server.await.unwrap();
        let _ = std::fs::remove_file(&sock);
    }

    #[tokio::test]
    async fn a_path_or_type_that_could_split_the_head_is_refused() {
        // No server: a refused path never connects.
        let sock = std::path::Path::new("/nonexistent/mcw.sock");
        for path in ["/a b", "/a\r\nX: y", "relative", "/a\nb"] {
            let e = request(sock, "GET", path, None, &[]).await.err().unwrap();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{path:?}");
        }
        for method in ["GET /x HTTP/1.1\r\n", "get", "", "PO ST"] {
            let e = request(sock, method, "/x", None, &[]).await.err().unwrap();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{method:?}");
        }
        // A Content-Type with a line break is left out, not sent.
        let (sock, server) = serve(vec![b"HTTP/1.1 204 No Content\r\n\r\n"], 0).await;
        request(&sock, "GET", "/x", Some("text/plain\r\nX-Evil: 1"), &[])
            .await
            .unwrap();
        let got = String::from_utf8(server.await.unwrap()).unwrap();
        assert!(
            !got.contains("X-Evil") && !got.contains("Content-Type"),
            "{got}"
        );
        let _ = std::fs::remove_file(&sock);
    }

    #[tokio::test]
    async fn the_stream_hands_out_whole_frames_as_they_arrive() {
        let (sock, server) = serve(
            vec![
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
                // A frame split across chunks and reads, and a chunk split mid-size line.
                b"9\r\nevent: st\r\n",
                b"10\r\nate\ndata: {}\n\n: \r\n",
                b"",
                b"1",
                b"0\r\nping\n\nevent: sta\r\n",
                b"0\r\n\r\n",
            ],
            2,
        )
        .await;
        let (status, mut body) = open_stream(&sock, "/stream").await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(
            body.next_frames().await.unwrap().as_deref(),
            Some("event: state\ndata: {}\n\n")
        );
        assert_eq!(
            body.next_frames().await.unwrap().as_deref(),
            Some(": ping\n\n")
        );
        // The end: an unfinished frame is not handed out.
        assert_eq!(body.next_frames().await.unwrap(), None);
        let got = String::from_utf8(server.await.unwrap()).unwrap();
        assert!(got.starts_with("POST /stream HTTP/1.1\r\n") && got.ends_with("\r\n\r\n{}"));
        let _ = std::fs::remove_file(&sock);
    }
}
