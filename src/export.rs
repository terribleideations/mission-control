//! `mc export`: the whole store as JSON, for reading and debugging. Session token hashes and
//! pairing codes are left out.

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use crate::error::Result;
use crate::model::{SESSION_COLUMNS, Session};
use crate::store;

pub fn export(conn: &Connection) -> Result<Value> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;

    let mut stmt = conn.prepare(&format!(
        "SELECT {SESSION_COLUMNS} FROM sessions ORDER BY id"
    ))?;
    let sessions = stmt
        .query_map([], Session::from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut settings = Map::new();
    let mut stmt = conn.prepare("SELECT key, value FROM settings ORDER BY key")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (k, v) = row?;
        settings.insert(k, serde_json::from_str(&v)?);
    }

    Ok(json!({
        "schemaVersion": version,
        "items": store::all_items(conn)?,
        "events": store::all_events(conn)?,
        "messages": store::all_messages(conn)?,
        "sessions": sessions,
        "settings": settings,
        "focusBlocks": crate::focus::all(conn)?
            .iter()
            .map(crate::focus::Block::to_export)
            .collect::<Vec<_>>(),
        "readMarks": crate::reads::export(conn)?,
    }))
}
