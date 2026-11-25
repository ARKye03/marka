use gpui::{
    App, ClickEvent, ElementId, IntoElement, RenderOnce, SharedString, Window, div, prelude::*, px,
};

use crate::{theme, widgets::icon};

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
}

impl RenderOnce for Tile {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let enabled = !self.disabled;
        let has_extras = self.on_extras.is_some();

        let mut main = div()
            .id("toggle")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(theme::GAP))
            .px(px(12.))
            .child(icon(self.icon, theme::fg()))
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
                .hover(|s| s.bg(theme::fg().opacity(0.12)))
                .on_click(handler);
        }

        let extras = has_extras.then(|| {
            let mut part = div()
                .id("extras")
                .h_full()
                .flex()
                .items_center()
                .px(px(theme::GAP))
                .border_l_1()
                .border_color(theme::border())
                .child(icon("icons/chevron-right.svg", theme::fg()));
            if enabled && let Some(handler) = self.on_extras {
                part = part
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::fg().opacity(0.12)))
                    .on_click(handler);
            }
            part
        });

        div()
            .id(self.id)
            .h(px(HEIGHT))
            .flex()
            .overflow_hidden()
            .rounded(px(theme::PILL_RADIUS))
            .border_1()
            .border_color(theme::border())
            .bg(if self.active {
                theme::accent()
            } else {
                theme::pill_bg()
            })
            .text_color(theme::fg())
            .when(self.disabled, |s| s.opacity(0.5))
            .child(main)
            .children(extras)
    }
}
