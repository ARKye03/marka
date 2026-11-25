use gpui::{
    App, ClickEvent, Div, ElementId, Hsla, IntoElement, SharedString, Svg, Window, div, prelude::*,
    px, svg,
};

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

pub fn big_icon_button(
    id: impl Into<ElementId>,
    icon_path: &'static str,
    label: SharedString,
    highlighted: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id.into())
        .flex()
        .flex_col()
        .items_center()
        .gap(px(theme::PILL_PAD))
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .size(px(96.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(theme::PILL_RADIUS))
                .border_1()
                .map(|s| {
                    if highlighted {
                        s.border_color(theme::accent())
                            .bg(theme::accent().opacity(0.25))
                    } else {
                        s.border_color(theme::border())
                            .bg(theme::pill_bg())
                            .hover(|s| s.bg(theme::fg().opacity(0.12)))
                    }
                })
                .child(icon(icon_path, theme::fg()).size(px(64.))),
        )
        .child(div().text_sm().text_color(theme::fg()).child(label))
}
