use std::time::Duration;

use gpui::{
    Animation, AnimationExt, App, Context, Entity, ExternalPaths, IntoElement, MouseButton, Render,
    ScrollDelta, Window, div, ease_out_quint, prelude::*, px, size,
};
use marka_compositor::{Action, WORKSPACE_COUNT};
use marka_ui::{
    theme::{ActiveTheme, Shape, UNDERLINE_H, WORKSPACE_ICONS, WS_ITEM_GAP, WS_ITEM_W},
    widgets::icon,
};

use crate::store::CompositorStore;

/// How far the underline reaches past its item on each side.
const UNDERLINE_OVERHANG: f32 = 5.0;

pub fn underline_x(index: usize) -> f32 {
    index as f32 * (WS_ITEM_W + WS_ITEM_GAP) - UNDERLINE_OVERHANG
}

/// Horizontal padding for the workspaces pill that keeps the underline's ends
/// inside the rounded corners, so large radii don't clip it.
pub fn workspace_pad_x(s: &Shape) -> f32 {
    let r = s.radius;
    // Underline's bottom edge, measured up from the pill's outer bottom edge.
    let d = s.border_width + (s.padding - UNDERLINE_H).max(0.);
    let corner = if d >= r {
        0.
    } else {
        r - (r * r - (r - d) * (r - d)).sqrt()
    };
    s.padding
        .max(UNDERLINE_OVERHANG + corner - s.border_width)
        .ceil()
}

/// Workspace index under `x`, measured from the row's left edge; gaps map to `None`.
pub fn index_at(x: f32) -> Option<usize> {
    if x < 0.0 {
        return None;
    }
    let stride = WS_ITEM_W + WS_ITEM_GAP;
    let i = (x / stride) as usize;
    (i < WORKSPACE_COUNT && x - i as f32 * stride < WS_ITEM_W).then_some(i)
}

const UNDERLINE_W: f32 = WS_ITEM_W + 2. * UNDERLINE_OVERHANG;

/// `Some(true)` = wheel up. GPUI reports wheel-up as positive y on Wayland and X11.
fn scroll_up(delta: &ScrollDelta) -> Option<bool> {
    let y = delta.pixel_delta(px(1.), size(px(1.), px(1.))).y;
    if y > px(0.) {
        Some(true)
    } else if y < px(0.) {
        Some(false)
    } else {
        None
    }
}

fn send(store: &Entity<CompositorStore>, a: Action, cx: &mut App) {
    store.update(cx, |s, cx| s.dispatch(a, cx));
}

pub struct Workspaces {
    store: Entity<CompositorStore>,
    focused: Option<usize>,
    from_x: f32,
    to_x: f32,
    generation: usize,
    /// Workspace already asked to focus during the current file drag; cleared when focus changes.
    drag_sent: Option<usize>,
}

impl Workspaces {
    pub fn new(store: Entity<CompositorStore>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |this, store, cx| {
            this.retarget(store.read(cx).state.focused_index());
            this.drag_sent = None;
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
            drag_sent: None,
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
        let palette = cx.theme().palette;
        let state = &self.store.read(cx).state;
        let focused_ws = state.focused_ws;
        let occupied = state.occupied;

        let items = (0..WORKSPACE_COUNT).map(|i| {
            let n = i as i32 + 1;
            let color = if self.focused == Some(i) {
                palette.primary
            } else if occupied[i] {
                palette.occupied
            } else {
                palette.vacant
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
                        send(&left, Action::FocusWorkspace(n), cx);
                    }
                })
                .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                    send(
                        &middle,
                        Action::MoveFocused {
                            slot: n,
                            follow: false,
                        },
                        cx,
                    )
                })
                .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                    send(
                        &right,
                        Action::MoveFocused {
                            slot: n,
                            follow: true,
                        },
                        cx,
                    )
                })
        });

        let store = self.store.clone();
        let drag_store = self.store.clone();
        let row = div()
            .flex()
            .gap(px(WS_ITEM_GAP))
            .children(items)
            // Like Morghulis: hovering a dragged file over a workspace switches to it, so the
            // file can be dropped into a window there.
            .on_drag_move::<ExternalPaths>(cx.listener(
                move |this, ev: &gpui::DragMoveEvent<ExternalPaths>, _, cx| {
                    let pos = ev.event.position;
                    let idx = ev
                        .bounds
                        .contains(&pos)
                        .then(|| index_at(f32::from(pos.x - ev.bounds.origin.x)))
                        .flatten();
                    let Some(i) = idx else {
                        return;
                    };
                    if this.focused == Some(i) || this.drag_sent == Some(i) {
                        return;
                    }
                    this.drag_sent = Some(i);
                    send(&drag_store, Action::FocusWorkspace(i as i32 + 1), cx);
                },
            ))
            .on_scroll(move |ev, _, cx| {
                if let Some(up) = scroll_up(&ev.delta) {
                    send(&store, Action::FocusRelative { up }, cx);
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
                .bg(palette.primary)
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
    fn pad_clears_rounded_corners() {
        let s = |radius| Shape {
            radius,
            padding: 5.,
            gap: 10.,
            border_width: 1.,
        };
        assert_eq!(workspace_pad_x(&s(0.)), 5.);
        assert_eq!(workspace_pad_x(&s(3.)), 5.);
        // r=16, underline 3px above the outer edge: corner inset ~6.7px.
        assert_eq!(workspace_pad_x(&s(16.)), 11.);
    }

    #[test]
    fn underline_positions() {
        assert_eq!(underline_x(0), -5.0);
        assert_eq!(underline_x(3), 3.0 * 37.0 - 5.0);
    }

    #[test]
    fn index_at_maps_items_and_gaps() {
        assert_eq!(index_at(-1.0), None);
        assert_eq!(index_at(0.0), Some(0));
        assert_eq!(index_at(31.9), Some(0));
        assert_eq!(index_at(33.0), None); // gap
        assert_eq!(index_at(37.0), Some(1));
        assert_eq!(index_at(8.0 * 37.0 + 10.0), Some(8));
        assert_eq!(index_at(9.0 * 37.0), None);
    }
}
