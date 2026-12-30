pub mod backup;
pub mod billing;
mod cli;
pub mod config;
pub mod deletions;
mod embedded;
pub mod error;
pub mod http;
pub mod inventory;
pub mod json;
pub mod key_requests;
pub mod keys;
pub mod manual_billing;
pub mod money;
pub mod rate;
pub mod reminders;
pub mod service;
pub mod source;
pub mod store;
pub mod time;
pub mod upstream;

pub use cli::cli;
pub use embedded::{
    Call, Deletion, Embedded, FailedAttempt, FailedAttempts, Hooks, OwnRequest, UpstreamAccount,
    start,
};
pub use http::Reply;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod input;
