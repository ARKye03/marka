use gpui::{
    AnyElement, App, AppContext as _, Bounds, ClickEvent, Context, ElementId, FocusHandle,
    IntoElement, KeyBinding, Pixels, Point, Render, ScrollDelta, ScrollEvent, SharedString, Size,
    Subscription, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, actions, div, img,
    layer_shell::{Anchor as Edge, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size, svg,
};
use marka_sni::{Host, ItemId, Orientation, ScrollAccum, Status};
use marka_ui::pointer::clear_stale_pointer;
use marka_ui::slider::PX_PER_NOTCH;
use marka_ui::theme::{ActiveTheme, BAR_HEIGHT, Shape};

use crate::icon::{ICON_PX, TrayIcon};
use crate::menu::MenuView;
use crate::model::{Entry, Tray};
use crate::{Anchor, Services, right_margin};

actions!(tray, [Close]);

const CONTEXT: &str = "Tray";
const COLS: usize = 4;
const CELL: f32 = 40.;
const LINE: f32 = 20.;
const TOOLTIP_MAX_W: f32 = 280.;
// Matches the scroll step SNI expects: one wheel notch.
const NOTCH: f32 = 120.;

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

pub(crate) enum Page {
    Grid,
    Menu(MenuView),
}

fn chrome(s: &Shape) -> f32 {
    2. * (s.gap + s.border_width)
}

fn grid_width(s: &Shape) -> f32 {
    COLS as f32 * CELL + (COLS - 1) as f32 * s.gap + chrome(s)
}

fn grid_height(entries: usize, s: &Shape) -> f32 {
    let body = match entries.div_ceil(COLS) {
        0 => LINE,
        rows => rows as f32 * CELL + (rows - 1) as f32 * s.gap,
    };
    body + chrome(s)
}

/// Screen position of the panel's top-left corner, as laid out by its margins.
pub(crate) fn panel_origin(a: Anchor, gap: f32, panel_w: f32) -> (f32, f32) {
    (
        (a.viewport_w - right_margin(a, gap) - panel_w).max(0.),
        BAR_HEIGHT + gap,
    )
}

pub(crate) fn open(cx: &mut App) -> gpui::Result<WindowHandle<TrayPanel>> {
    let (tray, anchor) = {
        let s = cx.global::<Services>();
        (s.tray.clone(), s.anchor)
    };
    let shape = cx.theme().shape;
    let gap = px(shape.gap);
    let entries = tray.read(cx).entries.len();
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(grid_width(&shape)), px(grid_height(entries, &shape))),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.tray".into(),
                layer: Layer::Top,
                anchor: Edge::TOP | Edge::RIGHT,
                margin: Some((gap, px(right_margin(anchor, shape.gap)), px(0.), px(0.))),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| TrayPanel::new(tray, window, cx)),
    )
}

enum Act {
    Activate(i32, i32),
    Secondary(i32, i32),
    Context(i32, i32),
    Scroll(i32, Orientation),
}

async fn perform(host: Host, id: ItemId, act: Act) -> Result<(), String> {
    match act {
        Act::Activate(x, y) => host.activate(&id, x, y).await,
        Act::Secondary(x, y) => host.secondary_activate(&id, x, y).await,
        Act::Context(x, y) => host.context_menu(&id, x, y).await,
        Act::Scroll(delta, o) => host.scroll(&id, delta, o).await,
    }
}

pub(crate) struct TrayPanel {
    tray: gpui::Entity<Tray>,
    page: Page,
    scroll: ScrollAccum,
    focus: FocusHandle,
    /// Deactivation closes only after the first activation: one can arrive on map
    /// before the compositor grants focus.
    was_active: bool,
    _subscriptions: [Subscription; 2],
}

impl TrayPanel {
    fn new(tray: gpui::Entity<Tray>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        clear_stale_pointer(window, cx);
        let subscriptions = [
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.was_active = true;
                } else if this.was_active {
                    this.close(window, cx);
                }
            }),
            cx.observe(&tray, |_, _, cx| cx.notify()),
        ];
        Self {
            tray,
            page: Page::Grid,
            scroll: ScrollAccum::default(),
            focus,
            was_active: false,
            _subscriptions: subscriptions,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let me = window.window_handle().window_id();
        let services = cx.global_mut::<Services>();
        if services.panel.is_some_and(|h| h.window_id() == me) {
            services.panel = None;
        }
        window.remove_window();
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
    }

    fn act(&self, id: ItemId, act: Act, cx: &mut Context<Self>) {
        let Some(host) = self.tray.read(cx).host.clone() else {
            return;
        };
        cx.spawn(async move |_, _| {
            if let Err(e) = perform(host, id, act).await {
                log::warn!("tray: {e}");
            }
        })
        .detach();
    }

    /// Click position in panel coordinates to screen coordinates.
    fn screen_pos(&self, pos: Point<Pixels>, window: &Window, cx: &App) -> (i32, i32) {
        let anchor = cx.global::<Services>().anchor;
        let (ox, oy) = panel_origin(
            anchor,
            cx.theme().shape.gap,
            f32::from(window.bounds().size.width),
        );
        (
            (ox + f32::from(pos.x)).round() as i32,
            (oy + f32::from(pos.y)).round() as i32,
        )
    }

    pub(crate) fn open_menu(
        &mut self,
        id: ItemId,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (x, y) = self.screen_pos(pos, window, cx);
        self.act(id, Act::Context(x, y), cx);
    }

    fn width(&self, s: &Shape) -> f32 {
        match &self.page {
            Page::Grid | Page::Menu(_) => grid_width(s),
        }
    }

    fn cell(&self, ix: usize, e: &Entry, cx: &Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let (id, is_menu) = (e.item.id.clone(), e.item.is_menu);
        let icon = match &e.icons.attention {
            Some(a) if e.item.status == Status::NeedsAttention => a,
            _ => &e.icons.icon,
        };
        let tip = SharedString::from(e.item.tooltip_text());
        let (click_id, aux_id, scroll_id) = (id.clone(), id.clone(), id);
        div()
            .id(ElementId::NamedInteger("tray-item".into(), ix as u64))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(CELL))
            .rounded(px(t.shape.inner_radius().max(4.)))
            .cursor_pointer()
            .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into())
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                if !ev.standard_click() {
                    return;
                }
                if is_menu {
                    this.open_menu(click_id.clone(), ev.position(), window, cx);
                } else {
                    let (x, y) = this.screen_pos(ev.position(), window, cx);
                    this.act(click_id.clone(), Act::Activate(x, y), cx);
                }
            }))
            .on_aux_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                if ev.is_secondary() {
                    this.open_menu(aux_id.clone(), ev.position(), window, cx);
                } else if ev.is_middle_click() {
                    let (x, y) = this.screen_pos(ev.position(), window, cx);
                    this.act(aux_id.clone(), Act::Secondary(x, y), cx);
                }
            }))
            .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
                let (dx, dy) = match ev.delta {
                    ScrollDelta::Lines(p) => (p.x * NOTCH, p.y * NOTCH),
                    ScrollDelta::Pixels(p) => (
                        f32::from(p.x) / PX_PER_NOTCH * NOTCH,
                        f32::from(p.y) / PX_PER_NOTCH * NOTCH,
                    ),
                };
                for (delta, o) in this.scroll.push(dx, dy) {
                    this.act(scroll_id.clone(), Act::Scroll(delta, o), cx);
                }
            }))
            .child(icon_element(icon, ICON_PX as f32, t.palette.foreground))
            .when_some(e.icons.overlay.as_ref(), |d, o| {
                d.child(
                    div()
                        .absolute()
                        .right(px((CELL - ICON_PX as f32) / 2.))
                        .bottom(px((CELL - ICON_PX as f32) / 2.))
                        .child(icon_element(o, ICON_PX as f32 / 2., t.palette.foreground)),
                )
            })
    }

    fn grid(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let tray = self.tray.read(cx);
        if tray.entries.is_empty() {
            return div()
                .h(px(LINE))
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(t.palette.muted_foreground)
                .child("No tray apps")
                .into_any_element();
        }
        let rows: Vec<AnyElement> = tray
            .entries
            .chunks(COLS)
            .enumerate()
            .map(|(r, chunk)| {
                div()
                    .flex()
                    .gap(px(t.shape.gap))
                    .children(
                        chunk
                            .iter()
                            .enumerate()
                            .map(|(c, e)| self.cell(r * COLS + c, e, cx)),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(t.shape.gap))
            .children(rows)
            .into_any_element()
    }
}

fn icon_element(icon: &TrayIcon, side: f32, color: gpui::Hsla) -> AnyElement {
    let generic = move || {
        svg()
            .path("icons/tray.svg")
            .size_full()
            .text_color(color)
            .into_any_element()
    };
    let inner = match icon {
        TrayIcon::Path(p) => img(p.clone())
            .size_full()
            .with_fallback(generic)
            .into_any_element(),
        TrayIcon::Image(i) => img(i.clone()).size_full().into_any_element(),
        TrayIcon::Fallback => generic(),
    };
    div()
        .size(px(side))
        .flex_none()
        .child(inner)
        .into_any_element()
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
            .overflow_hidden()
            .text_ellipsis()
            .child(self.0.clone())
    }
}

impl Render for TrayPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for image in self
            .tray
            .update(cx, |t, _| std::mem::take(&mut t.pending_drops))
        {
            cx.drop_image(image, Some(window));
        }
        let t = cx.theme().clone();
        let want_w = px(self.width(&t.shape));
        let body = match &self.page {
            Page::Grid | Page::Menu(_) => self.grid(cx),
        };
        div()
            .size_full()
            .on_children_prepainted(move |bounds, window, cx| {
                let Some(h) = bounds.first().map(|b| px(f32::from(b.size.height).ceil())) else {
                    return;
                };
                let target: Size<Pixels> = size(want_w, h);
                if h > px(0.) && window.bounds().size != target {
                    window.defer(cx, move |window, cx| {
                        window.resize(target);
                        clear_stale_pointer(window, cx);
                    });
                }
            })
            .child(
                div()
                    .w(want_w)
                    .flex()
                    .flex_col()
                    .p(px(t.shape.gap))
                    .rounded(px(t.shape.radius))
                    .border(px(t.shape.border_width))
                    .border_color(t.palette.border)
                    .bg(t.palette.background)
                    .text_color(t.palette.foreground)
                    .when_some(t.font.clone(), |d, f| d.font_family(f))
                    .track_focus(&self.focus)
                    .key_context(CONTEXT)
                    .on_action(cx.listener(|this, _: &Close, window, cx| this.escape(window, cx)))
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_follows_margin() {
        let a = Anchor {
            button_right: 1800.,
            viewport_w: 1920.,
        };
        assert_eq!(
            panel_origin(a, 8., 200.),
            (1920. - 120. - 200., BAR_HEIGHT + 8.)
        );
        assert_eq!(panel_origin(Anchor::default(), 8., 200.).0, 0.);
    }
}
