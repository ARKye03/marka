use gpui::{
    App, AppContext as _, Context, Entity, Hsla, IntoElement, PathBuilder, Render, ScrollDelta,
    ScrollEvent, SharedString, Subscription, Window, canvas, div, point, prelude::*, px,
};
use marka_audio::{Origin, Target, display_fraction};
use marka_ui::{
    slider::{PX_PER_NOTCH, accumulate},
    theme::{self, ActiveTheme},
    widgets::{icon, pill},
};

use crate::format::{degraded, level_icon, tooltip};
use crate::store::{step, store, toggle_mute};

const SCROLL_STEP: f32 = 0.05;
const RING_WIDTH: f32 = 2.;
const RING_GAP: f32 = 2.;
const TOOLTIP_MAX_W: f32 = 240.;

#[derive(Debug, PartialEq)]
pub(crate) enum RingArc {
    None,
    Partial { end_deg: f32, large: bool },
    Full,
}

pub(crate) fn ring_arc(frac: f32) -> RingArc {
    if frac <= 0.0 {
        RingArc::None
    } else if frac >= 0.999 {
        RingArc::Full
    } else {
        RingArc::Partial {
            end_deg: frac * 360.0,
            large: frac > 0.5,
        }
    }
}

fn ring(frac: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let arc = ring_arc(frac);
            if arc == RingArc::None {
                return;
            }
            let c = bounds.center();
            let r = px(theme::ICON / 2. + RING_GAP);
            let at = |deg: f32| {
                let a = deg.to_radians();
                point(c.x + r * a.sin(), c.y - r * a.cos())
            };
            let radii = point(r, r);
            let mut b = PathBuilder::stroke(px(RING_WIDTH));
            b.move_to(at(0.));
            match arc {
                RingArc::Full => {
                    b.arc_to(radii, px(0.), false, true, at(180.));
                    b.arc_to(radii, px(0.), false, true, at(0.));
                }
                RingArc::Partial { end_deg, large } => {
                    b.arc_to(radii, px(0.), large, true, at(end_deg));
                }
                RingArc::None => return,
            }
            if let Ok(path) = b.build() {
                window.paint_path(path, color);
            }
        },
    )
    .absolute()
    .size_full()
}

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div()
            .max_w(px(TOOLTIP_MAX_W))
            .px(px(t.shape.padding))
            .py(px(t.shape.padding / 2.))
            .rounded(px(t.shape.inner_radius().max(4.)))
            .border(px(t.shape.border_width))
            .border_color(t.palette.border)
            .bg(t.palette.surface)
            .text_color(t.palette.foreground)
            .text_sm()
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(self.0.clone())
    }
}

pub struct VolumeButton {
    scroll_rem: f32,
    _sub: Subscription,
}

pub fn bar_button(cx: &mut App) -> Entity<VolumeButton> {
    cx.new(|cx| VolumeButton {
        scroll_rem: 0.,
        _sub: cx.observe(&store(cx), |_, _, cx| cx.notify()),
    })
}

impl VolumeButton {
    fn scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let notches = match event.delta {
            ScrollDelta::Lines(p) => p.y,
            ScrollDelta::Pixels(p) => f32::from(p.y) / PX_PER_NOTCH,
        };
        let (steps, rem) = accumulate(self.scroll_rem, notches);
        self.scroll_rem = rem;
        if steps != 0 {
            step(
                cx,
                Target::Speaker,
                SCROLL_STEP * steps as f32,
                Origin::Command,
            );
        }
    }
}

impl Render for VolumeButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let (snap, max) = {
            let s = store(cx).read(cx);
            (s.snapshot.clone(), s.max)
        };
        let off = degraded(&snap);
        let sink = snap.default_device(Target::Speaker).filter(|_| !off);
        let color = match sink {
            Some(d) if d.muted => t.palette.muted_foreground,
            _ => t.palette.primary,
        };
        let tip = SharedString::from(tooltip(&snap));

        let mut button = pill(&t)
            .id("volume")
            .relative()
            .justify_center()
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into())
            .child(icon(level_icon(&snap), t.palette.foreground));
        if off {
            button = button.opacity(0.5);
        } else {
            button = button
                .cursor_pointer()
                .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
                .on_click(
                    cx.listener(|_, _, _, cx| toggle_mute(cx, Target::Speaker, Origin::Command)),
                )
                .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| this.scroll(e, cx)));
            if let Some(d) = sink {
                button = button.child(ring(display_fraction(d.volume, max), color));
            }
        }
        button
    }
}

#[cfg(test)]
mod tests {
    use marka_audio::display_fraction;

    use super::*;

    #[test]
    fn ring_arc_shapes() {
        assert_eq!(ring_arc(0.0), RingArc::None);
        assert_eq!(ring_arc(1.0), RingArc::Full);
        assert_eq!(
            ring_arc(0.25),
            RingArc::Partial {
                end_deg: 90.0,
                large: false
            }
        );
        assert!(matches!(
            ring_arc(0.75),
            RingArc::Partial { large: true, .. }
        ));
        assert_eq!(ring_arc(display_fraction(1.4, 1.0)), RingArc::Full);
    }
}
