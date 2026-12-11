//! Pairing codes, session tokens and sessions (TDD section 9, impl-notes "Hub").
//!
//! The store keeps only SHA-256 hashes of codes and tokens. A pairing code is 16 random bytes
//! as hex, single use, valid for [`PAIR_CODE_TTL_SECS`]. A session token is 32 random bytes as
//! hex. Every function takes the time from its caller, so the hub's clock can be injected.

use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use time::Duration;

use crate::clock::Timestamp;
use crate::error::{Error, Result};
use crate::model::{ClientKind, SESSION_COLUMNS, Session};

/// How long a pairing code is valid.
pub const PAIR_CODE_TTL_SECS: i64 = 60;
/// How long a code from `mc pair --mac` is valid (slice 16): it is copied from one Mac to the
/// other, which takes longer than scanning a QR. Still single use, still on the tailnet port.
pub const MAC_APP_CODE_TTL_SECS: i64 = 300;

/// The label of a session made from an `mc pair --mac` code: another Mac's window app, which
/// pairs on the tailnet port. The label comes from the code (its life, which only `mc pair
/// --mac` gives), never from what the client sends: a client that sends it on any other code
/// gets no label. It names the device its actions are recorded from
/// (`actions::device_for_session`) and NOTHING may ever grant or widen anything by it. A proper
/// session kind would need a migration of `sessions` and `pair_codes` (their `client` CHECK);
/// this label is the shortcut that avoids one.
pub const MAC_APP_LABEL: &str = "Mac";
/// `last_seen_at` is written at most this often per session.
pub const LAST_SEEN_EVERY_SECS: i64 = 60;

const CODE_BYTES: usize = 16;
const TOKEN_BYTES: usize = 32;

/// `n` random bytes from the operating system's CSPRNG (via rand's thread RNG), as lowercase hex.
pub fn random_hex(n: usize) -> String {
    let mut buf = vec![0u8; n];
    rand::fill(&mut buf[..]);
    hex(&buf)
}

pub fn sha256_hex(s: &str) -> String {
    hex(&Sha256::digest(s.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The shape of a session token: 64 lowercase hex characters. Anything else is refused before
/// the store is consulted.
pub fn is_token(s: &str) -> bool {
    is_hex(s, TOKEN_BYTES * 2)
}

/// Session ids: `s-` and 4 random bytes as hex.
const SESSION_ID_BYTES: usize = 4;

/// The shape of a session id (`s-1a2b3c4d`). Checked before any lookup, so a pasted token or
/// other secret is never looked up, stored or echoed.
pub fn is_session_id(s: &str) -> bool {
    s.strip_prefix("s-")
        .is_some_and(|h| is_hex(h, SESSION_ID_BYTES * 2))
}

/// Adapter connection ids: 32 random bytes as hex.
pub const NONCE_BYTES: usize = 32;

/// The shape of an adapter connection id.
pub fn is_nonce(s: &str) -> bool {
    is_hex(s, NONCE_BYTES * 2)
}

/// A fresh pairing code. The code itself is returned once and never stored.
#[derive(Debug, Clone)]
pub struct PairCode {
    pub code: String,
    pub expires_at: Timestamp,
}

/// Writes a pairing code for a browser (`mac`) or the phone. Call inside a write transaction.
pub fn create_pair_code(conn: &Connection, now: Timestamp, client: ClientKind) -> Result<PairCode> {
    create_code(conn, now, client, PAIR_CODE_TTL_SECS)
}

/// Writes a code for another Mac's window app (`mc pair --mac`): of the tailnet port's kind,
/// valid [`MAC_APP_CODE_TTL_SECS`]. Its session is labelled [`MAC_APP_LABEL`].
pub fn create_mac_app_code(conn: &Connection, now: Timestamp) -> Result<PairCode> {
    create_code(conn, now, ClientKind::Phone, MAC_APP_CODE_TTL_SECS)
}

fn create_code(
    conn: &Connection,
    now: Timestamp,
    client: ClientKind,
    ttl: i64,
) -> Result<PairCode> {
    let code = random_hex(CODE_BYTES);
    let expires_at = now.plus(Duration::seconds(ttl));
    // Codes long past their expiry are of no use to anyone; keep the table small.
    conn.execute(
        "DELETE FROM pair_codes WHERE expires_at < ?1",
        params![now.minus(Duration::days(1))],
    )?;
    conn.execute(
        "INSERT INTO pair_codes (code_hash, client, created_at, expires_at, used_at) \
         VALUES (?1, ?2, ?3, ?4, NULL)",
        params![sha256_hex(&code), client, now, expires_at],
    )?;
    Ok(PairCode { code, expires_at })
}

/// A new session and its token. The token is returned once and never stored.
#[derive(Debug, Clone)]
pub struct Paired {
    pub session: Session,
    pub token: String,
}

/// Exchanges a pairing code for a session of kind `client` (the kind the address it arrives on
/// serves: `mac` on 127.0.0.1, `phone` on the phone host). `None` when the code is malformed,
/// unknown, used, expired or of the other kind; the caller answers all five the same way, and
/// a code of the other kind stays unused. Call inside a write transaction, so a code can be
/// used once even when two requests race.
pub fn redeem_pair_code(
    conn: &Connection,
    now: Timestamp,
    code: &str,
    client: ClientKind,
    label: Option<String>,
) -> Result<Option<Paired>> {
    if !is_hex(code, CODE_BYTES * 2) {
        return Ok(None);
    }
    let hash = sha256_hex(code);
    let found: Option<(ClientKind, Timestamp, Timestamp)> = conn
        .query_row(
            "SELECT client, created_at, expires_at FROM pair_codes WHERE code_hash = ?1 \
             AND used_at IS NULL AND expires_at > ?2 AND client = ?3",
            params![hash, now, client],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((client, created, expires)) = found else {
        return Ok(None);
    };
    // The window app's label comes from the code (only `mc pair --mac` makes a tailnet code
    // of that life), never from the client: on any other code it is dropped.
    let mac_app = client == ClientKind::Phone
        && expires == created.plus(Duration::seconds(MAC_APP_CODE_TTL_SECS));
    let label = if mac_app {
        Some(MAC_APP_LABEL.to_string())
    } else {
        label.filter(|l| l != MAC_APP_LABEL)
    };
    let used = conn.execute(
        "UPDATE pair_codes SET used_at = ?1 WHERE code_hash = ?2 AND used_at IS NULL",
        params![now, hash],
    )?;
    if used != 1 {
        return Ok(None);
    }
    let token = random_hex(TOKEN_BYTES);
    let session = Session {
        id: format!("s-{}", random_hex(SESSION_ID_BYTES)),
        client,
        label,
        created_at: now,
        last_seen_at: Some(now),
        revoked_at: None,
    };
    session.insert(conn, &sha256_hex(&token))?;
    Ok(Some(Paired { session, token }))
}

/// The live (not revoked) session a token belongs to.
pub fn session_for_token(conn: &Connection, token: &str) -> Result<Option<Session>> {
    if !is_hex(token, TOKEN_BYTES * 2) {
        return Ok(None);
    }
    let sql = format!(
        "SELECT {SESSION_COLUMNS} FROM sessions WHERE token_hash = ?1 AND revoked_at IS NULL"
    );
    Ok(conn
        .query_row(&sql, [sha256_hex(token)], Session::from_row)
        .optional()?)
}

/// Whether a session exists and is not revoked.
pub fn session_live(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sessions WHERE id = ?1 AND revoked_at IS NULL",
            [id],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Whether `last_seen_at` is old enough to be written again.
pub fn needs_touch(s: &Session, now: Timestamp) -> bool {
    s.last_seen_at
        .is_none_or(|t| t <= now.minus(Duration::seconds(LAST_SEEN_EVERY_SECS)))
}

/// Records that a session was used. Call inside a write transaction.
pub fn touch(conn: &Connection, now: Timestamp, id: &str) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET last_seen_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
        params![now, id],
    )?;
    Ok(())
}

/// Every session, oldest first. Never includes hashes.
pub fn list_sessions(conn: &Connection) -> Result<Vec<Session>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SESSION_COLUMNS} FROM sessions ORDER BY created_at, id"
    ))?;
    let rows = stmt.query_map([], Session::from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Revokes a session; its token stops working at once. Revoking twice keeps the first time.
/// An id that is not a session id's shape, or names no session, is rejected without
/// repeating it.
pub fn revoke(conn: &Connection, now: Timestamp, id: &str) -> Result<Session> {
    if !is_session_id(id) {
        return Err(Error::rejected(
            "not a session id (s- and 8 hex characters; see mc auth list)",
            "id",
        ));
    }
    conn.execute(
        "UPDATE sessions SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
        params![now, id],
    )?;
    let sql = format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id = ?1");
    conn.query_row(&sql, [id], Session::from_row)
        .optional()?
        .ok_or_else(|| Error::rejected("no session with that id (see mc auth list)", "id"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_and_hash() {
        assert_eq!(random_hex(16).len(), 32);
        assert_ne!(random_hex(16), random_hex(16));
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(is_hex(&random_hex(32), 64));
        assert!(!is_hex("ABCD", 4));
    }
}
