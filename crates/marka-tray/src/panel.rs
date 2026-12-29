use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, AsyncApp, Bounds, ClickEvent, Context, ElementId,
    FocusHandle, IntoElement, KeyBinding, Pixels, Point, Render, RenderImage, ScrollDelta,
    ScrollEvent, SharedString, Size, Subscription, Task, WeakEntity, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, actions,
    div,
    layer_shell::{Anchor as Edge, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_i18n::{Msg, tr};
use marka_sni::{Host, ItemId, MenuClient, MenuNode, MenuUpdate, Orientation, ScrollAccum, Status};
use marka_ui::pointer::clear_stale_pointer;
use marka_ui::theme::{ActiveTheme, BAR_HEIGHT, Shape};
use marka_ui::widgets::icon_button;
use smol::stream::StreamExt;

use crate::icon::{ICON_PX, TrayIcon, icon_element};
use crate::menu::{
    Load, MenuView, ROW_H, item_gone, missing_icons, resolve_menu_icon, row, separator,
};
use crate::model::{Entry, Tray};
use crate::{Services, right_margin, tip};

actions!(tray, [Close]);

const CONTEXT: &str = "Tray";

/// Focus follows the mouse, so crossing a tiled window on the way to the panel
/// deactivates it; it closes only if the pointer is still away after this.
const DISMISS_GRACE: Duration = Duration::from_millis(400);
const COLS: usize = 4;
const CELL: f32 = 40.;
const LINE: f32 = 20.;
const MENU_W: f32 = 280.;
const MENU_MAX_H: f32 = 480.;
const TOOLTIP_DELAY: Duration = Duration::from_millis(500);
// Matches the scroll step SNI expects: one wheel notch.
const NOTCH: f32 = 120.;

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

pub(crate) enum Page {
    Grid,
    Menu(Box<MenuView>),
}

enum Change {
    Layout(Result<MenuNode, String>),
    Patch(
        Vec<(i32, HashMap<String, zbus::zvariant::OwnedValue>)>,
        Vec<(i32, Vec<String>)>,
    ),
}

/// Whether a property change can alter the icon a node shows.
fn touches_icon(keys: impl IntoIterator<Item = impl AsRef<str>>) -> bool {
    keys.into_iter()
        .any(|k| matches!(k.as_ref(), "icon-name" | "icon-data"))
}

async fn apply(
    this: &WeakEntity<TrayPanel>,
    cx: &mut AsyncApp,
    theme: Option<&Path>,
    change: Change,
) -> Option<()> {
    let wanted = this
        .update(cx, |this, cx| {
            let Page::Menu(view) = &mut this.page else {
                return Vec::new();
            };
            let stale: Vec<i32> = match change {
                Change::Layout(Ok(root)) => {
                    view.set_layout(root);
                    Vec::new()
                }
                Change::Layout(Err(e)) => {
                    log::warn!("tray menu: {e}");
                    if matches!(view.load, Load::Loading) {
                        view.load = Load::Unavailable;
                    }
                    Vec::new()
                }
                Change::Patch(updated, removed) => {
                    view.patch(&updated, &removed);
                    let changed = updated.iter().filter(|(_, p)| touches_icon(p.keys()));
                    let dropped = removed.iter().filter(|(_, k)| touches_icon(k));
                    changed
                        .map(|(id, _)| *id)
                        .chain(dropped.map(|(id, _)| *id))
                        .collect()
                }
            };
            for id in stale {
                if let Some(TrayIcon::Image(image)) = this.menu_icons.remove(&id) {
                    this.drops.push(image);
                }
            }
            cx.notify();
            match &view.load {
                Load::Ready(root) => missing_icons(root, &this.menu_icons),
                _ => Vec::new(),
            }
        })
        .ok()?;
    if wanted.is_empty() {
        return Some(());
    }
    let theme = theme.map(Path::to_path_buf);
    let resolved = cx
        .background_spawn(async move {
            wanted
                .into_iter()
                .map(|(id, icon)| (id, resolve_menu_icon(&icon, theme.as_deref())))
                .collect::<Vec<_>>()
        })
        .await;
    this.update(cx, |this, cx| {
        let keep = matches!(this.page, Page::Menu(_));
        for (id, icon) in resolved {
            match icon {
                TrayIcon::Image(image) if !keep => this.drops.push(image),
                icon if keep => {
                    this.menu_icons.insert(id, icon);
                }
                _ => {}
            }
        }
        cx.notify();
    })
    .ok()
}

fn chrome(s: &Shape) -> f32 {
    2. * (s.gap + s.border_width)
}

fn grid_width(entries: usize, s: &Shape) -> f32 {
    let cols = entries.clamp(1, COLS);
    cols as f32 * CELL + (cols - 1) as f32 * s.gap + chrome(s)
}

fn grid_height(entries: usize, s: &Shape) -> f32 {
    let body = match entries.div_ceil(COLS) {
        0 => LINE,
        rows => rows as f32 * CELL + (rows - 1) as f32 * s.gap,
    };
    body + chrome(s)
}

/// Lines and pages count as wheel notches; pixels pass through 1:1.
fn scroll_units(delta: ScrollDelta) -> (f32, f32) {
    match delta {
        ScrollDelta::Lines(p) | ScrollDelta::Pages(p) => (p.x * NOTCH, p.y * NOTCH),
        ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
    }
}

/// Screen position of the panel's top-left corner, as laid out by its margins.
pub(crate) fn panel_origin(viewport_w: f32, margin: f32, gap: f32, panel_w: f32) -> (f32, f32) {
    ((viewport_w - margin - panel_w).max(0.), BAR_HEIGHT + gap)
}

pub(crate) fn open(cx: &mut App) -> Task<gpui::Result<WindowHandle<TrayPanel>>> {
    let (tray, anchor) = {
        let s = cx.global::<Services>();
        (s.tray.clone(), s.anchor)
    };
    let shape = cx.theme().shape;
    let gap = px(shape.gap);
    let entries = tray.read(cx).entries.len();
    // shortcut: margin is fixed at open (layer-shell margins can't change later), so the wider menu page grows left from it.
    let margin = right_margin(anchor, shape.gap, grid_width(entries, &shape));
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(
                    px(grid_width(entries, &shape)),
                    px(grid_height(entries, &shape)),
                ),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.tray".into(),
                layer: Layer::Top,
                anchor: Edge::TOP | Edge::RIGHT,
                margin: Some((gap, px(margin), px(0.), px(0.))),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| TrayPanel::new(tray, margin, window, cx)),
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

/// The hovered cell, from the moment its tooltip is scheduled.
struct Hover {
    id: ItemId,
    ix: usize,
    bounds: Bounds<Pixels>,
    _delay: Task<()>,
}

pub(crate) struct TrayPanel {
    tray: gpui::Entity<Tray>,
    page: Page,
    scroll: ScrollAccum,
    client: Option<MenuClient>,
    menu_task: Option<Task<()>>,
    /// Resolved menu icons by node id; `Fallback` marks a miss.
    menu_icons: HashMap<i32, TrayIcon>,
    /// Images to release from the window's atlas on the next render.
    drops: Vec<Arc<RenderImage>>,
    focus: FocusHandle,
    /// Deactivation closes only after the first activation: one can arrive on map
    /// before the compositor grants focus.
    was_active: bool,
    window_hovered: bool,
    dismiss_task: Option<Task<()>>,
    hover: Option<Hover>,
    /// The cell last clicked; it shows no tooltip until the pointer leaves it.
    /// Moving during a press ends its hover, and the release starts it again.
    clicked: Option<ItemId>,
    /// Layer-shell right margin the panel was opened with.
    margin: f32,
    _subscriptions: [Subscription; 2],
}

impl TrayPanel {
    fn new(
        tray: gpui::Entity<Tray>,
        margin: f32,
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
            cx.observe_in(&tray, window, |this, tray, window, cx| {
                if let Page::Menu(view) = &this.page
                    && item_gone(view, tray.read(cx))
                {
                    this.leave_menu(window, cx);
                }
                let entries = &tray.read(cx).entries;
                if this
                    .hover
                    .as_ref()
                    .is_some_and(|h| entries.get(h.ix).is_none_or(|e| e.item.id != h.id))
                {
                    this.hide_tip(cx);
                }
                cx.notify();
            }),
        ];
        Self {
            tray,
            page: Page::Grid,
            scroll: ScrollAccum::default(),
            client: None,
            menu_task: None,
            menu_icons: HashMap::new(),
            drops: Vec::new(),
            focus,
            was_active: false,
            window_hovered: false,
            dismiss_task: None,
            hover: None,
            clicked: None,
            margin,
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

    fn show_tip(
        &mut self,
        id: ItemId,
        ix: usize,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hide_tip(cx);
        let delay = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(TOOLTIP_DELAY).await;
            let _ = this.update_in(cx, |this, window, cx| this.open_tip(window, cx));
        });
        self.hover = Some(Hover {
            id,
            ix,
            bounds,
            _delay: delay,
        });
    }

    fn open_tip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hover) = &self.hover else {
            return;
        };
        let Some(entry) = self.tray.read(cx).get(&hover.id) else {
            return;
        };
        let text = entry.item.tooltip_text();
        let text = text.trim();
        if !text.is_empty() {
            tip::open(
                SharedString::from(text.to_owned()),
                hover.bounds,
                window,
                cx,
            );
        }
    }

    fn hide_tip(&mut self, cx: &mut Context<Self>) {
        if self.hover.take().is_some() {
            tip::close(cx);
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hide_tip(cx);
        let me = window.window_handle().window_id();
        let services = cx.global_mut::<Services>();
        if services.panel.handle().is_some_and(|h| h.window_id() == me) {
            services.panel.clear();
        }
        window.remove_window();
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.page, Page::Menu(_)) {
            self.back(window, cx);
        } else {
            self.close(window, cx);
        }
    }

    /// Pops one submenu, or leaves the menu from its root.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Page::Menu(view) = &mut self.page else {
            return;
        };
        match view.pop() {
            Some(id) => {
                self.menu_event(id, "closed", cx);
                cx.notify();
            }
            None => {
                self.menu_event(0, "closed", cx);
                self.leave_menu(window, cx);
            }
        }
    }

    fn leave_menu(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Grid;
        self.clicked = None;
        self.menu_task = None;
        self.client = None;
        for (_, icon) in self.menu_icons.drain() {
            if let TrayIcon::Image(image) = icon {
                self.drops.push(image);
            }
        }
        cx.notify();
    }

    fn menu_event(&self, id: i32, kind: &'static str, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn(async move |_, _| {
            if let Err(e) = client.event(id, kind).await {
                log::warn!("tray menu {kind}: {e}");
            }
        })
        .detach();
    }

    fn open_submenu(&self, id: i32, cx: &mut Context<Self>) {
        let (Some(client), Page::Menu(view)) = (self.client.clone(), &self.page) else {
            return;
        };
        let theme = self.theme_path(&view.item, cx);
        cx.spawn(async move |this, cx| {
            let refetch = client.about_to_show(id).await.unwrap_or_else(|e| {
                log::debug!("tray menu about-to-show: {e}");
                false
            });
            let layout = if refetch {
                Some(client.layout().await)
            } else {
                None
            };
            if let Some(layout) = layout {
                apply(&this, cx, theme.as_deref(), Change::Layout(layout)).await;
            }
            if let Err(e) = client.event(id, "opened").await {
                log::warn!("tray menu opened: {e}");
            }
            let _ = this.update(cx, |this, cx| {
                if let Page::Menu(view) = &mut this.page {
                    view.push(id);
                    view.reconcile();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn theme_path(&self, id: &ItemId, cx: &App) -> Option<PathBuf> {
        self.tray.read(cx).get(id)?.item.theme_path.clone()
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
        let (ox, oy) = panel_origin(
            cx.global::<Services>().anchor.viewport_w,
            self.margin,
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
        let tray = self.tray.read(cx);
        let Some(entry) = tray.get(&id) else {
            return;
        };
        let client = tray.host.as_ref().and_then(|h| h.menu(&entry.item));
        let Some(client) = client else {
            let (x, y) = self.screen_pos(pos, window, cx);
            self.act(id, Act::Context(x, y), cx);
            return;
        };
        let (title, theme) = (entry.item.title.clone(), entry.item.theme_path.clone());
        self.page = Page::Menu(Box::new(MenuView::new(id, title)));
        self.client = Some(client.clone());
        self.menu_task = Some(cx.spawn(async move |this, cx| {
            // Subscribed before the first fetch, so no update lands in the gap.
            let updates = client
                .updates()
                .await
                .inspect_err(|e| log::warn!("tray menu updates: {e}"))
                .ok();
            if let Err(e) = client.about_to_show(0).await {
                log::debug!("tray menu about-to-show: {e}");
            }
            if let Err(e) = client.event(0, "opened").await {
                log::warn!("tray menu opened: {e}");
            }
            let layout = client.layout().await;
            if apply(&this, cx, theme.as_deref(), Change::Layout(layout))
                .await
                .is_none()
            {
                return;
            }
            let Some(mut updates) = updates else {
                return;
            };
            while let Some(update) = updates.next().await {
                let change = match update {
                    MenuUpdate::Layout => Change::Layout(client.layout().await),
                    MenuUpdate::Props { updated, removed } => Change::Patch(updated, removed),
                };
                if apply(&this, cx, theme.as_deref(), change).await.is_none() {
                    return;
                }
            }
        }));
        cx.notify();
    }

    fn width(&self, s: &Shape, cx: &App) -> f32 {
        match &self.page {
            Page::Grid => grid_width(self.tray.read(cx).entries.len(), s),
            Page::Menu(_) => MENU_W,
        }
    }

    fn menu_page(&self, view: &MenuView, cx: &Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.shape.gap))
            .child(icon_button(
                &t,
                "menu-back",
                "icons/chevron-left.svg",
                cx.listener(|this, _, window, cx| this.back(window, cx)),
            ))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_sm()
                    .child(view.header()),
            );
        let note = |text: Msg| {
            div()
                .h(px(ROW_H))
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(t.palette.muted_foreground)
                .child(tr(text))
                .into_any_element()
        };
        let body = match (&view.load, view.current()) {
            (Load::Loading, _) => note(Msg::TrayLoading),
            (Load::Unavailable, _) | (_, None) => note(Msg::TrayMenuUnavailable),
            (Load::Ready(_), Some(node)) => {
                let rows: Vec<AnyElement> = node.rows().map(|n| self.menu_row(n, cx)).collect();
                div()
                    .id("menu-rows")
                    .flex()
                    .flex_col()
                    .max_h(px(MENU_MAX_H))
                    .overflow_y_scroll()
                    .children(rows)
                    .into_any_element()
            }
        };
        div()
            .flex()
            .flex_col()
            .gap(px(t.shape.gap))
            .child(header)
            .child(body)
            .into_any_element()
    }

    fn menu_row(&self, node: &MenuNode, cx: &Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        if node.kind == marka_sni::Kind::Separator {
            return separator(&t).into_any_element();
        }
        let (id, submenu) = (node.id, node.submenu);
        row(&t, node, self.menu_icons.get(&id))
            .id(ElementId::NamedInteger(
                "menu-row".into(),
                u64::from(id as u32),
            ))
            .when(node.enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        if !ev.standard_click() {
                            return;
                        }
                        if submenu {
                            this.open_submenu(id, cx);
                        } else {
                            this.menu_event(id, "clicked", cx);
                            this.close(window, cx);
                        }
                    }))
            })
            .into_any_element()
    }

    fn cell(&self, ix: usize, e: &Entry, cx: &Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let (id, is_menu) = (e.item.id.clone(), e.item.is_menu);
        let icon = match &e.icons.attention {
            Some(a) if e.item.status == Status::NeedsAttention => a,
            _ => &e.icons.icon,
        };
        let (click_id, aux_id, scroll_id, up_id) = (id.clone(), id.clone(), id.clone(), id.clone());
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let hover_bounds = bounds.clone();
        let cell = div()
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
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                if *hovered {
                    if this.clicked.as_ref() != Some(&id) {
                        this.clicked = None;
                        this.show_tip(id.clone(), ix, hover_bounds.get(), window, cx);
                    }
                    return;
                }
                if this.clicked.as_ref() == Some(&id) {
                    this.clicked = None;
                }
                // Another icon may already have taken over.
                if this.hover.as_ref().is_some_and(|h| h.id == id) {
                    this.hide_tip(cx);
                }
            }))
            .on_any_mouse_down(cx.listener(|this, _, _, cx| this.hide_tip(cx)))
            .capture_any_mouse_up(
                cx.listener(move |this, _, _, _| this.clicked = Some(up_id.clone())),
            )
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
                this.hide_tip(cx);
                let (dx, dy) = scroll_units(ev.delta);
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
            });
        div()
            .flex_none()
            .on_children_prepainted(move |children, _, _| {
                if let Some(cell) = children.first() {
                    bounds.set(*cell);
                }
            })
            .child(cell)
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
                .child(tr(Msg::TrayNone))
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

impl Render for TrayPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hovered = window.is_window_hovered();
        if std::mem::replace(&mut self.window_hovered, hovered)
            && !hovered
            && !window.is_window_active()
        {
            self.dismiss_unless_hovered(window, cx);
        }
        let pending = self
            .tray
            .update(cx, |t, _| std::mem::take(&mut t.pending_drops));
        for image in pending.into_iter().chain(std::mem::take(&mut self.drops)) {
            cx.drop_image(image, Some(window));
        }
        let t = cx.theme().clone();
        let want_w = px(self.width(&t.shape, cx));
        let body = match &self.page {
            Page::Grid => self.grid(cx),
            Page::Menu(view) => self.menu_page(view, cx),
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
    use gpui::{Modifiers, MouseButton, MouseExitEvent, TestAppContext, VisualTestContext};
    use marka_sni::{Item, Kind, Toggle};

    use super::*;
    use crate::button::TrayButton;
    use crate::model::Update;
    use crate::model::tests::{item, upsert};

    #[test]
    fn grid_width_caps_at_four_columns() {
        let s = Shape {
            radius: 8.,
            padding: 4.,
            gap: 4.,
            border_width: 1.,
        };
        assert_eq!(grid_width(0, &s), grid_width(1, &s));
        assert!(grid_width(1, &s) < grid_width(2, &s));
        assert_eq!(grid_width(4, &s), grid_width(9, &s));
    }

    fn node(id: i32, children: Vec<MenuNode>) -> MenuNode {
        MenuNode {
            id,
            kind: Kind::Standard,
            label: format!("n{id}"),
            enabled: true,
            visible: true,
            icon: None,
            toggle: Toggle::None,
            submenu: !children.is_empty(),
            children,
        }
    }

    fn open_grid(cx: &mut TestAppContext, items: Vec<Item>) -> WindowHandle<TrayPanel> {
        let tray = cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            let tray = cx.new(|_| Tray::new());
            tray.update(cx, |tray, _| {
                for item in items {
                    tray.apply(upsert(item));
                }
            });
            let button = cx.new(|cx| TrayButton::new(tray.clone(), cx));
            cx.set_global(Services {
                tray: tray.clone(),
                button,
                panel: Default::default(),
                tip: Default::default(),
                anchor: crate::Anchor::default(),
            });
            tray
        });
        let handle = cx.add_window(|window, cx| TrayPanel::new(tray, 8., window, cx));
        cx.update(|cx| cx.global_mut::<Services>().panel.set(handle));
        handle
    }

    fn open_panel(cx: &mut TestAppContext) -> WindowHandle<TrayPanel> {
        let handle = open_grid(cx, Vec::new());
        let item = ItemId {
            bus: ":1.1".into(),
            path: "/StatusNotifierItem".into(),
        };
        handle
            .update(cx, |panel, _, _| {
                let mut view = MenuView::new(item, "app".into());
                view.set_layout(node(0, vec![node(7, vec![node(8, vec![])])]));
                view.push(7);
                panel.page = Page::Menu(Box::new(view));
            })
            .unwrap();
        handle
    }

    fn stack(cx: &mut TestAppContext, h: WindowHandle<TrayPanel>) -> Option<Vec<i32>> {
        h.read_with(cx, |p, _| match &p.page {
            Page::Menu(v) => Some(v.stack.clone()),
            Page::Grid => None,
        })
        .unwrap()
    }

    #[gpui::test]
    fn escape_pops_leaves_then_closes(cx: &mut TestAppContext) {
        let handle = open_panel(cx);
        let esc = |cx: &mut TestAppContext| {
            handle
                .update(cx, |p, window, cx| p.escape(window, cx))
                .unwrap();
        };
        assert_eq!(stack(cx, handle), Some(vec![7]));
        esc(cx);
        assert_eq!(stack(cx, handle), Some(vec![]));
        esc(cx);
        assert_eq!(stack(cx, handle), None);
        esc(cx);
        assert!(cx.update(|cx| cx.global::<Services>().panel.handle().is_none()));
    }

    #[gpui::test]
    fn pages_render(cx: &mut TestAppContext) {
        let handle = open_panel(cx);
        let draw = |cx: &mut TestAppContext| {
            cx.update_window(handle.into(), |_, window, cx| window.draw(cx))
                .unwrap();
        };
        draw(cx);
        handle
            .update(cx, |p, window, cx| p.leave_menu(window, cx))
            .unwrap();
        draw(cx);
    }

    #[gpui::test]
    fn leaving_menu_releases_icons(cx: &mut TestAppContext) {
        let handle = open_panel(cx);
        let image = png_image_1px();
        handle
            .update(cx, |p, window, cx| {
                p.menu_icons.insert(8, TrayIcon::Image(image));
                p.menu_icons.insert(9, TrayIcon::Fallback);
                p.leave_menu(window, cx);
                assert!(p.menu_icons.is_empty());
                assert_eq!(p.drops.len(), 1);
            })
            .unwrap();
    }

    fn png_image_1px() -> Arc<RenderImage> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(1, 1, image::Rgba([1, 2, 3, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        crate::icon::png_image(&bytes).unwrap()
    }

    #[test]
    fn scroll_units_pixels_are_unscaled() {
        assert_eq!(
            scroll_units(ScrollDelta::Pixels(point(px(5.), px(-30.)))),
            (5., -30.)
        );
        assert_eq!(scroll_units(ScrollDelta::Lines(point(0., 1.))), (0., NOTCH));
    }

    #[test]
    fn scroll_units_page_is_one_notch() {
        assert_eq!(scroll_units(ScrollDelta::Pages(point(0., 1.))), (0., NOTCH));
    }

    #[test]
    fn origin_follows_margin() {
        assert_eq!(
            panel_origin(1920., 120., 8., 200.),
            (1920. - 120. - 200., BAR_HEIGHT + 8.)
        );
        assert_eq!(panel_origin(0., 8., 8., 200.).0, 0.);
    }

    const PAST_DELAY: Duration = Duration::from_millis(600);

    fn app(name: &str) -> Item {
        item(name, &format!("{name} title"), Status::Active)
    }

    /// Centre of a cell in the first row.
    fn cell_center(col: usize, cx: &mut VisualTestContext) -> Point<Pixels> {
        let s = cx.update(|_, cx| cx.theme().shape);
        let start = s.gap + s.border_width;
        point(
            px(start + col as f32 * (CELL + s.gap) + CELL / 2.),
            px(start + CELL / 2.),
        )
    }

    fn hover(cx: &mut VisualTestContext, col: usize) {
        let at = cell_center(col, cx);
        cx.simulate_mouse_move(at, None, Modifiers::default());
    }

    fn wait(cx: &mut VisualTestContext, time: Duration) {
        cx.advance_clock(time);
        cx.run_until_parked();
    }

    fn windows(cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| cx.windows().len())
    }

    /// A panel whose first item shows its tooltip.
    fn with_tooltip(cx: &mut TestAppContext, items: &[&str]) -> VisualTestContext {
        let handle = open_grid(cx, items.iter().map(|name| app(name)).collect());
        let mut cx = VisualTestContext::from_window(handle.into(), cx);
        cx.run_until_parked();
        hover(&mut cx, 0);
        wait(&mut cx, PAST_DELAY);
        assert_eq!(windows(&mut cx), 2, "tooltip did not open");
        cx
    }

    #[gpui::test]
    fn single_item_tooltip_opens_its_own_window(cx: &mut TestAppContext) {
        let mut cx = with_tooltip(cx, &["a"]);
        let center = cell_center(0, &mut cx);
        let anchor = cx.cx.update(|cx| {
            let panel = cx.global::<Services>().panel.handle().unwrap();
            panel.read(cx).unwrap().hover.as_ref().unwrap().bounds
        });
        assert_eq!(anchor.center(), center);
        assert_eq!(anchor.size, size(px(CELL), px(CELL)));
    }

    #[gpui::test]
    fn tooltip_closes_on_leave(cx: &mut TestAppContext) {
        let mut cx = with_tooltip(cx, &["a"]);
        let position = cell_center(0, &mut cx);
        cx.simulate_event(MouseExitEvent {
            position,
            pressed_button: None,
            modifiers: Modifiers::default(),
        });
        assert_eq!(windows(&mut cx), 1);
    }

    #[gpui::test]
    fn tooltip_closes_on_click(cx: &mut TestAppContext) {
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            let mut cx = with_tooltip(cx, &["a"]);
            let at = cell_center(0, &mut cx);
            cx.simulate_mouse_down(at, button, Modifiers::default());
            assert_eq!(windows(&mut cx), 1);
            cx.simulate_mouse_up(at, button, Modifiers::default());
            wait(&mut cx, PAST_DELAY);
            assert_eq!(windows(&mut cx), 1);
            cx.update(|window, _| window.remove_window());
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn moving_during_a_click_does_not_bring_the_tooltip_back(cx: &mut TestAppContext) {
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            let mut cx = with_tooltip(cx, &["a"]);
            let at = cell_center(0, &mut cx);
            let moved = at + point(px(2.), px(0.));
            cx.simulate_mouse_down(at, button, Modifiers::default());
            cx.simulate_mouse_move(moved, button, Modifiers::default());
            cx.simulate_mouse_up(moved, button, Modifiers::default());
            // The repaint after the release hovers the icon again.
            cx.update(|window, cx| {
                window.draw(cx);
            });
            cx.run_until_parked();
            wait(&mut cx, PAST_DELAY);
            assert_eq!(windows(&mut cx), 1, "{button:?}");

            cx.simulate_mouse_move(point(px(1.), px(1.)), None, Modifiers::default());
            hover(&mut cx, 0);
            wait(&mut cx, PAST_DELAY);
            assert_eq!(windows(&mut cx), 2, "{button:?}");
            cx.update(|window, cx| {
                crate::tip::close(cx);
                window.remove_window();
            });
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn tooltip_closes_on_scroll(cx: &mut TestAppContext) {
        let mut cx = with_tooltip(cx, &["a"]);
        let at = cell_center(0, &mut cx);
        cx.simulate_scroll(at, point(px(0.), px(5.)));
        assert_eq!(windows(&mut cx), 1);
        wait(&mut cx, PAST_DELAY);
        assert_eq!(windows(&mut cx), 1);
    }

    #[gpui::test]
    fn tooltip_closes_with_panel(cx: &mut TestAppContext) {
        let toggled = with_tooltip(cx, &["a"]);
        toggled.cx.update(crate::toggle);
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 0);

        with_tooltip(cx, &["a"]).cx.update(crate::close);
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 0);

        with_tooltip(cx, &["a"]);
        let panel = cx.update(|cx| cx.global::<Services>().panel.handle());
        panel
            .unwrap()
            .update(cx, |p, window, cx| p.escape(window, cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 0);
    }

    #[gpui::test]
    fn closing_the_panel_cancels_an_opening_tooltip(cx: &mut TestAppContext) {
        let handle = open_grid(cx, vec![app("a")]);
        handle
            .update(cx, |p, window, cx| {
                let id = app("a").id;
                p.show_tip(id, 0, Bounds::default(), window, cx);
                p.open_tip(window, cx);
                p.close(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 0);
    }

    fn remove(cx: &mut VisualTestContext, name: &str) {
        cx.update(|_, cx| {
            let tray = cx.global::<Services>().tray.clone();
            tray.update(cx, |tray, cx| {
                assert!(tray.apply(Update::Removed(app(name).id)));
                cx.notify();
            });
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn tooltip_closes_when_item_is_removed(cx: &mut TestAppContext) {
        let mut cx = with_tooltip(cx, &["a"]);
        remove(&mut cx, "a");
        assert_eq!(windows(&mut cx), 1);
    }

    #[gpui::test]
    fn tooltip_closes_when_its_icon_moves(cx: &mut TestAppContext) {
        let mut cx = with_tooltip(cx, &["a", "b"]);
        hover(&mut cx, 1);
        wait(&mut cx, PAST_DELAY);
        assert_eq!(windows(&mut cx), 2);
        remove(&mut cx, "a");
        assert_eq!(windows(&mut cx), 1);
    }

    #[gpui::test]
    fn removing_the_item_before_the_delay_opens_nothing(cx: &mut TestAppContext) {
        let handle = open_grid(cx, vec![app("a"), app("b")]);
        let mut cx = VisualTestContext::from_window(handle.into(), cx);
        cx.run_until_parked();
        hover(&mut cx, 0);
        remove(&mut cx, "a");
        wait(&mut cx, PAST_DELAY);
        assert_eq!(windows(&mut cx), 1);
    }

    #[gpui::test]
    fn leaving_before_delay_opens_nothing(cx: &mut TestAppContext) {
        let handle = open_grid(cx, vec![app("a")]);
        let mut cx = VisualTestContext::from_window(handle.into(), cx);
        cx.run_until_parked();
        hover(&mut cx, 0);
        wait(&mut cx, PAST_DELAY / 3);
        cx.simulate_mouse_move(point(px(1.), px(1.)), None, Modifiers::default());
        wait(&mut cx, PAST_DELAY);
        assert_eq!(windows(&mut cx), 1);
    }

    #[gpui::test]
    fn empty_tooltip_opens_nothing(cx: &mut TestAppContext) {
        let handle = open_grid(cx, vec![item("a", " ", Status::Active)]);
        let mut cx = VisualTestContext::from_window(handle.into(), cx);
        cx.run_until_parked();
        hover(&mut cx, 0);
        wait(&mut cx, PAST_DELAY);
        assert_eq!(windows(&mut cx), 1);
    }

    #[gpui::test]
    fn moving_to_another_icon_shows_only_the_new_tooltip(cx: &mut TestAppContext) {
        let mut cx = with_tooltip(cx, &["a", "b"]);
        hover(&mut cx, 1);
        assert_eq!(windows(&mut cx), 1);
        wait(&mut cx, PAST_DELAY);
        assert_eq!(windows(&mut cx), 2);
        let text = cx.update(|_, cx| {
            let tip = cx.global::<Services>().tip.handle().unwrap();
            tip.read(cx).unwrap().text.clone()
        });
        assert_eq!(text, "b title");
    }

    #[gpui::test]
    fn tooltip_does_not_deactivate_or_dismiss_the_panel(cx: &mut TestAppContext) {
        let handle = open_grid(cx, vec![app("a")]);
        let mut cx = VisualTestContext::from_window(handle.into(), cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        hover(&mut cx, 0);
        wait(&mut cx, PAST_DELAY);
        assert_eq!(windows(&mut cx), 2);
        assert!(cx.update(|window, _| window.is_window_active()));
        wait(&mut cx, 2 * DISMISS_GRACE);
        assert_eq!(windows(&mut cx), 2);
    }
}
