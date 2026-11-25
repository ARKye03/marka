use std::rc::Rc;

use gpui::{App, ElementId, IntoElement, SharedString, Window, div, prelude::*, px};

use crate::{theme, widgets::icon};

pub fn segmented<T: Copy + PartialEq + 'static>(
    id: impl Into<ElementId>,
    items: Vec<(T, &'static str, SharedString)>,
    selected: Option<T>,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_select = Rc::new(on_select);
    div()
        .id(id.into())
        .flex()
        .gap(px(theme::PILL_PAD))
        .p(px(theme::PILL_PAD))
        .rounded(px(theme::PILL_RADIUS))
        .border_1()
        .border_color(theme::border())
        .bg(theme::pill_bg())
        .text_color(theme::fg())
        .children(
            items
                .into_iter()
                .enumerate()
                .map(|(i, (value, path, label))| {
                    let on_select = on_select.clone();
                    let is_selected = selected == Some(value);
                    div()
                        .id(i)
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(theme::PILL_PAD))
                        .py(px(theme::PILL_PAD))
                        .rounded(px(theme::PILL_RADIUS - theme::PILL_PAD))
                        .cursor_pointer()
                        .map(|s| {
                            if is_selected {
                                s.bg(theme::accent())
                            } else {
                                s.hover(|s| s.bg(theme::fg().opacity(0.12)))
                            }
                        })
                        .on_click(move |_, window, cx| on_select(value, window, cx))
                        .child(icon(path, theme::fg()))
                        .child(div().text_sm().truncate().child(label))
                }),
        )
}
