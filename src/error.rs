//! Errors and how they map to exit codes and JSON on stdout (impl-notes, "JSON").

use std::fmt;
use std::path::PathBuf;

use serde_json::{Value, json};

#[derive(Debug)]
pub enum Error {
    /// `mc.db` is missing. Only `mc init` creates a store.
    NoStore(PathBuf),
    /// A write rejected by validation or by the state table. Exit 2.
    Rejected { error: String, field: String },
    /// A change the item's current state does not allow (`mc item decide`, a `--answers` that
    /// does not finish the item's state). Exit 2, naming the field, with the item as it is.
    Refused {
        error: String,
        field: String,
        current: Value,
    },
    /// The item changed since the caller read it. Exit 3.
    Conflict { error: String, current: Value },
    /// An event is already claimed or closed (`mc inbox start|close`, `--answers`). Exit 4.
    EventState { error: String, status: String },
    /// The store failed its integrity check, so writes are refused. Exit 1; the hub answers
    /// 503.
    Unavailable(String),
    /// Anything else. Exit 1.
    Other(String),
}

impl Error {
    pub fn other(msg: impl Into<String>) -> Self {
        Error::Other(msg.into())
    }

    pub fn rejected(error: impl Into<String>, field: impl Into<String>) -> Self {
        Error::Rejected {
            error: error.into(),
            field: field.into(),
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Error::NoStore(_) | Error::Other(_) | Error::Unavailable(_) => 1,
            Error::Rejected { .. } | Error::Refused { .. } => 2,
            Error::Conflict { .. } => 3,
            Error::EventState { .. } => 4,
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Error::Rejected { error, field } => json!({ "error": error, "field": field }),
            Error::Conflict { error, current } => json!({ "error": error, "current": current }),
            Error::Refused {
                error,
                field,
                current,
            } => json!({ "error": error, "field": field, "current": current }),
            Error::EventState { error, status } => json!({ "error": error, "status": status }),
            other => json!({ "error": other.to_string() }),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NoStore(path) => write!(f, "no store at {}; run mc init", path.display()),
            Error::Rejected { error, field } => write!(f, "{error} (field {field})"),
            Error::Conflict { error, .. }
            | Error::Refused { error, .. }
            | Error::EventState { error, .. } => write!(f, "{error}"),
            Error::Other(msg) | Error::Unavailable(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Other(format!("database: {e}"))
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Other(format!("io: {e}"))
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Other(format!("json: {e}"))
    }
}

pub type Result<T> = std::result::Result<T, Error>;
