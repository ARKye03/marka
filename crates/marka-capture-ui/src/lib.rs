mod actions;
mod chip;
pub mod phase;
pub mod services;
pub mod shot;
pub mod thumbnail;

pub use chip::{Chip, chip};
pub use services::{Capture, state};

use gpui::{App, AppContext as _};
use marka_capture::{options, record};
use marka_system::Clipboard;

use crate::services::State;

pub fn init(cx: &mut App) {
    let capture =
        cx.new(|_| Capture::new(options::load(&options::default_path()), record::locate()));
    cx.set_global(State(capture.clone()));
    cx.spawn(async move |cx| {
        let desktop = match marka_capture::desktop::Desktop::connect().await {
            Ok(d) => Some(std::sync::Arc::new(d)),
            Err(e) => {
                log::warn!("capture: desktop services unavailable: {e}");
                None
            }
        };
        let clipboard = match Clipboard::connect().await {
            Ok(c) => Some(std::sync::Arc::new(c)),
            Err(e) => {
                log::warn!("capture: clipboard unavailable: {e}");
                None
            }
        };
        capture.update(cx, |c, _| {
            c.desktop = desktop.clone();
            c.clipboard = clipboard;
        });
        if let Some(desktop) = desktop {
            cx.update(|cx| actions::listen(cx, desktop));
        }
    })
    .detach();
}

pub fn stop(_cx: &mut App) -> Result<(), String> {
    Err("nothing to stop".into())
}
