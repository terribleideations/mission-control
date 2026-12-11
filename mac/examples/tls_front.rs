//! A stand-in for `tailscale serve`, for mac/check.sh only (built with
//! `cargo build --example tls_front`; never part of the app). It terminates TLS with a test
//! certificate, removes any `Tailscale-User-Login` the client sent and adds the configured one
//! (as `tailscale serve` does from the tailnet identity), and forwards each connection to a
//! scratch hub's phone port. `Host` is passed on unchanged, as `tailscale serve` does.
//!
//!   tls_front <listen 127.0.0.1:port> <cert.pem> <key.pem> <login> <hub 127.0.0.1:port>
//!
//! It prints `listening <addr>` once it is ready. One request per connection (the app sends
//! `Connection: close`), streamed both ways after the head.

use std::sync::Arc;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, listen, cert, key, login, hub] = args.as_slice() else {
        eprintln!("usage: tls_front <listen> <cert.pem> <key.pem> <login> <hub>");
        std::process::exit(2);
    };
    let certs: Vec<CertificateDer> = CertificateDer::pem_file_iter(cert)
        .expect("cert")
        .map(|c| c.expect("cert"))
        .collect();
    let key = PrivateKeyDer::from_pem_file(key).expect("key");
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .expect("certificate");
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind(listen).await.expect("listen");
    println!("listening {}", listener.local_addr().unwrap());
    let login = Arc::new(login.clone());
    let hub = Arc::new(hub.clone());
    loop {
        let Ok((tcp, _)) = listener.accept().await else {
            continue;
        };
        let (acceptor, login, hub) = (acceptor.clone(), login.clone(), hub.clone());
        tokio::spawn(async move {
            if let Err(e) = serve(acceptor, tcp, &login, &hub).await {
                eprintln!("tls_front: {e}");
            }
        });
    }
}

async fn serve(
    acceptor: TlsAcceptor,
    tcp: TcpStream,
    login: &str,
    hub: &str,
) -> std::io::Result<()> {
    let mut tls = acceptor.accept(tcp).await?;
    // The request head, up to its blank line.
    let mut raw = Vec::new();
    let end = loop {
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if raw.len() > 64 * 1024 {
            return Err(std::io::Error::other("head too large"));
        }
        let mut buf = [0u8; 4096];
        let n = tls.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        raw.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8_lossy(&raw[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut out = format!("{}\r\n", lines.next().unwrap_or(""));
    for l in lines {
        let name = l.split(':').next().unwrap_or("").trim();
        if !name.eq_ignore_ascii_case("tailscale-user-login") {
            out.push_str(l);
            out.push_str("\r\n");
        }
    }
    out.push_str(&format!("Tailscale-User-Login: {login}\r\n\r\n"));
    let mut up = TcpStream::connect(hub).await?;
    up.write_all(out.as_bytes()).await?;
    up.write_all(&raw[end + 4..]).await?;
    let (mut tr, mut tw) = tokio::io::split(tls);
    let (mut ur, mut uw) = up.into_split();
    let to_hub = async {
        let _ = tokio::io::copy(&mut tr, &mut uw).await;
        let _ = uw.shutdown().await;
    };
    let to_app = async {
        let _ = tokio::io::copy(&mut ur, &mut tw).await;
        let _ = tw.shutdown().await;
    };
    tokio::join!(to_hub, to_app);
    Ok(())
}
