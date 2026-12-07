use gpui::{App, IntoElement, div, prelude::*, px};
use marka_i18n::{Msg, tr};
use marka_ui::settings_store;
use marka_ui::theme::Theme;

use marka_ui::widgets::checkbox_row;

pub(crate) fn toggle_dnd(cx: &mut App) {
    settings_store::update(cx, |s| s.dnd = !s.dnd);
}

pub(crate) fn render(t: &Theme, cx: &App) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(t.shape.gap))
        .child(checkbox_row(
            t,
            "dnd",
            tr(Msg::PrefsNotificationsDnd),
            settings_store::settings(cx).dnd,
            toggle_dnd,
        ))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_settings::Settings;

    use super::*;
    use crate::pages::test_util::init;

    #[gpui::test]
    fn toggle_dnd_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            toggle_dnd(cx);
            assert!(settings_store::settings(cx).dnd);
        });
        assert!(Settings::load(&dir.path().join("settings.toml")).dnd);
    }
}
