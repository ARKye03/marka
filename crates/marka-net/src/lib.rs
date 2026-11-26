mod error;
mod model;
mod secret;

use std::time::Duration;

pub use error::*;
pub use model::*;
pub use secret::Secret;

pub const BUS_TIMEOUT: Duration = Duration::from_secs(5);
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(45);
