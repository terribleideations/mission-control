//! Mission Control: the store, the `mc` CLI, the hub and (in later steps) the channel adapter.

pub mod actions;
pub mod adapter;
pub mod auth;
pub mod channel;
pub mod check;
pub mod cli;
pub mod clock;
pub mod config;
pub mod docs;
pub mod error;
pub mod export;
pub mod focus;
pub mod hub;
pub mod model;
pub mod ops;
pub mod phone;
pub mod reads;
pub mod schema;
pub mod secrets;
pub mod snapshot;
pub mod socket;
pub mod store;
pub mod transitions;
pub mod uploads;
pub mod validate;
pub mod view;

pub use error::{Error, Result};
pub use store::Store;
