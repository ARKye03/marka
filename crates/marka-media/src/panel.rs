use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext as _, AsyncApp, Bounds, Context, Entity, FocusHandle, FontWeight,
    Global, IntoElement, KeyBinding, MouseButton, Pixels, Render, SharedString, Size, Subscription,
    Task, WeakEntity, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, actions, div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_mpris::{Command, Player, Status};
use marka_ui::panel;
use marka_ui::pointer::clear_stale_pointer;
use marka_ui::slider::{Slider, SliderEvent};
use marka_ui::theme::{ActiveTheme, BAR_HEIGHT, Shape, Theme};
use marka_ui::widgets::{icon_button_state, tabular_figures};
use marka_ui::window_slot::{self, WindowSlot};

use crate::art::{PANEL_ART, picture};
use crate::pill::{one_line, text};
use crate::store::{MediaStore, Seeked};

actions!(media, [Dismiss]);

const CONTEXT: &str = "Media";
const PANEL: &str = "media";
const WIDTH: f32 = 360.;
const PLAYER_MAX_W: f32 = 140.;
const TICK: Duration = Duration::from_secs(1);
/// Focus follows the mouse, so crossing a tiled window on the way to the panel
/// deactivates it; it closes only if the pointer is still away after this.
const DISMISS_GRACE: Duration = Duration::from_millis(400);

#[derive(Default)]
struct Current(WindowSlot<Panel>);

impl Global for Current {}

fn slot(cx: &mut App) -> &mut WindowSlot<Panel> {
    &mut cx.default_global::<Current>().0
}

pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Dismiss, Some(CONTEXT))]);
    panel::register_panel(cx, PANEL, close);
}

pub(crate) fn close(cx: &mut App) {
    window_slot::close(cx, slot);
}

pub(crate) fn toggle(store: Entity<MediaStore>, cx: &mut App) {
    if window_slot::close(cx, slot) {
        return;
    }
    // A pill that is fading out can still be clicked.
    let Some(player) = store.read(cx).selector().shown().cloned() else {
        return;
    };
    panel::opening(cx, PANEL);
    let opening = open_window(store, player, cx);
    window_slot::open(cx, slot, opening, |e, _| {
        log::error!("open player panel: {e}")
    });
}

/// A panel that never got focus is never deactivated, so the pointer leaving the pill
/// also starts its dismissal.
pub(crate) fn pill_hovered(hovered: bool, cx: &mut App) {
    window_slot::when_open(cx, slot, move |panel, window, cx| {
        if hovered {
            panel.dismiss_task = None;
        } else {
            panel.dismiss_unless_hovered(window, cx);
        }
    });
}

fn open_window(
    store: Entity<MediaStore>,
    player: Player,
    cx: &mut App,
) -> Task<gpui::Result<WindowHandle<Panel>>> {
    let shape = cx.theme().shape;
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(WIDTH), px(first_height(&shape))),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.media".into(),
                layer: Layer::Top,
                // With no side edge the compositor centres it, as the pill is.
                anchor: Anchor::TOP,
                // -1: a dock at the side does not push the panel away from the pill.
                exclusive_zone: Some(px(-1.)),
                margin: Some((px(BAR_HEIGHT + shape.gap), px(0.), px(0.), px(0.))),
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| Panel::new(store, player, window, cx)),
    )
}

/// Art and buttons, which are always there. The real height is measured once drawn.
fn first_height(shape: &Shape) -> f32 {
    2. * (shape.padding + shape.border_width) + PANEL_ART + shape.gap + shape.control_height()
}

pub(crate) struct Panel {
    store: Entity<MediaStore>,
    player: Player,
    position: Duration,
    slider: Entity<Slider>,
    /// The player as it was when the seek thumb was grabbed.
    drag: Option<Player>,
    /// When the panel last sent a seek.
    seeked_at: Option<Instant>,
    /// Reads the position, for as long as it can change.
    polling: Option<Task<()>>,
    focus: FocusHandle,
    /// Deactivation closes only after the first activation: one can arrive on map
    /// before the compositor grants focus.
    was_active: bool,
    window_hovered: bool,
    dismiss_task: Option<Task<()>>,
    _subscriptions: [Subscription; 4],
}

impl Panel {
    fn new(
        store: Entity<MediaStore>,
        player: Player,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        clear_stale_pointer(window, cx);
        let slider = cx.new(|cx| Slider::new(0., cx));
        let subscriptions = [
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.was_active = true;
                    this.dismiss_task = None;
                } else if this.was_active {
                    this.dismiss_unless_hovered(window, cx);
                }
            }),
            cx.observe_in(&store, window, |this, _, window, cx| {
                this.store_changed(window, cx);
            }),
            cx.subscribe(&store, |this, _, e: &Seeked, cx| {
                // Just after a seek this may answer an earlier one; the next read has the truth.
                if e.bus == this.player.bus && !this.just_seeked(cx) {
                    this.set_position(e.position, cx);
                    this.poll(false, cx);
                }
            }),
            cx.subscribe(&slider, |this, _, e: &SliderEvent, cx| match *e {
                SliderEvent::Changed(_) => {
                    // Scrolling has no press before it.
                    this.drag.get_or_insert_with(|| this.player.clone());
                    cx.notify();
                }
                SliderEvent::Released(value) => this.seek(value, cx),
            }),
        ];
        // The player may have changed while the window was opening.
        cx.defer_in(window, Self::store_changed);
        let mut this = Self {
            store,
            player,
            position: Duration::ZERO,
            slider,
            drag: None,
            seeked_at: None,
            polling: None,
            focus,
            was_active: false,
            window_hovered: false,
            dismiss_task: None,
            _subscriptions: subscriptions,
        };
        this.poll(true, cx);
        this
    }

    fn store_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(player) = self.store.read(cx).selector().shown().cloned() else {
            return self.close(window, cx);
        };
        let old = std::mem::replace(&mut self.player, player);
        let same = same_track(&old, &self.player);
        if !same {
            self.position = Duration::ZERO;
            self.seeked_at = None;
        }
        let length = known_length(&self.player);
        if length.is_none() {
            self.drag = None;
            self.slider.update(cx, |s, cx| s.cancel_drag(cx));
        }
        let length_arrived = length.is_some() && known_length(&old).is_none();
        if !same || length_arrived || old.status != self.player.status {
            self.poll(true, cx);
        }
        self.set_position(self.position, cx);
    }

    fn set_position(&mut self, position: Duration, cx: &mut Context<Self>) {
        self.position = position;
        let value = known_length(&self.player).map_or(0., |length| fraction(position, length));
        self.slider.update(cx, |s, cx| s.set_value(value, cx));
        cx.notify();
    }

    /// Reads the position `now` and after a second, then every second while the player plays. The
    /// second read is for players that answer with the old position right after a change.
    fn poll(&mut self, now: bool, cx: &mut Context<Self>) {
        self.polling = Some(cx.spawn(async move |this, cx| {
            if now {
                Self::read_position(&this, cx).await;
            }
            loop {
                cx.background_executor().timer(TICK).await;
                Self::read_position(&this, cx).await;
                let playing = this.read_with(cx, |this, _| this.player.status == Status::Playing);
                if !playing.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    async fn read_position(this: &WeakEntity<Self>, cx: &mut AsyncApp) {
        let source = this.read_with(cx, |this, cx| {
            let mpris = this.store.read(cx).mpris().cloned()?;
            known_length(&this.player)?;
            Some((mpris, this.player.bus.clone()))
        });
        let Ok(Some((mpris, bus))) = source else {
            return;
        };
        match mpris.position(&bus).await {
            Ok(position) => {
                let _ = this.update(cx, |this, cx| this.set_position(position, cx));
            }
            Err(e) => log::debug!("media: reading the position: {e}"),
        }
    }

    fn seek(&mut self, value: f32, cx: &mut Context<Self>) {
        let dragged = self
            .drag
            .take()
            .filter(|p| same_track(p, &self.player))
            .and_then(|p| p.track.id);
        let command = known_length(&self.player)
            .filter(|_| self.player.can.seek)
            .and_then(|length| {
                seek_command(
                    dragged.as_deref(),
                    self.player.track.id.as_deref(),
                    value,
                    length,
                )
            });
        if let Some(command) = command {
            if let Command::SetPosition { position, .. } = &command {
                self.position = *position;
            }
            self.seeked_at = Some(cx.background_executor().now());
            self.send(command, cx);
            // Not at once: the player may still answer with the old position.
            self.poll(false, cx);
        }
        self.set_position(self.position, cx);
    }

    fn just_seeked(&self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        self.seeked_at
            .is_some_and(|at| now.saturating_duration_since(at) < TICK)
    }

    fn send(&self, command: Command, cx: &mut Context<Self>) {
        let Some(mpris) = self.store.read(cx).mpris().cloned() else {
            return;
        };
        let bus = self.player.bus.clone();
        // Not in the background, where two quick seeks could go out in the wrong order.
        cx.spawn(async move |_, _| {
            if let Err(e) = mpris.send(&bus, command).await {
                log::warn!("media: {e}");
            }
        })
        .detach();
    }

    fn dismiss_unless_hovered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DISMISS_GRACE).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !window.is_window_active() && !window.is_window_hovered() {
                    this.close(window, cx);
                }
            });
        }));
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let me = window.window_handle().window_id();
        let slot = slot(cx);
        if slot.handle().is_some_and(|h| h.window_id() == me) {
            slot.clear();
        }
        window.remove_window();
    }

    fn header(&self, t: &Theme, cx: &App) -> AnyElement {
        let store = self.store.read(cx);
        let app = store.app();
        let (title, artist) = text(&self.player, app.map_or(&self.player.identity, |a| &a.name));
        let album = self.player.track.album.as_deref().map(one_line);
        let line = || div().overflow_hidden().whitespace_nowrap().text_ellipsis();
        div()
            .flex()
            .items_center()
            .gap(px(t.shape.gap))
            .child(picture(
                store.art().map(|a| a.panel.clone()),
                app.and_then(|a| a.icon.clone()),
                PANEL_ART,
                t.shape.inner_radius(),
                t.palette.foreground,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(line().font_weight(FontWeight::SEMIBOLD).child(title))
                    .children(artist.map(|artist| line().child(artist)))
                    .children(
                        album.map(|album| {
                            line().text_color(t.palette.muted_foreground).child(album)
                        }),
                    ),
            )
            .into_any_element()
    }

    fn seek_bar(&self, length: Duration, enabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let dragging = self.drag.as_ref();
        let position = if dragging.is_some_and(|p| same_track(p, &self.player)) {
            at(self.slider.read(cx).value(), length)
        } else {
            self.position.min(length)
        };
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .debug_selector(|| "seek".into())
                    .relative()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.drag = Some(this.player.clone())),
                    )
                    .child(self.slider.clone())
                    .when(!enabled, |d| {
                        d.opacity(0.5).child(div().absolute().inset_0().occlude())
                    }),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_xs()
                    .font_features(tabular_figures())
                    .child(format_time(position))
                    .child(format_time(length)),
            )
            .into_any_element()
    }

    fn button(
        &self,
        t: &Theme,
        id: &'static str,
        icon: &'static str,
        enabled: bool,
        command: Command,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        icon_button_state(t, id, icon, false, !enabled)
            .when(enabled, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| this.send(command.clone(), cx)))
            })
            .into_any_element()
    }

    fn players(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let mut players: Vec<_> = store
            .selector()
            .players()
            .map(|p| {
                let app = store.app_of(p);
                let name = one_line(app.as_ref().map_or(&p.identity, |a| &a.name));
                (p.bus.clone(), name, p.track.title.as_deref().map(one_line))
            })
            .collect();
        tell_apart(&mut players);
        let (hover, p) = (t.palette.foreground.opacity(0.12), t.palette);
        div()
            .id("players")
            .flex()
            .gap(px(t.shape.gap))
            .overflow_x_scroll()
            .children(players.into_iter().map(|(bus, name, _)| {
                let shown = bus == self.player.bus;
                div()
                    .id(SharedString::from(&bus))
                    .flex_none()
                    .max_w(px(PLAYER_MAX_W))
                    .px(px(t.shape.padding))
                    .rounded(px(t.shape.radius))
                    .cursor_pointer()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .map(|d| {
                        if shown {
                            d.bg(p.primary).text_color(p.primary_foreground)
                        } else {
                            d.hover(|s| s.bg(hover))
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |s, cx| s.choose(&bus, cx));
                    }))
                    .child(name)
            }))
            .into_any_element()
    }
}

/// Adds the title to the names of players that share theirs. Takes bus, name and title.
fn tell_apart(players: &mut [(String, String, Option<String>)]) {
    let names: Vec<_> = players.iter().map(|(_, name, _)| name.clone()).collect();
    for (_, name, title) in players {
        if let Some(title) = title
            && names.iter().filter(|n| *n == name).count() > 1
        {
            *name = format!("{name} · {title}");
        }
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hovered = window.is_window_hovered();
        if std::mem::replace(&mut self.window_hovered, hovered)
            && !hovered
            && !window.is_window_active()
        {
            self.dismiss_unless_hovered(window, cx);
        }
        let t = cx.theme().clone();
        let controls = controls(
            &self.player,
            self.store.read(cx).selector().players().count(),
        );
        let play_icon = if self.player.status == Status::Playing {
            "icons/pause.svg"
        } else {
            "icons/play.svg"
        };
        let seek_bar = known_length(&self.player)
            .zip(controls.seek)
            .map(|(length, enabled)| self.seek_bar(length, enabled, cx));
        let buttons = [
            self.button(
                &t,
                "previous",
                "icons/previous.svg",
                controls.previous,
                Command::Previous,
                cx,
            ),
            self.button(
                &t,
                "play-pause",
                play_icon,
                controls.play_pause,
                Command::PlayPause,
                cx,
            ),
            self.button(
                &t,
                "next",
                "icons/next.svg",
                controls.next,
                Command::Next,
                cx,
            ),
        ];
        let players = controls.players.then(|| self.players(&t, cx));
        div()
            .size_full()
            .on_children_prepainted(|bounds, window, cx| {
                let Some(h) = bounds.first().map(|b| px(f32::from(b.size.height).ceil())) else {
                    return;
                };
                let target: Size<Pixels> = size(px(WIDTH), h);
                if h > px(0.) && window.bounds().size != target {
                    window.defer(cx, move |window, cx| {
                        window.resize(target);
                        clear_stale_pointer(window, cx);
                    });
                }
            })
            .child(
                div()
                    .w(px(WIDTH))
                    .flex()
                    .flex_col()
                    .gap(px(t.shape.gap))
                    .p(px(t.shape.padding))
                    .rounded(px(t.shape.radius))
                    .border(px(t.shape.border_width))
                    .border_color(t.palette.border)
                    // Not `surface`, which is the colour of the seek bar's track.
                    .bg(t.palette.background)
                    .text_color(t.palette.foreground)
                    .text_sm()
                    .when_some(t.font.clone(), |d, f| d.font_family(f))
                    .track_focus(&self.focus)
                    .key_context(CONTEXT)
                    .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.close(window, cx)))
                    .child(self.header(&t, cx))
                    .children(seek_bar)
                    .child(
                        div()
                            .flex()
                            .justify_center()
                            .gap(px(t.shape.gap))
                            .children(buttons),
                    )
                    .children(players),
            )
    }
}

#[derive(Debug, PartialEq)]
struct Controls {
    previous: bool,
    play_pause: bool,
    next: bool,
    /// Whether the seek bar can be used, or `None` when it is hidden.
    seek: Option<bool>,
    /// Whether to list the players to choose from.
    players: bool,
}

fn controls(p: &Player, players: usize) -> Controls {
    Controls {
        previous: p.can.previous,
        play_pause: match p.status {
            Status::Playing => p.can.pause,
            Status::Paused | Status::Stopped => p.can.play,
        },
        next: p.can.next,
        seek: known_length(p).map(|_| p.can.seek),
        players: players > 1,
    }
}

fn known_length(p: &Player) -> Option<Duration> {
    p.track.length.filter(|length| !length.is_zero())
}

/// Compares more than the track id, because some browsers send the same one for every track.
fn same_track(a: &Player, b: &Player) -> bool {
    let (s, t) = (&a.track, &b.track);
    a.bus == b.bus
        && s.id == t.id
        && s.title == t.title
        && s.artist == t.artist
        && s.album == t.album
}

fn format_time(d: Duration) -> String {
    let secs = d.as_secs();
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn fraction(position: Duration, length: Duration) -> f32 {
    if length.is_zero() {
        return 0.;
    }
    (position.as_secs_f64() / length.as_secs_f64()).min(1.) as f32
}

/// The time at `fraction` of `length`.
fn at(fraction: f32, length: Duration) -> Duration {
    let secs = length.as_secs_f64() * f64::from(fraction.clamp(0., 1.));
    Duration::try_from_secs_f64(secs)
        .unwrap_or_default()
        .min(length)
}

/// `None` unless the track is still the one on which the drag began.
fn seek_command(
    dragged: Option<&str>,
    current: Option<&str>,
    fraction: f32,
    length: Duration,
) -> Option<Command> {
    let track = current.filter(|_| dragged == current)?;
    Some(Command::SetPosition {
        track: track.into(),
        position: at(fraction, length),
    })
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use marka_mpris::{Can, Event, LINGER};

    use super::*;
    use crate::store::tests::player;

    const LENGTH: Duration = Duration::from_secs(200);

    #[test]
    fn times_are_short() {
        let time = |secs| format_time(Duration::from_secs(secs));
        assert_eq!(time(0), "0:00");
        assert_eq!(time(7), "0:07");
        assert_eq!(time(185), "3:05");
        assert_eq!(time(3729), "1:02:09");
    }

    #[test]
    fn seeking_the_same_track_sets_its_position() {
        assert_eq!(
            seek_command(Some("/a"), Some("/a"), 0.5, LENGTH),
            Some(Command::SetPosition {
                track: "/a".into(),
                position: LENGTH / 2,
            })
        );
    }

    #[test]
    fn seeking_needs_the_track_the_drag_began_on() {
        for (dragged, current) in [
            (Some("/a"), Some("/b")),
            (Some("/a"), None),
            (None, Some("/a")),
            (None, None),
        ] {
            assert_eq!(seek_command(dragged, current, 0.5, LENGTH), None);
        }
    }

    #[test]
    fn extreme_times_do_not_panic() {
        for fraction in [f32::NAN, f32::INFINITY, -1., 0., 1.] {
            for length in [Duration::ZERO, LENGTH, Duration::MAX] {
                let cmd = seek_command(Some("/a"), Some("/a"), fraction, length);
                let Some(Command::SetPosition { position, .. }) = cmd else {
                    panic!("{cmd:?}");
                };
                assert!(position <= length);
            }
        }
        assert_eq!(fraction(LENGTH, Duration::ZERO), 0.);
        assert_eq!(fraction(Duration::MAX, LENGTH), 1.);
        assert_eq!(fraction(LENGTH / 4, LENGTH), 0.25);
        format_time(Duration::MAX);
    }

    fn with(status: Status, can: Can, length: Option<Duration>) -> Player {
        let mut p = player("a", status);
        p.can = can;
        p.track.length = length;
        p
    }

    #[test]
    fn unsupported_buttons_are_disabled() {
        let enabled = |status, can| {
            let c = controls(&with(status, can, None), 1);
            [c.previous, c.play_pause, c.next]
        };
        let can = Can::default();
        assert_eq!(enabled(Status::Playing, can), [false; 3]);
        let previous = Can {
            previous: true,
            ..can
        };
        assert_eq!(enabled(Status::Playing, previous), [true, false, false]);
        let next = Can { next: true, ..can };
        assert_eq!(enabled(Status::Playing, next), [false, false, true]);
        let pause = Can { pause: true, ..can };
        assert_eq!(enabled(Status::Playing, pause), [false, true, false]);
        assert_eq!(enabled(Status::Paused, pause), [false; 3]);
        let play = Can { play: true, ..can };
        assert_eq!(enabled(Status::Playing, play), [false; 3]);
        assert_eq!(enabled(Status::Paused, play), [false, true, false]);
    }

    #[test]
    fn seek_bar_needs_a_length() {
        let seek = |can_seek, length| {
            let can = Can {
                seek: can_seek,
                ..Can::default()
            };
            controls(&with(Status::Playing, can, length), 1).seek
        };
        assert_eq!(seek(true, None), None);
        assert_eq!(seek(true, Some(Duration::ZERO)), None);
        assert_eq!(seek(true, Some(LENGTH)), Some(true));
        assert_eq!(seek(false, Some(LENGTH)), Some(false));
    }

    #[test]
    fn players_are_listed_when_there_is_a_choice() {
        let p = player("a", Status::Playing);
        assert!(!controls(&p, 1).players);
        assert!(controls(&p, 2).players);
    }

    fn song(title: &str) -> Player {
        let can = Can {
            seek: true,
            ..Can::default()
        };
        let mut p = with(Status::Playing, can, Some(LENGTH));
        p.track.title = Some(title.into());
        // The same for every song, as some browsers do.
        p.track.id = Some("/track".into());
        p
    }

    fn update(store: &Entity<MediaStore>, p: Player, cx: &mut VisualTestContext) {
        store.update(cx, |s, cx| s.apply(&Event::Updated(p), cx));
        draw(cx);
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx));
        cx.run_until_parked();
    }

    async fn open(
        p: Player,
        cx: &mut TestAppContext,
    ) -> (Entity<MediaStore>, Entity<Panel>, VisualTestContext) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            init(cx);
        });
        let store = cx.new(MediaStore::new);
        store.update(cx, |s, cx| s.apply(&Event::Updated(p.clone()), cx));
        let handle = cx.update(|cx| {
            let store = store.clone();
            cx.open_window(WindowOptions::default(), move |window, cx| {
                cx.new(|cx| Panel::new(store, p, window, cx))
            })
        });
        let handle = handle.await.unwrap();
        cx.update(|cx| slot(cx).set(handle));
        let panel = handle.root(cx).unwrap();
        let mut cx = VisualTestContext::from_window(handle.into(), cx);
        draw(&mut cx);
        (store, panel, cx)
    }

    fn grab(cx: &mut VisualTestContext) -> gpui::Point<Pixels> {
        let at = cx.debug_bounds("seek").unwrap().center();
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        draw(cx);
        at
    }

    fn position(panel: &Entity<Panel>, cx: &VisualTestContext) -> Duration {
        panel.read_with(cx, |p, _| p.position)
    }

    #[gpui::test]
    async fn letting_go_of_the_thumb_seeks(cx: &mut TestAppContext) {
        let (_store, panel, mut cx) = open(song("One"), cx).await;
        let at = grab(&mut cx);
        assert_eq!(position(&panel, &cx), Duration::ZERO);
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        assert_eq!(position(&panel, &cx), LENGTH / 2);
    }

    #[gpui::test]
    async fn letting_go_on_another_track_does_nothing(cx: &mut TestAppContext) {
        let (store, panel, mut cx) = open(song("One"), cx).await;
        // The thumb is already where it is grabbed, so the slider reports no change until it moves.
        panel.update(&mut cx, |p, cx| p.set_position(LENGTH / 2, cx));
        draw(&mut cx);
        let at = grab(&mut cx);
        update(&store, song("Two"), &mut cx);
        cx.simulate_mouse_move(
            at + point(px(20.), px(0.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        assert_eq!(position(&panel, &cx), Duration::ZERO);
        panel.read_with(&cx, |p, cx| assert_eq!(p.slider.read(cx).value(), 0.));
    }

    #[gpui::test]
    async fn drag_ends_when_the_length_goes_away(cx: &mut TestAppContext) {
        let (store, panel, mut cx) = open(song("One"), cx).await;
        let at = grab(&mut cx);
        let mut no_length = song("One");
        no_length.track.length = None;
        update(&store, no_length, &mut cx);
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        update(&store, song("One"), &mut cx);

        panel.update(&mut cx, |p, cx| p.set_position(LENGTH / 4, cx));
        panel.read_with(&cx, |p, cx| assert_eq!(p.slider.read(cx).value(), 0.25));
        draw(&mut cx);
        // Not on the seek bar, where a click would rightly seek.
        cx.simulate_click(point(px(1.), px(1.)), Modifiers::default());
        assert_eq!(position(&panel, &cx), LENGTH / 4);
    }

    #[gpui::test]
    async fn position_is_read_again_once_the_length_is_known(cx: &mut TestAppContext) {
        let mut p = song("One");
        p.status = Status::Paused;
        p.track.length = None;
        let (store, panel, mut cx) = open(p.clone(), cx).await;
        let polling = |cx: &VisualTestContext| {
            panel.read_with(cx, |p, _| !p.polling.as_ref().unwrap().is_ready())
        };
        cx.advance_clock(TICK);
        cx.run_until_parked();
        assert!(!polling(&cx));

        p.track.length = Some(LENGTH);
        update(&store, p, &mut cx);
        assert!(polling(&cx));
    }

    #[gpui::test]
    async fn disabled_seek_bar_ignores_the_pointer(cx: &mut TestAppContext) {
        let mut p = song("One");
        p.can.seek = false;
        let (_store, panel, mut cx) = open(p, cx).await;
        grab(&mut cx);
        panel.read_with(&cx, |p, cx| {
            assert!(p.drag.is_none());
            assert_eq!(p.slider.read(cx).value(), 0.);
        });
    }

    #[gpui::test]
    async fn position_follows_seeks_of_the_shown_player(cx: &mut TestAppContext) {
        let (store, panel, mut cx) = open(song("One"), cx).await;
        let mut seeked = |bus: &str| {
            let event = Event::Seeked {
                bus: bus.into(),
                position: LENGTH / 4,
            };
            store.update(&mut cx, |s, cx| s.apply(&event, cx));
            position(&panel, &cx)
        };
        assert_eq!(seeked("org.mpris.MediaPlayer2.b"), Duration::ZERO);
        assert_eq!(seeked("org.mpris.MediaPlayer2.a"), LENGTH / 4);

        update(&store, song("Two"), &mut cx);
        assert_eq!(position(&panel, &cx), Duration::ZERO);
    }

    #[test]
    fn players_with_the_same_name_show_their_title() {
        let player = |name: &str, title: Option<&str>| {
            (String::new(), name.to_owned(), title.map(str::to_owned))
        };
        let mut players = [
            player("Brave", Some("One")),
            player("mpv", Some("Two")),
            player("Brave", None),
        ];
        tell_apart(&mut players);
        let names = players.map(|(_, name, _)| name);
        assert_eq!(names, ["Brave · One", "mpv", "Brave"]);
    }

    #[gpui::test]
    async fn late_answer_to_an_earlier_seek_is_ignored(cx: &mut TestAppContext) {
        let (store, panel, mut cx) = open(song("One"), cx).await;
        let release = |value, cx: &mut VisualTestContext| {
            panel.update(cx, |p, cx| {
                p.drag = Some(p.player.clone());
                p.seek(value, cx);
            });
        };
        let seeked = |position, cx: &mut VisualTestContext| {
            let event = Event::Seeked {
                bus: "org.mpris.MediaPlayer2.a".into(),
                position,
            };
            store.update(cx, |s, cx| s.apply(&event, cx));
        };
        release(0.25, &mut cx);
        release(0.5, &mut cx);
        seeked(LENGTH / 4, &mut cx);
        assert_eq!(position(&panel, &cx), LENGTH / 2);

        cx.advance_clock(TICK);
        seeked(LENGTH / 4, &mut cx);
        assert_eq!(position(&panel, &cx), LENGTH / 4);
    }

    #[gpui::test]
    async fn position_is_read_only_while_playing(cx: &mut TestAppContext) {
        let (store, panel, mut cx) = open(song("One"), cx).await;
        let polling = |cx: &mut VisualTestContext| {
            for _ in 0..3 {
                cx.advance_clock(TICK);
                cx.run_until_parked();
            }
            panel.read_with(cx, |p, _| !p.polling.as_ref().unwrap().is_ready())
        };
        assert!(polling(&mut cx));

        let mut paused = song("One");
        paused.status = Status::Paused;
        update(&store, paused, &mut cx);
        assert!(!polling(&mut cx));

        update(&store, song("One"), &mut cx);
        assert!(polling(&mut cx));
    }

    #[gpui::test]
    async fn panel_and_its_timer_go_with_the_last_player(cx: &mut TestAppContext) {
        let (store, panel, mut cx) = open(song("One"), cx).await;
        let weak = panel.downgrade();
        drop(panel);
        store.update(&mut cx, |s, cx| {
            s.apply(&Event::Removed("org.mpris.MediaPlayer2.a".into()), cx);
        });
        cx.run_until_parked();
        assert!(weak.upgrade().is_some());
        cx.advance_clock(LINGER);
        cx.run_until_parked();
        cx.cx.update(|cx| {
            assert!(cx.windows().is_empty());
            assert!(slot(cx).handle().is_none());
        });
        assert!(weak.upgrade().is_none());
    }

    #[gpui::test]
    async fn hostile_metadata_is_drawn_without_panics(cx: &mut TestAppContext) {
        let long = "\u{202e}wide\n".repeat(50_000);
        let mut p = song(&long);
        p.identity = long.clone();
        p.track.artist = Some(long.clone());
        p.track.album = Some(long);
        p.track.length = Some(Duration::MAX);
        let (store, _panel, mut cx) = open(p.clone(), cx).await;
        let bus = "org.mpris.MediaPlayer2.b";
        p.bus = bus.into();
        update(&store, p, &mut cx);
        let event = Event::Seeked {
            bus: bus.into(),
            position: Duration::MAX,
        };
        store.update(&mut cx, |s, cx| s.apply(&event, cx));
        draw(&mut cx);
        let bounds = cx.debug_bounds("seek").unwrap();
        assert!(bounds.right() <= px(WIDTH));
    }
}
