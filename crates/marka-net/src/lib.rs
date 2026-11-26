pub mod cli;
mod client;
mod error;
mod model;
mod nm;
mod radio;
mod secret;
mod watch;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod testbus;

use std::time::Duration;

pub use client::Client;
pub use error::*;
pub use model::*;
pub use secret::Secret;
pub use watch::{SETTLE, next_burst};

pub const BUS_TIMEOUT: Duration = Duration::from_secs(5);
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(45);
