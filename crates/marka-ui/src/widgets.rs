use gpui::{
    App, ClickEvent, Div, ElementId, Hsla, IntoElement, SharedString, Stateful, Svg, Window, div,
    prelude::*, px, svg,
};

use crate::theme::{self, Theme};

pub fn pill(t: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .rounded(px(t.shape.radius))
        .border(px(t.shape.border_width))
        .border_color(t.palette.border)
        .bg(t.palette.surface)
        .p(px(t.shape.padding))
}

pub fn icon(path: &'static str, color: Hsla) -> Svg {
    svg()
        .path(path)
        .size(px(theme::ICON))
        .flex_none()
        .text_color(color)
}

pub fn stub_button(t: &Theme, id: &'static str, icon_path: &'static str) -> impl IntoElement {
    pill(t)
        .id(id)
        .justify_center()
        .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
        .child(icon(icon_path, t.palette.foreground))
}

pub fn icon_button_state(
    t: &Theme,
    id: &'static str,
    icon_path: &'static str,
    active: bool,
    disabled: bool,
) -> Stateful<Div> {
    let (bg, fg) = if active {
        (t.palette.primary, t.palette.primary_foreground)
    } else {
        (t.palette.surface, t.palette.foreground)
    };
    pill(t)
        .id(id)
        // Popover children position against this button.
        .relative()
        .justify_center()
        .bg(bg)
        .map(|s| {
            if disabled {
                s.opacity(0.5)
            } else if active {
                s.cursor_pointer()
            } else {
                s.cursor_pointer()
                    .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
            }
        })
        .child(icon(icon_path, fg))
}

pub fn icon_button(
    t: &Theme,
    id: &'static str,
    icon_path: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    icon_button_state(t, id, icon_path, false, false).on_click(on_click)
}

pub fn big_icon_button(
    t: &Theme,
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
        .gap(px(t.shape.padding))
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .size(px(96.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t.shape.radius))
                .border(px(t.shape.border_width))
                .map(|s| {
                    if highlighted {
                        s.border_color(t.palette.primary)
                            .bg(t.palette.primary.opacity(0.25))
                    } else {
                        s.border_color(t.palette.border)
                            .bg(t.palette.surface)
                            .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
                    }
                })
                .child(icon(icon_path, t.palette.foreground).size(px(64.))),
        )
        .child(
            div()
                .text_sm()
                .text_color(t.palette.foreground)
                .child(label),
        )
}
