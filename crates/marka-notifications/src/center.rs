use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, ElementId, Entity, FocusHandle, IntoElement,
    KeyBinding, Render, Subscription, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, actions, div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_i18n::{Msg, tr};
use marka_ui::pointer::{OUTSIDE, clear_stale_pointer};
use marka_ui::theme::{self, ActiveTheme};
use marka_ui::widgets::{icon, icon_button};

use crate::Services;
use crate::calendar::Calendar;
use crate::card::{CardMode, card};
use crate::store::Store;

actions!(notification_center, [Close]);

const CONTEXT: &str = "NotificationCenter";
const WIDTH: f32 = 400.;

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

pub(crate) fn open(cx: &mut App) -> Task<gpui::Result<WindowHandle<CenterView>>> {
    let store = Store::global(cx);
    let gap = px(cx.theme().shape.gap);
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                // Height 0: compositor picks it, since the surface is anchored TOP | BOTTOM.
                size: size(px(WIDTH), px(0.)),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.notification-center".into(),
                layer: Layer::Top,
                anchor: Anchor::TOP | Anchor::RIGHT | Anchor::BOTTOM,
                margin: Some((gap, gap, gap, px(0.))),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| CenterView::new(store, window, cx)),
    )
}

pub struct CenterView {
    store: Entity<Store>,
    calendar: Entity<Calendar>,
    focus: FocusHandle,
    _observe: Subscription,
}

impl CenterView {
    fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let observe = cx.observe(&store, |_, _, cx| cx.notify());
        let client = cx.global::<Services>().calendar.clone();
        Self {
            store,
            // A fresh calendar per open starts on the current month.
            calendar: cx.new(|cx| Calendar::connected(client, cx)),
            focus,
            _observe: observe,
        }
    }
}

impl Render for CenterView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.clone();
        for image in store.update(cx, |s, _| s.take_pending_drops()) {
            cx.drop_image(image, Some(window));
        }

        if !window.is_window_hovered() && window.mouse_position() != OUTSIDE {
            clear_stale_pointer(window, cx);
        }

        let on_close = cx.listener(|_, _: &Close, window, cx| {
            window.remove_window();
            cx.global_mut::<Services>().center.clear();
            Store::global(cx).update(cx, |s, cx| s.set_center_open(false, cx));
        });
        let t = cx.theme().clone();
        let (p, s) = (t.palette, t.shape);
        let items = store.read(cx).history.items();
        let empty = items.is_empty();
        let cards: Vec<AnyElement> = items
            .iter()
            .map(|n| {
                div()
                    .id(ElementId::NamedInteger("center".into(), n.id.into()))
                    .child(card(n, CardMode::Center, &store, &t, cx))
                    .into_any_element()
            })
            .collect();

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .child(div().text_sm().child(tr(Msg::NotificationsTitle)))
            .when(!empty, |d| {
                let store = store.clone();
                d.child(icon_button(
                    &t,
                    "clear",
                    "icons/trash.svg",
                    move |_, _, cx| store.update(cx, |s, cx| s.clear(cx)),
                ))
            });

        let list = div()
            .id("list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .when(empty, |d| {
                d.flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(s.gap))
                    .child(icon("icons/bell.svg", p.muted_foreground).size(px(theme::ICON * 3.)))
                    .child(
                        div()
                            .text_sm()
                            .text_color(p.muted_foreground)
                            .child(tr(Msg::NotificationsEmpty)),
                    )
            })
            .when(!empty, |d| {
                d.child(div().flex().flex_col().gap(px(s.gap)).children(cards))
            });

        let panel = |d: gpui::Div| {
            d.p(px(s.gap))
                .rounded(px(s.radius))
                .border(px(s.border_width))
                .border_color(p.border)
                .bg(p.background)
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(s.gap))
            .text_color(p.foreground)
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(on_close)
            .child(
                panel(div())
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(s.gap))
                    .child(header)
                    .child(list),
            )
            .child(panel(div()).flex_none().child(self.calendar.clone()))
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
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
            bind_keys(cx);
            store
        });
        (store, dir)
    }

    fn draw(cx: &mut TestAppContext, h: WindowHandle<CenterView>) {
        cx.update_window(h.into(), |_, window, cx| window.draw(cx))
            .unwrap();
    }

    #[gpui::test]
    fn center_open_follows_the_toggle(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        let is_open = |cx: &mut TestAppContext| store.read_with(cx, |s, _| s.center_open);
        cx.update(crate::toggle);
        assert!(is_open(cx));
        cx.update(crate::toggle);
        assert!(!is_open(cx));
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.windows().is_empty()));

        cx.update(crate::toggle);
        cx.update(crate::close);
        assert!(!is_open(cx));
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.windows().is_empty()));

        cx.update(crate::toggle);
        cx.run_until_parked();
        assert!(is_open(cx));
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);
    }

    #[gpui::test]
    fn center_closed_by_the_compositor_lets_popups_show_again(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        cx.update(crate::follow_center);
        cx.update(crate::toggle);
        cx.run_until_parked();
        assert!(store.read_with(cx, |s, _| s.center_open));
        let center = cx.windows()[0];
        cx.update_window(center, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        assert!(!store.read_with(cx, |s, _| s.center_open));
    }

    #[gpui::test]
    async fn renders_history_and_drains_drops(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        let h = cx.update(open).await.unwrap();
        draw(cx, h);
        store.update(cx, |s, cx| {
            s.set_center_open(true, cx);
            s.on_event(notified(with_thumb(1)), cx);
            s.on_event(notified(note(2, Urgency::Normal)), cx);
        });
        cx.run_until_parked();
        draw(cx, h);
        store.update(cx, |s, cx| s.dismiss(1, cx));
        cx.run_until_parked();
        draw(cx, h);
        assert!(store.update(cx, |s, _| s.take_pending_drops()).is_empty());

        store.update(cx, |s, cx| s.clear(cx));
        cx.run_until_parked();
        draw(cx, h);
        assert!(store.read_with(cx, |s, _| s.history.items().is_empty()));
    }
}
