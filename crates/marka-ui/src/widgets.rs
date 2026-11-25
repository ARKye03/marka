use gpui::{App, ClickEvent, Div, Hsla, IntoElement, Svg, Window, div, prelude::*, px, svg};

use crate::theme;

pub fn pill() -> Div {
    div()
        .flex()
        .items_center()
        .rounded(px(theme::PILL_RADIUS))
        .border_1()
        .border_color(theme::border())
        .bg(theme::pill_bg())
        .p(px(theme::PILL_PAD))
}

pub fn icon(path: &'static str, color: Hsla) -> Svg {
    svg()
        .path(path)
        .size(px(theme::ICON))
        .flex_none()
        .text_color(color)
}

pub fn stub_button(id: &'static str, icon_path: &'static str) -> impl IntoElement {
    pill()
        .id(id)
        .justify_center()
        .hover(|s| s.bg(theme::fg().opacity(0.12)))
        .child(icon(icon_path, theme::fg()))
}

pub fn icon_button(
    id: &'static str,
    icon_path: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    pill()
        .id(id)
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(theme::fg().opacity(0.12)))
        .on_click(on_click)
        .child(icon(icon_path, theme::fg()))
}
