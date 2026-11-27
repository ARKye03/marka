pub(crate) mod appearance;
pub(crate) mod dock;
pub(crate) mod notifications;
pub(crate) mod sound;

use gpui::{AnyElement, App, IntoElement, SharedString, div, prelude::*, px};
use marka_ui::theme::{Theme, ThemeDef};
use marka_ui::widgets::icon;

use crate::nav::Section;

const CHECKBOX: f32 = 18.;

pub(crate) fn render(section: Section, themes: &[ThemeDef], t: &Theme, cx: &App) -> AnyElement {
    match section {
        Section::Appearance => appearance::render(themes, t).into_any_element(),
        Section::Dock => dock::render(t, cx).into_any_element(),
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

pub(crate) fn toggle_row(
    t: &Theme,
    id: &'static str,
    text: impl Into<SharedString>,
    on: bool,
    on_toggle: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    let p = t.palette;
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_between()
        .px(px(t.shape.padding))
        .py(px(t.shape.gap))
        .rounded(px(t.shape.radius))
        .cursor_pointer()
        .hover(|s| s.bg(p.foreground.opacity(0.12)))
        .on_click(move |_, _, cx| on_toggle(cx))
        .child(div().text_sm().child(text.into()))
        .child(
            div()
                .size(px(CHECKBOX))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t.shape.inner_radius().max(3.)))
                .border(px(t.shape.border_width))
                .border_color(if on { p.primary } else { p.border })
                .when(on, |d| {
                    d.bg(p.primary).child(
                        icon("icons/check.svg", p.primary_foreground).size(px(CHECKBOX - 4.)),
                    )
                }),
        )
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
