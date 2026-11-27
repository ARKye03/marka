pub(crate) mod appearance;
pub(crate) mod display;
pub(crate) mod dock;
pub(crate) mod notifications;
pub(crate) mod sound;

use gpui::{AnyElement, App, Entity, IntoElement, div, prelude::*};
use marka_ui::slider::Slider;
use marka_ui::theme::{Theme, ThemeDef};

use crate::nav::Section;

pub(crate) fn render(
    section: Section,
    themes: &[ThemeDef],
    night: &Entity<Slider>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    match section {
        Section::Appearance => appearance::render(themes, t).into_any_element(),
        Section::Dock => dock::render(t, cx).into_any_element(),
        Section::Display => display::render(t, night, cx).into_any_element(),
        Section::Sound => sound::render(t, cx).into_any_element(),
        Section::Notifications => notifications::render(t, cx).into_any_element(),
        _ => div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(t.palette.muted_foreground)
            .child("Coming soon")
            .into_any_element(),
    }
}

pub(crate) fn label(t: &Theme, text: &'static str) -> impl IntoElement {
    div()
        .flex_none()
        .text_xs()
        .text_color(t.palette.muted_foreground)
        .child(text)
}

#[cfg(test)]
pub(crate) mod test_util {
    use gpui::App;
    use marka_settings::Mode;
    use marka_ui::{settings_store, theme};

    pub(crate) fn init(cx: &mut App, dir: &std::path::Path) {
        settings_store::init(cx, dir.join("settings.toml"), dir.join("dock.json"));
        theme::apply(cx, theme::builtin(), Mode::Dark);
    }
}
