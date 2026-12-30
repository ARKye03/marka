use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    App, Context, Empty, Entity, FontWeight, ImageId, IntoElement, Render, StyledText, TextRun,
    Window, div, ease_in_out, prelude::*, px,
};
use marka_mpris::Player;
use marka_ui::theme::{ActiveTheme, Theme};
use marka_ui::widgets::pill;

use crate::art::{PILL_ART, picture};
use crate::panel;
use crate::store::MediaStore;
use crate::wave::Wave;

const MIN_W: f32 = 120.;
const MAX_W: f32 = 360.;
const PAD_X: f32 = 8.;
const FADE: Duration = Duration::from_millis(200);
/// Characters kept of each text: the pill cannot show more, and players choose the length.
const TEXT_MAX: usize = 200;

pub(crate) struct Pill {
    store: Entity<MediaStore>,
    pub wave: Entity<Wave>,
    /// Widths taken by the bar's left and right groups, measured from the screen edges.
    sides: (f32, f32),
    /// Outlives the player while the pill fades out.
    content: Option<Content>,
    fade: Fade,
    visible: bool,
}

#[derive(PartialEq)]
struct Content {
    title: String,
    artist: Option<String>,
    app_icon: Option<PathBuf>,
    /// Only tells whether the art changed: the image itself stays in the store.
    art: Option<ImageId>,
}

impl Pill {
    pub fn new(store: Entity<MediaStore>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |this, _, cx| {
            // A new frame of the pill redraws the whole bar.
            if this.shown(cx) != this.content {
                cx.notify();
            }
        })
        .detach();
        Self {
            wave: cx.new(|cx| Wave::new(store.clone(), marka_volume::levels, cx)),
            store,
            sides: (0., 0.),
            content: None,
            fade: Fade::hidden(cx.background_executor().now()),
            visible: false,
        }
    }

    /// Takes effect the next time the pill is drawn.
    pub fn set_sides(&mut self, sides: (f32, f32)) {
        self.sides = sides;
    }

    fn shown(&self, cx: &App) -> Option<Content> {
        let store = self.store.read(cx);
        store.selector().shown().map(|p| {
            let app = store.app();
            let (title, artist) = text(p, app.map_or(&p.identity, |a| &a.name));
            Content {
                title,
                artist,
                app_icon: app.and_then(|a| a.icon.clone()),
                art: store.art().map(|a| a.pill.id),
            }
        })
    }

    /// Takes over what the store shows and moves the fade along.
    fn advance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.shown(cx);
        let now = cx.background_executor().now();
        self.fade.show(shown.is_some(), now);
        if cx.reduce_motion() {
            self.fade.finish(now);
        }
        let done = self.fade.done(now);
        if !done {
            window.request_animation_frame();
        }
        let gone = done && shown.is_none();
        if gone {
            self.content = None;
        } else if shown.is_some() {
            self.content = shown;
        }

        let scale = window.scale_factor();
        let drops = self.store.update(cx, |s, cx| {
            s.set_scale(scale, cx);
            if gone {
                s.release_art();
            }
            s.take_drops()
        });
        for image in drops {
            cx.drop_image(image, Some(window));
        }
    }
}

impl Render for Pill {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.advance(window, cx);
        let Some(content) = &self.content else {
            self.wave.update(cx, |w, cx| w.set_shown(false, cx));
            return Empty.into_any_element();
        };
        let t = &cx.theme().clone();
        let (label, runs) = label(content, t, window);
        let style = window.text_style();
        let text_w = window
            .text_system()
            .shape_line(
                label.clone().into(),
                style.font_size.to_pixels(window.rem_size()),
                &runs,
                None,
            )
            .width();
        let gap = t.shape.padding;
        let around = 2. * (PAD_X + t.shape.border_width) + PILL_ART + gap;
        let width = pill_width(
            f32::from(window.viewport_size().width),
            self.sides.0,
            self.sides.1,
            t.shape.gap,
            // Without the extra pixel, rounding could cut off the last letter.
            around + f32::from(text_w).ceil() + 1.,
        );
        if width.is_none() && self.visible {
            cx.defer(panel::close);
        }
        self.visible = width.is_some();
        let Some(width) = width else {
            self.wave.update(cx, |w, cx| w.set_shown(false, cx));
            return Empty.into_any_element();
        };
        self.wave.update(cx, |w, cx| w.set_shown(true, cx));
        pill(t)
            .h(px(t.shape.control_height()))
            .w(px(width))
            .px(px(PAD_X))
            .gap(px(gap))
            .justify_center()
            .child(div().absolute().inset_0().child(self.wave.clone()))
            .debug_selector(|| "media-pill".into())
            .id("media-pill")
            .cursor_pointer()
            .on_hover(|hovered, _, cx| panel::pill_hovered(*hovered, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                let store = this.store.clone();
                // Deferred: this opens or closes a window from inside the bar's dispatch.
                cx.defer(move |cx| panel::toggle(store, cx));
            }))
            .opacity(self.fade.value(cx.background_executor().now()))
            .child(picture(
                self.store.read(cx).art().map(|a| a.pill.clone()),
                content.app_icon.clone(),
                PILL_ART,
                t.shape.inner_radius().min(4.),
                t.palette.foreground,
            ))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(StyledText::new(label).with_runs(runs)),
            )
            .into_any_element()
    }
}

/// Only weight separates title and artist: a paler artist would be hard to read.
fn label(content: &Content, t: &Theme, window: &Window) -> (String, Vec<TextRun>) {
    let mut style = window.text_style();
    style.color = t.palette.foreground;
    let mut label = content.title.clone();
    let mut title = style.to_run(label.len());
    title.font.weight = FontWeight::SEMIBOLD;
    let mut runs = vec![title];
    if let Some(artist) = &content.artist {
        let artist = format!(" · {artist}");
        runs.push(style.to_run(artist.len()));
        label.push_str(&artist);
    }
    (label, runs)
}

/// The pill is centred on the screen, so the wider side limits both halves. `None` when there is
/// no usable room.
fn pill_width(viewport: f32, left: f32, right: f32, gap: f32, wanted: f32) -> Option<f32> {
    let room = viewport - 2. * (left.max(right) + gap);
    (room >= MIN_W).then(|| wanted.clamp(MIN_W, MAX_W).min(room))
}

/// Title and artist, or the app's name when there is no title.
pub(crate) fn text(p: &Player, app: &str) -> (String, Option<String>) {
    match &p.track.title {
        Some(title) => (one_line(title), p.track.artist.as_deref().map(one_line)),
        None => (one_line(app), None),
    }
}

pub(crate) fn one_line(s: &str) -> String {
    let words = s.split_whitespace().flat_map(|word| [" ", word]).skip(1);
    words.flat_map(str::chars).take(TEXT_MAX).collect()
}

struct Fade {
    from: f32,
    to: f32,
    start: Instant,
}

impl Fade {
    fn hidden(now: Instant) -> Self {
        Self {
            from: 0.,
            to: 0.,
            start: now,
        }
    }

    fn show(&mut self, shown: bool, now: Instant) {
        let to = if shown { 1. } else { 0. };
        if self.to != to {
            *self = Self {
                from: self.value(now),
                to,
                start: now,
            };
        }
    }

    fn finish(&mut self, now: Instant) {
        self.from = self.to;
        self.start = now;
    }

    fn progress(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.start);
        (elapsed.as_secs_f32() / FADE.as_secs_f32()).min(1.)
    }

    fn value(&self, now: Instant) -> f32 {
        self.from + (self.to - self.from) * ease_in_out(self.progress(now))
    }

    fn done(&self, now: Instant) -> bool {
        self.from == self.to || self.progress(now) >= 1.
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{TestAppContext, VisualTestContext};
    use marka_mpris::{Event, LINGER, Status, Track};

    use super::*;
    use crate::store::tests::player;

    #[test]
    fn pill_fits_between_the_sides() {
        assert_eq!(pill_width(1920., 500., 400., 10., 300.), Some(300.));
        assert_eq!(pill_width(1000., 400., 200., 10., 300.), Some(180.));
        assert_eq!(pill_width(1000., 200., 400., 10., 300.), Some(180.));
        assert_eq!(pill_width(900., 400., 200., 10., 300.), None);
    }

    #[test]
    fn pill_width_has_limits() {
        assert_eq!(pill_width(1920., 500., 400., 10., 900.), Some(360.));
        assert_eq!(pill_width(1920., 500., 400., 10., 40.), Some(120.));
    }

    fn text_of(title: Option<&str>, artist: Option<&str>) -> (String, Option<String>) {
        let mut p = player("a", Status::Playing);
        p.track = Track {
            title: title.map(Into::into),
            artist: artist.map(Into::into),
            ..Track::default()
        };
        text(&p, "Brave")
    }

    #[test]
    fn text_falls_back_to_the_app() {
        assert_eq!(
            text_of(Some("Song"), Some("Band")),
            ("Song".into(), Some("Band".into()))
        );
        assert_eq!(text_of(Some("Song"), None), ("Song".into(), None));
        assert_eq!(text_of(None, Some("Band")), ("Brave".into(), None));
    }

    #[test]
    fn text_is_one_short_line() {
        let (title, artist) = text_of(Some(" A\nB\t C "), Some(&"x".repeat(10_000)));
        assert_eq!(title, "A B C");
        assert_eq!(artist.unwrap().len(), TEXT_MAX);
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx));
    }

    #[gpui::test]
    fn pill_keeps_its_text_until_faded_out(cx: &mut TestAppContext) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
        });
        let store = cx.new(MediaStore::new);
        let (view, mut cx) = cx.add_window_view(|_, cx| Pill::new(store.clone(), cx));
        let title = |cx: &VisualTestContext| {
            view.read_with(cx, |p, _| p.content.as_ref().map(|c| c.title.clone()))
        };
        let value = |cx: &VisualTestContext| {
            view.read_with(cx, |p, cx| p.fade.value(cx.background_executor().now()))
        };
        draw(&mut cx);
        assert_eq!(title(&cx), None);

        let p = player("a", Status::Playing);
        let bus = p.bus.clone();
        store.update(&mut cx, |s, cx| s.apply(&Event::Updated(p), cx));
        draw(&mut cx);
        assert_eq!(title(&cx).as_deref(), Some("Song"));
        assert_eq!(value(&cx), 0.);
        cx.advance_clock(FADE);
        assert_eq!(value(&cx), 1.);

        store.update(&mut cx, |s, cx| s.apply(&Event::Removed(bus), cx));
        cx.advance_clock(LINGER);
        cx.run_until_parked();
        draw(&mut cx);
        cx.advance_clock(FADE / 2);
        draw(&mut cx);
        assert_eq!(title(&cx).as_deref(), Some("Song"));
        cx.advance_clock(FADE / 2);
        draw(&mut cx);
        assert_eq!(title(&cx), None);
    }

    #[gpui::test]
    fn pill_shrinks_as_a_side_grows(cx: &mut TestAppContext) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
        });
        let gap = marka_ui::theme::builtin().shape.gap;
        let store = cx.new(MediaStore::new);
        let (view, mut cx) = cx.add_window_view(|_, cx| Pill::new(store.clone(), cx));
        cx.simulate_resize(gpui::size(px(1000.), px(40.)));
        let mut p = player("a", Status::Playing);
        p.track.title = Some("long title ".repeat(20));
        store.update(&mut cx, |s, cx| s.apply(&Event::Updated(p), cx));

        let mut width = |left: f32, right: f32| {
            view.update(&mut cx, |p, _| p.set_sides((left, right)));
            draw(&mut cx);
            cx.debug_bounds("media-pill").map(|b| b.size.width)
        };
        assert_eq!(width(100., 100.), Some(px(MAX_W)));
        assert_eq!(width(100., 400. - gap), Some(px(200.)));
        assert_eq!(width(100., 450.), None);
    }

    #[gpui::test]
    fn pill_is_redrawn_only_when_it_changes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
        });
        let store = cx.new(MediaStore::new);
        let (view, mut cx) = cx.add_window_view(|_, cx| Pill::new(store.clone(), cx));
        let redraws = Rc::new(Cell::new(0));
        let _sub = cx.update(|_, cx| {
            let redraws = redraws.clone();
            cx.observe(&view, move |_, _| redraws.set(redraws.get() + 1))
        });
        let mut redrawn = |event: Event| {
            redraws.set(0);
            store.update(&mut cx, |s, cx| s.apply(&event, cx));
            let redrawn = redraws.get() > 0;
            draw(&mut cx);
            redrawn
        };
        let shown = player("a", Status::Playing);
        assert!(redrawn(Event::Updated(shown.clone())));
        assert!(!redrawn(Event::Updated(player("b", Status::Paused))));
        assert!(!redrawn(Event::Seeked {
            bus: shown.bus.clone(),
            position: Duration::ZERO,
        }));
        let mut next = shown;
        next.track.title = Some("Next".into());
        assert!(redrawn(Event::Updated(next)));
    }

    #[gpui::test]
    fn clicking_the_pill_opens_and_closes_the_panel(cx: &mut TestAppContext) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            panel::init(cx);
        });
        let store = cx.new(MediaStore::new);
        let (view, mut cx) = cx.add_window_view(|_, cx| Pill::new(store.clone(), cx));
        cx.simulate_resize(gpui::size(px(1000.), px(40.)));
        let p = player("a", Status::Playing);
        store.update(&mut cx, |s, cx| s.apply(&Event::Updated(p), cx));
        draw(&mut cx);
        let at = cx.debug_bounds("media-pill").unwrap().center();
        let mut click = || {
            cx.simulate_click(at, Default::default());
            cx.run_until_parked();
            cx.cx.update(|cx| cx.windows().len())
        };
        assert_eq!(click(), 2);
        assert_eq!(click(), 1);
        assert_eq!(click(), 2);

        // The pill hides because a side of the bar needs its room.
        view.update(&mut cx, |p, _| p.set_sides((450., 450.)));
        draw(&mut cx);
        assert_eq!(cx.cx.update(|cx| cx.windows().len()), 1);
    }

    struct SideAndPill {
        side: f32,
        pill: Entity<Pill>,
    }

    impl Render for SideAndPill {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let pill = self.pill.clone();
            div()
                .size_full()
                .relative()
                .child(
                    div()
                        .size_full()
                        .flex()
                        .on_children_prepainted(move |children, _, cx| {
                            let side = f32::from(children[0].right());
                            pill.update(cx, |p, _| p.set_sides((side, 0.)));
                        })
                        .child(div().w(px(self.side)).flex_none()),
                )
                .child(crate::centred(self.pill.clone()))
        }
    }

    #[gpui::test]
    fn pill_makes_room_in_the_frame_a_side_grows(cx: &mut TestAppContext) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
        });
        let store = cx.new(MediaStore::new);
        let pill = cx.new(|cx| Pill::new(store.clone(), cx));
        let mut p = player("a", Status::Playing);
        p.track.title = Some("long ".repeat(30));
        store.update(cx, |s, cx| s.apply(&Event::Updated(p), cx));
        let (view, mut cx) = cx.add_window_view(|_, _| SideAndPill { side: 100., pill });
        cx.simulate_resize(gpui::size(px(1000.), px(40.)));
        draw(&mut cx);
        let mut left_of_pill = |side| {
            view.update(&mut cx, |v, _| v.side = side);
            draw(&mut cx);
            cx.debug_bounds("media-pill").map(|b| f32::from(b.left()))
        };
        assert_eq!(left_of_pill(100.), Some(320.));
        assert!(left_of_pill(400.).unwrap() >= 400.);
        assert_eq!(left_of_pill(480.), None);
    }

    #[test]
    fn fade_turns_around_where_it_is() {
        let t0 = Instant::now();
        let mut fade = Fade::hidden(t0);
        assert!(fade.done(t0));
        fade.show(true, t0);
        assert!(!fade.done(t0));
        let half = t0 + FADE / 2;
        let before = fade.value(half);
        fade.show(false, half);
        assert_eq!(fade.value(half), before);
        assert!(fade.done(half + FADE));
        assert_eq!(fade.value(half + FADE), 0.);
    }

    #[gpui::test]
    fn wave_is_shown_only_while_the_pill_is(cx: &mut TestAppContext) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
        });
        let store = cx.new(MediaStore::new);
        let (view, mut cx) = cx.add_window_view(|_, cx| Pill::new(store.clone(), cx));
        cx.simulate_resize(gpui::size(px(1000.), px(40.)));
        let shown = |cx: &mut VisualTestContext| {
            draw(cx);
            view.read_with(cx, |p, cx| p.wave.read(cx).shown())
        };
        assert!(!shown(&mut cx));

        let p = player("a", Status::Playing);
        let bus = p.bus.clone();
        store.update(&mut cx, |s, cx| s.apply(&Event::Updated(p), cx));
        assert!(shown(&mut cx));
        view.update(&mut cx, |p, _| p.set_sides((450., 450.)));
        assert!(!shown(&mut cx));
        view.update(&mut cx, |p, _| p.set_sides((100., 100.)));
        assert!(shown(&mut cx));

        store.update(&mut cx, |s, cx| s.apply(&Event::Removed(bus), cx));
        cx.advance_clock(LINGER);
        cx.run_until_parked();
        draw(&mut cx);
        cx.advance_clock(FADE);
        assert!(!shown(&mut cx));
    }
}
