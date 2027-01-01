use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, FocusHandle, IntoElement,
    KeyBinding, Render, Subscription, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, actions, div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_ui::pointer::{OUTSIDE, clear_stale_pointer};
use marka_ui::settings_store::{self, SettingsStore};
use marka_ui::slider::{Slider, SliderEvent};
use marka_ui::theme::{ActiveTheme, Theme, ThemeDef, discover};
use marka_ui::widgets::{icon, icon_button};

use crate::State;
use crate::nav::{Section, grouped};
use crate::pages::{
    self, binds::BindsPage, calendar::CalendarPage, clipboard::ClipPage, idle::IdlePage,
    lock::LockPage, session::SessionPage, wallpaper::WallPage,
};

actions!(settings, [Close]);

const CONTEXT: &str = "Settings";
const WIDTH: f32 = 640.;
const SIDEBAR_W: f32 = 200.;

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

pub(crate) fn open(cx: &mut App) -> Task<gpui::Result<WindowHandle<SettingsView>>> {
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
                namespace: "marka.settings".into(),
                layer: Layer::Top,
                anchor: Anchor::TOP | Anchor::LEFT | Anchor::BOTTOM,
                margin: Some((gap, px(0.), gap, gap)),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| SettingsView::new(window, cx)),
    )
}

pub(crate) struct SettingsView {
    section: Section,
    themes: Vec<ThemeDef>,
    focus: FocusHandle,
    night: Entity<Slider>,
    wall: Entity<WallPage>,
    clip: Entity<ClipPage>,
    calendar: Entity<CalendarPage>,
    binds: Entity<BindsPage>,
    lock: Entity<LockPage>,
    idle: Entity<IdlePage>,
    session: Entity<SessionPage>,
    _subscriptions: [Subscription; 2],
    _live: Option<Subscription>,
}

impl SettingsView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        clear_stale_pointer(window, cx);
        let frac = marka_quickmenu::night_frac(settings_store::settings(cx));
        let night = cx.new(|cx| Slider::new(frac, cx));
        let on_slider = cx.subscribe(&night, |_, night, e: &SliderEvent, cx| match *e {
            SliderEvent::Changed(f) => settings_store::preview(cx, |s| {
                marka_quickmenu::set_night_temp(s, f);
            }),
            SliderEvent::Released(_) => {
                settings_store::save(cx);
                let f = marka_quickmenu::night_frac(settings_store::settings(cx));
                night.update(cx, |s, cx| s.set_value(f, cx));
            }
        });
        let on_settings = cx.observe_global::<SettingsStore>(|this, cx| {
            let f = marka_quickmenu::night_frac(settings_store::settings(cx));
            this.night.update(cx, |s, cx| s.set_value(f, cx));
            cx.notify();
        });
        Self {
            section: Section::Appearance,
            themes: discover(),
            focus,
            night,
            wall: cx.new(|_| WallPage::default()),
            clip: cx.new(|_| ClipPage::default()),
            calendar: cx.new(CalendarPage::new),
            binds: cx.new(|_| BindsPage::default()),
            lock: cx.new(LockPage::new),
            idle: cx.new(IdlePage::new),
            session: cx.new(SessionPage::new),
            _subscriptions: [on_slider, on_settings],
            _live: marka_quickmenu::observe_live(cx, |_, cx| cx.notify()),
        }
    }

    fn sidebar(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let p = t.palette;
        let mut col = div()
            .w(px(SIDEBAR_W))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(t.shape.padding));
        for (group, sections) in grouped() {
            col = col.child(
                div()
                    .flex_none()
                    .px(px(t.shape.padding))
                    .pt(px(t.shape.gap))
                    .text_xs()
                    .text_color(p.muted_foreground)
                    .child(group.label()),
            );
            for section in sections
                .into_iter()
                .filter(|s| *s != Section::Session || marka_system::uwsm::installed())
            {
                let active = section == self.section;
                let fg = if active {
                    p.primary_foreground
                } else {
                    p.foreground
                };
                col = col.child(
                    div()
                        .id(section.icon())
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(t.shape.gap))
                        .p(px(t.shape.padding))
                        .rounded(px(t.shape.inner_radius()))
                        .cursor_pointer()
                        .text_sm()
                        .text_color(fg)
                        .map(|d| {
                            if active {
                                d.bg(p.primary)
                            } else {
                                d.hover(|s| s.bg(p.foreground.opacity(0.12)))
                            }
                        })
                        .on_click(cx.listener(move |this, _, _, cx| this.select(section, cx)))
                        .child(icon(section.icon(), fg))
                        .child(section.label()),
                );
            }
        }
        col
    }

    fn select(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        match section {
            Section::Wallpaper => self.wall.update(cx, |page, cx| page.start(cx)),
            Section::Clipboard => self.clip.update(cx, |page, cx| page.start(cx)),
            Section::Calendar => self.calendar.update(cx, |page, cx| page.start(cx)),
            Section::Binds => self.binds.update(cx, |page, cx| page.start(cx)),
            Section::Session => self.session.update(cx, |page, cx| page.start(cx)),
            _ => {}
        }
        cx.notify();
    }

    fn content(&self, t: &Theme, cx: &App) -> AnyElement {
        pages::render(
            self.section,
            &self.themes,
            &self.night,
            &self.wall,
            &self.clip,
            &self.calendar,
            &self.binds,
            &self.lock,
            &self.idle,
            &self.session,
            t,
            cx,
        )
    }
}

pub(crate) fn close_window(window: &mut Window, cx: &mut App) {
    window.remove_window();
    cx.global_mut::<State>().window.clear();
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !window.is_window_hovered() && window.mouse_position() != OUTSIDE {
            clear_stale_pointer(window, cx);
        }
        let t = cx.theme().clone();
        let (p, s) = (t.palette, t.shape);
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .child(div().text_sm().child(self.section.label()))
            .child(icon_button(
                &t,
                "close",
                "icons/close.svg",
                |_, window, cx| close_window(window, cx),
            ));
        div()
            .size_full()
            .flex()
            .gap(px(s.gap))
            .p(px(s.gap))
            .rounded(px(s.radius))
            .border(px(s.border_width))
            .border_color(p.border)
            .bg(p.background)
            .text_color(p.foreground)
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(cx.listener(|_, _: &Close, window, cx| close_window(window, cx)))
            .child(self.sidebar(&t, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(s.gap))
                    .child(header)
                    .child(
                        div()
                            .id("page")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(self.content(&t, cx)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui::TestAppContext;
    use marka_ui::settings_store;

    use super::*;
    use crate::pages::test_util::init;

    #[gpui::test]
    async fn settings_change_notifies_view(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let opening = cx.update(|cx| {
            init(cx, dir.path());
            open(cx)
        });
        let handle = opening.await.unwrap();
        let notified = Rc::new(Cell::new(0));
        cx.update(|cx| {
            let view = handle.entity(cx).unwrap();
            let n = notified.clone();
            cx.observe(&view, move |_, _| n.set(n.get() + 1)).detach();
            settings_store::update(cx, |s| s.dnd = !s.dnd);
        });
        assert_eq!(notified.get(), 1);
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx))
            .unwrap();
    }
}
