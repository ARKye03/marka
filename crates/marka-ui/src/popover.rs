use gpui::{
    Anchor, AnyElement, App, ClickEvent, ElementId, IntoElement, SharedString, Window, anchored,
    deferred, div, prelude::*, px,
};

use crate::theme::Theme;

pub fn popover(
    t: &Theme,
    id: impl Into<ElementId>,
    children: Vec<AnyElement>,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    // A zero-size box at the parent's bottom-right: `anchored` with no position uses its own
    // layout origin, so the card's top-right corner lands exactly there. That box is also the
    // containing block, so the card is measured with 0 available width; nowrap keeps it at
    // content width instead of min-content.
    div().absolute().top_full().right_0().child(deferred(
        anchored()
            .anchor(Anchor::TopRight)
            .snap_to_window_with_margin(px(t.shape.gap))
            .child(
                div()
                    .id(id.into())
                    .occlude()
                    .whitespace_nowrap()
                    .flex()
                    .flex_col()
                    .gap(px(t.shape.gap))
                    .p(px(t.shape.padding))
                    .rounded(px(t.shape.radius))
                    .border(px(t.shape.border_width))
                    .border_color(t.palette.border)
                    .bg(t.palette.surface)
                    .on_mouse_down_out(move |_, window, cx| on_dismiss(window, cx))
                    .children(children),
            ),
    ))
}

pub fn menu_item(
    t: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id.into())
        .px(px(t.shape.padding))
        .py(px(t.shape.gap))
        .rounded(px(t.shape.radius))
        .text_sm()
        .cursor_pointer()
        .map(|s| {
            if active {
                s.bg(t.palette.primary)
                    .text_color(t.palette.primary_foreground)
            } else {
                s.text_color(t.palette.foreground)
                    .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
            }
        })
        .on_click(on_click)
        .child(label.into())
}

pub fn menu_label(t: &Theme, text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .px(px(t.shape.padding))
        .py(px(t.shape.gap))
        .text_sm()
        .text_color(t.palette.muted_foreground)
        .child(text.into())
}
