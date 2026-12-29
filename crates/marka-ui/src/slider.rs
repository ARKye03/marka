use std::{cell::Cell, rc::Rc};

use gpui::{
    Bounds, Context, DispatchPhase, EventEmitter, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Render, ScrollDelta, ScrollEvent, Window, canvas, div, prelude::*, px,
    relative,
};

use crate::theme::ActiveTheme;

const TRACK_H: f32 = 6.;
const THUMB: f32 = 16.;
const SCROLL_STEP: f32 = 0.05;
pub const PX_PER_NOTCH: f32 = 24.;

pub fn value_at(x: f32, width: f32) -> f32 {
    if width <= 0. {
        return 0.;
    }
    (x / width).clamp(0., 1.)
}

/// Snaps a 0..1 fraction to the nearest `step` of `min..max`, returned as a fraction again.
pub fn snap(v: f32, min: f32, max: f32, step: f32) -> f32 {
    let range = max - min;
    if range <= 0. || step <= 0. {
        return v.clamp(0., 1.);
    }
    let steps = (v.clamp(0., 1.) * range / step).round();
    (steps * step / range).clamp(0., 1.)
}

/// Adds a scroll `delta` (in notches) to `remainder`, returning whole steps and the new
/// remainder. A direction change drops the old remainder.
pub fn accumulate(remainder: f32, delta: f32) -> (i32, f32) {
    let base = if remainder * delta < 0. {
        0.
    } else {
        remainder
    };
    let total = base + delta;
    let steps = total.trunc();
    (steps as i32, total - steps)
}

/// Vertical scroll in wheel notches; a page counts as one.
fn notches(delta: ScrollDelta) -> f32 {
    match delta {
        ScrollDelta::Lines(p) | ScrollDelta::Pages(p) => p.y,
        ScrollDelta::Pixels(p) => f32::from(p.y) / PX_PER_NOTCH,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SliderEvent {
    Changed(f32),
    Released(f32),
}

pub struct Slider {
    value: f32,
    dragging: bool,
    scroll_rem: f32,
    track: Rc<Cell<Bounds<Pixels>>>,
}

impl EventEmitter<SliderEvent> for Slider {}

impl Slider {
    pub fn new(value: f32, _cx: &mut Context<Self>) -> Self {
        Self {
            value: value.clamp(0., 1.),
            dragging: false,
            scroll_rem: 0.,
            track: Rc::default(),
        }
    }

    pub fn set_value(&mut self, v: f32, cx: &mut Context<Self>) {
        if self.dragging {
            return;
        }
        let v = v.clamp(0., 1.);
        if v != self.value {
            self.value = v;
            cx.notify();
        }
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    fn drag_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        // The last frame's move listener outlives a cancelled drag until the next draw.
        if !self.dragging {
            return;
        }
        let track = self.track.get();
        let v = value_at(f32::from(x - track.left()), f32::from(track.size.width));
        if v != self.value {
            self.value = v;
            cx.emit(SliderEvent::Changed(v));
            cx.notify();
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if self.dragging {
            self.dragging = false;
            cx.emit(SliderEvent::Released(self.value));
            cx.notify();
        }
    }

    /// Ends a drag without `Released`. Needed before the slider is hidden, as it would then miss
    /// the button going up.
    pub fn cancel_drag(&mut self, cx: &mut Context<Self>) {
        if self.dragging {
            self.dragging = false;
            cx.notify();
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        if self.dragging {
            return;
        }
        let (steps, rem) = accumulate(self.scroll_rem, notches(event.delta));
        self.scroll_rem = rem;
        if steps == 0 {
            return;
        }
        let v = (self.value + SCROLL_STEP * steps as f32).clamp(0., 1.);
        self.value = v;
        cx.emit(SliderEvent::Changed(v));
        cx.emit(SliderEvent::Released(v));
        cx.notify();
    }
}

impl Render for Slider {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (track_bg, fill, thumb) = (t.palette.surface, t.palette.primary, t.palette.foreground);
        let value = self.value;
        let dragging = self.dragging;
        let track = self.track.clone();
        let weak = cx.entity().downgrade();

        // Element-level move listeners only fire while hovered, so the drag is tracked
        // with a window-level listener registered during paint instead.
        let tracker = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                track.set(bounds);
                if !dragging {
                    return;
                }
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && e.dragging() {
                        weak.update(cx, |this, cx| this.drag_to(e.position.x, cx))
                            .ok();
                    }
                });
            },
        )
        .absolute()
        .size_full();

        div()
            .id("slider")
            .w_full()
            .h(px(THUMB))
            .px(px(THUMB / 2.))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    this.dragging = true;
                    this.drag_to(e.position.x, cx);
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.release(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.release(cx)),
            )
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| this.scroll(e, cx)))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(TRACK_H))
                    .rounded_full()
                    .bg(track_bg)
                    .child(div().h_full().w(relative(value)).rounded_full().bg(fill))
                    .child(
                        div()
                            .absolute()
                            .top(px((TRACK_H - THUMB) / 2.))
                            .left(relative(value))
                            .ml(px(-THUMB / 2.))
                            .size(px(THUMB))
                            .rounded_full()
                            .bg(thumb),
                    )
                    .child(tracker),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::point;

    use super::*;

    #[test]
    fn value_math() {
        assert_eq!(value_at(-5., 200.), 0.);
        assert_eq!(value_at(50., 200.), 0.25);
        assert_eq!(value_at(999., 200.), 1.);
        assert_eq!(snap(0.37, 2500., 6500., 100.), (4000. - 2500.) / 4000.);
    }

    fn feed(deltas: &[f32]) -> (i32, f32) {
        deltas.iter().fold((0, 0.), |(total, rem), &d| {
            let (steps, rem) = accumulate(rem, d);
            (total + steps, rem)
        })
    }

    #[test]
    fn small_pixel_deltas_sum_to_few_steps() {
        let px = 3. / PX_PER_NOTCH;
        assert_eq!(feed(&[px; 30]).0, 3);
        assert_eq!(feed(&[-px; 30]).0, -3);
    }

    #[test]
    fn sign_reversal_resets_remainder() {
        let (steps, rem) = accumulate(0.75, -0.5);
        assert_eq!((steps, rem), (0, -0.5));
        assert_eq!(accumulate(-0.75, -0.5), (-1, -0.25));
    }

    #[test]
    fn fractional_lines_accumulate() {
        assert_eq!(feed(&[0.25; 3]), (0, 0.75));
        assert_eq!(feed(&[0.25; 4]), (1, 0.));
    }

    #[test]
    fn page_scroll_is_one_step_per_page() {
        let steps = |pages| accumulate(0., notches(ScrollDelta::Pages(point(0., pages)))).0;
        assert_eq!(steps(1.), 1);
        assert_eq!(steps(-2.), -2);
    }

    #[test]
    fn whole_notch_is_one_step() {
        assert_eq!(accumulate(0., 1.), (1, 0.));
        assert_eq!(accumulate(0., -1.), (-1, 0.));
    }
}
