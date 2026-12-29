//! The wave behind the pill's text, moved by the sound of the default output.

use std::f32::consts::PI;
use std::iter;
use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, Empty, Entity, Hsla, IntoElement, PathBuilder, Pixels, Point, Render,
    Task, Window, canvas, ease_in_out, point, prelude::*, px,
};
use marka_mpris::Status;
use marka_ui::settings_store::{self, SettingsStore};
use marka_ui::theme::{ActiveTheme, Theme};
use marka_volume::Levels;

use crate::store::MediaStore;

const BANDS: NonZeroUsize = NonZeroUsize::new(12).unwrap();
const SETTLE: Duration = Duration::from_millis(300);
/// Thickness of the line that stays when there is no sound.
const REST: f32 = 1.;
/// Smaller changes are not worth a frame: they move the wave by a fraction of a pixel.
const STEP: f32 = 0.005;

pub(crate) struct Wave {
    store: Entity<MediaStore>,
    open: fn(&App, NonZeroUsize) -> Levels,
    enabled: bool,
    /// Whether the pill is drawn.
    shown: bool,
    covered: bool,
    levels: Vec<f32>,
    /// What the wave sinks from after it stopped, and since when.
    settling: Option<(Vec<f32>, Instant)>,
    /// Owns the `Levels`, so dropping it stops the capture.
    capture: Option<Task<()>>,
}

impl Wave {
    pub fn new(
        store: Entity<MediaStore>,
        open: fn(&App, NonZeroUsize) -> Levels,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&store, |this, _, cx| this.sync(cx)).detach();
        cx.observe_global::<SettingsStore>(Self::sync).detach();
        cx.observe_global::<Theme>(Self::sync).detach();
        Self {
            enabled: enabled(cx),
            store,
            open,
            shown: false,
            covered: false,
            levels: vec![0.; BANDS.get()],
            settling: None,
            capture: None,
        }
    }

    #[cfg(test)]
    pub fn shown(&self) -> bool {
        self.shown
    }

    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown != shown {
            self.shown = shown;
            self.sync(cx);
        }
    }

    pub fn set_covered(&mut self, covered: bool, cx: &mut Context<Self>) {
        if self.covered != covered {
            self.covered = covered;
            self.sync(cx);
        }
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let enabled = enabled(cx);
        if self.enabled != enabled {
            self.enabled = enabled;
            cx.notify();
        }
        let run = running(enabled, playing(&self.store, cx), self.shown, self.covered);
        if run && self.capture.is_none() {
            self.capture = Some(self.listen(cx));
        } else if !run && self.capture.take().is_some() {
            self.settle(cx);
        }
    }

    fn listen(&self, cx: &mut Context<Self>) -> Task<()> {
        let levels = (self.open)(cx, BANDS);
        cx.spawn(async move |this, cx| {
            while let Ok(frame) = levels.rx.recv().await {
                if this.update(cx, |this, cx| this.push(frame, cx)).is_err() {
                    return;
                }
            }
            // The audio thread ended, or something else took over the capture.
            let _ = this.update(cx, |this, cx| this.settle(cx));
        })
    }

    fn push(&mut self, frame: Vec<f32>, cx: &mut Context<Self>) {
        let same = |(a, b): (&f32, &f32)| (a - b).abs() < STEP;
        if frame.iter().zip(&self.levels).all(same) {
            return;
        }
        // Sent at once when the output is suspended, without fading out.
        if frame.iter().all(|level| *level == 0.) {
            return self.settle(cx);
        }
        self.levels = frame;
        cx.notify();
    }

    fn settle(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let from = self.heights(now);
        self.levels.fill(0.);
        self.settling = None;
        if self.shown && from.iter().any(|h| *h > 0.) {
            self.settling = Some((from, now));
            cx.notify();
        }
    }

    /// The levels to draw. A wave that starts again while it sinks does not drop first.
    fn heights(&self, now: Instant) -> Vec<f32> {
        let Some((from, start)) = &self.settling else {
            return self.levels.clone();
        };
        let left = 1. - ease_in_out(progress(*start, now));
        let levels = self.levels.iter().zip(from);
        levels.map(|(level, from)| level.max(from * left)).collect()
    }
}

impl Render for Wave {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = cx.background_executor().now();
        self.settling
            .take_if(|(_, start)| progress(*start, now) >= 1.);
        if self.settling.is_some() {
            window.request_animation_frame();
        } else if !self.enabled {
            return Empty.into_any_element();
        }
        let t = cx.theme();
        let color = t.palette.primary.opacity(t.palette.wave_opacity());
        let radius = t.shape.radius;
        let heights = self.heights(now);
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| paint(window, bounds, &heights, radius, color),
        )
        .size_full()
        .into_any_element()
    }
}

fn progress(start: Instant, now: Instant) -> f32 {
    let elapsed = now.saturating_duration_since(start);
    (elapsed.as_secs_f32() / SETTLE.as_secs_f32()).min(1.)
}

/// Whether sound would move the wave if the bar could be seen.
pub(crate) fn wanted(store: &Entity<MediaStore>, cx: &App) -> bool {
    enabled(cx) && playing(store, cx)
}

fn enabled(cx: &App) -> bool {
    cx.has_global::<SettingsStore>()
        && settings_store::settings(cx).bar.visualizer
        && !cx.reduce_motion()
        && cx.theme().palette.wave_opacity() > 0.
}

fn playing(store: &Entity<MediaStore>, cx: &App) -> bool {
    let shown = store.read(cx).selector().shown();
    shown.is_some_and(|p| p.status == Status::Playing)
}

fn running(enabled: bool, playing: bool, shown: bool, covered: bool) -> bool {
    enabled && playing && shown && !covered
}

/// Top edge of the wave in a pill of `size`: where it starts, and curves as two control points and
/// an end.
///
/// It keeps clear of the rounded corners, because GPUI can only clip to rectangles.
fn outline(levels: &[f32], size: (f32, f32), radius: f32) -> (Point<f32>, Vec<[Point<f32>; 3]>) {
    let (width, height) = size;
    let inset = radius.min(height / 2.);
    // Low sounds are the liveliest, so they go in the middle and the others mirror around them.
    let mirrored = levels.iter().rev().chain(levels.iter().skip(1));
    let last = 2. * levels.len() as f32;
    let step = (width - 2. * inset) / last;
    let tops = mirrored.enumerate().map(|(i, level)| {
        let i = i as f32 + 1.;
        let taper = (PI * i / last).sin().sqrt();
        let top = (REST + level * (height - REST)) * taper;
        point(inset + i * step, height - top)
    });
    let points: Vec<_> = iter::once(point(inset, height))
        .chain(tops)
        .chain([point(width - inset, height)])
        .collect();

    // The harmonic mean of the slopes on both sides never makes the curve overshoot a point.
    let mut slopes = vec![0.; points.len()];
    for (slope, p) in slopes[1..].iter_mut().zip(points.windows(3)) {
        let (before, after) = (p[1].y - p[0].y, p[2].y - p[1].y);
        if before * after > 0. {
            *slope = 2. * before * after / (before + after);
        }
    }
    let curves = points.windows(2).zip(slopes.windows(2)).map(|(p, slope)| {
        let third = (p[1].x - p[0].x) / 3.;
        [
            point(p[0].x + third, p[0].y + slope[0] / 3.),
            point(p[1].x - third, p[1].y - slope[1] / 3.),
            p[1],
        ]
    });
    (points[0], curves.collect())
}

fn paint(window: &mut Window, bounds: Bounds<Pixels>, levels: &[f32], radius: f32, color: Hsla) {
    let size = (bounds.size.width.into(), bounds.size.height.into());
    let at = |p: Point<f32>| bounds.origin + p.map(px);
    let (start, curves) = outline(levels, size, radius);
    let mut b = PathBuilder::fill();
    b.move_to(at(start));
    for [a, c, to] in curves {
        b.cubic_bezier_to(at(to), at(a), at(c));
    }
    b.close();
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use marka_audio::Audio;
    use marka_mpris::Event;
    use marka_settings::{Mode, Settings};
    use marka_ui::theme;

    use super::*;
    use crate::store::tests::player;

    #[test]
    fn runs_only_when_it_can_be_seen_moving() {
        for bits in 0..16 {
            let [enabled, playing, shown, covered] = [1, 2, 4, 8].map(|bit| bits & bit != 0);
            assert_eq!(
                running(enabled, playing, shown, covered),
                bits == 7,
                "{enabled} {playing} {shown} {covered}"
            );
        }
    }

    const SIZE: (f32, f32) = (200., 30.);

    #[test]
    fn wave_stays_inside_the_rounded_corners() {
        let spiky: Vec<f32> = (0..BANDS.get()).map(|i| (i % 2) as f32).collect();
        for levels in [spiky, vec![1.; BANDS.get()]] {
            for radius in [0., 8., 24.] {
                let (start, curves) = outline(&levels, SIZE, radius);
                let inset = radius.min(SIZE.1 / 2.);
                let end = curves.last().unwrap()[2];
                assert_eq!((start.y, end.y), (SIZE.1, SIZE.1));
                // A Bézier curve never leaves the box around its points.
                for p in curves.iter().flatten().chain([&start]) {
                    assert!(p.x >= inset - 0.01 && p.x <= SIZE.0 - inset + 0.01, "{p:?}");
                    assert!(p.y >= -0.01 && p.y <= SIZE.1 + 0.01, "{p:?}");
                }
            }
        }
    }

    #[test]
    fn low_sounds_are_in_the_middle() {
        let mut levels = vec![0.; BANDS.get()];
        levels[0] = 1.;
        let (_, curves) = outline(&levels, SIZE, 8.);
        let top = curves.iter().map(|c| c[2]);
        let top = top.min_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
        assert!((top.x - SIZE.0 / 2.).abs() < 0.01, "{top:?}");
        assert!(top.y < 0.01, "{top:?}");
    }

    #[test]
    fn wave_has_no_kinks() {
        let levels: Vec<f32> = (0..BANDS.get())
            .map(|i| (i * 7 % 10) as f32 / 10.)
            .collect();
        let (_, curves) = outline(&levels, SIZE, 8.);
        assert_eq!(curves.len(), 2 * BANDS.get());
        for pair in curves.windows(2) {
            let [_, before, at] = pair[0];
            let [after, ..] = pair[1];
            let slope = |a: Point<f32>, b: Point<f32>| (b.y - a.y) / (b.x - a.x);
            assert!((slope(before, at) - slope(at, after)).abs() < 0.01);
        }
    }

    #[test]
    fn silence_leaves_a_thin_line() {
        let (_, curves) = outline(&vec![0.; BANDS.get()], SIZE, 8.);
        let heights = curves.iter().map(|c| SIZE.1 - c[2].y);
        let top = heights.fold(0., f32::max);
        assert!((top - REST).abs() < 0.01, "{top}");
    }

    fn setup(cx: &mut TestAppContext) -> (Entity<MediaStore>, Entity<Wave>, VisualTestContext) {
        cx.update(|cx| {
            theme::apply(cx, theme::builtin(), Mode::Dark);
            let settings = Settings::default();
            cx.set_global(SettingsStore::in_memory(
                settings,
                "".into(),
                None,
                "".into(),
            ));
        });
        let store = cx.new(MediaStore::new);
        let open = |_: &App, bands| Audio::disconnected().levels(bands);
        let (wave, cx) = cx.add_window_view(|_, cx| Wave::new(store.clone(), open, cx));
        (store, wave, cx.clone())
    }

    fn set_status(store: &Entity<MediaStore>, status: Status, cx: &mut VisualTestContext) {
        store.update(cx, |s, cx| {
            s.apply(&Event::Updated(player("a", status)), cx)
        });
    }

    fn capturing(wave: &Entity<Wave>, cx: &VisualTestContext) -> bool {
        wave.read_with(cx, |w, _| w.capture.is_some())
    }

    #[gpui::test]
    fn captures_only_while_it_runs(cx: &mut TestAppContext) {
        let (store, wave, mut cx) = setup(cx);
        let cx = &mut cx;
        set_status(&store, Status::Playing, cx);
        assert!(!capturing(&wave, cx));
        wave.update(cx, |w, cx| w.set_shown(true, cx));
        assert!(capturing(&wave, cx));

        set_status(&store, Status::Paused, cx);
        assert!(!capturing(&wave, cx));
        set_status(&store, Status::Playing, cx);
        assert!(capturing(&wave, cx));

        cx.update(|_, cx| settings_store::preview(cx, |s| s.bar.visualizer = false));
        assert!(!capturing(&wave, cx));
        cx.update(|_, cx| settings_store::preview(cx, |s| s.bar.visualizer = true));
        assert!(capturing(&wave, cx));

        wave.update(cx, |w, cx| w.set_covered(true, cx));
        assert!(!capturing(&wave, cx));
        wave.update(cx, |w, cx| w.set_covered(false, cx));
        assert!(capturing(&wave, cx));

        wave.update(cx, |w, cx| w.set_shown(false, cx));
        assert!(!capturing(&wave, cx));
    }

    #[gpui::test]
    fn unreadable_theme_captures_nothing(cx: &mut TestAppContext) {
        let (store, wave, mut cx) = setup(cx);
        let cx = &mut cx;
        set_status(&store, Status::Playing, cx);
        wave.update(cx, |w, cx| w.set_shown(true, cx));
        assert!(capturing(&wave, cx));
        let src = "[dark]\nsurface = \"#777777\"\nforeground = \"#888888\"";
        let def = theme::parse("x", src).unwrap();
        cx.update(|_, cx| theme::apply(cx, &def, Mode::Dark));
        assert!(!capturing(&wave, cx));
    }

    /// Draws a frame, then runs what it asked for. Returns whether it asked for another one.
    fn frame(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            window.draw(cx);
            window.run_next_frame_callbacks(cx) > 0
        })
    }

    #[gpui::test]
    fn sinks_to_a_flat_line_and_then_rests(cx: &mut TestAppContext) {
        let (store, wave, mut cx) = setup(cx);
        let cx = &mut cx;
        wave.update(cx, |w, cx| w.set_shown(true, cx));
        set_status(&store, Status::Playing, cx);
        let loud = vec![1.; BANDS.get()];
        wave.update(cx, |w, cx| w.push(loud.clone(), cx));
        assert!(!frame(cx));

        let height = |cx: &VisualTestContext| {
            wave.read_with(cx, |w, cx| w.heights(cx.background_executor().now())[0])
        };
        set_status(&store, Status::Paused, cx);
        assert_eq!(height(cx), 1.);
        assert!(frame(cx));
        cx.advance_clock(SETTLE / 2);
        assert!((0.1..0.9).contains(&height(cx)), "{}", height(cx));
        assert!(frame(cx));
        cx.advance_clock(SETTLE / 2);
        assert_eq!(height(cx), 0.);
        assert!(!frame(cx));
        assert!(!frame(cx));
    }

    #[gpui::test]
    fn starts_again_without_a_drop(cx: &mut TestAppContext) {
        let (store, wave, mut cx) = setup(cx);
        let cx = &mut cx;
        wave.update(cx, |w, cx| w.set_shown(true, cx));
        set_status(&store, Status::Playing, cx);
        wave.update(cx, |w, cx| w.push(vec![1.; BANDS.get()], cx));
        set_status(&store, Status::Paused, cx);
        set_status(&store, Status::Playing, cx);
        wave.update(cx, |w, cx| w.push(vec![0.1; BANDS.get()], cx));
        wave.read_with(cx, |w, cx| {
            let now = cx.background_executor().now();
            assert_eq!(w.heights(now), [1.; BANDS.get()]);
            assert_eq!(w.heights(now + SETTLE), [0.1; BANDS.get()]);
        });
    }

    #[gpui::test]
    fn sinks_when_the_output_is_suspended(cx: &mut TestAppContext) {
        let (_, wave, mut cx) = setup(cx);
        let cx = &mut cx;
        wave.update(cx, |w, cx| {
            w.set_shown(true, cx);
            w.push(vec![1.; BANDS.get()], cx);
            w.push(vec![0.; BANDS.get()], cx);
            let now = cx.background_executor().now();
            assert_eq!(w.heights(now), [1.; BANDS.get()]);
            assert_eq!(w.heights(now + SETTLE), [0.; BANDS.get()]);
        });
    }

    #[gpui::test]
    fn unchanged_levels_draw_nothing(cx: &mut TestAppContext) {
        let (_, wave, mut cx) = setup(cx);
        let cx = &mut cx;
        let redraws = std::rc::Rc::new(std::cell::Cell::new(0));
        let _sub = cx.update(|_, cx| {
            let redraws = redraws.clone();
            cx.observe(&wave, move |_, _| redraws.set(redraws.get() + 1))
        });
        let mut push = |level: f32| {
            redraws.set(0);
            wave.update(cx, |w, cx| w.push(vec![level; BANDS.get()], cx));
            redraws.get()
        };
        assert_eq!(push(0.), 0);
        assert_eq!(push(0.5), 1);
        assert_eq!(push(0.501), 0);
    }
}
