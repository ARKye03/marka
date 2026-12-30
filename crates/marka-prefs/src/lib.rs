mod nav;
mod pages;
mod wall;
mod window;

use gpui::{App, AppContext as _, Global};
use marka_compositor::{Compositor, Kind};
use marka_settings::hypr;
use marka_ui::window_slot::{self, WindowSlot};
use marka_ui::{commands, panel};

use crate::window::SettingsView;

#[derive(Default)]
pub(crate) struct State {
    pub window: WindowSlot<SettingsView>,
}

impl Global for State {}

pub fn init(cx: &mut App) {
    window::bind_keys(cx);
    cx.set_global(State::default());
    commands::register_window(cx, "settings", toggle);
    commands::register_opener(cx, "settings", open);
}

/// Not part of `init`, whose tests must not touch the user's own Hyprland files.
pub fn update_layer_rules(cx: &App) {
    if Compositor::detect().is_some_and(|c| c.kind() == Kind::Hyprland) {
        cx.background_spawn(async {
            match pages::binds::update_rules(&hypr::lua_path()) {
                Ok(true) => pages::binds::reload_hyprland(),
                Ok(false) => {}
                Err(e) => log::warn!("settings: update layer rules: {e}"),
            }
        })
        .detach();
    }
}

fn is_open(cx: &mut App) -> bool {
    match slot(cx).handle() {
        Some(handle) => handle.update(cx, |_, _, _| ()).is_ok(),
        None => false,
    }
}

/// Opens the window; no-op when already open or opening.
pub fn open(cx: &mut App) {
    if slot(cx).is_pending() || is_open(cx) {
        return;
    }
    // Not registered as a panel: other popovers must not dismiss this work surface.
    panel::opening(cx, "settings");
    let opening = window::open(cx);
    window_slot::open(cx, slot, opening, |e, _| log::error!("open settings: {e}"));
}

fn slot(cx: &mut App) -> &mut WindowSlot<SettingsView> {
    &mut cx.global_mut::<State>().window
}

pub fn toggle(cx: &mut App) {
    if window_slot::close(cx, slot) {
        return;
    }
    open(cx);
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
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
            let pending = cx.windows();
            open(cx);
            assert_eq!(cx.windows(), pending);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(is_open(cx));
            open(cx);
            let first = slot(cx).handle().unwrap().window_id();
            open(cx);
            assert_eq!(slot(cx).handle().unwrap().window_id(), first);
        });
        let handle = cx.update(|cx| slot(cx).handle().unwrap());
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx))
            .unwrap();
        cx.update(|cx| {
            toggle(cx);
            assert!(slot(cx).handle().is_none());
            assert!(!is_open(cx));
        });
    }
}
