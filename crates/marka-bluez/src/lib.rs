mod client;
#[cfg(test)]
#[allow(dead_code)] // knobs and call log are for the action tests that follow
mod fake;
mod model;
mod prompt;
#[allow(dead_code)] // the client actions that follow use these
mod proxy;
#[cfg(test)]
mod testbus;

pub use client::*;
pub use model::*;
pub use prompt::*;
