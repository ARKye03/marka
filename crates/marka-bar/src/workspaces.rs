use std::time::Duration;

use gpui::{
    Animation, AnimationExt, App, Context, Entity, IntoElement, MouseButton, Render, ScrollDelta,
    Window, div, ease_out_quint, prelude::*, px,
};
use marka_hyprland::{WORKSPACE_COUNT, dsp};
use marka_ui::{
    theme::{self, UNDERLINE_H, WORKSPACE_ICONS, WS_ITEM_GAP, WS_ITEM_W},
    widgets::icon,
};

use crate::store::HyprStore;

pub fn underline_x(index: usize) -> f32 {
    index as f32 * (WS_ITEM_W + WS_ITEM_GAP) - 5.0
}

const UNDERLINE_W: f32 = WS_ITEM_W + 10.0;

/// `Some(true)` = wheel up. GPUI reports wheel-up as positive y on Wayland and X11.
fn scroll_up(delta: &ScrollDelta) -> Option<bool> {
    let y = delta.pixel_delta(px(1.)).y;
    if y > px(0.) {
        Some(true)
    } else if y < px(0.) {
        Some(false)
    } else {
        None
    }
}

fn send(store: &Entity<HyprStore>, lua: String, cx: &mut App) {
    store.update(cx, |s, cx| s.dispatch(lua, cx));
}

pub struct Workspaces {
    store: Entity<HyprStore>,
    focused: Option<usize>,
    from_x: f32,
    to_x: f32,
    generation: usize,
}

impl Workspaces {
    pub fn new(store: Entity<HyprStore>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |this, store, cx| {
            this.retarget(store.read(cx).state.focused_index());
            cx.notify();
        })
        .detach();
        let focused = store.read(cx).state.focused_index();
        let x = focused.map_or(0.0, underline_x);
        Self {
            store,
            focused,
            from_x: x,
            to_x: x,
            generation: 0,
        }
    }

    fn retarget(&mut self, idx: Option<usize>) {
        if idx == self.focused {
            return;
        }
        match (self.focused, idx) {
            (Some(_), Some(i)) => {
                self.from_x = self.to_x;
                self.to_x = underline_x(i);
                self.generation += 1;
            }
            (None, Some(i)) => {
                self.from_x = underline_x(i);
                self.to_x = self.from_x;
            }
            (_, None) => {}
        }
        self.focused = idx;
    }
}

impl Render for Workspaces {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &self.store.read(cx).state;
        let focused_ws = state.focused_ws;
        let occupied = state.occupied;

        let items = (0..WORKSPACE_COUNT).map(|i| {
            let n = i as i32 + 1;
            let color = if self.focused == Some(i) {
                theme::accent()
            } else if occupied[i] {
                theme::occupied()
            } else {
                theme::empty()
            };
            let (left, middle, right) =
                (self.store.clone(), self.store.clone(), self.store.clone());
            div()
                .w(px(WS_ITEM_W))
                .flex()
                .justify_center()
                .child(icon(WORKSPACE_ICONS[i], color))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    if n != focused_ws {
                        send(&left, dsp::focus_workspace(n), cx);
                    }
                })
                .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                    send(&middle, dsp::move_window(n, false), cx)
                })
                .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                    send(&right, dsp::move_window(n, true), cx)
                })
        });

        let store = self.store.clone();
        let row = div()
            .flex()
            .gap(px(WS_ITEM_GAP))
            .children(items)
            .on_scroll(move |ev, _, cx| {
                if let Some(up) = scroll_up(&ev.delta) {
                    send(&store, dsp::focus_relative(up), cx);
                }
            });

        let (from, to) = (self.from_x, self.to_x);
        let underline = self.focused.map(|_| {
            div()
                .absolute()
                .top_full()
                .w(px(UNDERLINE_W))
                .h(px(UNDERLINE_H))
                .rounded_full()
                .bg(theme::accent())
                .with_animation(
                    ("underline", self.generation),
                    Animation::new(Duration::from_millis(200)).with_easing(ease_out_quint()),
                    move |el, t| el.left(px(from + (to - from) * t)),
                )
        });

        div().relative().child(row).children(underline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn underline_positions() {
        assert_eq!(underline_x(0), -5.0);
        assert_eq!(underline_x(3), 3.0 * 37.0 - 5.0);
    }
}
