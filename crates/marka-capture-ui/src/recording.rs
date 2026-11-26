use gpui::App;
use marka_capture::record::Target;

pub fn start(_cx: &mut App, target: Target) {
    log::warn!("capture: recording is not wired yet: {target:?}");
}
