use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, FocusHandle, IntoElement, KeyBinding,
    MouseButton, MouseDownEvent, ObjectFit, Render, RenderImage, Task, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, actions,
    div, img,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size, svg,
};
use marka_apps::Matcher;
use marka_capture::wayland::Capturer;
use marka_capture_ui::thumbnail::render_image;
use marka_compositor::{Action, Change, Compositor, Kind, WORKSPACE_COUNT, Window as CompWindow};
use marka_i18n::{Msg, tr};
use marka_runner::AppIndex;
use marka_ui::scaled_img::scaled_img;
use marka_ui::theme::{ActiveTheme, WORKSPACE_ICONS};
use marka_ui::widgets::icon;
use smol::lock::Semaphore;

use crate::data::{self, Snapshot};
use crate::model::{self, Column, Dir, Sel};
use crate::thumbs::{self, Thumbs};

actions!(
    overview,
    [Close, Activate, MoveLeft, MoveRight, MoveUp, MoveDown]
);

const CONTEXT: &str = "Overview";
const APP_ICON: &str = "icons/apps.svg";
const BACKDROP_ALPHA: f32 = 0.85;
const EMPTY_ALPHA: f32 = 0.4;
const BIG_ICON: f32 = 48.;
const SMALL_ICON: f32 = 16.;
const CAPTURE_PARALLELISM: usize = 2;

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some(CONTEXT)),
        KeyBinding::new("enter", Activate, Some(CONTEXT)),
        KeyBinding::new("left", MoveLeft, Some(CONTEXT)),
        KeyBinding::new("right", MoveRight, Some(CONTEXT)),
        KeyBinding::new("up", MoveUp, Some(CONTEXT)),
        KeyBinding::new("down", MoveDown, Some(CONTEXT)),
    ]);
}

#[derive(Clone)]
pub(crate) struct DraggedCard {
    pub id: String,
    pub ws: i32,
}

struct DragPreview {
    title: String,
    icon: Option<PathBuf>,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let p = t.palette;
        div()
            .flex()
            .items_center()
            .gap(px(t.shape.padding))
            .p(px(t.shape.padding))
            .w(px(160.))
            .rounded(px(t.shape.radius))
            .border(px(t.shape.border_width * 2.))
            .border_color(p.primary)
            .bg(p.surface)
            .child(app_icon_el(self.icon.clone(), SMALL_ICON, p.foreground))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_xs()
                    .text_color(p.foreground)
                    .child(self.title.clone()),
            )
    }
}

pub(crate) type Sink = Rc<dyn Fn(Action)>;

fn comp_sink(comp: Option<Compositor>) -> Sink {
    Rc::new(move |action| {
        let Some(comp) = comp.clone() else {
            return;
        };
        smol::spawn(async move {
            if let Err(e) = comp.dispatch(&action).await {
                log::error!("dispatch {action:?}: {e}");
            }
        })
        .detach();
    })
}

pub(crate) fn open(cx: &mut App) -> Task<gpui::Result<WindowHandle<Overview>>> {
    let comp = Compositor::detect();
    if comp.is_none() {
        log::error!("no compositor detected");
    }
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                // Anchored to all four edges: the compositor picks the size.
                size: size(px(0.), px(0.)),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.overview".into(),
                layer: Layer::Overlay,
                anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::Exclusive,
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            let sink = comp_sink(comp.clone());
            cx.new(|cx| Overview::new(comp, sink, window, cx))
        },
    )
}

pub(crate) struct Overview {
    cols: [Column; WORKSPACE_COUNT],
    focused_ws: i32,
    sel: Sel,
    loaded: bool,
    sink: Sink,
    matcher: Matcher,
    focus: FocusHandle,
    live: HashSet<String>,
    captured: HashSet<String>,
    capture_enabled: bool,
    permits: Arc<Semaphore>,
    captures: Vec<Task<()>>,
    /// Replaced or dropped pictures, released from the window on the next render.
    to_drop: Vec<Arc<RenderImage>>,
    _tasks: Vec<Task<()>>,
}

impl Overview {
    pub(crate) fn new(
        comp: Option<Compositor>,
        sink: Sink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let matcher = match cx.try_global::<AppIndex>() {
            Some(index) => Matcher::new(&index.apps),
            None => Matcher::new(&[]),
        };
        let mut tasks = Vec::new();
        let capture_enabled = comp.as_ref().is_some_and(|c| c.kind() == Kind::Hyprland);
        if let Some(comp) = comp {
            let (tx, rx) = smol::channel::unbounded::<()>();
            let watcher = comp.clone();
            tasks.push(cx.background_spawn(async move {
                watcher
                    .watch(move |c| {
                        if matches!(
                            c,
                            Change::Connected
                                | Change::Workspace(_)
                                | Change::Windows
                                | Change::ActiveWindow(_)
                                | Change::WindowTitle { .. }
                        ) {
                            let _ = tx.send_blocking(());
                        }
                    })
                    .await
            }));
            tasks.push(cx.spawn(async move |this, cx| {
                loop {
                    let c = comp.clone();
                    let fetched = cx
                        .background_executor()
                        .spawn(async move { data::fetch(&c).await })
                        .await;
                    match fetched {
                        Ok(snapshot) => {
                            if this
                                .update(cx, |v, cx| v.set_snapshot(snapshot, cx))
                                .is_err()
                            {
                                return;
                            }
                        }
                        Err(e) => log::error!("overview: fetch failed: {e}"),
                    }
                    if rx.recv().await.is_err() {
                        return;
                    }
                    while rx.try_recv().is_ok() {}
                }
            }));
        }
        Self {
            cols: Default::default(),
            focused_ws: 0,
            sel: Sel::Header(0),
            loaded: false,
            sink,
            matcher,
            focus,
            live: HashSet::new(),
            captured: HashSet::new(),
            capture_enabled,
            permits: Arc::new(Semaphore::new(CAPTURE_PARALLELISM)),
            captures: Vec::new(),
            to_drop: Vec::new(),
            _tasks: tasks,
        }
    }

    pub(crate) fn set_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.cols = model::columns(&snapshot.windows);
        self.focused_ws = snapshot.focused_ws;
        self.sel = if self.loaded {
            model::clamp(&self.cols, self.sel)
        } else {
            model::initial(
                &self.cols,
                snapshot.focused_ws,
                snapshot.active_id.as_deref(),
            )
        };
        self.loaded = true;

        self.live = snapshot.windows.iter().map(|w| w.id.clone()).collect();
        let dropped = cx.default_global::<Thumbs>().retain(&self.live);
        self.to_drop.extend(dropped);
        self.captured.retain(|a| self.live.contains(a));
        if self.capture_enabled {
            self.capture_shown(cx);
        }
        cx.notify();
    }

    fn capture_shown(&mut self, cx: &mut Context<Self>) {
        let shown: Vec<CompWindow> = self
            .cols
            .iter()
            .flat_map(|c| c.windows.iter().cloned())
            .filter(|w| self.captured.insert(w.id.clone()))
            .collect();
        for window in shown {
            let permits = self.permits.clone();
            self.captures.push(cx.spawn(async move |this, cx| {
                let _permit = permits.acquire_arc().await;
                let id = window.id.clone();
                let frame = match Capturer::toplevel(window, false).await {
                    Ok(f) => f,
                    Err(e) => {
                        log::debug!("overview: capture {id}: {e}");
                        return;
                    }
                };
                let image = cx
                    .background_executor()
                    .spawn(
                        async move { render_image(&thumbs::downscale(&frame, thumbs::MAX_WIDTH)) },
                    )
                    .await;
                if let Some(image) = image {
                    let _ = this.update(cx, |v, cx| v.thumb_ready(id, Arc::new(image), cx));
                }
            }));
        }
    }

    /// A picture that lands after its window is gone is discarded.
    pub(crate) fn thumb_ready(
        &mut self,
        id: String,
        image: Arc<RenderImage>,
        cx: &mut Context<Self>,
    ) {
        if !self.live.contains(&id) {
            self.to_drop.push(image);
            return;
        }
        if let Some(old) = cx.default_global::<Thumbs>().put(id, image) {
            self.to_drop.push(old);
        }
        cx.notify();
    }

    fn step(&mut self, dir: Dir, cx: &mut Context<Self>) {
        self.sel = model::step(&self.cols, self.sel, dir);
        cx.notify();
    }

    fn activate(&mut self, sel: Sel, window: &mut Window) {
        match sel {
            Sel::Header(c) => (self.sink)(Action::FocusWorkspace(c as i32 + 1)),
            Sel::Card(c, i) => {
                if let Some(w) = self.cols[c].windows.get(i) {
                    (self.sink)(Action::FocusWindow(w.id.clone()));
                }
            }
        }
        window.remove_window();
    }

    pub(crate) fn drop_card(&mut self, dragged: &DraggedCard, target_col: usize) {
        if let Some(n) = model::drop_target(dragged.ws, target_col) {
            (self.sink)(Action::MoveWindow {
                id: dragged.id.clone(),
                slot: n,
            });
        }
    }

    fn app_icon(&self, w: &CompWindow) -> Option<PathBuf> {
        self.matcher.lookup(&w.class, &w.class)?.icon.clone()
    }
}

fn app_icon_el(path: Option<PathBuf>, size_px: f32, color: gpui::Hsla) -> AnyElement {
    let generic = move || {
        svg()
            .path(APP_ICON)
            .size(px(size_px))
            .flex_none()
            .text_color(color)
            .into_any_element()
    };
    match path {
        Some(p) => scaled_img(p, px(size_px))
            .size(px(size_px))
            .flex_none()
            .with_fallback(generic)
            .into_any_element(),
        None => generic(),
    }
}

trait DebugSelector: Sized {
    fn debug_selector_for_tests(self, selector: String) -> Self;
}

impl<T: InteractiveElement> DebugSelector for T {
    #[cfg(test)]
    fn debug_selector_for_tests(self, selector: String) -> Self {
        self.debug_selector(|| selector)
    }

    #[cfg(not(test))]
    fn debug_selector_for_tests(self, _: String) -> Self {
        self
    }
}

fn card_title(w: &CompWindow) -> &str {
    [&w.title, &w.class]
        .into_iter()
        .map(|s| s.as_str())
        .find(|s| !s.is_empty())
        .unwrap_or(tr(Msg::OverviewUntitled))
}

impl Render for Overview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for image in self.to_drop.drain(..) {
            window.drop_image(image).ok();
        }
        let t = cx.theme();
        let (p, shape) = (t.palette, t.shape);
        let gap = px(shape.gap);

        let columns = (0..WORKSPACE_COUNT).map(|c| {
            let col = &self.cols[c];
            let n = c as i32 + 1;
            let focused = n == self.focused_ws;
            let empty = col.windows.is_empty();
            let color = if focused {
                p.primary
            } else if !empty {
                p.occupied
            } else {
                p.vacant
            };
            let over = p.surface;
            let header_sel = self.sel == Sel::Header(c);
            let mut header = div()
                .flex()
                .justify_center()
                .py(px(shape.padding))
                .rounded(px(shape.radius))
                .border(px(shape.border_width * 2.))
                .border_color(if header_sel {
                    p.primary
                } else {
                    gpui::transparent_black()
                })
                .child(icon(WORKSPACE_ICONS[c], color))
                .id(("header", c))
                .occlude()
                .on_drop(cx.listener(move |this, d: &DraggedCard, _, _| this.drop_card(d, c)))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, _| {
                    if ev.standard_click() {
                        this.activate(Sel::Header(c), window);
                    }
                }));
            if empty && !focused {
                header = header.opacity(EMPTY_ALPHA);
            }

            let cards = col.windows.iter().enumerate().map(|(i, w)| {
                let selected = self.sel == Sel::Card(c, i);
                let dragged = DraggedCard {
                    id: w.id.clone(),
                    ws: w.workspace,
                };
                let thumb = cx.try_global::<Thumbs>().and_then(|t| t.get(&w.id));
                let title = card_title(w).to_owned();
                let icon_path = self.app_icon(w);
                let ratio = if w.size.1 > 0 {
                    (w.size.0 as f32 / w.size.1 as f32).clamp(0.5, 2.5)
                } else {
                    16. / 9.
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(shape.padding))
                    .p(px(shape.padding))
                    .rounded(px(shape.radius))
                    .border(px(shape.border_width * 2.))
                    .border_color(if selected { p.primary } else { p.border })
                    .bg(p.surface)
                    .child(
                        div()
                            .w_full()
                            .aspect_ratio(ratio)
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(shape.inner_radius()))
                            .bg(p.background)
                            .child(match thumb {
                                Some(image) => img(image)
                                    .size_full()
                                    .object_fit(ObjectFit::Contain)
                                    .into_any_element(),
                                None => app_icon_el(self.app_icon(w), BIG_ICON, p.muted_foreground),
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(shape.padding))
                            .child(app_icon_el(self.app_icon(w), SMALL_ICON, p.foreground))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_xs()
                                    .text_color(p.foreground)
                                    .child(card_title(w).to_owned()),
                            ),
                    )
                    .id(("card", c * WORKSPACE_COUNT * 10 + i))
                    .debug_selector_for_tests(format!("card-{c}-{i}"))
                    .occlude()
                    .drag_over::<DraggedCard>(move |style, _, _, _| style.bg(over))
                    .on_drop(cx.listener(move |this, d: &DraggedCard, _, _| this.drop_card(d, c)))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, _| {
                        if ev.standard_click() {
                            this.activate(Sel::Card(c, i), window);
                        }
                    }))
                    .on_drag(dragged, move |_, _, _, cx| {
                        cx.new(|_| DragPreview {
                            title: title.clone(),
                            icon: icon_path.clone(),
                        })
                    })
            });

            let mut column = div()
                .debug_selector_for_tests(format!("column-{c}"))
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(gap)
                .overflow_hidden()
                .child(header)
                .children(cards)
                .drag_over::<DraggedCard>(move |style, _, _, _| style.bg(over))
                .on_drop(cx.listener(move |this, d: &DraggedCard, _, _| this.drop_card(d, c)));
            if col.more > 0 {
                column = column.child(
                    div()
                        .flex()
                        .justify_center()
                        .text_xs()
                        .text_color(p.muted_foreground)
                        .child(format!("+{}", col.more)),
                );
            }
            column
        });

        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .bg(p.background.opacity(BACKDROP_ALPHA))
            .child(div().absolute().size_full().on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, window, _| window.remove_window()),
            ))
            .child(
                div()
                    .absolute()
                    .size_full()
                    .flex()
                    .gap(gap)
                    .p(gap)
                    .children(columns),
            )
            .on_action(cx.listener(|_, _: &Close, window, _| window.remove_window()))
            .on_action(cx.listener(|this, _: &Activate, window, _| {
                let sel = this.sel;
                this.activate(sel, window);
            }))
            .on_action(cx.listener(|this, _: &MoveLeft, _, cx| this.step(Dir::Left, cx)))
            .on_action(cx.listener(|this, _: &MoveRight, _, cx| this.step(Dir::Right, cx)))
            .on_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(Dir::Up, cx)))
            .on_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(Dir::Down, cx)))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui::TestAppContext;
    use marka_settings::Mode;
    use marka_ui::{settings_store, theme};

    use super::*;

    fn pic() -> Arc<gpui::RenderImage> {
        let buf =
            image::ImageBuffer::<image::Rgba<u8>, _>::from_pixel(1, 1, image::Rgba([0, 0, 0, 255]));
        Arc::new(gpui::RenderImage::new(vec![image::Frame::new(buf)]))
    }

    fn rect(id: &str, ws: i32, focus_history: i32) -> CompWindow {
        CompWindow {
            id: id.into(),
            order: 0,
            class: "app".into(),
            initial_class: "app".into(),
            title: "title".into(),
            workspace: ws,
            at: (0, 0),
            size: (1600, 900),
            floating: false,
            fullscreen: false,
            hidden: false,
            focus_history,
            identifier: None,
        }
    }

    #[test]
    fn untitled_card_spanish() {
        let mut w = rect("a", 1, 0);
        w.title.clear();
        w.class.clear();
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(card_title(&w), "Sin título");
        });
    }

    fn snapshot(active: Option<&str>) -> Snapshot {
        Snapshot {
            windows: vec![rect("a", 1, 0), rect("b", 3, 1)],
            focused_ws: 1,
            active_id: active.map(str::to_owned),
        }
    }

    fn open_view(
        cx: &mut TestAppContext,
        dir: &std::path::Path,
    ) -> (
        gpui::Entity<Overview>,
        gpui::VisualTestContext,
        Rc<RefCell<Vec<Action>>>,
    ) {
        cx.update(|cx| {
            settings_store::init(cx, dir.join("settings.toml"), dir.join("dock.json"));
            theme::apply(cx, theme::builtin(), Mode::Dark);
            bind_keys(cx);
            cx.set_global(Thumbs::default());
        });
        let sent = Rc::new(RefCell::new(Vec::new()));
        let log = sent.clone();
        let sink: Sink = Rc::new(move |a| log.borrow_mut().push(a));
        let (view, cx) = cx.add_window_view(|window, cx| Overview::new(None, sink, window, cx));
        (view, cx, sent)
    }

    #[gpui::test]
    fn initial_selection_and_keyboard_activate(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, mut cx, _sent) = open_view(cx, dir.path());
        let cx = &mut cx;
        view.update(cx, |v, cx| v.set_snapshot(snapshot(Some("b")), cx));
        assert_eq!(view.read_with(cx, |v, _| v.sel), Sel::Card(2, 0));

        view.update(cx, |v, cx| v.set_snapshot(snapshot(None), cx));
        // Already loaded: the selection is kept, not reset.
        assert_eq!(view.read_with(cx, |v, _| v.sel), Sel::Card(2, 0));
    }

    #[gpui::test]
    fn right_then_enter_focuses_workspace_two(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, mut cx, sent) = open_view(cx, dir.path());
        let cx = &mut cx;
        view.update(cx, |v, cx| v.set_snapshot(snapshot(None), cx));
        assert_eq!(view.read_with(cx, |v, _| v.sel), Sel::Header(0));
        cx.dispatch_action(MoveRight);
        cx.dispatch_action(Activate);
        assert_eq!(*sent.borrow(), [Action::FocusWorkspace(2)]);
    }

    #[gpui::test]
    fn drop_moves_only_to_another_column_and_stays_open(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, mut cx, sent) = open_view(cx, dir.path());
        let cx = &mut cx;
        view.update(cx, |v, cx| v.set_snapshot(snapshot(None), cx));
        let card = DraggedCard {
            id: "b".into(),
            ws: 3,
        };
        view.update(cx, |v, _| v.drop_card(&card, 2));
        assert!(sent.borrow().is_empty());
        view.update(cx, |v, _| v.drop_card(&card, 4));
        assert_eq!(
            *sent.borrow(),
            [Action::MoveWindow {
                id: "b".into(),
                slot: 5
            }]
        );
        assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);
    }

    #[gpui::test]
    fn pictures_of_gone_windows_are_ignored_and_dropped(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, mut cx, _sent) = open_view(cx, dir.path());
        let cx = &mut cx;
        view.update(cx, |v, cx| v.set_snapshot(snapshot(None), cx));
        view.update(cx, |v, cx| {
            v.thumb_ready("zzz".into(), pic(), cx);
            v.thumb_ready("a".into(), pic(), cx);
            v.thumb_ready("b".into(), pic(), cx);
        });
        let has = |cx: &mut gpui::VisualTestContext, addr: &str| {
            cx.update(|_, cx| cx.global::<Thumbs>().get(addr).is_some())
        };
        assert!(!has(cx, "zzz"));
        assert!(has(cx, "a") && has(cx, "b"));

        let only_a = Snapshot {
            windows: vec![rect("a", 1, 0)],
            ..snapshot(None)
        };
        view.update(cx, |v, cx| v.set_snapshot(only_a, cx));
        assert!(has(cx, "a") && !has(cx, "b"));
    }

    fn center(
        cx: &mut gpui::VisualTestContext,
        selector: &'static str,
    ) -> gpui::Point<gpui::Pixels> {
        cx.run_until_parked_with_frame();
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("no element {selector}"))
            .center()
    }

    #[gpui::test]
    fn dragging_onto_another_workspaces_card_moves_the_window(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, mut cx, sent) = open_view(cx, dir.path());
        let cx = &mut cx;
        let snap = Snapshot {
            windows: vec![rect("a", 1, 0), rect("b", 3, 1), rect("c", 3, 2)],
            ..snapshot(None)
        };
        view.update(cx, |v, cx| v.set_snapshot(snap, cx));
        let (from, to) = (center(cx, "card-0-0"), center(cx, "card-2-1"));
        cx.simulate_mouse_down(from, MouseButton::Left, Default::default());
        cx.simulate_mouse_move(
            from + gpui::point(px(20.), px(0.)),
            MouseButton::Left,
            Default::default(),
        );
        cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
        cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
        assert_eq!(
            *sent.borrow(),
            [Action::MoveWindow {
                id: "a".into(),
                slot: 3
            }]
        );
        assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);
    }

    #[gpui::test]
    fn clicking_empty_column_space_closes_the_overview(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, mut cx, sent) = open_view(cx, dir.path());
        let cx = &mut cx;
        view.update(cx, |v, cx| v.set_snapshot(snapshot(None), cx));
        cx.run_until_parked_with_frame();
        let col = cx.debug_bounds("column-8").expect("empty column");
        let at = col.bottom_right() - gpui::point(px(10.), px(10.));
        let weak = view.downgrade();
        drop(view);
        // Mouse-up would target the window this mouse-down already closed.
        cx.simulate_mouse_down(at, MouseButton::Left, Default::default());
        assert!(sent.borrow().is_empty());
        assert!(weak.upgrade().is_none(), "overview still open");
    }

    #[gpui::test]
    fn activating_a_card_focuses_its_window(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, mut cx, sent) = open_view(cx, dir.path());
        let cx = &mut cx;
        view.update(cx, |v, cx| v.set_snapshot(snapshot(Some("a")), cx));
        cx.dispatch_action(Activate);
        assert_eq!(*sent.borrow(), [Action::FocusWindow("a".into())]);
    }
}
