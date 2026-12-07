use gpui::{App, IntoElement, SharedString, div, prelude::*, px};
use marka_i18n::{Msg, tr};
use marka_settings::{Position, Visibility};
use marka_ui::segmented::segmented;
use marka_ui::settings_store;
use marka_ui::theme::Theme;

use marka_ui::widgets::checkbox_row;

use super::label;

pub(crate) fn set_position(cx: &mut App, position: Position) {
    settings_store::update(cx, |s| s.dock.position = position);
}

pub(crate) fn set_visibility(cx: &mut App, visibility: Visibility) {
    settings_store::update(cx, |s| s.dock.visibility = visibility);
}

pub(crate) fn toggle_animate(cx: &mut App) {
    settings_store::update(cx, |s| s.dock.animate = !s.dock.animate);
}

pub(crate) fn render(t: &Theme, cx: &App) -> impl IntoElement {
    let dock = &settings_store::settings(cx).dock;
    let positions = vec![
        (
            Position::Left,
            "icons/chevron-left.svg",
            SharedString::from(tr(Msg::PrefsDockLeft)),
        ),
        (
            Position::Bottom,
            "icons/apps.svg",
            SharedString::from(tr(Msg::PrefsDockBottom)),
        ),
        (
            Position::Right,
            "icons/chevron-right.svg",
            SharedString::from(tr(Msg::PrefsDockRight)),
        ),
    ];
    let visibilities = vec![
        (
            Visibility::Always,
            "icons/pin.svg",
            SharedString::from(tr(Msg::PrefsDockAlways)),
        ),
        (
            Visibility::Autohide,
            "icons/tray.svg",
            SharedString::from(tr(Msg::PrefsDockAutohide)),
        ),
    ];
    div()
        .flex()
        .flex_col()
        .gap(px(t.shape.gap))
        .child(label(t, tr(Msg::PrefsDockPosition)))
        .child(segmented(
            t,
            "dock-position",
            positions,
            Some(dock.position),
            |p, _, cx| set_position(cx, p),
        ))
        .child(label(t, tr(Msg::PrefsDockVisibility)))
        .child(segmented(
            t,
            "dock-visibility",
            visibilities,
            Some(dock.visibility),
            |v, _, cx| set_visibility(cx, v),
        ))
        .child(checkbox_row(
            t,
            "dock-animate",
            tr(Msg::PrefsDockAnimate),
            dock.animate,
            toggle_animate,
        ))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_settings::Settings;

    use super::*;
    use crate::pages::test_util::init;

    #[gpui::test]
    fn dock_position_change_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            set_position(cx, Position::Left);
            set_visibility(cx, Visibility::Autohide);
            toggle_animate(cx);
        });
        let raw = std::fs::read_to_string(dir.path().join("settings.toml")).unwrap();
        assert!(raw.contains("position = \"left\""), "{raw}");
        let saved = Settings::load(&dir.path().join("settings.toml"));
        assert_eq!(saved.dock.position, Position::Left);
        assert_eq!(saved.dock.visibility, Visibility::Autohide);
        assert!(!saved.dock.animate);
    }
}
