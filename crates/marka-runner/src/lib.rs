#[allow(dead_code)]
mod clip;
pub mod model;
mod services;
mod view;

pub use services::{AppIndex, init, launch_app, toggle, toggle_clipboard};
