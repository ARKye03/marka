use std::time::Duration;

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, IntoElement, KeyBinding, Pixels,
    Render, Size, Subscription, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, actions, canvas, div,
    layer_shell::{Anchor as Edge, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_ui::pointer::clear_stale_pointer;
use marka_ui::popover::menu_label;
use marka_ui::theme::ActiveTheme;
use marka_ui::widgets::{icon, pill};

use crate::state::{Privacy, Row};
use crate::{Anchor, Services};

actions!(privacy, [Close]);

const CONTEXT: &str = "Privacy";
const WIDTH: f32 = 208.;
const ROW_H: f32 = 28.;
/// Focus follows the mouse, so crossing a tiled window on the way to the popover
/// deactivates it; it closes only if the pointer is still away after this.
const DISMISS_GRACE: Duration = Duration::from_millis(400);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

fn by_kind(rows: &[Row]) -> impl Iterator<Item = &[Row]> {
    rows.chunk_by(|a, b| a.kind == b.kind)
}

pub(crate) struct PrivacyButton {
    state: Entity<Privacy>,
    _sub: Subscription,
}

impl PrivacyButton {
    pub fn new(state: Entity<Privacy>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&state, |_, _, cx| cx.notify());
        Self { state, _sub: sub }
    }
}

impl Render for PrivacyButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let icons = by_kind(self.state.read(cx).rows())
            .map(|rows| icon(rows[0].icon, t.palette.destructive))
            .collect::<Vec<_>>();
        let anchor = canvas(
            |bounds, window, cx| {
                cx.global_mut::<Services>().anchor = Anchor {
                    button_right: f32::from(bounds.right()),
                    viewport_w: f32::from(window.viewport_size().width),
                };
            },
            |_, _, _, _| (),
        )
        .absolute()
        .size_full();
        pill(&t)
            .id("privacy")
            .relative()
            .gap(px(t.shape.gap))
            .cursor_pointer()
            .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
            // Deferred: it opens or closes a window from inside the bar's dispatch.
            .on_click(|_, _, cx| cx.defer(crate::toggle_popover))
            .children(icons)
            .child(anchor)
    }
}

pub(crate) fn open_popover(cx: &mut App) -> Task<gpui::Result<WindowHandle<Menu>>> {
    let anchor = cx.global::<Services>().anchor;
    let state = crate::state(cx);
    let shape = cx.theme().shape;
    let margin = (anchor.viewport_w - anchor.button_right).max(shape.gap);
    let lines = {
        let rows = state.read(cx).rows();
        rows.len() + by_kind(rows).count()
    };
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                // A first guess; the menu fits the window to its content once it is laid out.
                size: size(px(WIDTH), px(lines as f32 * ROW_H)),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.privacy".into(),
                layer: Layer::Top,
                anchor: Edge::TOP | Edge::RIGHT,
                margin: Some((px(shape.gap), px(margin), px(0.), px(0.))),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Menu::new(state, window, cx)),
    )
}

pub(crate) struct Menu {
    state: Entity<Privacy>,
    focus: FocusHandle,
    /// Deactivation closes only after the first activation: one can arrive on map
    /// before the compositor grants focus.
    was_active: bool,
    window_hovered: bool,
    dismiss_task: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl Menu {
    fn new(state: Entity<Privacy>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        clear_stale_pointer(window, cx);
        let subscriptions = [
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.was_active = true;
                    this.dismiss_task = None;
                } else if this.was_active {
                    this.dismiss_unless_hovered(window, cx);
                }
            }),
            cx.observe(&state, |_, _, cx| cx.notify()),
        ];
        Self {
            state,
            focus,
            was_active: false,
            window_hovered: false,
            dismiss_task: None,
            _subscriptions: subscriptions,
        }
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
        let s = cx.global_mut::<Services>();
        if s.popover.handle().is_some_and(|h| h.window_id() == me) {
            s.popover.clear();
        }
        window.remove_window();
    }
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hovered = window.is_window_hovered();
        if std::mem::replace(&mut self.window_hovered, hovered)
            && !hovered
            && !window.is_window_active()
        {
            self.dismiss_unless_hovered(window, cx);
        }
        let t = cx.theme().clone();
        let mut lines = vec![];
        for rows in by_kind(self.state.read(cx).rows()) {
            lines.push(menu_label(&t, rows[0].kind.label()).into_any_element());
            lines.extend(rows.iter().map(|row| {
                div()
                    .px(px(t.shape.padding))
                    .py(px(t.shape.gap))
                    .truncate()
                    .child(row.name.clone())
                    .into_any_element()
            }));
        }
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
                    .bg(t.palette.surface)
                    .text_color(t.palette.foreground)
                    .text_sm()
                    .when_some(t.font.clone(), |d, f| d.font_family(f))
                    .track_focus(&self.focus)
                    .key_context(CONTEXT)
                    .on_action(cx.listener(|this, _: &Close, window, cx| this.close(window, cx)))
                    .children(lines),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::{Device, User, active, install, toggle_popover};

    fn setup(cx: &mut TestAppContext) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            install(cx);
        });
    }

    fn set_users(cx: &mut TestAppContext, devices: &[Device]) {
        let users = devices
            .iter()
            .map(|device| User {
                device: *device,
                app_name: "Brave".into(),
                icon: None,
                pid: Some(1),
            })
            .collect();
        cx.update(|cx| crate::state(cx).update(cx, |s, cx| s.set_users(users, cx)));
        cx.run_until_parked();
    }

    fn windows(cx: &mut TestAppContext) -> usize {
        cx.update(|cx| cx.windows().len())
    }

    #[gpui::test]
    fn popover_closes_when_use_ends(cx: &mut TestAppContext) {
        setup(cx);
        set_users(cx, &[Device::Camera, Device::Screen]);
        cx.update(toggle_popover);
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);
        set_users(cx, &[Device::Camera]);
        cx.advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);
        set_users(cx, &[]);
        cx.advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
        assert!(cx.update(|cx| cx.global::<Services>().popover.handle().is_none()));
    }

    #[gpui::test]
    fn popover_toggles_and_needs_something_to_list(cx: &mut TestAppContext) {
        setup(cx);
        cx.update(toggle_popover);
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
        set_users(cx, &[Device::Camera]);
        for open in [1, 0] {
            cx.update(toggle_popover);
            cx.run_until_parked();
            assert_eq!(windows(cx), open);
        }
    }

    #[gpui::test]
    fn button_has_an_icon_per_kind(cx: &mut TestAppContext) {
        setup(cx);
        assert!(!cx.update(|cx| active(cx)));
        set_users(cx, &[Device::Camera, Device::Screen]);
        assert!(cx.update(|cx| active(cx)));
        let handle = cx.add_window(|_, cx| PrivacyButton::new(crate::state(cx), cx));
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx))
            .unwrap();
        let anchor = cx.update(|cx| cx.global::<Services>().anchor);
        assert!(anchor.viewport_w > 0.);
        let icons: Vec<_> = cx.update(|cx| {
            by_kind(crate::state(cx).read(cx).rows())
                .map(|rows| rows[0].icon)
                .collect()
        });
        assert_eq!(icons, ["icons/camera.svg", "icons/capture-screen.svg"]);
    }
}
