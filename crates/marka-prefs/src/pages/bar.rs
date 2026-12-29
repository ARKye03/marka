use gpui::{App, IntoElement, div, prelude::*, px};
use marka_i18n::{Msg, tr};
use marka_ui::settings_store;
use marka_ui::theme::Theme;
use marka_ui::widgets::checkbox_row;

pub(crate) fn toggle_corners(cx: &mut App) {
    settings_store::update(cx, |s| s.bar.corners = !s.bar.corners);
}

pub(crate) fn toggle_visualizer(cx: &mut App) {
    settings_store::update(cx, |s| s.bar.visualizer = !s.bar.visualizer);
}

pub(crate) fn render(t: &Theme, cx: &App) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(t.shape.gap))
        .child(checkbox_row(
            t,
            "bar-corners",
            tr(Msg::PrefsBarCorners),
            settings_store::settings(cx).bar.corners,
            toggle_corners,
        ))
        .child(checkbox_row(
            t,
            "bar-visualizer",
            tr(Msg::PrefsBarVisualizer),
            settings_store::settings(cx).bar.visualizer,
            toggle_visualizer,
        ))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_settings::Settings;

    use super::*;
    use crate::pages::test_util::init;

    #[gpui::test]
    fn toggle_corners_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            toggle_corners(cx);
        });
        let path = dir.path().join("settings.toml");
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("corners = false"), "{raw}");
        assert!(!Settings::load(&path).bar.corners);
    }

    #[gpui::test]
    fn toggle_visualizer_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            toggle_visualizer(cx);
        });
        let path = dir.path().join("settings.toml");
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("visualizer = false"), "{raw}");
        assert!(!Settings::load(&path).bar.visualizer);
    }
}
