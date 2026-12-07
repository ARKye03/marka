use gpui::{App, IntoElement, div, prelude::*, px};
use marka_i18n::{Msg, tr};
use marka_ui::settings_store;
use marka_ui::theme::Theme;

use marka_ui::widgets::checkbox_row;

pub(crate) fn toggle_boost(cx: &mut App) {
    settings_store::update(cx, |s| s.audio_boost = !s.audio_boost);
}

pub(crate) fn render(t: &Theme, cx: &App) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(t.shape.gap))
        .child(checkbox_row(
            t,
            "audio-boost",
            tr(Msg::PrefsSoundBoost),
            settings_store::settings(cx).audio_boost,
            toggle_boost,
        ))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_settings::Settings;

    use super::*;
    use crate::pages::test_util::init;

    #[gpui::test]
    fn toggle_boost_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            let before = settings_store::settings(cx).audio_boost;
            toggle_boost(cx);
            assert_eq!(settings_store::settings(cx).audio_boost, !before);
        });
        let saved = Settings::load(&dir.path().join("settings.toml"));
        assert_ne!(saved.audio_boost, Settings::default().audio_boost);
    }
}
