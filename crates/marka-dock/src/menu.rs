use std::{sync::Arc, time::Duration};

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, FocusHandle, Global, IntoElement,
    KeyBinding, Pixels, Render, SharedString, Size, Subscription, Task, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, actions,
    div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_apps::{AppAction, AppEntry, AppKey};
use marka_i18n::{Msg, tr};
use marka_settings::Position;
use marka_ui::theme::{ActiveTheme, Shape};
use marka_ui::window_slot::WindowSlot;

use crate::geometry::{divider_width, thickness};
use crate::model::DockItem;
use crate::store::DockStore;
use crate::view::Dock;

/// How long a deactivated menu may stay open while the pointer is away from it.
const DISMISS_GRACE: Duration = Duration::from_millis(400);

actions!(dock_menu, [Close]);

const CONTEXT: &str = "DockMenu";
/// Fixed so the surface size is known before opening; long titles ellipsize.
const WIDTH: f32 = 280.;
const LINE: f32 = 20.;

#[derive(Default)]
struct Current {
    window: WindowSlot<DockMenu>,
    /// Identifies the last requested menu, even before its window handle is known.
    serial: u64,
}

impl Global for Current {}

pub(crate) fn slot(cx: &mut App) -> &mut WindowSlot<DockMenu> {
    &mut cx.default_global::<Current>().window
}

/// Whether no other menu was requested after the one with `serial`.
pub(crate) fn is_current(cx: &mut App, serial: u64) -> bool {
    cx.default_global::<Current>().serial == serial
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MenuEntry {
    Window {
        id: String,
        title: SharedString,
        /// `None` for special workspaces (negative ids).
        workspace: Option<i32>,
    },
    NewWindow,
    Action(AppAction),
    Pin,
    Unpin,
    CloseAll,
    Separator,
}

impl MenuEntry {
    fn fixed_label(&self) -> Option<&'static str> {
        Some(tr(match self {
            Self::NewWindow => Msg::DockNewWindow,
            Self::Pin => Msg::DockPin,
            Self::Unpin => Msg::DockUnpin,
            Self::CloseAll => Msg::DockCloseAll,
            _ => return None,
        }))
    }
}

/// Groups joined by separators: windows, launch rows, pin/close rows.
pub(crate) fn menu_entries(item: &DockItem) -> Vec<MenuEntry> {
    let mut windows: Vec<&marka_compositor::Window> = item.windows.iter().collect();
    windows.sort_by_key(|w| w.order);
    let windows: Vec<MenuEntry> = windows
        .into_iter()
        .map(|w| MenuEntry::Window {
            id: w.id.clone(),
            title: w.title.clone().into(),
            workspace: (w.workspace >= 0).then_some(w.workspace),
        })
        .collect();

    let mut launch = Vec::new();
    let mut manage = Vec::new();
    if let Some(entry) = &item.entry {
        launch.push(MenuEntry::NewWindow);
        launch.extend(entry.actions.iter().cloned().map(MenuEntry::Action));
        manage.push(if item.pinned {
            MenuEntry::Unpin
        } else {
            MenuEntry::Pin
        });
    }
    if !windows.is_empty() {
        manage.push(MenuEntry::CloseAll);
    }

    let groups: Vec<Vec<MenuEntry>> = [windows, launch, manage]
        .into_iter()
        .filter(|g| !g.is_empty())
        .collect();
    groups.join(&MenuEntry::Separator)
}

/// Anchors the menu at the dock edge and its start corner, offset so it centers
/// on the icon, clamped to `gap` from the display edges.
pub(crate) fn menu_margin(
    pos: Position,
    icon_center: f32,
    display: Size<Pixels>,
    menu: Size<Pixels>,
    dock_thickness: f32,
    gap: f32,
) -> (Anchor, (Pixels, Pixels, Pixels, Pixels)) {
    let (display_len, menu_len) = match pos {
        Position::Bottom => (display.width, menu.width),
        Position::Left | Position::Right => (display.height, menu.height),
    };
    let (display_len, menu_len) = (f32::from(display_len), f32::from(menu_len));
    // `max` last: a menu longer than the display still starts at `gap`.
    let start = (icon_center - menu_len / 2.)
        .min(display_len - menu_len - gap)
        .max(gap);
    let (z, edge, start) = (px(0.), px(dock_thickness + gap), px(start));
    match pos {
        Position::Bottom => (Anchor::BOTTOM | Anchor::LEFT, (z, z, edge, start)),
        Position::Left => (Anchor::LEFT | Anchor::TOP, (start, z, z, edge)),
        Position::Right => (Anchor::RIGHT | Anchor::TOP, (start, edge, z, z)),
    }
}

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

fn row_height(shape: &Shape) -> f32 {
    LINE + 2. * shape.gap
}

fn separator_height(shape: &Shape) -> f32 {
    2. * shape.gap + divider_width(shape)
}

fn menu_size(entries: &[MenuEntry], shape: &Shape) -> Size<Pixels> {
    let rows: f32 = entries
        .iter()
        .map(|e| match e {
            MenuEntry::Separator => separator_height(shape),
            _ => row_height(shape),
        })
        .sum();
    let chrome = 2. * (shape.padding + shape.border_width);
    size(px(WIDTH), px((rows + chrome).ceil()))
}

/// Opens the menu for the item with `key`; `icon_center` is on the dock's free
/// axis, in screen coordinates.
pub(crate) fn open(
    cx: &mut App,
    store: Entity<DockStore>,
    dock: WindowHandle<Dock>,
    key: AppKey,
    pos: Position,
    icon_center: f32,
    display: Size<Pixels>,
) -> Option<Task<gpui::Result<WindowHandle<DockMenu>>>> {
    let item = store.read(cx).items.iter().find(|i| i.key == key)?;
    let entries = menu_entries(item);
    let (entry, name) = (item.entry.clone(), item.name.clone());
    let shape = cx.theme().shape;
    let menu = menu_size(&entries, &shape);
    let dock_thickness = thickness(&shape).ceil() + shape.gap;
    let (anchor, margin) = menu_margin(pos, icon_center, display, menu, dock_thickness, shape.gap);
    let current = cx.default_global::<Current>();
    current.serial += 1;
    let serial = current.serial;
    Some(cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: menu,
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.dock.menu".into(),
                layer: Layer::Top,
                anchor,
                // -1: margins count from the screen edge, not from other surfaces'
                // exclusive zones (the dock's own, or the bar's).
                exclusive_zone: Some(px(-1.)),
                margin: Some(margin),
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            let menu = cx.new(|cx| {
                DockMenu::new(serial, store, dock, key, entry, name, entries, window, cx)
            });
            // The item may have gone between the request and `DockMenu::new` observing the store.
            let opened = menu.clone();
            window.defer(cx, move |window, cx| {
                opened.update(cx, |menu, cx| menu.close_if_outdated(window, cx));
            });
            menu
        },
    ))
}

pub(crate) struct DockMenu {
    serial: u64,
    store: Entity<DockStore>,
    dock: WindowHandle<Dock>,
    key: AppKey,
    entry: Option<Arc<AppEntry>>,
    name: SharedString,
    entries: Vec<MenuEntry>,
    focus: FocusHandle,
    /// Deactivation closes only after the first activation: a deactivation
    /// can arrive on map before the compositor grants focus.
    was_active: bool,
    window_hovered: bool,
    dismiss_task: Option<Task<()>>,
    closed: bool,
    _subscriptions: [Subscription; 2],
}

impl DockMenu {
    #[expect(clippy::too_many_arguments)]
    fn new(
        serial: u64,
        store: Entity<DockStore>,
        dock: WindowHandle<Dock>,
        key: AppKey,
        entry: Option<Arc<AppEntry>>,
        name: SharedString,
        entries: Vec<MenuEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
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
                this.close_if_outdated(window, cx);
            }),
        ];
        Self {
            serial,
            store,
            dock,
            key,
            entry,
            name,
            entries,
            focus,
            was_active: false,
            window_hovered: false,
            dismiss_task: None,
            closed: false,
            _subscriptions: subscriptions,
        }
    }

    /// Focus follows the mouse, so crossing a tiled window on the way to the
    /// menu deactivates it. Closing only once the pointer is neither on the menu
    /// nor has the menu regained focus keeps the menu usable.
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

    fn close_if_outdated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lists_windows = self
            .entries
            .iter()
            .any(|e| matches!(e, MenuEntry::Window { .. }));
        let items = &self.store.read(cx).items;
        let current = items.iter().find(|i| i.key == self.key);
        // An app can outlive its last window in the tray, which leaves only dead rows here.
        if current.is_none_or(|i| lists_windows && i.windows.is_empty()) {
            self.close(window, cx);
        }
    }

    pub(crate) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.closed, true) {
            return;
        }
        window.remove_window();
        let (dock, serial) = (self.dock, self.serial);
        // Deferred: the close may start inside an update of the dock window.
        cx.defer(move |cx| {
            let _ = dock.update(cx, |dock, window, cx| dock.menu_closed(serial, window, cx));
        });
    }

    /// Resolves by key, not index: items may have changed since the menu opened.
    fn run(&mut self, entry: &MenuEntry, window: &mut Window, cx: &mut Context<Self>) {
        match entry {
            MenuEntry::Window { id, .. } => self.store.update(cx, |s, cx| s.focus(id, cx)),
            MenuEntry::NewWindow => {
                if let Some(app) = self.entry.clone() {
                    self.store.update(cx, |s, cx| s.launch(app, cx));
                }
            }
            MenuEntry::Action(action) => {
                if let Some(app) = &self.entry {
                    marka_runner::launch_app(cx, Arc::new(app.for_action(action)));
                }
            }
            MenuEntry::Pin | MenuEntry::Unpin => {
                if let Some(app) = &self.entry {
                    let pin = *entry == MenuEntry::Pin;
                    self.store
                        .update(cx, |s, cx| s.set_pinned(&app.id, pin, cx));
                }
            }
            MenuEntry::CloseAll => {
                let key = &self.key;
                self.store.update(cx, |s, cx| {
                    if let Some(ix) = s.items.iter().position(|i| &i.key == key) {
                        s.close_all(ix, cx);
                    }
                });
            }
            MenuEntry::Separator => return,
        }
        self.close(window, cx);
    }

    fn row(&self, ix: usize, entry: &MenuEntry, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        if *entry == MenuEntry::Separator {
            return div()
                .h(px(separator_height(&t.shape)))
                .flex_none()
                .flex()
                .items_center()
                .child(
                    div()
                        .w_full()
                        .h(px(divider_width(&t.shape)))
                        .bg(t.palette.border),
                )
                .into_any_element();
        }
        let (label, workspace): (SharedString, Option<i32>) = match entry {
            MenuEntry::Window {
                title, workspace, ..
            } => {
                let title = if title.is_empty() {
                    self.name.clone()
                } else {
                    title.clone()
                };
                (title, *workspace)
            }
            MenuEntry::Action(a) => (a.name.clone().into(), None),
            MenuEntry::Separator => unreachable!(),
            _ => (entry.fixed_label().unwrap_or_default().into(), None),
        };
        let muted = t.palette.muted_foreground;
        let entry = entry.clone();
        div()
            .id(ix)
            .h(px(row_height(&t.shape)))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(t.shape.gap))
            .px(px(t.shape.padding))
            .rounded(px(t.shape.radius))
            .cursor_pointer()
            .text_color(t.palette.foreground)
            .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            )
            .when_some(workspace, |d, ws| {
                d.child(div().flex_none().text_color(muted).child(ws.to_string()))
            })
            .on_click(cx.listener(move |this, _, window, cx| this.run(&entry, window, cx)))
            .into_any_element()
    }
}

impl Render for DockMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hovered = window.is_window_hovered();
        if std::mem::replace(&mut self.window_hovered, hovered)
            && !hovered
            && !window.is_window_active()
        {
            self.dismiss_unless_hovered(window, cx);
        }
        let rows: Vec<AnyElement> = self
            .entries
            .iter()
            .enumerate()
            .map(|(ix, e)| self.row(ix, e, cx))
            .collect();
        let t = cx.theme();
        div()
            .size_full()
            .flex()
            .flex_col()
            .p(px(t.shape.padding))
            .rounded(px(t.shape.radius))
            .border(px(t.shape.border_width))
            .border_color(t.palette.border)
            .bg(t.palette.surface)
            .text_sm()
            .line_height(px(LINE))
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &Close, window, cx| this.close(window, cx)))
            .children(rows)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::size;
    use marka_apps::{AppEntry, parse_entry};

    use super::*;
    use crate::model::test_window;

    fn app_with_action() -> Arc<AppEntry> {
        let src = "[Desktop Entry]\nType=Application\nName=App\nExec=app\nActions=private;\n\n\
                   [Desktop Action private]\nName=Private\nExec=app --private\n";
        let entry = parse_entry("app", src, "Hyprland").unwrap();
        assert_eq!(entry.actions.len(), 1);
        Arc::new(entry)
    }

    fn window(id: &str, order: u64) -> marka_compositor::Window {
        marka_compositor::Window {
            title: format!("title {id}"),
            workspace: 2,
            order,
            ..test_window(id, "app")
        }
    }

    fn item(
        entry: Option<Arc<AppEntry>>,
        pinned: bool,
        windows: Vec<marka_compositor::Window>,
    ) -> DockItem {
        DockItem {
            key: AppKey::Desktop("app".into()),
            entry,
            name: "App".into(),
            pinned,
            windows,
            focused: false,
            background: false,
        }
    }

    fn win(id: &str) -> MenuEntry {
        MenuEntry::Window {
            id: id.into(),
            title: format!("title {id}").into(),
            workspace: Some(2),
        }
    }

    #[test]
    fn entries_running_pinned_app() {
        let entry = app_with_action();
        let action = entry.actions[0].clone();
        let it = item(Some(entry), true, vec![window("w2", 2), window("w1", 1)]);
        assert_eq!(
            menu_entries(&it),
            [
                win("w1"),
                win("w2"),
                MenuEntry::Separator,
                MenuEntry::NewWindow,
                MenuEntry::Action(action),
                MenuEntry::Separator,
                MenuEntry::Unpin,
                MenuEntry::CloseAll,
            ]
        );
    }

    #[test]
    fn entries_unmatched() {
        let it = item(None, false, vec![window("w1", 1)]);
        assert_eq!(
            menu_entries(&it),
            [win("w1"), MenuEntry::Separator, MenuEntry::CloseAll]
        );
    }

    #[test]
    fn entries_pinned_not_running() {
        let entry = app_with_action();
        let action = entry.actions[0].clone();
        let it = item(Some(entry), true, vec![]);
        assert_eq!(
            menu_entries(&it),
            [
                MenuEntry::NewWindow,
                MenuEntry::Action(action),
                MenuEntry::Separator,
                MenuEntry::Unpin,
            ]
        );
    }

    #[test]
    fn entries_unpinned_running_offers_pin() {
        let it = item(Some(app_with_action()), false, vec![window("w1", 1)]);
        let entries = menu_entries(&it);
        assert!(entries.contains(&MenuEntry::Pin));
        assert!(!entries.contains(&MenuEntry::Unpin));
    }

    #[test]
    fn margin_clamped() {
        let display = size(px(1920.), px(1080.));
        let menu = size(px(200.), px(100.));
        let (anchor, (top, right, bottom, left)) =
            menu_margin(Position::Bottom, 10., display, menu, 70., 4.);
        assert_eq!(anchor, Anchor::BOTTOM | Anchor::LEFT);
        assert!(left >= px(4.), "{left:?}");
        assert_eq!(bottom, px(74.));
        assert_eq!((top, right), (px(0.), px(0.)));

        let (_, (_, _, _, left)) = menu_margin(Position::Bottom, 1915., display, menu, 70., 4.);
        assert_eq!(left, px(1920. - 200. - 4.));
    }

    #[test]
    fn margin_centers_on_icon() {
        let display = size(px(1920.), px(1080.));
        let menu = size(px(200.), px(100.));
        let (_, (_, _, _, left)) = menu_margin(Position::Bottom, 960., display, menu, 70., 4.);
        assert_eq!(left, px(860.));

        let (anchor, (top, right, bottom, left)) =
            menu_margin(Position::Left, 540., display, menu, 70., 4.);
        assert_eq!(anchor, Anchor::LEFT | Anchor::TOP);
        assert_eq!(
            (top, right, bottom, left),
            (px(490.), px(0.), px(0.), px(74.))
        );

        let (anchor, (top, right, _, left)) =
            menu_margin(Position::Right, 540., display, menu, 70., 4.);
        assert_eq!(anchor, Anchor::RIGHT | Anchor::TOP);
        assert_eq!((top, right, left), (px(490.), px(74.), px(0.)));
    }

    #[test]
    fn fixed_labels_spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(MenuEntry::Pin.fixed_label(), Some("Anclar"));
            assert_eq!(MenuEntry::CloseAll.fixed_label(), Some("Cerrar todo"));
            assert_eq!(MenuEntry::Separator.fixed_label(), None);
        });
    }

    #[test]
    fn special_workspace_has_no_label() {
        let mut w = window("w1", 1);
        w.workspace = -98;
        let entries = menu_entries(&item(None, false, vec![w]));
        assert!(matches!(
            entries[0],
            MenuEntry::Window {
                workspace: None,
                ..
            }
        ));
    }
}
