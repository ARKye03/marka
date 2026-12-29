use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, ElementId, Entity, IntoElement, Pixels,
    Render, Subscription, Task, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, div, ease_in_out,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_ui::pointer::{OUTSIDE, clear_stale_pointer};
use marka_ui::theme::ActiveTheme;
use marka_ui::window_slot::{self, WindowSlot};

use crate::Services;
use crate::card::{CardMode, card};
use crate::popups::{ANIM, Phase};
use crate::store::Store;

const WIDTH: f32 = 330.;
const SLIDE: f32 = 12.;
/// First-frame guess per card; the window is refitted to the measured stack.
const EST_CARD: f32 = 96.;

fn slot(cx: &mut App) -> &mut WindowSlot<PopupView> {
    &mut cx.global_mut::<Services>().popup
}

/// Opens the popup window while popups exist and removes it once the last one is gone.
pub(crate) fn sync_window(cx: &mut App) {
    if Store::global(cx).read(cx).popups.is_empty() {
        window_slot::close(cx, slot);
        return;
    }
    let s = slot(cx);
    let (handle, pending) = (s.handle(), s.is_pending());
    let alive = handle.is_some_and(|h| cx.windows().iter().any(|w| w.window_id() == h.window_id()));
    if pending || alive {
        return;
    }
    let opening = open(cx);
    window_slot::open(cx, slot, opening, |e, _| {
        log::error!("open notification popups: {e}")
    });
}

fn open(cx: &mut App) -> Task<gpui::Result<WindowHandle<PopupView>>> {
    let store = Store::global(cx);
    let count = store.read(cx).popups.iter().count().max(1);
    let gap = cx.theme().shape.gap;
    let height = px(EST_CARD * count as f32);
    cx.open_window(
        WindowOptions {
            titlebar: None,
            focus: false,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(WIDTH), height),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.notifications".into(),
                layer: Layer::Top,
                anchor: Anchor::TOP | Anchor::RIGHT,
                margin: Some((px(gap), px(gap), px(0.), px(0.))),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            inactive_frame_interval: None,
            ..Default::default()
        },
        move |_, cx| cx.new(|cx| PopupView::new(store, height, cx)),
    )
}

pub(crate) struct PopupView {
    store: Entity<Store>,
    height: Rc<Cell<Pixels>>,
    _observe: Subscription,
}

impl PopupView {
    fn new(store: Entity<Store>, height: Pixels, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&store, |_, _, cx| cx.notify());
        Self {
            store,
            height: Rc::new(Cell::new(height)),
            _observe: observe,
        }
    }
}

/// 0 → 1 over `ANIM`, eased.
fn progress(since: Instant, now: Instant) -> f32 {
    let f = now.saturating_duration_since(since).as_secs_f32() / ANIM.as_secs_f32();
    ease_in_out(f.clamp(0., 1.))
}

impl Render for PopupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.clone();
        let (drops, received) = store.update(cx, |s, _| {
            let ids: Vec<u32> = s.popups.ids().collect();
            let received: Vec<_> = ids
                .into_iter()
                .filter_map(|id| Some((id, s.take_received(id)?)))
                .collect();
            (s.take_pending_drops(), received)
        });
        for image in drops {
            cx.drop_image(image, Some(window));
        }
        for (id, at) in received {
            log::debug!(target: "marka_notifications::perf", "popup {id}: receipt to render {:?}", at.elapsed());
        }

        if !window.is_window_hovered() && window.mouse_position() != OUTSIDE {
            clear_stale_pointer(window, cx);
        }

        let now = cx.background_executor().now();
        let still = cx.reduce_motion();
        let s = store.read(cx);
        if !still && s.popups.animating(now) {
            window.request_animation_frame();
        }
        let t = cx.theme();
        let cards: Vec<AnyElement> = s
            .popups
            .iter()
            .filter_map(|p| {
                let n = s.get(p.id)?;
                let shown = match p.phase {
                    _ if still => 1.,
                    Phase::Entering(t0) => progress(t0, now),
                    Phase::Leaving(t0) => 1. - progress(t0, now),
                    Phase::Shown => 1.,
                };
                Some(
                    div()
                        .id(ElementId::NamedInteger("popup".into(), p.seq))
                        .relative()
                        .top(px(-(1. - shown) * SLIDE))
                        .opacity(shown)
                        .child(card(n, CardMode::Popup, &store, t, cx))
                        .into_any_element(),
                )
            })
            .collect();

        let fitted = self.height.clone();
        div()
            .size_full()
            .text_color(t.palette.foreground)
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            .on_children_prepainted(move |bounds, window, cx| {
                let Some(h) = bounds.first().map(|b| px(f32::from(b.size.height).ceil())) else {
                    return;
                };
                if h <= px(0.) {
                    return;
                }
                fitted.set(h);
                // Against the real size, not the last request: a configure can undo a resize.
                if window.bounds().size.height != h {
                    window.defer(cx, move |window, _| window.resize(size(px(WIDTH), h)));
                }
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(t.shape.gap))
                    .children(cards),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{TestAppContext, VisualTestContext};
    use marka_notifd::model::Urgency;
    use marka_settings::Mode;
    use marka_ui::settings_store;
    use marka_ui::theme::builtin;

    use super::*;
    use crate::store::tests::{note, notified, with_thumb};

    fn setup(cx: &mut TestAppContext) -> (Entity<Store>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let store = cx.update(|cx| {
            settings_store::init(cx, path.join("settings.toml"), path.join("dock.json"));
            marka_ui::theme::apply(cx, builtin(), Mode::Dark);
            let store = cx.new(|_| Store::for_test(path.join("state")));
            Store::set_global(store.clone(), cx);
            cx.set_global(Services::default());
            cx.observe(&store, |_, cx| sync_window(cx)).detach();
            store
        });
        (store, dir)
    }

    fn handle(cx: &mut TestAppContext) -> Option<WindowHandle<PopupView>> {
        cx.update(|cx| slot(cx).handle())
    }

    fn draw(cx: &mut TestAppContext) {
        let h = handle(cx).expect("popup window");
        cx.update_window(h.into(), |_, window, cx| window.draw(cx))
            .unwrap();
    }

    #[gpui::test]
    fn window_follows_popups(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        assert!(handle(cx).is_none());
        store.update(cx, |s, cx| {
            s.on_event(notified(with_thumb(1)), cx);
            s.on_event(notified(note(2, Urgency::Critical)), cx);
        });
        cx.run_until_parked();
        draw(cx);
        cx.advance_clock(ANIM / 2);
        draw(cx);
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);

        store.update(cx, |s, cx| s.hide_popup(2, cx));
        cx.advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        draw(cx);
        cx.advance_clock(ANIM);
        cx.run_until_parked();
        assert!(handle(cx).is_none());
        assert!(cx.update(|cx| cx.windows().is_empty()));

        store.update(cx, |s, cx| {
            s.on_event(notified(note(3, Urgency::Normal)), cx)
        });
        cx.run_until_parked();
        draw(cx);
        assert!(store.read_with(cx, |s, _| s.popups.ids().eq([3])));
    }

    #[gpui::test]
    fn popups_gone_while_opening_leave_no_window(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        store.update(cx, |s, cx| {
            s.on_event(notified(note(1, Urgency::Normal)), cx)
        });
        while cx.windows().is_empty() {
            assert!(cx.tick());
        }
        assert!(cx.update(|cx| slot(cx).is_pending()));
        let opened = cx.update(|cx| cx.windows());
        store.update(cx, |s, cx| {
            s.on_event(notified(note(2, Urgency::Normal)), cx)
        });
        assert_eq!(cx.update(|cx| cx.windows()), opened);

        store.update(cx, |s, cx| s.set_center_open(true, cx));
        cx.run_until_parked();
        assert!(handle(cx).is_none());
        assert!(cx.update(|cx| cx.windows().is_empty()));
    }

    fn fitted(cx: &mut TestAppContext) -> Pixels {
        let h = handle(cx).unwrap();
        h.read_with(cx, |v, _| v.height.get()).unwrap()
    }

    #[gpui::test]
    fn height_follows_stack(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        store.update(cx, |s, cx| {
            s.on_event(notified(note(1, Urgency::Normal)), cx);
            s.on_event(notified(note(2, Urgency::Normal)), cx);
        });
        cx.run_until_parked();
        draw(cx);
        let two = fitted(cx);
        store.update(cx, |s, cx| s.hide_popup(2, cx));
        cx.advance_clock(ANIM);
        cx.run_until_parked();
        draw(cx);
        let one = fitted(cx);
        assert!(one > px(0.) && one < two, "{one:?} < {two:?}");
    }

    fn tall(id: u32) -> marka_notifd::model::Notification {
        let mut n = note(id, Urgency::Normal);
        n.body = marka_notifd::markup::parse(
            "line one of a long body that wraps\nline two\nline three\nline four",
        );
        n.actions = vec![("ok".into(), "OK".into()), ("no".into(), "No".into())];
        n
    }

    #[gpui::test]
    fn single_tall_card_grows_window(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        store.update(cx, |s, cx| s.on_event(notified(tall(1)), cx));
        cx.run_until_parked();
        draw(cx);
        cx.run_until_parked();
        draw(cx);
        let h = fitted(cx);
        assert!(h > px(EST_CARD), "{h:?} > {EST_CARD}");
    }

    fn window_height(cx: &mut TestAppContext) -> Pixels {
        let h = handle(cx).unwrap();
        cx.update_window(h.into(), |_, window, _| window.bounds().size.height)
            .unwrap()
    }

    /// The compositor's first configure can carry the initial guess after we asked for more.
    #[gpui::test]
    fn refits_after_configure_overrides_size(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        store.update(cx, |s, cx| s.on_event(notified(tall(1)), cx));
        cx.run_until_parked();
        draw(cx);
        cx.run_until_parked();
        let content = fitted(cx);
        assert!(content > px(EST_CARD));
        let h = handle(cx).unwrap();
        VisualTestContext::from_window(h.into(), cx).simulate_resize(size(px(WIDTH), px(EST_CARD)));
        cx.run_until_parked();
        draw(cx);
        cx.run_until_parked();
        assert_eq!(window_height(cx), content);
    }

    #[gpui::test]
    fn replaced_with_short_card_shrinks(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        store.update(cx, |s, cx| s.on_event(notified(tall(1)), cx));
        cx.run_until_parked();
        draw(cx);
        let tall_h = fitted(cx);
        store.update(cx, |s, cx| {
            s.on_event(notified(note(1, Urgency::Normal)), cx)
        });
        cx.run_until_parked();
        draw(cx);
        let short_h = fitted(cx);
        assert!(
            short_h > px(0.) && short_h < tall_h,
            "{short_h:?} < {tall_h:?}"
        );
        assert!(short_h < px(EST_CARD), "{short_h:?} < {EST_CARD}");
    }

    #[gpui::test]
    fn render_drains_store_queues(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        store.update(cx, |s, cx| s.on_event(notified(with_thumb(1)), cx));
        cx.run_until_parked();
        draw(cx);
        store.update(cx, |s, cx| s.on_event(notified(with_thumb(1)), cx));
        cx.run_until_parked();
        draw(cx);
        let left = store.update(cx, |s, _| {
            (s.take_pending_drops().len(), s.take_received(1))
        });
        assert_eq!(left.0, 0);
        assert!(left.1.is_none());
    }
}
