mod nav;
mod pages;
mod wall;
mod window;

use gpui::{App, Global, WindowHandle};
use marka_ui::{commands, panel};

use crate::window::SettingsView;

#[derive(Default)]
pub(crate) struct State {
    pub window: Option<WindowHandle<SettingsView>>,
}

impl Global for State {}

pub fn init(cx: &mut App) {
    window::bind_keys(cx);
    cx.set_global(State::default());
    commands::register_window(cx, "settings", toggle);
    commands::register_opener(cx, "settings", open);
}

fn is_open(cx: &mut App) -> bool {
    match cx.global::<State>().window {
        Some(handle) => handle.update(cx, |_, _, _| ()).is_ok(),
        None => false,
    }
}

/// Opens the window; no-op when already open.
pub fn open(cx: &mut App) {
    if is_open(cx) {
        return;
    }
    // Not registered as a panel: other popovers must not dismiss this work surface.
    panel::opening(cx, "settings");
    match window::open(cx) {
        Ok(handle) => cx.global_mut::<State>().window = Some(handle),
        Err(e) => log::error!("open settings: {e}"),
    }
}

pub fn toggle(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<State>().window.take()
        && handle
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
    {
        return;
    }
    open(cx);
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, TestAppContext};
    use marka_settings::Mode;
    use marka_ui::{settings_store, theme};

    use super::*;

    #[gpui::test]
    fn toggle_opens_then_closes(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            settings_store::init(
                cx,
                dir.path().join("settings.toml"),
                dir.path().join("dock.json"),
            );
            theme::apply(cx, theme::builtin(), Mode::Dark);
            init(cx);
            toggle(cx);
            assert!(is_open(cx));
            open(cx);
            let first = cx.global::<State>().window.unwrap().window_id();
            open(cx);
            assert_eq!(cx.global::<State>().window.unwrap().window_id(), first);
        });
        let handle = cx.update(|cx| cx.global::<State>().window.unwrap());
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.update(|cx| {
            toggle(cx);
            assert!(cx.global::<State>().window.is_none());
            assert!(!is_open(cx));
        });
    }
}
