use gpui::{
    App, ClickEvent, Div, ElementId, FontFeatureTag, FontFeatures, Hsla, IntoElement, SharedString,
    Stateful, Svg, Window, div, prelude::*, px, svg,
};

use crate::theme::{self, Theme};

const TNUM: FontFeatureTag = FontFeatureTag::expect_valid(*b"tnum");

/// Equal-width digits, so changing numbers don't shift the layout.
pub fn tabular_figures() -> FontFeatures {
    FontFeatures::new([(TNUM, 1)])
}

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
    id: impl Into<ElementId>,
    icon_path: &'static str,
    active: bool,
    disabled: bool,
) -> Stateful<Div> {
    let fg = if active {
        t.palette.primary_foreground
    } else {
        t.palette.foreground
    };
    pill(t)
        .id(id.into())
        // Popover children position against this button.
        .relative()
        .justify_center()
        .when(active, |s| s.bg(t.palette.primary))
        .when(disabled, |s| s.opacity(0.5))
        .when(!disabled, |s| s.cursor_pointer())
        .when(!disabled && !active, |s| {
            s.hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
        })
        .child(icon(icon_path, fg))
}

pub fn icon_button(
    t: &Theme,
    id: impl Into<ElementId>,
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

const CHECKBOX: f32 = 18.;

pub fn checkbox_row(
    t: &Theme,
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    checked: bool,
    on_toggle: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    let p = t.palette;
    div()
        .id(id.into())
        .flex_none()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(t.shape.gap))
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
                .border_color(if checked { p.primary } else { p.border })
                .when(checked, |d| {
                    d.bg(p.primary).child(
                        icon("icons/check.svg", p.primary_foreground).size(px(CHECKBOX - 4.)),
                    )
                }),
        )
}
