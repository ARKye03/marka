use gpui::{
    App, ClickEvent, ElementId, IntoElement, RenderOnce, SharedString, Window, div, prelude::*, px,
};

use crate::{theme::ActiveTheme, widgets::icon};

pub const HEIGHT: f32 = 56.;

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

pub fn tile(
    id: impl Into<ElementId>,
    icon: &'static str,
    name: SharedString,
    status: SharedString,
    active: bool,
) -> Tile {
    Tile {
        id: id.into(),
        icon,
        name,
        status,
        active,
        disabled: false,
        dimmed: false,
        on_toggle: None,
        on_extras: None,
    }
}

#[derive(IntoElement)]
pub struct Tile {
    id: ElementId,
    icon: &'static str,
    name: SharedString,
    status: SharedString,
    active: bool,
    disabled: bool,
    dimmed: bool,
    on_toggle: Option<Handler>,
    on_extras: Option<Handler>,
}

impl Tile {
    pub fn on_toggle(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Box::new(handler));
        self
    }

    pub fn on_extras(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_extras = Some(Box::new(handler));
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Looks disabled but keeps every handler, so a degraded tile stays reachable.
    pub fn dimmed(mut self, dimmed: bool) -> Self {
        self.dimmed = dimmed;
        self
    }
}

impl RenderOnce for Tile {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.theme();
        let enabled = !self.disabled;
        let content = if self.active {
            t.palette.primary_foreground
        } else {
            t.palette.foreground
        };
        let has_extras = self.on_extras.is_some();
        // The container border sits outside the children, so their corners are concentric.
        let inner = px((t.shape.radius - t.shape.border_width).max(0.));

        let mut main = div()
            .id("toggle")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(t.shape.gap))
            .px(px(12.))
            .when(has_extras, |d| d.rounded_l(inner))
            .when(!has_extras, |d| d.rounded(inner))
            .child(icon(self.icon, content))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(div().text_sm().truncate().child(self.name))
                    .child(div().text_xs().opacity(0.7).truncate().child(self.status)),
            );
        if enabled && let Some(handler) = self.on_toggle {
            main = main
                .cursor_pointer()
                .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
                .on_click(handler);
        }

        let extras = has_extras.then(|| {
            let mut part = div()
                .id("extras")
                .h_full()
                .flex()
                .items_center()
                .px(px(t.shape.gap))
                .rounded_r(inner)
                .border_l(px(t.shape.border_width))
                .border_color(t.palette.border)
                .child(icon("icons/chevron-right.svg", content));
            if enabled && let Some(handler) = self.on_extras {
                part = part
                    .cursor_pointer()
                    .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
                    .on_click(handler);
            }
            part
        });

        div()
            .id(self.id)
            .h(px(HEIGHT))
            .flex()
            .overflow_hidden()
            .rounded(px(t.shape.radius))
            .border(px(t.shape.border_width))
            .border_color(t.palette.border)
            .bg(if self.active {
                t.palette.primary
            } else {
                t.palette.surface
            })
            .text_color(content)
            .when(self.disabled || self.dimmed, |s| s.opacity(0.5))
            .child(main)
            .children(extras)
    }
}
