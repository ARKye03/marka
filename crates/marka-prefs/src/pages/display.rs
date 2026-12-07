use gpui::{App, Entity, IntoElement, div, prelude::*, px};
use marka_i18n::{Msg, tr};
use marka_ui::settings_store;
use marka_ui::slider::Slider;
use marka_ui::theme::Theme;
use marka_ui::widgets::checkbox_row;

use super::label;

pub(crate) fn toggle_night(cx: &mut App) {
    settings_store::update(cx, |s| s.night_light = !s.night_light);
}

pub(crate) fn render(t: &Theme, night: &Entity<Slider>, cx: &App) -> impl IntoElement {
    let s = settings_store::settings(cx);
    let disabled =
        marka_quickmenu::night_disabled(s.night_light, marka_quickmenu::gamma_status(cx));
    div()
        .flex()
        .flex_col()
        .gap(px(t.shape.gap))
        .child(div().when(disabled, |d| d.opacity(0.5)).child(checkbox_row(
            t,
            "night-light",
            tr(Msg::PrefsDisplayNightLight),
            s.night_light,
            move |cx| {
                if !disabled {
                    toggle_night(cx);
                }
            },
        )))
        .child(label(t, tr(Msg::QuickmenuColorTemperature)))
        .child(div().text_sm().child(format!("{}K", s.night_temp)))
        .child(night.clone())
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_settings::Settings;

    use super::*;
    use crate::pages::test_util::init;

    #[gpui::test]
    fn toggle_night_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            toggle_night(cx);
            assert!(settings_store::settings(cx).night_light);
        });
        assert!(Settings::load(&dir.path().join("settings.toml")).night_light);
    }
}
