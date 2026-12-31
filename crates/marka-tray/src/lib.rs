mod button;
mod icon;
mod menu;
mod model;
mod panel;
mod tip;

use gpui::{AnyView, App, AppContext as _, Entity, Global};
use marka_ui::window_slot::{self, WindowSlot};
use marka_ui::{commands, panel as exclusive};

pub use crate::model::{TrayApp, TrayApps};

use crate::button::TrayButton;
use crate::model::{Tray, spawn_host};
use crate::panel::TrayPanel;
use crate::tip::Tip;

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
    pub panel: WindowSlot<TrayPanel>,
    pub tip: WindowSlot<Tip>,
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
        panel: WindowSlot::default(),
        tip: WindowSlot::default(),
        anchor: Anchor::default(),
    });
    cx.set_global(TrayApps::default());
    spawn_host(tray, cx);
    commands::register_window(cx, "tray", toggle);
    exclusive::register_panel(cx, "tray", close);
}

fn slot(cx: &mut App) -> &mut WindowSlot<TrayPanel> {
    &mut cx.global_mut::<Services>().panel
}

pub fn toggle(cx: &mut App) {
    if close_panel(cx) {
        return;
    }
    if !cx.global::<Services>().tray.read(cx).available {
        return;
    }
    exclusive::opening(cx, "tray");
    let opening = panel::open(cx);
    window_slot::open(cx, slot, opening, |e, _| {
        log::error!("open tray panel: {e}")
    });
}

pub fn close(cx: &mut App) {
    close_panel(cx);
}

/// The tooltip goes first: it is a popup of the panel.
fn close_panel(cx: &mut App) -> bool {
    tip::close(cx);
    window_slot::close(cx, slot)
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
