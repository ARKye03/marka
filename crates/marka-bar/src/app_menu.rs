use std::{io, sync::Arc, time::Duration};

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, FocusHandle, Global, IntoElement,
    KeyBinding, Render, SharedString, Subscription, Task, Window, WindowBackgroundAppearance,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, actions, div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_apps::{AppAction, AppEntry, AppKey, Matcher};
use marka_compositor::{Action, Window as AppWindow};
use marka_i18n::{Msg, tr, trf};
use marka_ui::{
    panel,
    pointer::clear_stale_pointer,
    popover::{menu_item, menu_label},
    theme::{ActiveTheme, BAR_HEIGHT, ICON, Shape, Theme, WORKSPACE_ICONS},
    widgets::icon,
    window_slot::{self, WindowSlot},
};

use crate::{
    app::{AppName, display_name},
    store::CompositorStore,
};

actions!(app_menu, [Dismiss]);

const CONTEXT: &str = "AppMenu";
const PANEL: &str = "app-menu";
const WIDTH: f32 = 260.;
const ROW_H: f32 = 28.;
/// Taller menus scroll; short screens lower it, see [`max_height`].
pub(crate) const MAX_H: f32 = 600.;
/// Focus follows the mouse, so crossing a tiled window on the way to the menu
/// deactivates it; it closes only if the pointer is still away after this.
const DISMISS_GRACE: Duration = Duration::from_millis(400);

#[derive(Default)]
struct Current(WindowSlot<AppMenu>);

impl Global for Current {}

fn slot(cx: &mut App) -> &mut WindowSlot<AppMenu> {
    &mut cx.default_global::<Current>().0
}

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Dismiss, Some(CONTEXT))]);
    panel::register_panel(cx, PANEL, close);
}

fn close(cx: &mut App) {
    window_slot::close(cx, slot);
}

pub(crate) fn toggle(app: Entity<AppName>, cx: &mut App) {
    if window_slot::close(cx, slot) {
        return;
    }
    let store = app.read(cx).store.read(cx);
    let Some(active_id) = store.state.active_id.clone() else {
        return;
    };
    let windows = store.windows(cx);
    panel::opening(cx, PANEL);
    let opening = cx.spawn(async move |cx| {
        let windows = windows.await?;
        let opening = cx.update(|cx| {
            let target = app.read(cx).target(&active_id, &windows)?;
            Some(open_window(target, app, cx))
        });
        match opening {
            Some(opening) => opening.await,
            None => Err(io::Error::other("the focused window is gone").into()),
        }
    });
    window_slot::open(cx, slot, opening, |e, _| log::warn!("open app menu: {e}"));
}

/// A menu that never got focus is never deactivated, so the pointer leaving the name
/// also starts its dismissal.
pub(crate) fn name_hovered(hovered: bool, cx: &mut App) {
    window_slot::when_open(cx, slot, move |menu, window, cx| {
        if hovered {
            menu.dismiss_task = None;
        } else {
            menu.dismiss_unless_hovered(window, cx);
        }
    });
}

pub(crate) struct Target {
    pub window: AppWindow,
    pub entry: Option<Arc<AppEntry>>,
    pub name: SharedString,
    /// Ids of every open window of the app, `window` included.
    pub app_windows: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    NewWindow,
    Launch(AppAction),
    Fullscreen(bool),
    Float(bool),
    Move { current: i32 },
    Close,
    Quit { name: SharedString, windows: usize },
    Separator,
}

impl Row {
    fn label(&self) -> SharedString {
        match self {
            Self::NewWindow => tr(Msg::DockNewWindow).into(),
            Self::Launch(action) => action.name.clone().into(),
            Self::Fullscreen(_) => tr(Msg::AppMenuFullscreen).into(),
            Self::Float(_) => tr(Msg::AppMenuFloat).into(),
            Self::Move { .. } => tr(Msg::AppMenuMoveToWorkspace).into(),
            Self::Close => tr(Msg::AppMenuCloseWindow).into(),
            Self::Quit { name, windows: 1 } => trf(Msg::AppMenuQuit, &[("name", name)]).into(),
            Self::Quit { name, windows } => {
                trf(Msg::AppMenuQuitMany, &[("name", name), ("n", windows)]).into()
            }
            Self::Separator => SharedString::default(),
        }
    }

    fn checked(&self) -> bool {
        matches!(self, Self::Fullscreen(true) | Self::Float(true))
    }

    /// Only a first guess for the surface; the real height is measured once drawn.
    fn height(&self, shape: &Shape) -> f32 {
        match self {
            Self::Separator => separator_height(shape),
            Self::Move { .. } => ROW_H + ICON + 2. * shape.gap,
            _ => ROW_H,
        }
    }
}

pub(crate) fn target(active_id: &str, windows: &[AppWindow], matcher: &Matcher) -> Option<Target> {
    let window = windows.iter().find(|w| w.id == active_id)?.clone();
    let key_of = |w: &AppWindow| matcher.key(&w.class, &w.initial_class);
    let (key, entry) = key_of(&window);
    let app_windows = if key == AppKey::Class(String::new()) {
        vec![window.id.clone()]
    } else {
        windows
            .iter()
            .filter(|w| key_of(w).0 == key)
            .map(|w| w.id.clone())
            .collect()
    };
    Some(Target {
        name: display_name(entry.as_deref(), &window.class),
        window,
        entry,
        app_windows,
    })
}

fn rows(target: &Target) -> Vec<Row> {
    let mut rows = Vec::new();
    if let Some(entry) = &target.entry {
        rows.push(Row::NewWindow);
        rows.extend(entry.actions.iter().cloned().map(Row::Launch));
        rows.push(Row::Separator);
    }
    rows.extend([
        Row::Fullscreen(target.window.fullscreen),
        Row::Float(target.window.floating),
        Row::Move {
            current: target.window.workspace,
        },
        Row::Separator,
        Row::Close,
        Row::Quit {
            name: target.name.clone(),
            windows: target.app_windows.len(),
        },
    ]);
    rows
}

/// What a row asks the compositor to do. Launch rows ask nothing, and `Move` depends
/// on the icon clicked.
fn actions(row: &Row, target: &Target) -> Vec<Action> {
    let id = target.window.id.clone();
    match row {
        Row::Fullscreen(on) => vec![Action::SetFullscreen { id, on: !on }],
        Row::Float(on) => vec![Action::SetFloating { id, on: !on }],
        Row::Close => vec![Action::CloseWindow(id)],
        Row::Quit { .. } => target
            .app_windows
            .iter()
            .cloned()
            .map(Action::CloseWindow)
            .collect(),
        Row::NewWindow | Row::Launch(_) | Row::Move { .. } | Row::Separator => Vec::new(),
    }
}

/// Left margin that lines the menu up with the name, kept on screen.
pub(crate) fn menu_left(name_left: f32, viewport_w: f32, gap: f32) -> f32 {
    name_left.min(viewport_w - WIDTH - gap).max(0.)
}

/// Keeps the last rows on a screen of this height, with a gap above and below the menu.
pub(crate) fn max_height(screen_h: f32, gap: f32) -> f32 {
    (screen_h - BAR_HEIGHT - 2. * gap).clamp(ROW_H, MAX_H)
}

fn separator_height(shape: &Shape) -> f32 {
    shape.border_width.max(1.)
}

fn open_window(
    target: Target,
    app: Entity<AppName>,
    cx: &mut App,
) -> Task<gpui::Result<WindowHandle<AppMenu>>> {
    let shape = cx.theme().shape;
    let rows = rows(&target);
    let (left, max_h) = {
        let app = app.read(cx);
        (app.left, app.menu_max_h)
    };
    let height = (rows.iter().map(|r| r.height(&shape)).sum::<f32>()
        + rows.len().saturating_sub(1) as f32 * shape.gap
        + 2. * (shape.padding + shape.border_width))
        .min(max_h);
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(WIDTH), px(height)),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.bar.menu".into(),
                layer: Layer::Top,
                anchor: Anchor::TOP | Anchor::LEFT,
                // -1: margins count from the screen edge, so a dock on the left does not
                // push the menu away from the name.
                exclusive_zone: Some(px(-1.)),
                margin: Some((px(BAR_HEIGHT + shape.gap), px(0.), px(0.), px(left))),
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| build(target, app, window, cx),
    )
}

fn build(
    target: Target,
    app: Entity<AppName>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<AppMenu> {
    let (store, max_h) = {
        let app = app.read(cx);
        (app.store.clone(), app.menu_max_h)
    };
    let menu = cx.new(|cx| AppMenu::new(target, store, max_h, window, cx));
    app.update(cx, |app, cx| app.menu_opened(&menu, cx));
    menu
}

pub(crate) struct AppMenu {
    pub target: Target,
    store: Entity<CompositorStore>,
    max_h: f32,
    focus: FocusHandle,
    /// Deactivation closes only after the first activation: one can arrive on map
    /// before the compositor grants focus.
    was_active: bool,
    window_hovered: bool,
    dismiss_task: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl AppMenu {
    fn new(
        target: Target,
        store: Entity<CompositorStore>,
        max_h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        clear_stale_pointer(window, cx);
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.was_active = true;
                this.dismiss_task = None;
            } else if this.was_active {
                this.dismiss_unless_hovered(window, cx);
            }
        });
        // Covers focus moved by the keyboard, with the pointer still on the name.
        let focus_moved = cx.observe_in(&store, window, |this, store, window, cx| {
            let active_id = &store.read(cx).state.active_id;
            let moved = active_id
                .as_ref()
                .is_some_and(|id| *id != this.target.window.id);
            if moved && !window.is_window_active() {
                this.dismiss_unless_hovered(window, cx);
            }
        });
        Self {
            target,
            store,
            max_h,
            focus,
            was_active: false,
            window_hovered: false,
            dismiss_task: None,
            _subscriptions: [activation, focus_moved],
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
        let slot = slot(cx);
        if slot.handle().is_some_and(|h| h.window_id() == me) {
            slot.clear();
        }
        window.remove_window();
    }

    fn run(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = &self.target.entry {
            match row {
                Row::NewWindow => marka_runner::launch_app(cx, entry.clone()),
                Row::Launch(action) => {
                    marka_runner::launch_app(cx, Arc::new(entry.for_action(action)))
                }
                _ => {}
            }
        }
        self.send(actions(row, &self.target), window, cx);
    }

    fn send(&mut self, actions: Vec<Action>, window: &mut Window, cx: &mut Context<Self>) {
        if !actions.is_empty() {
            self.store.read(cx).dispatch_if_open(actions, cx);
        }
        self.close(window, cx);
    }

    fn row(&self, ix: usize, row: Row, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        match row {
            Row::Separator => div()
                .h(px(separator_height(&t.shape)))
                .flex_none()
                .bg(t.palette.border)
                .into_any_element(),
            Row::Move { current } => div()
                .flex()
                .flex_col()
                .child(menu_label(t, row.label()))
                .child(self.workspaces(current, t, cx))
                .into_any_element(),
            _ => {
                let (label, checked) = (row.label(), row.checked());
                div()
                    .relative()
                    .child(menu_item(
                        t,
                        ix,
                        label,
                        false,
                        cx.listener(move |this, _, window, cx| this.run(&row, window, cx)),
                    ))
                    .when(checked, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right(px(t.shape.padding))
                                .flex()
                                .items_center()
                                .child(icon("icons/check.svg", t.palette.foreground)),
                        )
                    })
                    .into_any_element()
            }
        }
    }

    fn workspaces(&self, current: i32, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let hover = t.palette.foreground.opacity(0.12);
        div()
            .flex()
            .children(WORKSPACE_ICONS.iter().enumerate().map(|(i, path)| {
                let slot = i as i32 + 1;
                let color = if slot == current {
                    t.palette.primary
                } else {
                    t.palette.foreground
                };
                div()
                    .id(("workspace", i))
                    .flex_1()
                    .flex()
                    .justify_center()
                    .py(px(t.shape.gap))
                    .rounded(px(t.shape.radius))
                    .cursor_pointer()
                    .hover(|s| s.bg(hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let id = this.target.window.id.clone();
                        this.send(vec![Action::MoveWindow { id, slot }], window, cx);
                    }))
                    .child(icon(path, color))
            }))
    }
}

impl Render for AppMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hovered = window.is_window_hovered();
        if std::mem::replace(&mut self.window_hovered, hovered)
            && !hovered
            && !window.is_window_active()
        {
            self.dismiss_unless_hovered(window, cx);
        }
        let t = cx.theme().clone();
        let rows: Vec<_> = rows(&self.target)
            .into_iter()
            .enumerate()
            .map(|(ix, row)| self.row(ix, row, &t, cx))
            .collect();
        div()
            .size_full()
            .on_children_prepainted(|bounds, window, cx| {
                let Some(h) = bounds.first().map(|b| px(f32::from(b.size.height).ceil())) else {
                    return;
                };
                let target = size(px(WIDTH), h);
                if h > px(0.) && window.bounds().size != target {
                    window.defer(cx, move |window, cx| {
                        window.resize(target);
                        clear_stale_pointer(window, cx);
                    });
                }
            })
            .child(
                div()
                    .id("rows")
                    .w(px(WIDTH))
                    .max_h(px(self.max_h))
                    .overflow_y_scroll()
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
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .when_some(t.font.clone(), |d, f| d.font_family(f))
                    .track_focus(&self.focus)
                    .key_context(CONTEXT)
                    .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.close(window, cx)))
                    .children(rows),
            )
    }
}

#[cfg(test)]
pub(crate) fn test_window(id: &str, class: &str) -> AppWindow {
    AppWindow {
        id: id.into(),
        order: 1,
        class: class.into(),
        initial_class: class.into(),
        title: String::new(),
        workspace: 2,
        at: (0, 0),
        size: (0, 0),
        floating: false,
        fullscreen: false,
        hidden: false,
        focus_history: 0,
        identifier: None,
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_apps::parse_entry;
    use marka_compositor::BarState;

    use super::{test_window as window, *};

    fn matcher() -> Matcher {
        let src = "[Desktop Entry]\nType=Application\nName=Brave\nExec=brave\nActions=b;a;\n\
                   [Desktop Action a]\nName=Private\nExec=brave --private\n\
                   [Desktop Action b]\nName=Tor\nExec=brave --tor\n";
        Matcher::new(&[Arc::new(parse_entry("brave", src, "Hyprland").unwrap())])
    }

    fn target_of(id: &str, windows: &[AppWindow]) -> Target {
        target(id, windows, &matcher()).unwrap()
    }

    #[test]
    fn rows_with_entry() {
        let t = target_of("1", &[window("1", "brave")]);
        let launch = t.entry.as_ref().unwrap().actions.clone();
        assert_eq!(launch[0].name, "Tor");
        assert_eq!(
            rows(&t),
            [
                Row::NewWindow,
                Row::Launch(launch[0].clone()),
                Row::Launch(launch[1].clone()),
                Row::Separator,
                Row::Fullscreen(false),
                Row::Float(false),
                Row::Move { current: 2 },
                Row::Separator,
                Row::Close,
                Row::Quit {
                    name: "Brave".into(),
                    windows: 1
                },
            ]
        );
    }

    #[test]
    fn rows_without_entry_start_at_window_actions() {
        let rows = rows(&target_of("1", &[window("1", "Xyz")]));
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0], Row::Fullscreen(false));
        assert_eq!(rows[3], Row::Separator);
    }

    #[test]
    fn rows_show_window_state() {
        let mut w = window("1", "brave");
        w.fullscreen = true;
        assert!(rows(&target_of("1", &[w.clone()])).contains(&Row::Fullscreen(true)));
        w.floating = true;
        assert!(rows(&target_of("1", &[w])).contains(&Row::Float(true)));
    }

    #[test]
    fn quit_label_counts_windows() {
        let quit = |n: usize| {
            let windows: Vec<_> = (0..n).map(|i| window(&i.to_string(), "brave")).collect();
            rows(&target_of("0", &windows)).last().unwrap().label()
        };
        assert_eq!(quit(1), "Quit Brave");
        assert_eq!(quit(3), "Quit Brave (3)");
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(quit(1), "Salir de Brave");
        });
    }

    #[test]
    fn quit_covers_only_the_same_app() {
        let t = target_of(
            "1",
            &[
                window("1", "brave"),
                window("2", "foot"),
                window("3", "Brave"),
            ],
        );
        assert_eq!(t.app_windows, ["1", "3"]);
        assert_eq!(
            actions(rows(&t).last().unwrap(), &t),
            [
                Action::CloseWindow("1".into()),
                Action::CloseWindow("3".into())
            ]
        );
    }

    #[test]
    fn nameless_window_quits_only_itself() {
        let t = target_of("2", &[window("1", ""), window("2", ""), window("3", "")]);
        assert_eq!(t.app_windows, ["2"]);
        assert_eq!(t.name, "Unknown");
    }

    #[test]
    fn missing_window_has_no_target() {
        assert!(target("9", &[window("1", "brave")], &matcher()).is_none());
    }

    #[test]
    fn toggles_send_the_opposite_state() {
        let mut w = window("1", "brave");
        w.floating = true;
        let t = target_of("1", &[w]);
        let id = || "1".to_string();
        assert_eq!(
            actions(&Row::Fullscreen(false), &t),
            [Action::SetFullscreen { id: id(), on: true }]
        );
        assert_eq!(
            actions(&Row::Float(true), &t),
            [Action::SetFloating {
                id: id(),
                on: false
            }]
        );
        assert_eq!(actions(&Row::Close, &t), [Action::CloseWindow(id())]);
        assert_eq!(actions(&Row::NewWindow, &t), []);
    }

    #[test]
    fn menu_left_stays_on_screen() {
        assert_eq!(menu_left(400., 1920., 10.), 400.);
        assert_eq!(menu_left(400., 640., 10.), 370.);
        assert_eq!(menu_left(400., 200., 10.), 0.);
    }

    #[test]
    fn menu_fits_on_short_screens() {
        assert_eq!(max_height(1080., 10.), MAX_H);
        assert_eq!(max_height(540., 10.), 480.);
        assert_eq!(max_height(0., 10.), ROW_H);
    }

    async fn open_menu(cx: &mut TestAppContext) -> (Entity<AppName>, WindowHandle<AppMenu>) {
        open_menu_for(target_of("1", &[window("1", "brave")]), cx).await
    }

    async fn open_menu_for(
        target: Target,
        cx: &mut TestAppContext,
    ) -> (Entity<AppName>, WindowHandle<AppMenu>) {
        let app = cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            init(cx);
            let store = cx.new(|_| {
                CompositorStore::for_test(BarState {
                    active_id: Some("1".into()),
                    active_class: Some("brave".into()),
                    ..Default::default()
                })
            });
            cx.new(|cx| AppName::new(store, cx))
        });
        let handle = cx.update(|cx| {
            let app = app.clone();
            cx.open_window(WindowOptions::default(), move |window, cx| {
                build(target, app, window, cx)
            })
        });
        let handle = handle.await.unwrap();
        cx.update(|cx| slot(cx).set(handle));
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx))
            .unwrap();
        (app, handle)
    }

    fn unfocus(app: &Entity<AppName>, cx: &mut TestAppContext) {
        cx.update(|cx| {
            let store = app.read(cx).store.clone();
            store.update(cx, |s, cx| {
                s.state.active_id = None;
                s.state.active_class = None;
                cx.notify();
            });
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn name_and_target_stay_while_the_menu_is_open(cx: &mut TestAppContext) {
        let (app, handle) = open_menu(cx).await;
        unfocus(&app, cx);
        assert_eq!(cx.read(|cx| app.read(cx).name(cx)), Some("Brave".into()));
        handle
            .update(cx, |menu, _, _| assert_eq!(menu.target.window.id, "1"))
            .unwrap();

        cx.update(close);
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| app.read(cx).name(cx)), None);
    }

    #[gpui::test]
    async fn focus_on_another_window_dismisses_a_menu_that_never_got_focus(
        cx: &mut TestAppContext,
    ) {
        let (app, _) = open_menu(cx).await;
        unfocus(&app, cx);
        cx.advance_clock(2 * DISMISS_GRACE);
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);

        cx.update(|cx| {
            let store = app.read(cx).store.clone();
            store.update(cx, |s, cx| {
                s.state.active_id = Some("2".into());
                s.state.active_class = Some("foot".into());
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.advance_clock(2 * DISMISS_GRACE);
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.windows().is_empty()));
        assert_eq!(cx.read(|cx| app.read(cx).name(cx)), Some("foot".into()));
    }

    #[gpui::test]
    async fn leaving_the_name_dismisses_a_menu_that_never_got_focus(cx: &mut TestAppContext) {
        let (_app, _) = open_menu(cx).await;
        cx.update(|cx| {
            name_hovered(false, cx);
            name_hovered(true, cx);
        });
        cx.advance_clock(2 * DISMISS_GRACE);
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);

        cx.update(|cx| name_hovered(false, cx));
        cx.advance_clock(2 * DISMISS_GRACE);
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.windows().is_empty()));
    }

    #[gpui::test]
    async fn long_menu_is_capped(cx: &mut TestAppContext) {
        let mut target = target_of("1", &[window("1", "brave")]);
        let mut entry = AppEntry::clone(target.entry.as_ref().unwrap());
        entry.actions = entry.actions.iter().cycle().take(30).cloned().collect();
        target.entry = Some(Arc::new(entry));
        let (_app, handle) = open_menu_for(target, cx).await;
        cx.run_until_parked();
        let height = |cx: &mut TestAppContext| {
            handle
                .update(cx, |_, window, _| window.bounds().size.height)
                .unwrap()
        };
        assert_eq!(height(cx), px(MAX_H));

        handle.update(cx, |menu, _, _| menu.max_h = 300.).unwrap();
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(height(cx), px(300.));
    }

    #[gpui::test]
    async fn choosing_a_row_closes_the_menu(cx: &mut TestAppContext) {
        let (_app, handle) = open_menu(cx).await;
        handle
            .update(cx, |menu, window, cx| menu.run(&Row::Close, window, cx))
            .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(slot(cx).handle().is_none());
            assert!(cx.windows().is_empty());
        });
    }

    #[gpui::test]
    async fn clicking_the_name_again_closes_the_menu(cx: &mut TestAppContext) {
        let (app, _) = open_menu(cx).await;
        cx.update(|cx| toggle(app, cx));
        cx.run_until_parked();
        cx.update(|cx| assert!(cx.windows().is_empty() && !slot(cx).is_pending()));
    }
}
