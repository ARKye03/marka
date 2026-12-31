use std::time::{Duration, SystemTime};

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, IntoElement, KeyBinding,
    MouseButton, Pixels, Render, Size, Subscription, Task, Window, WindowBackgroundAppearance,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, actions, canvas, div,
    layer_shell::{Anchor as Edge, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_i18n::{Msg, tr};
use marka_ui::pointer::clear_stale_pointer;
use marka_ui::popover::{menu_item, menu_label};
use marka_ui::theme::ActiveTheme;
use marka_ui::widgets::icon_button_state;

use crate::state::{CaffeineState, Preset};
use crate::{Anchor, Services};

actions!(caffeine, [Close]);

const CONTEXT: &str = "Caffeine";
// Fits the longest status label ("Se apaga en 1 h 59 min", ~22 chars at text_sm); labels are never truncated.
const WIDTH: f32 = 208.;
const ROW_H: f32 = 28.;
/// Focus follows the mouse, so crossing a tiled window on the way to the popover
/// deactivates it; it closes only if the pointer is still away after this.
const DISMISS_GRACE: Duration = Duration::from_millis(400);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

pub(crate) struct CaffeineButton {
    model: Entity<CaffeineState>,
    _sub: Subscription,
}

impl CaffeineButton {
    pub fn new(model: Entity<CaffeineState>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&model, |_, _, cx| cx.notify());
        Self { model, _sub: sub }
    }
}

impl Render for CaffeineButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let (active, available) = {
            let state = self.model.read(cx);
            (state.is_active(), state.is_available())
        };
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
        icon_button_state(&t, "coffee", "icons/coffee.svg", active, !available)
            .when(available, |b| {
                // Deferred: both paths open or close a window from inside the bar's dispatch.
                b.on_click(|_, _, cx| {
                    cx.defer(|cx| {
                        crate::close_popover(cx);
                        crate::toggle(cx);
                    })
                })
                .on_mouse_down(MouseButton::Right, |_, _, cx| {
                    cx.defer(crate::toggle_popover)
                })
            })
            .child(anchor)
    }
}

fn menu_height(rows: usize, gap: f32, padding: f32, border: f32) -> f32 {
    rows as f32 * ROW_H + rows.saturating_sub(1) as f32 * gap + 2. * (padding + border)
}

pub(crate) fn open_popover(cx: &mut App) -> Task<gpui::Result<WindowHandle<Menu>>> {
    let anchor = cx.global::<Services>().anchor;
    let model = crate::model(cx);
    let shape = cx.theme().shape;
    let margin = (anchor.viewport_w - anchor.button_right).max(shape.gap);
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(
                    px(WIDTH),
                    px(menu_height(
                        Preset::ALL.len() + 1,
                        shape.gap,
                        shape.padding,
                        shape.border_width,
                    )),
                ),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.caffeine".into(),
                layer: Layer::Top,
                anchor: Edge::TOP | Edge::RIGHT,
                margin: Some((px(shape.gap), px(margin), px(0.), px(0.))),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Menu::new(model, window, cx)),
    )
}

pub(crate) struct Menu {
    model: Entity<CaffeineState>,
    focus: FocusHandle,
    /// Deactivation closes only after the first activation: one can arrive on map
    /// before the compositor grants focus.
    was_active: bool,
    window_hovered: bool,
    dismiss_task: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl Menu {
    pub(crate) fn new(
        model: Entity<CaffeineState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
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
            cx.observe(&model, |_, _, cx| cx.notify()),
        ];
        Self {
            model,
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

    pub(crate) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        let state = *self.model.read(cx);
        let mut rows = vec![menu_label(&t, state.label(SystemTime::now())).into_any_element()];
        for preset in Preset::ALL {
            rows.push(
                menu_item(
                    &t,
                    preset.label(),
                    preset.label(),
                    false,
                    cx.listener(move |this, _, window, cx| {
                        crate::start(cx, preset);
                        this.close(window, cx);
                    }),
                )
                .into_any_element(),
            );
        }
        if state.is_active() {
            rows.push(
                menu_item(
                    &t,
                    "caffeine-off",
                    tr(Msg::CaffeineTurnOff),
                    false,
                    cx.listener(|this, _, window, cx| {
                        crate::stop(cx);
                        this.close(window, cx);
                    }),
                )
                .into_any_element(),
            );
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
                    .children(rows),
            )
    }
}
