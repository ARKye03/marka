use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, AnyElement, App, AppContext as _, Bounds, ClickEvent, Context, Div,
    ElementId, Entity, Hsla, IntoElement, MouseButton, MouseUpEvent, Pixels, Render, ScrollEvent,
    SharedString, Size, SpringAnimation, SpringConfig, Subscription, Task, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div,
    layer_shell::{KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    pulsating_between, px, svg,
};
use marka_apps::{AppEntry, AppKey};
use marka_i18n::{Msg, tr, trf};
use marka_settings::{DockSettings, Position, Visibility};
use marka_ui::pointer::clear_stale_pointer;
use marka_ui::scaled_img::scaled_img;
use marka_ui::settings_store::{self, SettingsStore};
use marka_ui::theme::{ActiveTheme, Theme};
use marka_ui::widgets::pill;
use marka_ui::window_slot;

use crate::geometry::{
    DOT, DOT_ROW, ICON, RING, SLOT, Surface, anchor, divider_width, margin, surface_thickness,
};
use crate::menu;
use crate::model::{DockItem, ScrollAccum, is_empty_dock};
use crate::reveal::{HIDE_DELAY_MS, Reveal, SHOW_DELAY_MS, Slide};
use crate::store::DockStore;

/// A page scrolls as far as one line.
const LINE_PAGE: Size<Pixels> = Size {
    width: px(1.),
    height: px(1.),
};
const GENERIC_ICON: &str = "icons/apps.svg";
/// Critically damped, so an icon never grows past its slot.
const HOVER_SPRING: SpringConfig = SpringConfig::new(900., 60., 1.);
const PULSE: Duration = Duration::from_millis(1200);
const TOOLTIP_MAX_W: f32 = 240.;
/// Autohide: the only input-receiving area while hidden.
const STRIP: f32 = 2.;

/// Input region last sent to the compositor.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Region {
    All,
    Empty,
    Strip(Bounds<Pixels>),
}

pub(crate) struct Dock {
    store: Entity<DockStore>,
    position: Position,
    visibility: Visibility,
    hovered: Option<AppKey>,
    applied: Surface,
    region: Region,
    reveal: Reveal,
    /// Hidden fraction of the content: 0 shown, 1 slid off the edge.
    slide: Slide,
    pointer_inside: bool,
    window_hovered: bool,
    animate: bool,
    show_task: Option<Task<()>>,
    hide_task: Option<Task<()>>,
    /// Item bounds in window coordinates from the last prepaint, divider excluded.
    item_bounds: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    scroll: ScrollAccum,
    _subscriptions: Vec<Subscription>,
}

impl Dock {
    fn new(
        store: Entity<DockStore>,
        position: Position,
        visibility: Visibility,
        animate: bool,
        applied: Surface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe_in(&store, window, |this, _, window, cx| {
                this.sync_surface(window, cx);
                cx.notify();
            }),
            // Shape changes alter the surface size, not only colors.
            cx.observe_global_in::<Theme>(window, |this, window, cx| {
                this.sync_surface(window, cx);
                cx.notify();
            }),
            // Anchor, autohide and animation are fixed per window, so a change reopens it.
            cx.observe_global_in::<SettingsStore>(window, |this, window, cx| {
                this.reopen_if_stale(window, cx);
            }),
        ];
        let mut this = Self {
            store,
            position,
            visibility,
            hovered: None,
            applied,
            region: Region::All,
            reveal: Reveal::default(),
            slide: Slide::at_rest(0., Instant::now()),
            pointer_inside: false,
            window_hovered: false,
            animate,
            show_task: None,
            hide_task: None,
            item_bounds: Rc::default(),
            scroll: ScrollAccum::default(),
            _subscriptions: subscriptions,
        };
        if this.autohide() {
            this.slide = Slide::at_rest(1., Instant::now());
        }
        this.apply_region(window);
        this
    }

    fn reopen_if_stale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dock = &settings_store::settings(cx).dock;
        if needs_reopen((self.position, self.visibility, self.animate), dock) {
            self.close_menu(window, cx);
            window.remove_window();
            let store = self.store.clone();
            cx.defer(move |cx| open_with(store, cx).detach());
        }
    }

    fn autohide(&self) -> bool {
        self.visibility == Visibility::Autohide
    }

    fn wanted_region(&self) -> Region {
        if self.applied.empty {
            Region::Empty
        } else if self.autohide() && !self.reveal.shown() {
            Region::Strip(strip(self.position, self.applied.size))
        } else {
            Region::All
        }
    }

    fn apply_region(&mut self, window: &mut Window) {
        let next = self.wanted_region();
        if next == self.region {
            return;
        }
        self.region = next;
        match next {
            Region::All => window.set_input_region(None),
            Region::Empty => window.set_input_region(Some(&[])),
            Region::Strip(b) => window.set_input_region(Some(&[b])),
        }
    }

    fn set_pointer_inside(&mut self, inside: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.pointer_inside = inside;
        // Hover is never reported during a drag, so a drag end that was missed
        // cannot keep the hold past the next enter.
        if inside && !cx.has_active_drag() {
            self.reveal.set_drag(false);
        }
        if !inside {
            self.show_task = None;
            self.schedule_hide(window, cx);
            return;
        }
        self.hide_task = None;
        if self.reveal.shown() {
            self.reveal.enter();
            return;
        }
        self.show_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SHOW_DELAY_MS))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.pointer_inside && this.reveal.enter() {
                    this.slide.retarget(0., Instant::now());
                    this.apply_region(window);
                    cx.notify();
                }
            });
        }));
    }

    fn schedule_hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let epoch = self.reveal.leave();
        self.hide_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(HIDE_DELAY_MS))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.reveal.hide_if(epoch) {
                    this.slide.retarget(1., Instant::now());
                    this.apply_region(window);
                    cx.notify();
                }
            });
        }));
    }

    /// Keeps an autohide dock shown while the menu is open, and starts the hide
    /// delay on close if the pointer is already outside.
    fn set_menu_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal.set_menu(open);
        if !open && self.autohide() && !self.pointer_inside {
            self.schedule_hide(window, cx);
        }
    }

    /// GPUI hides hover while dragging; hold the dock shown until the drag ends.
    fn start_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(window, cx);
        self.reveal.set_drag(true);
    }

    /// Any left mouse-up ends the drag, dropped on a pin or not.
    fn end_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.reveal.dragging() {
            return;
        }
        self.reveal.set_drag(false);
        if self.autohide() && !self.pointer_inside {
            self.schedule_hide(window, cx);
        }
    }

    fn open_menu(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(window, cx);
        let Some(key) = self.store.read(cx).items.get(ix).map(|i| i.key.clone()) else {
            return;
        };
        let Some(bounds) = self.item_bounds.borrow().get(ix).copied() else {
            return;
        };
        let Some(display) = window
            .display(cx)
            .or_else(|| cx.primary_display())
            .map(|d| d.bounds().size)
        else {
            log::warn!("dock: no display bounds; cannot place menu");
            return;
        };
        let Some(dock) = window.window_handle().downcast::<Dock>() else {
            return;
        };
        // The compositor centers the surface on the free axis.
        let center = match self.position {
            Position::Bottom => bounds.center().x + (display.width - self.applied.size.width) / 2.,
            Position::Left | Position::Right => {
                bounds.center().y + (display.height - self.applied.size.height) / 2.
            }
        };
        let store = self.store.clone();
        let Some(opening) = menu::open(cx, store, dock, key, self.position, center.into(), display)
        else {
            return;
        };
        self.set_menu_open(true, window, cx);
        window_slot::open(cx, menu::slot, opening, move |e, cx| {
            log::error!("dock: cannot open menu: {e}");
            let _ = dock.update(cx, |dock, window, cx| dock.set_menu_open(false, window, cx));
        });
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let slot = menu::slot(cx);
        if slot.is_pending() || slot.handle().is_some() {
            window_slot::close(cx, menu::slot);
            self.set_menu_open(false, window, cx);
        }
    }

    /// A menu closed itself; ignored when it was already replaced.
    pub(crate) fn menu_closed(&mut self, serial: u64, window: &mut Window, cx: &mut Context<Self>) {
        if menu::is_current(cx, serial) {
            menu::slot(cx).clear();
            self.set_menu_open(false, window, cx);
        }
    }

    /// Calls into the compositor only for what changed: each call commits the surface.
    fn sync_surface(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = surface(
            &self.store.read(cx).items,
            self.position,
            self.visibility,
            cx,
        );
        let prev = std::mem::replace(&mut self.applied, next);
        if prev.size != next.size {
            window.resize(next.size);
        }
        if prev.exclusive != next.exclusive {
            window.set_exclusive_zone(next.exclusive);
        }
        // Nothing to hover once empty, so no leave may arrive: hide now.
        if next.empty && self.autohide() && self.reveal.shown() {
            let epoch = self.reveal.leave();
            if self.reveal.hide_if(epoch) {
                self.slide = Slide::at_rest(1., Instant::now());
                self.pointer_inside = false;
                self.hide_task = None;
            }
        }
        self.apply_region(window);
    }

    fn set_hover(&mut self, key: &AppKey, hovered: bool, cx: &mut Context<Self>) {
        let was_hovered = self.hovered.as_ref() == Some(key);
        if hovered != was_hovered {
            self.hovered = hovered.then(|| key.clone());
            cx.notify();
        }
    }

    fn item(&self, ix: usize, item: Cell, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let icon = icon_element(item.entry.as_deref(), t.palette.foreground).size_full();
        let icon = if item.pending && !self.animate {
            icon.opacity(0.6).into_any_element()
        } else if item.pending {
            icon.with_animation(
                "pulse",
                Animation::new(PULSE)
                    .repeat()
                    .with_easing(pulsating_between(0.4, 1.)),
                |el, a| el.opacity(a),
            )
            .into_any_element()
        } else {
            icon.into_any_element()
        };

        let hovered = self.hovered.as_ref() == Some(&item.key);
        let size = px(if hovered { SLOT } else { ICON });
        let icon = div().flex_none().child(icon);
        // Stays mounted at rest and outside the pulse: a remounted spring jumps to its target.
        let icon = if self.animate {
            icon.with_spring(
                "hover",
                SpringAnimation::new(HOVER_SPRING).to(size),
                |el, size| el.size(size),
            )
            .into_any_element()
        } else {
            icon.size(size).into_any_element()
        };
        let slot = div()
            .size(px(SLOT))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(icon);

        let dot_color = if item.focused {
            t.palette.primary
        } else {
            t.palette.muted_foreground
        };
        let dot_row = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .map(|d| match self.position {
                Position::Bottom => d.w(px(SLOT)).h(px(DOT_ROW)),
                Position::Left | Position::Right => d.w(px(DOT_ROW)).h(px(SLOT)),
            })
            .when(item.running, |d| {
                d.child(div().size(px(DOT)).rounded_full().bg(dot_color))
            })
            .when(item.background, |d| {
                d.child(
                    div()
                        .size(px(RING))
                        .rounded_full()
                        .border_1()
                        .border_color(t.palette.muted_foreground),
                )
            });

        let name = if item.name.is_empty() {
            SharedString::new_static(tr(Msg::DockUnknown))
        } else {
            item.name
        };
        let tip = tip_text(name, item.background);
        let id = key_id(&item.key);
        let preview = DragPreview {
            entry: item.entry.clone(),
            color: t.palette.foreground,
            position: self.position,
        };
        let (key, entry, pinned) = (item.key, item.entry, item.pinned);
        let dock = cx.entity().downgrade();

        div()
            .id(id)
            .flex()
            .flex_none()
            .cursor_pointer()
            // Dot on the screen-edge side.
            .map(|d| match self.position {
                Position::Bottom => d.flex_col().child(slot).child(dot_row),
                Position::Left => d.flex_row().child(dot_row).child(slot),
                Position::Right => d.flex_row().child(slot).child(dot_row),
            })
            .on_hover(
                cx.listener(move |this, hovered: &bool, _, cx| this.set_hover(&key, *hovered, cx)),
            )
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into())
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                if ev.standard_click() {
                    this.close_menu(window, cx);
                    this.store.update(cx, |s, cx| s.activate(ix, cx));
                }
            }))
            .on_aux_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                if ev.is_secondary() {
                    this.open_menu(ix, window, cx);
                } else if ev.is_middle_click()
                    && let Some(entry) = entry.clone()
                {
                    this.store.update(cx, |s, cx| s.launch(entry, cx));
                }
            }))
            .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
                let y = f32::from(ev.delta.pixel_delta(px(1.), LINE_PAGE).y);
                let step =
                    this.scroll
                        .feed(ix, y, ev.delta.precise(), ev.touch_phase, Instant::now());
                if let Some(forward) = step {
                    this.store.update(cx, |s, cx| s.scroll(ix, forward, cx));
                }
            }))
            .when(pinned, |d| {
                d.on_drag(DraggedPin { from: ix }, move |_, _, window, cx| {
                    let _ = dock.update(cx, |this, cx| this.start_drag(window, cx));
                    cx.new(|_| preview.clone())
                })
                .on_drop(cx.listener(move |this, d: &DraggedPin, _, cx| {
                    this.store.update(cx, |s, cx| s.move_pin(d.from, ix, cx));
                }))
            })
            .into_any_element()
    }
}

impl Render for Dock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hovered = window.is_window_hovered();
        if std::mem::replace(&mut self.window_hovered, hovered) && !hovered {
            clear_stale_pointer(window, cx);
        }
        let t = cx.theme().clone();
        let store = self.store.read(cx);
        if is_empty_dock(&store.items) {
            return div().into_any_element();
        }
        // Snapshot so the store borrow ends before listeners borrow `cx`.
        let items: Vec<Cell> = store
            .items
            .iter()
            .map(|i| Cell {
                key: i.key.clone(),
                entry: i.entry.clone(),
                name: i.name.clone(),
                pinned: i.pinned,
                running: !i.windows.is_empty(),
                focused: i.focused,
                background: i.background,
                pending: i.entry.as_ref().is_some_and(|e| store.is_pending(&e.id)),
            })
            .collect();
        let n_pinned = items.iter().filter(|i| i.pinned).count();
        let has_divider = n_pinned > 0 && n_pinned < items.len();
        let vertical = self.position != Position::Bottom;

        let mut children: Vec<AnyElement> = Vec::with_capacity(items.len() + 1);
        for (ix, item) in items.into_iter().enumerate() {
            if has_divider && ix == n_pinned {
                let w = px(divider_width(&t.shape));
                children.push(
                    div()
                        .flex_none()
                        .bg(t.palette.border)
                        .map(|d| {
                            if vertical {
                                d.h(w).w(px(SLOT))
                            } else {
                                d.w(w).h(px(SLOT))
                            }
                        })
                        .into_any_element(),
                );
            }
            children.push(self.item(ix, item, &t, cx));
        }

        let bounds = self.item_bounds.clone();
        let divider = has_divider.then_some(n_pinned);
        let content = pill(&t)
            .size_full()
            .justify_center()
            .gap(px(t.shape.gap))
            .when(vertical, |d| d.flex_col())
            .children(children)
            // Capture phase: a successful drop stops bubbling.
            .capture_any_mouse_up(cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                if ev.button == MouseButton::Left {
                    this.end_drag(window, cx);
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, window, cx| this.end_drag(window, cx)),
            )
            .on_children_prepainted(move |b, _, _| {
                let mut items = bounds.borrow_mut();
                items.clear();
                items.extend(
                    b.into_iter()
                        .enumerate()
                        .filter(|(i, _)| Some(*i) != divider)
                        .map(|(_, b)| b),
                );
            });
        if !self.autohide() {
            return content.into_any_element();
        }

        let now = Instant::now();
        if !self.animate || cx.reduce_motion() {
            self.slide.snap(now);
        }
        if !self.slide.done(now) {
            window.request_animation_frame();
        }
        let offset = px(self.slide.value(now) * surface_thickness(self.visibility, &t.shape));
        let gap = px(t.shape.gap);
        let content = content.relative().map(|d| match self.position {
            Position::Bottom => d.top(offset),
            Position::Left => d.left(-offset),
            Position::Right => d.left(offset),
        });
        // A fixed full-surface wrapper: its hover spans the strip while hidden and
        // does not flicker when the pointer moves between items.
        div()
            .id("dock")
            .size_full()
            .flex()
            .map(|d| match self.position {
                Position::Bottom => d.pb(gap),
                Position::Left => d.pl(gap),
                Position::Right => d.pr(gap),
            })
            .on_hover(cx.listener(|this, inside: &bool, window, cx| {
                this.set_pointer_inside(*inside, window, cx)
            }))
            .child(content)
            .into_any_element()
    }
}

struct Cell {
    key: AppKey,
    entry: Option<Arc<AppEntry>>,
    name: SharedString,
    pinned: bool,
    running: bool,
    focused: bool,
    background: bool,
    pending: bool,
}

struct DraggedPin {
    from: usize,
}

/// Laid out like the item's icon slot so it does not jump under the cursor.
#[derive(Clone)]
struct DragPreview {
    entry: Option<Arc<AppEntry>>,
    color: Hsla,
    position: Position,
}

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .when(self.position == Position::Left, |d| d.pl(px(DOT_ROW)))
            .child(
                div()
                    .size(px(SLOT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon_element(self.entry.as_deref(), self.color)),
            )
    }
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
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(self.0.clone())
    }
}

fn surface(items: &[DockItem], pos: Position, vis: Visibility, cx: &App) -> Surface {
    if is_empty_dock(items) {
        return Surface::COLLAPSED;
    }
    let n_pinned = items.iter().filter(|i| i.pinned).count();
    let has_divider = n_pinned > 0 && n_pinned < items.len();
    Surface::new(pos, vis, items.len(), has_divider, &cx.theme().shape)
}

/// The anchored edge of the surface, in window coordinates.
fn strip(pos: Position, size: Size<Pixels>) -> Bounds<Pixels> {
    let s = px(STRIP);
    let (origin, size) = match pos {
        Position::Bottom => (point(px(0.), size.height - s), Size::new(size.width, s)),
        Position::Left => (point(px(0.), px(0.)), Size::new(s, size.height)),
        Position::Right => (point(size.width - s, px(0.)), Size::new(s, size.height)),
    };
    Bounds { origin, size }
}

fn tip_text(name: SharedString, background: bool) -> SharedString {
    if background {
        trf(Msg::DockBackground, &[("name", &name)]).into()
    } else {
        name
    }
}

fn key_id(key: &AppKey) -> ElementId {
    let name = match key {
        AppKey::Desktop(id) => format!("dock:d:{id}"),
        AppKey::Class(class) => format!("dock:c:{class}"),
    };
    ElementId::Name(name.into())
}

fn icon_element(entry: Option<&AppEntry>, color: Hsla) -> Div {
    let generic = move || {
        svg()
            .path(GENERIC_ICON)
            .size_full()
            .text_color(color)
            .into_any_element()
    };
    let inner = match entry.and_then(|e| e.icon.clone()) {
        Some(path) => scaled_img(path, px(SLOT))
            .size_full()
            .with_fallback(generic)
            .into_any_element(),
        None => generic(),
    };
    div().size(px(ICON)).flex_none().child(inner)
}

fn needs_reopen(applied: (Position, Visibility, bool), dock: &DockSettings) -> bool {
    applied != (dock.position, dock.visibility, dock.animate)
}

pub(crate) fn open(cx: &mut App) {
    menu::bind_keys(cx);
    let store = cx.new(DockStore::new);
    open_with(store.clone(), cx).detach();
    marka_ui::keep_open::<Dock>(cx, move |cx| open_with(store.clone(), cx));
}

fn open_with(store: Entity<DockStore>, cx: &mut App) -> Task<gpui::Result<()>> {
    let dock = settings_store::settings(cx).dock.clone();
    let (position, visibility, animate) = (dock.position, dock.visibility, dock.animate);
    let applied = surface(&store.read(cx).items, position, visibility, cx);
    let shape = cx.theme().shape;
    let opening = cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: applied.size,
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.dock".into(),
                layer: Layer::Top,
                anchor: anchor(position),
                exclusive_zone: Some(applied.exclusive),
                margin: Some(margin(position, visibility, &shape)),
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            // Never active without keyboard focus, so GPUI would limit it to 30 fps.
            inactive_frame_interval: None,
            ..Default::default()
        },
        move |window, cx| {
            let dock =
                cx.new(|cx| Dock::new(store, position, visibility, animate, applied, window, cx));
            // Catch changes made between the request and `Dock::new` observing them.
            let opened = dock.clone();
            window.defer(cx, move |window, cx| {
                opened.update(cx, |dock, cx| {
                    dock.sync_surface(window, cx);
                    dock.reopen_if_stale(window, cx);
                });
            });
            dock
        },
    );
    cx.spawn(async move |_| {
        let opened = opening.await.map(drop);
        opened.inspect_err(|e| log::error!("dock: cannot open window: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use gpui::{SpringState, TestAppContext, WindowHandle};
    use marka_apps::parse_entry;
    use marka_i18n::{Lang, with_lang};

    use super::*;
    use crate::menu::DockMenu;
    use crate::model::test_window;

    fn store(cx: &mut TestAppContext) -> Entity<DockStore> {
        let src = "[Desktop Entry]\nType=Application\nName=App\nExec=app\n";
        let app = Arc::new(parse_entry("app.desktop", src, "Hyprland").unwrap());
        cx.new(|cx| DockStore::for_test(vec![app], vec!["app.desktop".into()], cx))
    }

    fn open_dock(cx: &mut TestAppContext) -> WindowHandle<Dock> {
        let store = store(cx);
        let (pos, vis) = (Position::Bottom, Visibility::Always);
        let applied = cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), Default::default());
            surface(&store.read(cx).items, pos, vis, cx)
        });
        let dock =
            cx.add_window(|window, cx| Dock::new(store, pos, vis, false, applied, window, cx));
        cx.run_until_parked();
        cx.update_window(dock.into(), |_, window, cx| window.draw(cx))
            .unwrap();
        dock
    }

    #[test]
    fn tip_says_when_an_app_is_in_the_background() {
        let tip = |background| tip_text("Discord".into(), background);
        assert_eq!(tip(false).as_ref(), "Discord");
        with_lang(Lang::En, || {
            assert_eq!(tip(true).as_ref(), "Discord (in background)");
        });
        with_lang(Lang::Es, || {
            assert_eq!(tip(true).as_ref(), "Discord (en segundo plano)");
        });
    }

    #[gpui::test]
    fn going_to_the_background_keeps_the_dock_size(cx: &mut TestAppContext) {
        let dock = open_dock(cx);
        let store = dock.read_with(cx, |d, _| d.store.clone()).unwrap();
        let size = |cx: &mut TestAppContext| dock.read_with(cx, |d, _| d.applied.size).unwrap();
        store.update(cx, |s, cx| {
            s.set_clients(vec![test_window("a1", "app")], cx)
        });
        cx.run_until_parked();
        let open = size(cx);

        let app = marka_tray::TrayApp {
            app_id: "app".into(),
            title: String::new(),
            unit: None,
        };
        cx.update(|cx| cx.set_global(marka_tray::TrayApps(vec![app])));
        store.update(cx, |s, cx| s.set_clients(Vec::new(), cx));
        cx.run_until_parked();
        assert!(store.read_with(cx, |s, _| s.items[0].background));
        cx.update_window(dock.into(), |_, window, cx| window.draw(cx))
            .unwrap();
        assert_eq!(size(cx), open);
    }

    fn request_menu(cx: &mut App, dock: WindowHandle<Dock>) {
        dock.update(cx, |dock, window, cx| dock.open_menu(0, window, cx))
            .unwrap();
        assert!(menu::slot(cx).is_pending());
    }

    fn menus(cx: &App) -> Vec<WindowHandle<DockMenu>> {
        cx.windows()
            .iter()
            .filter_map(|w| w.downcast::<DockMenu>())
            .collect()
    }

    /// Whether an open menu keeps the dock from hiding.
    fn held(cx: &mut App, dock: WindowHandle<Dock>) -> bool {
        dock.update(cx, |dock, _, _| {
            dock.reveal.enter();
            let epoch = dock.reveal.leave();
            !dock.reveal.hide_if(epoch)
        })
        .unwrap()
    }

    #[gpui::test]
    fn menu_closed_while_opening_leaves_no_window(cx: &mut TestAppContext) {
        let dock = open_dock(cx);
        cx.update(|cx| {
            request_menu(cx, dock);
            assert!(held(cx, dock));
            dock.update(cx, |dock, window, cx| dock.close_menu(window, cx))
                .unwrap();
            assert!(!held(cx, dock));
        });
        cx.run_until_parked();
        cx.update(|cx| assert!(menus(cx).is_empty()));
    }

    #[gpui::test]
    fn menu_closing_itself_while_opening_releases_the_dock(cx: &mut TestAppContext) {
        let dock = open_dock(cx);
        cx.update(|cx| request_menu(cx, dock));
        while cx.update(|cx| menus(cx).is_empty()) {
            assert!(cx.tick());
        }
        cx.update(|cx| {
            assert!(menu::slot(cx).is_pending());
            menus(cx)[0]
                .update(cx, |menu, window, cx| menu.close(window, cx))
                .unwrap();
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(!held(cx, dock));
            assert!(menu::slot(cx).handle().is_none());
        });
    }

    #[gpui::test]
    fn menu_closes_when_its_item_goes_while_opening(cx: &mut TestAppContext) {
        let dock = open_dock(cx);
        cx.update(|cx| {
            request_menu(cx, dock);
            assert!(menus(cx).is_empty());
            let store = dock.read(cx).unwrap().store.clone();
            store.update(cx, |store, cx| {
                store.items.clear();
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(menus(cx).is_empty());
            assert!(!menu::slot(cx).is_pending());
            assert!(menu::slot(cx).handle().is_none());
            assert!(!held(cx, dock));
        });
    }

    #[gpui::test]
    fn menu_closes_when_its_app_goes_to_the_background(cx: &mut TestAppContext) {
        let dock = open_dock(cx);
        let store = dock.read_with(cx, |d, _| d.store.clone()).unwrap();
        store.update(cx, |s, cx| {
            s.set_clients(vec![test_window("a1", "app")], cx)
        });
        cx.run_until_parked();
        cx.update(|cx| request_menu(cx, dock));
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(menus(cx).len(), 1));

        store.update(cx, |s, cx| s.set_clients(Vec::new(), cx));
        cx.run_until_parked();
        cx.update(|cx| assert!(menus(cx).is_empty()));
        assert_eq!(store.read_with(cx, |s, _| s.items.len()), 1);
    }

    #[gpui::test]
    fn late_close_of_a_replaced_menu_is_ignored(cx: &mut TestAppContext) {
        let dock = open_dock(cx);
        cx.update(|cx| request_menu(cx, dock));
        cx.run_until_parked();
        cx.update(|cx| {
            menus(cx)[0]
                .update(cx, |menu, window, cx| menu.close(window, cx))
                .unwrap();
            request_menu(cx, dock);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(held(cx, dock));
            assert_eq!(menu::slot(cx).handle().as_slice(), menus(cx));
            assert_eq!(menus(cx).len(), 1);
        });
    }

    fn docks(cx: &App) -> Vec<WindowHandle<Dock>> {
        cx.windows()
            .iter()
            .filter_map(|w| w.downcast::<Dock>())
            .collect()
    }

    fn opening_dock(cx: &mut TestAppContext) {
        let store = store(cx);
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), Default::default());
            open_with(store, cx).detach();
            assert!(docks(cx).is_empty());
        });
    }

    #[gpui::test]
    fn settings_changed_while_opening_reach_the_dock(cx: &mut TestAppContext) {
        opening_dock(cx);
        cx.update(|cx| settings_store::preview(cx, |s| s.dock.position = Position::Left));
        cx.run_until_parked();
        let docks = cx.update(|cx| docks(cx));
        assert_eq!(docks.len(), 1);
        let position = docks[0].read_with(cx, |dock, _| dock.position).unwrap();
        assert_eq!(position, Position::Left);
    }

    #[gpui::test]
    fn items_changed_while_opening_fit_the_surface(cx: &mut TestAppContext) {
        opening_dock(cx);
        cx.update(|cx| settings_store::update_pins(cx, Vec::clear));
        cx.run_until_parked();
        let dock = cx.update(|cx| docks(cx))[0];
        let applied = dock.read_with(cx, |dock, _| dock.applied).unwrap();
        assert_eq!(applied, Surface::COLLAPSED);
    }

    fn step_spring(mut state: SpringState, target: f32, frames: usize) -> Vec<SpringState> {
        (0..frames)
            .map(|_| {
                state = HOVER_SPRING.step(state, target, 1. / 60.);
                state
            })
            .collect()
    }

    fn at_rest(position: f32) -> SpringState {
        SpringState {
            position,
            velocity: 0.,
        }
    }

    #[test]
    fn hover_spring_never_exceeds_slot() {
        let states = step_spring(at_rest(ICON), SLOT, 60);
        for s in &states {
            assert!(s.position <= SLOT + 0.01, "{s:?}");
        }
        let last = states[states.len() - 1];
        assert!((last.position - SLOT).abs() < 0.1, "{last:?}");
    }

    #[test]
    fn hover_spring_reverses_without_jump() {
        let growing = HOVER_SPRING.step(at_rest(ICON), SLOT, 0.05);
        assert!(
            growing.position > ICON && growing.position < SLOT,
            "{growing:?}"
        );
        let retargeted = HOVER_SPRING.step(growing, ICON, 0.);
        assert_eq!(retargeted.position, growing.position);
        let states = step_spring(retargeted, ICON, 60);
        let last = states[states.len() - 1];
        assert!((last.position - ICON).abs() < 0.1, "{last:?}");
    }

    #[test]
    fn reopen_only_when_triple_differs() {
        let dock = DockSettings::default();
        let applied = (dock.position, dock.visibility, dock.animate);
        assert!(!needs_reopen(applied, &dock));
        let moved = DockSettings {
            position: Position::Left,
            ..dock.clone()
        };
        assert!(needs_reopen(applied, &moved));
        let hidden = DockSettings {
            visibility: Visibility::Autohide,
            ..dock.clone()
        };
        assert!(needs_reopen(applied, &hidden));
        let still = DockSettings {
            animate: !dock.animate,
            ..dock
        };
        assert!(needs_reopen(applied, &still));
    }
}
