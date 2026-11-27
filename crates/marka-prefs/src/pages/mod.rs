pub(crate) mod appearance;

use gpui::{AnyElement, IntoElement, div, prelude::*};
use marka_ui::theme::{Theme, ThemeDef};

use crate::nav::Section;

pub(crate) fn render(section: Section, themes: &[ThemeDef], t: &Theme) -> AnyElement {
    match section {
        Section::Appearance => appearance::render(themes, t).into_any_element(),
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
