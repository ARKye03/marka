use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, FocusHandle, IntoElement, KeyBinding,
    MouseButton, MouseDownEvent, Render, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, actions, div, img,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size, svg,
};
use marka_apps::Matcher;
use marka_hyprland::{ClientRect, Event, Hypr, WORKSPACE_COUNT, dsp, line_event, parse_event};
use marka_runner::AppIndex;
use marka_ui::theme::{ActiveTheme, WORKSPACE_ICONS};
use marka_ui::widgets::icon;

use crate::data::{self, Snapshot};
use crate::model::{self, Column, Dir, Sel};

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
    pub addr: String,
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

pub(crate) type Sink = Rc<dyn Fn(String)>;

fn hypr_sink(hypr: Option<Arc<Hypr>>) -> Sink {
    Rc::new(move |lua| {
        let Some(hypr) = hypr.clone() else {
            return;
        };
        smol::spawn(async move {
            if let Err(e) = hypr.dispatch(&lua).await {
                log::error!("dispatch `{lua}`: {e}");
            }
        })
        .detach();
    })
}

pub(crate) fn open(cx: &mut App) -> gpui::Result<WindowHandle<Overview>> {
    let hypr = match Hypr::from_env() {
        Ok(h) => Some(Arc::new(h)),
        Err(e) => {
            log::error!("hyprland unavailable: {e}");
            None
        }
    };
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
            let sink = hypr_sink(hypr.clone());
            cx.new(|cx| Overview::new(hypr, sink, window, cx))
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
    _tasks: Vec<Task<()>>,
}

impl Overview {
    pub(crate) fn new(
        hypr: Option<Arc<Hypr>>,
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
        if let Some(hypr) = hypr {
            let (tx, rx) = smol::channel::unbounded::<()>();
            let watcher = hypr.clone();
            tasks.push(cx.background_spawn(async move {
                watcher
                    .watch_lines(move |line| {
                        let workspace =
                            matches!(line.and_then(parse_event), Some(Event::Workspace(_)));
                        if workspace || line_event(line).is_some() {
                            let _ = tx.send_blocking(());
                        }
                    })
                    .await
            }));
            tasks.push(cx.spawn(async move |this, cx| {
                loop {
                    let h = hypr.clone();
                    let fetched = cx
                        .background_executor()
                        .spawn(async move { data::fetch(&h).await })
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
            _tasks: tasks,
        }
    }

    pub(crate) fn set_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.cols = model::columns(&snapshot.clients);
        self.focused_ws = snapshot.focused_ws;
        self.sel = if self.loaded {
            model::clamp(&self.cols, self.sel)
        } else {
            model::initial(
                &self.cols,
                snapshot.focused_ws,
                snapshot.active_addr.as_deref(),
            )
        };
        self.loaded = true;
        cx.notify();
    }

    fn step(&mut self, dir: Dir, cx: &mut Context<Self>) {
        self.sel = model::step(&self.cols, self.sel, dir);
        cx.notify();
    }

    fn activate(&mut self, sel: Sel, window: &mut Window) {
        match sel {
            Sel::Header(c) => (self.sink)(dsp::focus_workspace(c as i32 + 1)),
            Sel::Card(c, i) => {
                if let Some(w) = self.cols[c].windows.get(i) {
                    (self.sink)(dsp::focus_window(&w.addr));
                }
            }
        }
        window.remove_window();
    }

    pub(crate) fn drop_card(&mut self, dragged: &DraggedCard, target_col: usize) {
        if let Some(n) = model::drop_target(dragged.ws, target_col) {
            (self.sink)(dsp::move_window_to(&dragged.addr, n));
        }
    }

    fn app_icon(&self, w: &ClientRect) -> Option<PathBuf> {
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
        Some(p) => img(p)
            .size(px(size_px))
            .flex_none()
            .with_fallback(generic)
            .into_any_element(),
        None => generic(),
    }
}

fn card_title(w: &ClientRect) -> &str {
    [&w.title, &w.class]
        .into_iter()
        .map(|s| s.as_str())
        .find(|s| !s.is_empty())
        .unwrap_or("Untitled")
}

impl Render for Overview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                    addr: w.addr.clone(),
                    ws: w.workspace,
                };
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
                            .child(app_icon_el(self.app_icon(w), BIG_ICON, p.muted_foreground)),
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
                    .occlude()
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

            let over = p.surface;
            let mut column = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(gap)
                .overflow_hidden()
                .child(header)
                .children(cards)
                .occlude()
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

    fn rect(addr: &str, ws: i32, focus_history: i32) -> ClientRect {
        ClientRect {
            addr: addr.into(),
            class: "app".into(),
            title: "title".into(),
            workspace: ws,
            at: (0, 0),
            size: (1600, 900),
            floating: false,
            hidden: false,
            focus_history,
            stable_id: 0,
        }
    }

    fn snapshot(active: Option<&str>) -> Snapshot {
        Snapshot {
            clients: vec![rect("a", 1, 0), rect("b", 3, 1)],
            focused_ws: 1,
            active_addr: active.map(str::to_owned),
        }
    }

    fn open_view<'a>(
        cx: &'a mut TestAppContext,
        dir: &std::path::Path,
    ) -> (
        gpui::Entity<Overview>,
        &'a mut gpui::VisualTestContext,
        Rc<RefCell<Vec<String>>>,
    ) {
        cx.update(|cx| {
            settings_store::init(cx, dir.join("settings.toml"), dir.join("dock.json"));
            theme::apply(cx, theme::builtin(), Mode::Dark);
            bind_keys(cx);
        });
        let sent = Rc::new(RefCell::new(Vec::new()));
        let log = sent.clone();
        let sink: Sink = Rc::new(move |lua| log.borrow_mut().push(lua));
        let (view, cx) = cx.add_window_view(|window, cx| Overview::new(None, sink, window, cx));
        (view, cx, sent)
    }

    #[gpui::test]
    fn initial_selection_and_keyboard_activate(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx, _sent) = open_view(cx, dir.path());
        view.update(cx, |v, cx| v.set_snapshot(snapshot(Some("b")), cx));
        assert_eq!(view.read_with(cx, |v, _| v.sel), Sel::Card(2, 0));

        view.update(cx, |v, cx| v.set_snapshot(snapshot(None), cx));
        // Already loaded: the selection is kept, not reset.
        assert_eq!(view.read_with(cx, |v, _| v.sel), Sel::Card(2, 0));
    }

    #[gpui::test]
    fn right_then_enter_focuses_workspace_two(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx, sent) = open_view(cx, dir.path());
        view.update(cx, |v, cx| v.set_snapshot(snapshot(None), cx));
        assert_eq!(view.read_with(cx, |v, _| v.sel), Sel::Header(0));
        cx.dispatch_action(MoveRight);
        cx.dispatch_action(Activate);
        assert_eq!(*sent.borrow(), [dsp::focus_workspace(2)]);
    }

    #[gpui::test]
    fn drop_moves_only_to_another_column_and_stays_open(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx, sent) = open_view(cx, dir.path());
        view.update(cx, |v, cx| v.set_snapshot(snapshot(None), cx));
        let card = DraggedCard {
            addr: "b".into(),
            ws: 3,
        };
        view.update(cx, |v, _| v.drop_card(&card, 2));
        assert!(sent.borrow().is_empty());
        view.update(cx, |v, _| v.drop_card(&card, 4));
        assert_eq!(*sent.borrow(), [dsp::move_window_to("b", 5)]);
        assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);
    }

    #[gpui::test]
    fn activating_a_card_focuses_its_window(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx, sent) = open_view(cx, dir.path());
        view.update(cx, |v, cx| v.set_snapshot(snapshot(Some("a")), cx));
        cx.dispatch_action(Activate);
        assert_eq!(*sent.borrow(), [dsp::focus_window("a")]);
    }
}
