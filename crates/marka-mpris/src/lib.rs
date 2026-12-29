//! Follows every MPRIS media player on the session bus and sends commands to them.

mod client;
#[cfg(test)]
mod fake;
mod model;
#[cfg(test)]
mod testbus;

pub use client::*;
pub use model::*;
