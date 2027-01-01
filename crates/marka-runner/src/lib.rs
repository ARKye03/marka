mod clip;
mod mode;
pub mod model;
mod rates;
mod services;
mod view;
mod windows;

pub use services::{AppIndex, init, launch_app, toggle, toggle_clipboard, toggle_windows};
