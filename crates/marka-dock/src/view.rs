use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, AppContext as _, Bounds, ClickEvent, Context, Div,
    ElementId, Entity, Hsla, IntoElement, Render, ScrollDelta, ScrollEvent, SharedString,
    Subscription, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div,
    ease_out_quint, img,
    layer_shell::{KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    pulsating_between, px, svg,
};
use marka_apps::AppEntry;
use marka_settings::{Position, Visibility};
use marka_ui::settings_store;
use marka_ui::theme::{ActiveTheme, Theme};
use marka_ui::widgets::pill;

use crate::geometry::{DOT, DOT_ROW, ICON, SLOT, Surface, anchor, divider_width, margin};
use crate::model::{AppKey, DockItem, is_empty_dock};
use crate::store::DockStore;

const GENERIC_ICON: &str = "icons/apps.svg";
const HOVER_ANIM: Duration = Duration::from_millis(120);
const PULSE: Duration = Duration::from_millis(1200);
const TOOLTIP_MAX_W: f32 = 240.;

pub(crate) struct Dock {
    store: Entity<DockStore>,
    position: Position,
    visibility: Visibility,
    hovered: Option<AppKey>,
    /// Last item left by the pointer; it animates back to its rest size.
    unhovered: Option<AppKey>,
    applied: Surface,
    _subscriptions: Vec<Subscription>,
}

impl Dock {
    fn new(
        store: Entity<DockStore>,
        position: Position,
        visibility: Visibility,
        applied: Surface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if applied.empty {
            window.set_input_region(Some(&[]));
        }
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
        ];
        Self {
            store,
            position,
            visibility,
            hovered: None,
            unhovered: None,
            applied,
            _subscriptions: subscriptions,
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
        if prev.empty != next.empty {
            window.set_input_region(if next.empty { Some(&[]) } else { None });
        }
    }

    fn set_hover(&mut self, key: &AppKey, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            if self.hovered.as_ref() != Some(key) {
                self.unhovered = self.hovered.replace(key.clone());
                cx.notify();
            }
        } else if self.hovered.as_ref() == Some(key) {
            self.unhovered = self.hovered.take();
            cx.notify();
        }
    }

    fn item(&self, ix: usize, item: Cell, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let icon = icon_element(item.entry.as_deref(), t.palette.foreground);
        let icon = if self.hovered.as_ref() == Some(&item.key) {
            scale_animation(icon, "grow", ICON, SLOT)
        } else if self.unhovered.as_ref() == Some(&item.key) {
            scale_animation(icon, "shrink", SLOT, ICON)
        } else {
            icon.into_any_element()
        };

        let slot = div()
            .size(px(SLOT))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(icon);
        let slot = if item.pending {
            slot.with_animation(
                "pulse",
                Animation::new(PULSE)
                    .repeat()
                    .with_easing(pulsating_between(0.4, 1.)),
                |el, a| el.opacity(a),
            )
            .into_any_element()
        } else {
            slot.into_any_element()
        };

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
            });

        let name = if item.name.is_empty() {
            SharedString::new_static("Unknown")
        } else {
            item.name
        };
        let id = key_id(&item.key);
        let (key, entry) = (item.key, item.entry);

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
            .tooltip(move |_, cx| cx.new(|_| Tip(name.clone())).into())
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                if ev.standard_click() {
                    this.store.update(cx, |s, cx| s.activate(ix, cx));
                }
            }))
            .on_aux_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                // Right-click (`ev.is_secondary()`) opens the context menu: Task 12.
                if ev.is_middle_click()
                    && let Some(entry) = entry.clone()
                {
                    this.store.update(cx, |s, cx| s.launch(entry, cx));
                }
            }))
            .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
                if let Some(forward) = scroll_forward(&ev.delta) {
                    this.store.update(cx, |s, cx| s.scroll(ix, forward, cx));
                }
            }))
            .into_any_element()
    }
}

impl Render for Dock {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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

        pill(&t)
            .size_full()
            .justify_center()
            .gap(px(t.shape.gap))
            .when(vertical, |d| d.flex_col())
            .children(children)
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
    pending: bool,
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
        Some(path) => img(path)
            .size_full()
            .with_fallback(generic)
            .into_any_element(),
        None => generic(),
    };
    div().size(px(ICON)).flex_none().child(inner)
}

fn scale_animation(icon: Div, id: &'static str, from: f32, to: f32) -> AnyElement {
    icon.with_animation(
        id,
        Animation::new(HOVER_ANIM).with_easing(ease_out_quint()),
        move |el, t| el.size(px(from + (to - from) * t)),
    )
    .into_any_element()
}

/// Wheel down (content scrolls up) cycles forward.
fn scroll_forward(delta: &ScrollDelta) -> Option<bool> {
    let y = delta.pixel_delta(px(1.)).y;
    if y < px(0.) {
        Some(true)
    } else if y > px(0.) {
        Some(false)
    } else {
        None
    }
}

pub(crate) fn open(cx: &mut App) {
    let dock = settings_store::settings(cx).dock.clone();
    let (position, visibility) = (dock.position, dock.visibility);
    let store = cx.new(DockStore::new);
    let applied = surface(&store.read(cx).items, position, visibility, cx);
    let shape = cx.theme().shape;
    let opened = cx.open_window(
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
                margin: Some(margin(position, &shape)),
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Dock::new(store, position, visibility, applied, window, cx)),
    );
    if let Err(e) = opened {
        log::error!("dock: cannot open window: {e}");
    }
}
