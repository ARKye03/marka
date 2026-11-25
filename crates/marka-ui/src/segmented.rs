use std::rc::Rc;

use gpui::{App, ElementId, IntoElement, SharedString, Window, div, prelude::*, px};

use crate::{theme::Theme, widgets::icon};

pub fn segmented<T: Copy + PartialEq + 'static>(
    t: &Theme,
    id: impl Into<ElementId>,
    items: Vec<(T, &'static str, SharedString)>,
    selected: Option<T>,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_select = Rc::new(on_select);
    div()
        .id(id.into())
        .flex()
        .gap(px(t.shape.padding))
        .p(px(t.shape.padding))
        .rounded(px(t.shape.radius))
        .border(px(t.shape.border_width))
        .border_color(t.palette.border)
        .bg(t.palette.surface)
        .text_color(t.palette.foreground)
        .children(
            items
                .into_iter()
                .enumerate()
                .map(|(i, (value, path, label))| {
                    let on_select = on_select.clone();
                    let is_selected = selected == Some(value);
                    let content = if is_selected {
                        t.palette.primary_foreground
                    } else {
                        t.palette.foreground
                    };
                    div()
                        .id(i)
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(t.shape.padding))
                        .py(px(t.shape.padding))
                        .rounded(px(t.shape.inner_radius()))
                        .cursor_pointer()
                        .map(|s| {
                            if is_selected {
                                s.bg(t.palette.primary)
                            } else {
                                s.hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
                            }
                        })
                        .on_click(move |_, window, cx| on_select(value, window, cx))
                        .text_color(content)
                        .child(icon(path, content))
                        .child(div().text_sm().truncate().child(label))
                }),
        )
}
