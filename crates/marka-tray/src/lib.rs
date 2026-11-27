mod button;
mod icon;
mod menu;
mod model;
mod panel;

use gpui::{AnyView, App, AppContext as _, Entity, Global, WindowHandle};
use marka_ui::{commands, panel as exclusive};

use crate::button::TrayButton;
use crate::model::{Tray, spawn_host};
use crate::panel::TrayPanel;

/// Where the bar button sits, so the panel opens under it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Anchor {
    pub button_center: f32,
    pub viewport_w: f32,
}

/// Right margin that centers a panel of `panel_w` under the button, kept on screen.
pub(crate) fn right_margin(a: Anchor, gap: f32, panel_w: f32) -> f32 {
    let max = (a.viewport_w - panel_w - gap).max(gap);
    (a.viewport_w - a.button_center - panel_w / 2.).clamp(gap, max)
}

pub(crate) struct Services {
    pub tray: Entity<Tray>,
    pub button: Entity<TrayButton>,
    pub panel: Option<WindowHandle<TrayPanel>>,
    pub anchor: Anchor,
}

impl Global for Services {}

pub fn init(cx: &mut App) {
    panel::bind_keys(cx);
    let tray = cx.new(|_| Tray::new());
    let button = cx.new(|cx| TrayButton::new(tray.clone(), cx));
    cx.set_global(Services {
        tray: tray.clone(),
        button,
        panel: None,
        anchor: Anchor::default(),
    });
    spawn_host(tray, cx);
    commands::register_window(cx, "tray", toggle);
    exclusive::register_panel(cx, "tray", close);
}

pub fn toggle(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<Services>().panel.take()
        && handle
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
    {
        return;
    }
    if !cx.global::<Services>().tray.read(cx).available {
        return;
    }
    exclusive::opening(cx, "tray");
    match panel::open(cx) {
        Ok(handle) => cx.global_mut::<Services>().panel = Some(handle),
        Err(e) => log::error!("open tray panel: {e}"),
    }
}

pub fn close(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<Services>().panel.take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

pub fn button(cx: &App) -> AnyView {
    cx.global::<Services>().button.clone().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn right_margin_under_button() {
        let a = Anchor {
            button_center: 1800.,
            viewport_w: 1920.,
        };
        assert_eq!(right_margin(a, 8., 40.), 100.);
        assert_eq!(right_margin(Anchor::default(), 8., 40.), 8.);
        let past = Anchor {
            button_center: 2000.,
            viewport_w: 1920.,
        };
        assert_eq!(right_margin(past, 8., 40.), 8.);
        let left = Anchor {
            button_center: 10.,
            viewport_w: 1920.,
        };
        assert_eq!(right_margin(left, 8., 40.), 1920. - 48.);
    }
}
