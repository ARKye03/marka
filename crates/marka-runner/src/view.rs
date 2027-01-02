use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext as _, Bounds, ClipboardItem, ClipboardKind, Context, Entity,
    EntityInputHandler, Focusable, Hsla, IntoElement, KeyBinding, Render, RenderImage,
    ScrollHandle, SharedString, Subscription, Task, Window, WindowBackgroundAppearance,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, actions, div, img,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size, svg,
};
use image::{Frame, RgbaImage};
use marka_apps::{Matcher, Ranker, icons};
use marka_compositor::{Action, Window as CompWindow};
use marka_emoji::Emoji;
use marka_i18n::{Lang, Msg, tr, trf};
use marka_search::{ResultIcon, SearchResult};
use marka_system::{
    ClipState, Clipboard, bounded,
    clipboard::{Entry, LIST_LIMIT},
};
use marka_ui::{
    scaled_img::scaled_img,
    theme::{ActiveTheme, Theme},
    widgets::pill,
};
use smol::stream::StreamExt;

use crate::clip::model::{CLIP_WIDTH, Filter, clip_height};
use crate::clip::page::{
    BUS_TIMEOUT, ClipPage, PANE_W, PageState, Source, fetch, pane_height, start_and_wait,
};
use crate::clip::preview::{self, Body};
use crate::clip::view as clip_view;
use crate::mode::{EscAction, ModeId, Origin, on_escape, split_prefix};
use crate::model::{
    ENTRY_H, HEADER_H, LIST_PAD, MAX_FILES, ROW_H, Row, RunnerModel, Section, currency_query,
};
use crate::rates::{self, RateStore};
use crate::services::{AppIndex, ClipClient, OpenWindows, Services, launch_app};
use crate::windows::{self, WindowEntry};
use marka_ui::input::{Backspace, Changed, Delete, Left, Right, TextInput};

actions!(
    runner,
    [
        SelectPrev, SelectNext, Activate, Close, Clear, TogglePin, NextFilter, PrevFilter
    ]
);

const CONTEXT: &str = "Runner";
const CLIP_CONTEXT: &str = "RunnerClip";
const CLIP_KEY_CONTEXT: &str = "Runner RunnerClip";
const WIDTH: f32 = 600.;
const ICON_SIZE: f32 = 32.;
const EMOJI_SIZE: f32 = 24.;
const MAX_EMOJI: usize = 50;
const DEBOUNCE: Duration = Duration::from_millis(150);
const FALLBACK_DISPLAY_H: f32 = 1080.;
const APP_ICON: &str = "icons/apps.svg";
const FILE_ICON: &str = "icons/docs.svg";
pub(crate) const PERF: &str = "marka_runner::perf";

pub(crate) fn bind_keys(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", SelectPrev, ctx),
        KeyBinding::new("down", SelectNext, ctx),
        KeyBinding::new("enter", Activate, ctx),
        KeyBinding::new("escape", Close, ctx),
        KeyBinding::new("ctrl-c", Clear, ctx),
        KeyBinding::new("ctrl-p", TogglePin, Some(CLIP_CONTEXT)),
        KeyBinding::new("tab", NextFilter, Some(CLIP_CONTEXT)),
        KeyBinding::new("shift-tab", PrevFilter, Some(CLIP_CONTEXT)),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Start {
    Search,
    Mode(ModeId),
}

enum Mode {
    Search,
    Clipboard(Box<ClipPage>),
    Windows(WindowsPage),
    Emoji(Origin),
}

struct WindowsPage {
    origin: Origin,
    list: WindowList,
    latest_in_use: bool,
    _fetch: Option<Task<()>>,
}

enum WindowList {
    Loading,
    /// Every open window, most recent first; the model's rows are the ones that match.
    Ready(Vec<Arc<WindowEntry>>),
    Unavailable,
}

fn initial_dims(start: Start, cx: &App) -> (f32, f32) {
    match start {
        Start::Search | Start::Mode(ModeId::Windows | ModeId::Emoji) => (WIDTH, ENTRY_H),
        Start::Mode(ModeId::Clipboard) => (
            CLIP_WIDTH,
            clip_height() + 2. * cx.theme().shape.border_width,
        ),
    }
}

pub(crate) fn open_runner(
    received: Instant,
    start: Start,
    cx: &mut App,
) -> Task<gpui::Result<WindowHandle<Runner>>> {
    {
        let services = cx.global_mut::<Services>();
        if matches!(services.clip, ClipClient::Failed) {
            services.clip = ClipClient::Unknown;
        }
    }
    let initial = initial_dims(start, cx);
    let display_h = cx
        .primary_display()
        .or_else(|| cx.displays().into_iter().next())
        .map(|d| f32::from(d.bounds().size.height))
        .unwrap_or_else(|| {
            log::warn!("no display bounds; assuming {FALLBACK_DISPLAY_H}px");
            FALLBACK_DISPLAY_H
        });
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(initial.0), px(initial.1)),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.runner".into(),
                layer: Layer::Overlay,
                anchor: Anchor::TOP,
                margin: Some((px(display_h / 4.), px(0.), px(0.), px(0.))),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::Exclusive,
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| Runner::new(received, start, initial, window, cx)),
    )
}

#[derive(Clone)]
pub(crate) enum RowIcon {
    Path(PathBuf),
    Image(Arc<RenderImage>),
    Fallback,
}

pub struct Runner {
    input: Entity<TextInput>,
    model: RunnerModel,
    ranker: Ranker,
    /// Parallel to the model's file rows; resolved off the main thread with each result set.
    file_icons: Vec<RowIcon>,
    scroll: ScrollHandle,
    file_search: Option<Task<()>>,
    mode: Mode,
    dims: (f32, f32),
    opened_at: Option<Instant>,
    edited_at: Option<Instant>,
    _subscriptions: [Subscription; 3],
}

impl Runner {
    /// `dims` is the size the window was requested with; the theme may have changed since.
    fn new(
        received: Instant,
        start: Start,
        dims: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new(tr(Msg::RunnerPlaceholder), cx));
        let sub = cx.subscribe_in(&input, window, |this, _, _: &Changed, window, cx| {
            this.edited_at = Some(Instant::now());
            this.on_input_changed(window, cx);
        });
        let theme_sub = cx.observe_global_in::<Theme>(window, |this, window, cx| {
            this.after_change(window, cx);
        });
        let rates_sub = cx.observe_global_in::<RateStore>(window, |this, window, cx| {
            if this.model.set_rates(rates::state(cx)) {
                this.after_change(window, cx);
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        let mut this = Self {
            input,
            model: RunnerModel::new(),
            ranker: Ranker::new(),
            file_icons: Vec::new(),
            scroll: ScrollHandle::new(),
            file_search: None,
            mode: Mode::Search,
            dims,
            opened_at: Some(received),
            edited_at: None,
            _subscriptions: [sub, theme_sub, rates_sub],
        };
        match start {
            Start::Search => this.requery(window, cx),
            Start::Mode(mode) => this.enter_mode(mode, Origin::Keybind, window, cx),
        }
        this
    }

    fn on_input_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.input.read(cx).content().to_owned();
        if let Some(mode) = self.mode_id() {
            if let Some(rest) = content.strip_prefix(' ') {
                self.input.update(cx, |input, cx| {
                    input.reset(window, cx);
                    input.replace_text_in_range(None, rest, window, cx);
                });
                return;
            }
            match mode {
                ModeId::Clipboard => self.refresh_clip(window, cx),
                ModeId::Windows => self.filter_windows(window, cx),
                ModeId::Emoji => self.find_emoji(window, cx),
            }
            return;
        }
        match split_prefix(&content) {
            Some((mode, rest)) => {
                self.enter_mode(mode, Origin::Prefix, window, cx);
                self.input.update(cx, |input, cx| {
                    input.reset(window, cx);
                    if !rest.is_empty() {
                        input.replace_text_in_range(None, rest, window, cx);
                    }
                });
            }
            None => self.requery(window, cx),
        }
    }

    /// `None` while search is showing.
    pub(crate) fn mode_id(&self) -> Option<ModeId> {
        match self.mode {
            Mode::Search => None,
            Mode::Clipboard(_) => Some(ModeId::Clipboard),
            Mode::Windows(_) => Some(ModeId::Windows),
            Mode::Emoji(_) => Some(ModeId::Emoji),
        }
    }

    pub(crate) fn is_clipboard(&self) -> bool {
        self.mode_id() == Some(ModeId::Clipboard)
    }

    /// The origin of the mode showing; `None` while search is showing.
    fn origin(&self) -> Option<Origin> {
        match &self.mode {
            Mode::Search => None,
            Mode::Clipboard(page) => Some(page.origin),
            Mode::Windows(page) => Some(page.origin),
            Mode::Emoji(origin) => Some(*origin),
        }
    }

    fn clip(&self) -> Option<&ClipPage> {
        match &self.mode {
            Mode::Clipboard(page) => Some(page),
            Mode::Search | Mode::Windows(_) | Mode::Emoji(_) => None,
        }
    }

    fn clip_mut(&mut self) -> Option<&mut ClipPage> {
        match &mut self.mode {
            Mode::Clipboard(page) => Some(page),
            Mode::Search | Mode::Windows(_) | Mode::Emoji(_) => None,
        }
    }

    pub(crate) fn enter_mode(
        &mut self,
        mode: ModeId,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_search = None;
        self.release_clip(window);
        // A half-typed mode prefix is not something to search for in the mode.
        if origin == Origin::Keybind
            && self.mode_id().is_none()
            && self.input.read(cx).content().trim_start().starts_with(':')
        {
            self.input.update(cx, |input, cx| input.reset(window, cx));
        }
        let placeholder = match mode {
            ModeId::Clipboard => {
                let mut page = ClipPage::new(origin);
                page.changes = Some(self.watch_clip(window, cx));
                self.mode = Mode::Clipboard(Box::new(page));
                tr(Msg::RunnerClipPlaceholder)
            }
            ModeId::Windows => {
                self.mode = Mode::Windows(self.fetch_windows(origin, window, cx));
                self.model.set_rows("", Section::Windows, Vec::new());
                tr(Msg::RunnerWindowsPlaceholder)
            }
            ModeId::Emoji => {
                self.mode = Mode::Emoji(origin);
                self.find_emoji(window, cx);
                tr(Msg::RunnerEmojiPlaceholder)
            }
        };
        self.input
            .update(cx, |input, cx| input.set_placeholder(placeholder, cx));
        self.after_change(window, cx);
    }

    fn leave_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_clip(window);
        self.mode = Mode::Search;
        self.input.update(cx, |input, cx| {
            input.set_placeholder(tr(Msg::RunnerPlaceholder), cx)
        });
        self.input.update(cx, |input, cx| input.reset(window, cx));
        self.requery(window, cx);
    }

    fn fetch_windows(
        &self,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> WindowsPage {
        let Some(access) = cx.global::<Services>().windows.clone() else {
            return WindowsPage {
                origin,
                list: WindowList::Unavailable,
                latest_in_use: true,
                _fetch: None,
            };
        };
        let found = (access.list)(cx);
        WindowsPage {
            origin,
            list: WindowList::Loading,
            latest_in_use: true,
            _fetch: Some(cx.spawn_in(window, async move |this, cx| {
                let found = found.await;
                let _ = this.update_in(cx, |this, window, cx| this.set_windows(found, window, cx));
            })),
        }
    }

    fn set_windows(
        &mut self,
        found: io::Result<OpenWindows>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Mode::Windows(page) = &mut self.mode else {
            return;
        };
        page.list = match found {
            Ok((found, active_workspace)) => {
                let matcher = Matcher::new(&cx.global::<AppIndex>().apps);
                let found = windows::order(found);
                page.latest_in_use = windows::in_use(found.first(), active_workspace);
                let entries = found.into_iter().map(|window| {
                    let app = matcher.lookup(&window.class, &window.initial_class);
                    Arc::new(WindowEntry { window, app })
                });
                WindowList::Ready(entries.collect())
            }
            Err(e) => {
                log::warn!("runner: list windows: {e}");
                WindowList::Unavailable
            }
        };
        self.filter_windows(window, cx);
    }

    fn filter_windows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Mode::Windows(WindowsPage {
            list: WindowList::Ready(entries),
            latest_in_use,
            ..
        }) = &self.mode
        {
            let query = self.input.read(cx).content();
            let rows: Vec<_> = entries
                .iter()
                .filter(|e| {
                    let app_name = e.app.as_ref().map(|app| app.name.as_str());
                    windows::matches(&e.window, app_name, query)
                })
                .cloned()
                .map(Row::Window)
                .collect();
            let selected = windows::initial(rows.len(), query, *latest_in_use);
            self.model.set_rows(query, Section::Windows, rows);
            self.model.select(selected);
        }
        self.after_change(window, cx);
    }

    fn find_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.input.read(cx).content();
        let found = marka_emoji::search(query, MAX_EMOJI);
        let rows = found.into_iter().map(Row::Emoji).collect();
        self.model.set_rows(query, Section::Emoji, rows);
        self.after_change(window, cx);
    }

    /// Shown in place of the rows.
    fn message(&self) -> Option<&'static str> {
        let answered = match &self.mode {
            Mode::Search | Mode::Clipboard(_) => false,
            Mode::Windows(page) => match page.list {
                WindowList::Unavailable => return Some(tr(Msg::RunnerWindowsUnavailable)),
                WindowList::Loading => false,
                WindowList::Ready(_) => true,
            },
            Mode::Emoji(_) => true,
        };
        (answered && self.model.rows().is_empty()).then(|| tr(Msg::RunnerNoMatches))
    }

    /// Connects once, then refreshes on every daemon change until the page is dropped.
    fn watch_clip(&self, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        let known = cx.global::<Services>().clip.clone();
        cx.spawn_in(window, async move |this, cx| {
            let clip = match known {
                ClipClient::Ready(clip) => clip,
                ClipClient::Failed => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.set_clip_state(PageState::Unavailable, window, cx)
                    });
                    return;
                }
                ClipClient::Unknown => {
                    let connected = cx
                        .background_executor()
                        .spawn(bounded(BUS_TIMEOUT, Clipboard::connect()))
                        .await;
                    let client = match connected {
                        Ok(clip) => Some(Arc::new(clip)),
                        Err(e) => {
                            log::warn!("clipboard: connect: {e}");
                            None
                        }
                    };
                    let stored = client.clone();
                    let _ = this.update_in(cx, |this, window, cx| {
                        let ready = stored.is_some();
                        cx.global_mut::<Services>().clip = match stored {
                            Some(clip) => ClipClient::Ready(clip),
                            None => ClipClient::Failed,
                        };
                        if !ready {
                            this.set_clip_state(PageState::Unavailable, window, cx);
                        }
                    });
                    let Some(clip) = client else { return };
                    clip
                }
            };
            let changes = bounded(BUS_TIMEOUT, clip.changes()).await;
            if this
                .update_in(cx, |this, window, cx| this.refresh_clip(window, cx))
                .is_err()
            {
                return;
            }
            match changes {
                Ok(mut changes) => {
                    while changes.next().await.is_some() {
                        if this
                            .update_in(cx, |this, window, cx| this.refresh_clip(window, cx))
                            .is_err()
                        {
                            return;
                        }
                    }
                }
                Err(e) => log::warn!("clipboard: watch changes: {e}"),
            }
        })
    }

    fn release_clip(&mut self, window: &mut Window) {
        let Some(page) = self.clip_mut() else { return };
        let mut bodies = page.cache.drain();
        if let Some((_, shown)) = page.preview.take()
            && !bodies.iter().any(|b| same_image(b, &shown))
        {
            bodies.push(shown);
        }
        page.preview_task = None;
        for body in bodies {
            drop_body(window, body);
        }
    }

    fn close_runner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_clip(window);
        close_window(window, cx);
    }

    fn preview_source(&self, cx: &App) -> Option<Source> {
        #[cfg(test)]
        if let Some(fake) = self.clip().and_then(|p| p.fake.clone()) {
            return Some(Source::Fake(fake));
        }
        Self::client(cx).map(Source::Bus)
    }

    fn load_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.preview_source(cx);
        let scale = window.scale_factor();
        let Some(page) = self.clip_mut() else { return };
        let Some(entry) = page.model.selected().cloned() else {
            page.preview = None;
            page.preview_task = None;
            return;
        };
        if page.preview.as_ref().is_some_and(|(id, _)| *id == entry.id) {
            page.preview_task = None;
            return;
        }
        if let Some(body) = page.cache.get(entry.id) {
            page.preview = Some((entry.id, body));
            page.preview_task = None;
            cx.notify();
            return;
        }
        let Some(source) = source else { return };
        let (max_w, max_h) = ((PANE_W * scale) as u32, (pane_height() * scale) as u32);
        let (id, kind) = (entry.id, entry.kind);
        page.preview_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(preview::DEBOUNCE).await;
            let (body, cacheable) = cx
                .background_executor()
                .spawn(fetch(source, id, kind, max_w, max_h))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.set_preview(id, body, cacheable, window, cx)
            });
        }));
    }

    fn set_preview(
        &mut self,
        id: i64,
        body: Body,
        cacheable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = self.clip_mut() else { return };
        if page.model.selected().map(|e| e.id) != Some(id) {
            drop_body(window, body);
            return;
        }
        if cacheable && let Some(evicted) = page.cache.insert(id, body.clone()) {
            drop_body(window, evicted);
        }
        page.preview = Some((id, body));
        cx.notify();
    }

    fn set_clip_state(&mut self, state: PageState, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.clip_mut() {
            page.state = state;
            self.after_change(window, cx);
        }
    }

    fn refresh_clip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ClipClient::Ready(clip) = cx.global::<Services>().clip.clone() else {
            return;
        };
        let query = self.input.read(cx).content().to_owned();
        let Some(page) = self.clip_mut() else { return };
        let generation = page.model.begin();
        page.list = Some(cx.spawn_in(window, async move |this, cx| {
            let (state, entries) = cx
                .background_executor()
                .spawn(async move {
                    let state = bounded(BUS_TIMEOUT, clip.state()).await;
                    let entries = match &state {
                        Ok(ClipState::NotRunning) => Ok(Vec::new()),
                        Ok(_) => bounded(BUS_TIMEOUT, clip.list(&query, LIST_LIMIT)).await,
                        Err(e) => Err(e.clone()),
                    };
                    (state, entries)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.apply_clip(generation, state, entries, window, cx)
            });
        }));
    }

    fn apply_clip(
        &mut self,
        generation: u64,
        state: Result<ClipState, String>,
        entries: Result<Vec<Entry>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = self.clip_mut() else { return };
        let (state, entries) = match (state, entries) {
            (Ok(state), Ok(entries)) => (PageState::Daemon(state), entries),
            (state, entries) => {
                log::warn!(
                    "clipboard: list: {}",
                    state.err().or(entries.err()).unwrap_or_default()
                );
                (PageState::Unavailable, Vec::new())
            }
        };
        if page.model.apply(generation, entries) {
            page.state = state;
            self.after_change(window, cx);
        }
    }

    fn client(cx: &App) -> Option<Arc<Clipboard>> {
        match &cx.global::<Services>().clip {
            ClipClient::Ready(clip) => Some(clip.clone()),
            _ => None,
        }
    }

    pub(crate) fn click_clip_row(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.clip_mut() {
            page.model.select(ix);
        }
        self.copy_selected(window, cx);
    }

    pub(crate) fn set_clip_filter(
        &mut self,
        filter: Filter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.clip_mut() {
            page.model.set_filter(filter);
            self.after_change(window, cx);
        }
    }

    fn cycle_filter(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.clip_mut() {
            page.model.cycle(forward);
            self.after_change(window, cx);
        }
    }

    fn next_filter(&mut self, _: &NextFilter, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_filter(true, window, cx);
    }

    fn prev_filter(&mut self, _: &PrevFilter, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_filter(false, window, cx);
    }

    pub(crate) fn copy_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.clip().and_then(|p| p.model.selected()).map(|e| e.id) else {
            return;
        };
        let Some(clip) = Self::client(cx) else { return };
        self.close_runner(window, cx);
        cx.background_spawn(async move {
            if let Err(e) = bounded(BUS_TIMEOUT, clip.copy(id)).await {
                log::warn!("clipboard: copy {id}: {e}");
            }
        })
        .detach();
    }

    fn toggle_pin(&mut self, _: &TogglePin, _: &mut Window, cx: &mut Context<Self>) {
        let Some((id, pinned)) = self
            .clip()
            .and_then(|p| p.model.selected())
            .map(|e| (e.id, e.pinned))
        else {
            return;
        };
        let Some(clip) = Self::client(cx) else { return };
        cx.background_spawn(async move {
            if let Err(e) = bounded(BUS_TIMEOUT, clip.pin(id, !pinned)).await {
                log::warn!("clipboard: pin {id}: {e}");
            }
        })
        .detach();
    }

    fn delete_selected(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.clip().and_then(|p| p.model.selected()).map(|e| e.id) else {
            return;
        };
        let Some(clip) = Self::client(cx) else { return };
        cx.background_spawn(async move {
            if let Err(e) = bounded(BUS_TIMEOUT, clip.delete(id)).await {
                log::warn!("clipboard: delete {id}: {e}");
            }
        })
        .detach();
    }

    pub(crate) fn start_daemon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(clip) = Self::client(cx) else { return };
        let Some(page) = self.clip_mut() else { return };
        page.state = PageState::Starting;
        page.start = Some(cx.spawn_in(window, async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { start_and_wait(&clip).await })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match started {
                Ok(()) => this.refresh_clip(window, cx),
                Err(e) => {
                    log::warn!("clipboard: start daemon: {e}");
                    this.set_clip_state(PageState::StartFailed, window, cx);
                }
            });
        }));
        self.after_change(window, cx);
    }

    pub(crate) fn resume_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(clip) = Self::client(cx) else { return };
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { bounded(BUS_TIMEOUT, clip.set_recording(true)).await })
                .await;
            if let Err(e) = result {
                log::warn!("clipboard: resume recording: {e}");
            }
            let _ = this.update_in(cx, |this, window, cx| this.refresh_clip(window, cx));
        })
        .detach();
    }

    pub(crate) fn close_from_toggle(&mut self, window: &mut Window, _: &mut Context<Self>) {
        self.release_clip(window);
        window.remove_window();
    }

    fn requery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).content().to_owned();
        // Replacing the task drops (cancels) any pending search.
        self.file_search = None;
        let query = text.trim();
        if query.starts_with(':') {
            let modes = ModeId::ALL
                .iter()
                .filter(|mode| mode.prefix().starts_with(query))
                .map(|&mode| Row::Mode(mode))
                .collect();
            self.model.set_rows(query, Section::Modes, modes);
            self.after_change(window, cx);
            return;
        }
        if currency_query(query).is_some() {
            rates::request(cx);
            self.model.set_rates(rates::state(cx));
        }
        let services = cx.global::<Services>();
        let index = cx.global::<AppIndex>();
        self.model
            .set_query(&text, &index.apps, &mut self.ranker, &services.counts);
        let provider = services.provider.clone();

        if self.model.wants_file_search()
            && let Some(provider) = provider
        {
            let query = self.model.query().to_owned();
            self.file_search = Some(cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(DEBOUNCE).await;
                let terms = search_terms(&query);
                let found = cx
                    .background_executor()
                    .spawn(async move {
                        match provider.search(&terms).await {
                            Ok(results) => results
                                .into_iter()
                                .take(MAX_FILES)
                                .map(|r| {
                                    let icon = file_icon(&r.icon);
                                    (r, icon)
                                })
                                .collect(),
                            Err(e) => {
                                log::warn!("file search {terms:?}: {e}");
                                Vec::new()
                            }
                        }
                    })
                    .await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.set_files(query, found, window, cx)
                });
            }));
        }
        self.after_change(window, cx);
    }

    fn set_files(
        &mut self,
        query: String,
        found: Vec<(SearchResult, RowIcon)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if query != self.model.query() {
            return;
        }
        let (files, icons): (Vec<_>, Vec<_>) = found.into_iter().unzip();
        for old in std::mem::replace(&mut self.file_icons, icons) {
            if let RowIcon::Image(image) = old {
                let _ = window.drop_image(image);
            }
        }
        self.model.set_files(&query, files);
        self.after_change(window, cx);
    }

    fn after_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let border = 2. * cx.theme().shape.border_width;
        let dims = match self.mode {
            Mode::Search => (WIDTH, self.model.panel_height() + border),
            Mode::Windows(_) | Mode::Emoji(_) if self.message().is_some() => {
                (WIDTH, ENTRY_H + 2. * LIST_PAD + ROW_H + border)
            }
            Mode::Windows(_) | Mode::Emoji(_) => (WIDTH, self.model.panel_height() + border),
            Mode::Clipboard(_) => (CLIP_WIDTH, clip_height() + border),
        };
        if dims != self.dims {
            self.dims = dims;
            window.resize(size(px(dims.0), px(dims.1)));
        }
        self.load_preview(window, cx);
        self.scroll_to_selected();
        cx.notify();
    }

    fn scroll_to_selected(&self) {
        if let Some(page) = self.clip() {
            if page.model.selected().is_some() {
                self.scroll.scroll_to_item(clip_view::child_index(
                    &page.model.groups(),
                    page.model.selected_index(),
                ));
            }
        } else if self.model.selected().is_some() {
            let sections = self.model.sections();
            self.scroll
                .scroll_to_item(child_index(&sections, self.model.selected_index()));
        }
    }

    fn select_prev(&mut self, _: &SelectPrev, window: &mut Window, cx: &mut Context<Self>) {
        match self.clip_mut() {
            Some(page) => page.model.select_prev(),
            None => self.model.select_prev(),
        }
        self.load_preview(window, cx);
        self.scroll_to_selected();
        cx.notify();
    }

    fn select_next(&mut self, _: &SelectNext, window: &mut Window, cx: &mut Context<Self>) {
        match self.clip_mut() {
            Some(page) => page.model.select_next(),
            None => self.model.select_next(),
        }
        self.load_preview(window, cx);
        self.scroll_to_selected();
        cx.notify();
    }

    fn activate(&mut self, _: &Activate, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.clip() {
            if page.needs_start() {
                self.start_daemon(window, cx);
            } else {
                self.copy_selected(window, cx);
            }
            return;
        }
        self.activate_row(self.model.selected_index(), window, cx);
    }

    fn close(&mut self, _: &Close, window: &mut Window, cx: &mut Context<Self>) {
        match self.origin().map(on_escape) {
            Some(EscAction::BackToSearch) => self.leave_mode(window, cx),
            _ => self.close_runner(window, cx),
        }
    }

    fn backspace_on_empty(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.read(cx).content().is_empty() {
            self.leave_mode(window, cx);
            cx.stop_propagation();
        }
    }

    fn filter_left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_filter(false, window, cx);
        cx.stop_propagation();
    }

    fn filter_right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_filter(true, window, cx);
        cx.stop_propagation();
    }

    fn clear(&mut self, _: &Clear, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.reset(window, cx));
    }

    fn activate_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.model.rows().get(ix).cloned() else {
            return;
        };
        match row {
            Row::Mode(mode) => {
                self.enter_mode(mode, Origin::Prefix, window, cx);
                self.input.update(cx, |input, cx| input.reset(window, cx));
                return;
            }
            Row::Window(entry) => {
                let access = cx.global::<Services>().windows.clone();
                self.close_runner(window, cx);
                if let Some(access) = access {
                    (access.sink)(Action::FocusWindow(entry.window.id.clone()), cx);
                }
                return;
            }
            Row::NoRates(_) => return,
            Row::App(app) => launch_app(cx, app),
            Row::File(file) => {
                if let Some(provider) = cx.global::<Services>().provider.clone() {
                    let terms = search_terms(self.model.query());
                    cx.background_spawn(async move {
                        if let Err(e) = provider.activate(&file.id, &terms).await {
                            log::error!("activate file {}: {e}", file.id);
                        }
                    })
                    .detach();
                }
            }
            Row::Math { value, .. } => {
                cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(value))
            }
            Row::Emoji(emoji) => cx.write_clipboard(
                ClipboardKind::Standard,
                ClipboardItem::new_string(emoji.text.to_owned()),
            ),
        }
        self.close_runner(window, cx);
    }

    fn render_row(
        &self,
        ix: usize,
        row: &Row,
        file_ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = ix == self.model.selected_index();
        let theme = cx.theme();
        let (p, shape) = (theme.palette, theme.shape);
        let (text, dim) = if selected {
            (p.primary_foreground, p.primary_foreground.opacity(0.75))
        } else {
            (p.foreground, p.muted_foreground)
        };
        let (icon, name, secondary): (AnyElement, SharedString, Option<SharedString>) = match row {
            Row::Math { label, note, .. } => (
                div().size(px(ICON_SIZE)).flex_none().into_any_element(),
                format!("= {label}").into(),
                note.clone().map(Into::into),
            ),
            Row::NoRates(reason) => (
                div().size(px(ICON_SIZE)).flex_none().into_any_element(),
                (*reason).into(),
                None,
            ),
            Row::App(app) => (
                row_icon(
                    app.icon.clone().map_or(RowIcon::Fallback, RowIcon::Path),
                    APP_ICON,
                    text,
                ),
                app.name.clone().into(),
                app.generic_name
                    .clone()
                    .or_else(|| app.comment.clone())
                    .map(Into::into),
            ),
            Row::File(file) => (
                row_icon(
                    self.file_icons
                        .get(file_ix)
                        .cloned()
                        .unwrap_or(RowIcon::Fallback),
                    FILE_ICON,
                    text,
                ),
                file.name.clone().into(),
                Some(file.description.clone().into()).filter(|s: &SharedString| !s.is_empty()),
            ),
            Row::Mode(mode) => (
                row_icon(RowIcon::Fallback, mode.icon(), text),
                mode.prefix().into(),
                Some(mode.description().into()),
            ),
            Row::Window(entry) => (
                row_icon(
                    entry
                        .app
                        .as_ref()
                        .and_then(|app| app.icon.clone())
                        .map_or(RowIcon::Fallback, RowIcon::Path),
                    APP_ICON,
                    text,
                ),
                window_title(&entry.window),
                Some(window_detail(entry)).filter(|s| !s.is_empty()),
            ),
            Row::Emoji(emoji) => (
                div()
                    .size(px(ICON_SIZE))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(EMOJI_SIZE))
                    .child(emoji.text)
                    .into_any_element(),
                emoji_name(emoji).into(),
                None,
            ),
        };
        div()
            .id(ix)
            .h(px(ROW_H))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(shape.gap))
            .px(px(shape.gap))
            .rounded(px(shape.radius))
            .text_color(text)
            .when(selected, |d| d.bg(p.primary))
            .when(!selected, |d| d.hover(|s| s.bg(p.foreground.opacity(0.08))))
            .on_click(cx.listener(move |this, _, window, cx| this.activate_row(ix, window, cx)))
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        div()
                            .text_sm()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(name),
                    )
                    .children(secondary.map(|s| {
                        div()
                            .text_xs()
                            .text_color(dim)
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(s)
                    })),
            )
            .into_any_element()
    }
}

impl Render for Runner {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(t) = self.opened_at.take() {
            log::debug!(target: PERF, "toggle to first render: {:?}", t.elapsed());
        }
        if let Some(t) = self.edited_at.take() {
            log::debug!(
                target: PERF,
                "input change to render: {:?} ({} rows)",
                t.elapsed(),
                self.model.rows().len()
            );
        }

        let t = cx.theme().clone();
        let mode = self.mode_id();
        let clip = self.is_clipboard();
        let message = self.message();
        let mut list: Vec<AnyElement> = Vec::new();
        if !clip {
            let sections = self.model.sections();
            list.reserve(self.model.rows().len() + sections.len());
            for (section, range) in &sections {
                list.push(section_header(*section, &t));
                for ix in range.clone() {
                    let row = &self.model.rows()[ix];
                    list.push(self.render_row(ix, row, ix - range.start, cx));
                }
            }
        }
        let query_empty = self.input.read(cx).content().is_empty();
        let page = self.clip().map(|page| {
            let scroll = self.scroll.clone();
            clip_view::render(page, &scroll, query_empty, cx)
        });

        pill(&t)
            .key_context(if clip { CLIP_KEY_CONTEXT } else { CONTEXT })
            .on_action(cx.listener(Self::select_prev))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(Self::close))
            .on_action(cx.listener(Self::clear))
            .when(mode.is_some(), |d| {
                d.capture_action(cx.listener(Self::backspace_on_empty))
            })
            .when(clip, |d| {
                d.on_action(cx.listener(Self::delete_selected))
                    .capture_action(cx.listener(Self::filter_left))
                    .capture_action(cx.listener(Self::filter_right))
                    .on_action(cx.listener(Self::toggle_pin))
                    .on_action(cx.listener(Self::next_filter))
                    .on_action(cx.listener(Self::prev_filter))
            })
            .size_full()
            .p_0()
            .flex_col()
            .items_stretch()
            .overflow_hidden()
            .text_color(t.palette.foreground)
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            .child(
                div()
                    .h(px(ENTRY_H))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(t.shape.gap * 1.5))
                    .text_lg()
                    .when_some(mode, |d, mode| {
                        let label = match mode {
                            ModeId::Clipboard => tr(Msg::QuickmenuClipboard),
                            ModeId::Windows | ModeId::Emoji => mode.description(),
                        };
                        d.child(clip_view::chip(&t, label))
                    })
                    .child(self.input.clone()),
            )
            .children(page)
            .when_some(message, |d, text| {
                d.child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(t.palette.muted_foreground)
                        .child(text),
                )
            })
            .when(!list.is_empty(), |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .py(px(LIST_PAD))
                        .px(px(LIST_PAD))
                        .child(
                            div()
                                .id("runner-list")
                                .size_full()
                                .flex()
                                .flex_col()
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .children(list),
                        ),
                )
            })
    }
}

fn section_header(section: Section, t: &Theme) -> AnyElement {
    let label = match section {
        Section::Math => tr(Msg::RunnerSectionMath),
        Section::Apps => tr(Msg::RunnerSectionApps),
        Section::Files => tr(Msg::RunnerSectionFiles),
        Section::Modes => tr(Msg::RunnerSectionModes),
        Section::Windows => tr(Msg::RunnerSectionWindows),
        Section::Emoji => tr(Msg::RunnerSectionEmoji),
    };
    div()
        .h(px(HEADER_H))
        .flex_none()
        .flex()
        .items_center()
        .px(px(t.shape.gap))
        .text_xs()
        .text_color(t.palette.muted_foreground)
        .child(label)
        .into_any_element()
}

fn emoji_name(emoji: &Emoji) -> &'static str {
    match marka_i18n::current() {
        Lang::En => emoji.name_en,
        Lang::Es => emoji.name_es,
    }
}

fn window_title(window: &CompWindow) -> SharedString {
    if window.title.is_empty() {
        tr(Msg::OverviewUntitled).into()
    } else {
        window.title.clone().into()
    }
}

/// App name and workspace.
fn window_detail(entry: &WindowEntry) -> SharedString {
    let app = entry
        .app
        .as_ref()
        .map_or(&entry.window.class, |app| &app.name);
    // Special workspaces and ones on another fht monitor have no number the user knows.
    let workspace = (entry.window.workspace > 0)
        .then(|| trf(Msg::RunnerWorkspace, &[("n", &entry.window.workspace)]));
    let parts: Vec<&str> = [Some(app.as_str()), workspace.as_deref()]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    parts.join(" · ").into()
}

fn row_icon(icon: RowIcon, fallback: &'static str, color: Hsla) -> AnyElement {
    let generic = move || {
        svg()
            .path(fallback)
            .size(px(ICON_SIZE))
            .flex_none()
            .text_color(color)
            .into_any_element()
    };
    match icon {
        RowIcon::Path(p) => scaled_img(p, px(ICON_SIZE))
            .size(px(ICON_SIZE))
            .flex_none()
            .with_fallback(generic)
            .into_any_element(),
        RowIcon::Image(i) => img(i).size(px(ICON_SIZE)).flex_none().into_any_element(),
        RowIcon::Fallback => generic(),
    }
}

fn same_image(a: &Body, b: &Body) -> bool {
    matches!((a, b), (Body::Image(a), Body::Image(b)) if Arc::ptr_eq(a, b))
}

#[cfg(test)]
thread_local! {
    static DROPPED_IMAGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn drop_body(window: &mut Window, body: Body) {
    if let Body::Image(image) = body {
        let _ = window.drop_image(image);
        #[cfg(test)]
        DROPPED_IMAGES.with(|n| n.set(n.get() + 1));
    }
}

fn close_window(window: &mut Window, cx: &mut App) {
    window.remove_window();
    cx.global_mut::<Services>().window.clear();
}

pub(crate) fn search_terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_owned).collect()
}

/// Index among the list's children (headers included) of row `row`.
pub(crate) fn child_index(sections: &[(Section, Range<usize>)], row: usize) -> usize {
    row + sections.iter().filter(|(_, r)| r.start <= row).count()
}

pub(crate) fn file_icon(icon: &ResultIcon) -> RowIcon {
    match icon {
        ResultIcon::Themed(names) => names
            .iter()
            .find_map(|n| icons::resolve(n))
            .map_or(RowIcon::Fallback, RowIcon::Path),
        ResultIcon::File(path) => RowIcon::Path(path.clone()),
        &ResultIcon::Pixels {
            width,
            height,
            rowstride,
            has_alpha,
            ref data,
        } => icons::pixels_to_bgra(width, height, rowstride, has_alpha, data)
            .and_then(|bgra| RgbaImage::from_raw(width, height, bgra))
            .map_or(RowIcon::Fallback, |buf| {
                RowIcon::Image(Arc::new(RenderImage::new(vec![Frame::new(buf)])))
            }),
        ResultIcon::None => RowIcon::Fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{TestAppContext, VisualTestContext};
    use marka_apps::AppEntry;
    use marka_i18n::with_lang;

    use crate::services::WindowAccess;
    use crate::windows::window;

    fn runner(cx: &mut TestAppContext, start: Start) -> (Entity<Runner>, VisualTestContext) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), Default::default());
            marka_ui::input::bind_keys(cx);
            bind_keys(cx);
            let mut services = Services::default();
            services.clip = ClipClient::Failed;
            cx.set_global(services);
            cx.set_global(AppIndex::default());
        });
        let (runner, cx) = cx.add_window_view(|window, cx| {
            let dims = initial_dims(start, cx);
            Runner::new(Instant::now(), start, dims, window, cx)
        });
        cx.run_until_parked();
        (runner, cx)
    }

    #[gpui::test]
    async fn theme_changed_while_opening_fits_the_window(cx: &mut TestAppContext) {
        let opening = cx.update(|cx| {
            let mut theme = marka_ui::theme::builtin().clone();
            marka_ui::theme::apply(cx, &theme, Default::default());
            let mut services = Services::default();
            services.clip = ClipClient::Failed;
            cx.set_global(services);
            cx.set_global(AppIndex::default());
            let opening = open_runner(Instant::now(), Start::Mode(ModeId::Clipboard), cx);
            // `open_runner` resets `Failed`, and the window would then connect to the real bus.
            cx.global_mut::<Services>().clip = ClipClient::Failed;
            theme.shape.border_width += 4.;
            marka_ui::theme::apply(cx, &theme, Default::default());
            opening
        });
        let handle = opening.await.unwrap();
        cx.run_until_parked();
        let height = cx
            .update_window(handle.into(), |_, window, _| window.bounds().size.height)
            .unwrap();
        let expected = cx.update(|cx| initial_dims(Start::Mode(ModeId::Clipboard), cx).1);
        assert_eq!(height, px(expected));
    }

    fn origin(runner: &Entity<Runner>, cx: &mut VisualTestContext) -> Option<Origin> {
        runner.read_with(cx, |r, _| r.clip().map(|p| p.origin))
    }

    fn content(runner: &Entity<Runner>, cx: &mut VisualTestContext) -> String {
        runner.read_with(cx, |r, cx| r.input.read(cx).content().to_owned())
    }

    #[gpui::test]
    fn typing_prefix_enters_clipboard_mode(cx: &mut TestAppContext) {
        let (runner, mut cx) = runner(cx, Start::Search);
        let cx = &mut cx;
        cx.simulate_input(":c foo");
        assert_eq!(origin(&runner, cx), Some(Origin::Prefix));
        assert_eq!(content(&runner, cx), "foo");
    }

    #[gpui::test]
    fn escape_from_prefix_returns_to_search(cx: &mut TestAppContext) {
        let (runner, mut cx) = runner(cx, Start::Search);
        let cx = &mut cx;
        cx.simulate_input(":c foo");
        cx.dispatch_action(Close);
        assert_eq!(origin(&runner, cx), None);
        assert_eq!(content(&runner, cx), "");
        assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);
    }

    #[gpui::test]
    fn backspace_on_empty_leaves_clipboard_mode(cx: &mut TestAppContext) {
        let (runner, mut cx) = runner(cx, Start::Search);
        let cx = &mut cx;
        runner.update_in(cx, |r, window, cx| {
            r.enter_mode(ModeId::Clipboard, Origin::Keybind, window, cx)
        });
        cx.simulate_input("a");
        cx.dispatch_action(Backspace);
        assert_eq!(origin(&runner, cx), Some(Origin::Keybind));
        assert_eq!(content(&runner, cx), "");
        cx.dispatch_action(Backspace);
        assert_eq!(origin(&runner, cx), None);
    }

    fn set_apps(cx: &mut VisualTestContext) {
        let app = AppEntry {
            id: "calc".into(),
            name: "Calc".into(),
            generic_name: None,
            comment: None,
            keywords: Vec::new(),
            exec: vec!["calc".into()],
            icon_name: None,
            icon: None,
            terminal: false,
            path: None,
            startup_wm_class: None,
            actions: Vec::new(),
            action: None,
        };
        cx.update(|_, cx| {
            cx.set_global(AppIndex {
                apps: vec![Arc::new(app)],
            })
        });
    }

    fn rows(runner: &Entity<Runner>, cx: &mut VisualTestContext) -> Vec<Row> {
        runner.read_with(cx, |r, _| r.model.rows().to_vec())
    }

    #[gpui::test]
    fn colon_lists_the_modes(cx: &mut TestAppContext) {
        let (runner, mut cx) = runner(cx, Start::Search);
        let cx = &mut cx;
        set_apps(cx);
        cx.simulate_input(":");
        let modes: Vec<_> = ModeId::ALL.iter().copied().map(Row::Mode).collect();
        assert_eq!(rows(&runner, cx), modes);
        assert_eq!(runner.read_with(cx, |r, _| r.mode_id()), None);
    }

    #[gpui::test]
    fn colon_list_filters(cx: &mut TestAppContext) {
        let (runner, mut cx) = runner(cx, Start::Search);
        let cx = &mut cx;
        set_apps(cx);
        cx.simulate_input(":z");
        assert_eq!(rows(&runner, cx), []);
        cx.dispatch_action(Backspace);
        assert_eq!(rows(&runner, cx).len(), ModeId::ALL.len());
        cx.dispatch_action(Backspace);
        assert!(matches!(rows(&runner, cx)[..], [Row::App(_)]));
    }

    #[gpui::test]
    fn choosing_a_mode_enters_it(cx: &mut TestAppContext) {
        let (runner, mut cx) = runner(cx, Start::Search);
        let cx = &mut cx;
        cx.simulate_input(":");
        cx.dispatch_action(Activate);
        assert_eq!(origin(&runner, cx), Some(Origin::Prefix));
        assert_eq!(content(&runner, cx), "");
        cx.dispatch_action(Close);
        assert_eq!(origin(&runner, cx), None);
        assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);
    }

    type Sent = Rc<RefCell<Vec<Action>>>;
    type Reply = io::Result<Vec<CompWindow>>;

    /// A runner whose window list arrives when the test sends it.
    fn windows_runner(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Runner>,
        VisualTestContext,
        smol::channel::Sender<Reply>,
        Sent,
    ) {
        let (runner, mut cx) = runner(cx, Start::Search);
        let (tx, rx) = smol::channel::unbounded::<Reply>();
        let sent = Sent::default();
        let sink = sent.clone();
        set_apps(&mut cx);
        cx.update(|_, cx| {
            cx.global_mut::<Services>().windows = Some(WindowAccess {
                list: Rc::new(move |cx| {
                    let rx = rx.clone();
                    cx.background_spawn(async move {
                        rx.recv().await.unwrap().map(|windows| (windows, Some(1)))
                    })
                }),
                sink: Rc::new(move |action, _| sink.borrow_mut().push(action)),
            })
        });
        (runner, cx, tx, sent)
    }

    fn enter_windows(runner: &Entity<Runner>, cx: &mut VisualTestContext) {
        runner.update_in(cx, |r, window, cx| {
            r.enter_mode(ModeId::Windows, Origin::Keybind, window, cx)
        });
    }

    fn open_windows() -> Vec<CompWindow> {
        vec![
            window("old", "calc", "Sums", 2),
            window("current", "foot", "Shell", 0),
            window("previous", "brave-browser", "Mail", 1),
        ]
    }

    fn window_ids(runner: &Entity<Runner>, cx: &mut VisualTestContext) -> Vec<String> {
        rows(runner, cx)
            .iter()
            .map(|row| match row {
                Row::Window(entry) => entry.window.id.clone(),
                row => panic!("{row:?}"),
            })
            .collect()
    }

    fn message(runner: &Entity<Runner>, cx: &mut VisualTestContext) -> Option<&'static str> {
        runner.read_with(cx, |r, _| r.message())
    }

    #[gpui::test]
    fn enter_focuses_the_previous_window_and_closes(cx: &mut TestAppContext) {
        let (runner, mut cx, tx, sent) = windows_runner(cx);
        let cx = &mut cx;
        enter_windows(&runner, cx);
        tx.try_send(Ok(open_windows())).unwrap();
        cx.run_until_parked();
        assert_eq!(window_ids(&runner, cx), ["current", "previous", "old"]);
        cx.dispatch_action(Activate);
        assert_eq!(
            *sent.borrow(),
            [Action::FocusWindow("previous".to_string())]
        );
        assert!(cx.windows().is_empty());
    }

    #[gpui::test]
    fn enter_focuses_the_latest_window_from_an_empty_workspace(cx: &mut TestAppContext) {
        let (runner, mut cx, tx, sent) = windows_runner(cx);
        let cx = &mut cx;
        enter_windows(&runner, cx);
        let mut open = open_windows();
        open.iter_mut().for_each(|w| w.workspace = 2);
        tx.try_send(Ok(open)).unwrap();
        cx.run_until_parked();
        cx.dispatch_action(Activate);
        assert_eq!(*sent.borrow(), [Action::FocusWindow("current".to_string())]);
    }

    #[gpui::test]
    fn typing_filters_the_fetched_windows(cx: &mut TestAppContext) {
        let (runner, mut cx, tx, sent) = windows_runner(cx);
        let cx = &mut cx;
        cx.simulate_input(":win ca");
        tx.try_send(Ok(open_windows())).unwrap();
        cx.run_until_parked();
        assert_eq!(content(&runner, cx), "ca");
        assert_eq!(window_ids(&runner, cx), ["old"]);
        cx.dispatch_action(Clear);
        assert_eq!(window_ids(&runner, cx).len(), 3);
        assert_eq!(runner.read_with(cx, |r, _| r.model.selected_index()), 1);
        cx.simulate_input("zzz");
        assert_eq!(rows(&runner, cx), []);
        assert_eq!(message(&runner, cx), Some(tr(Msg::RunnerNoMatches)));
        cx.dispatch_action(Activate);
        assert!(sent.borrow().is_empty());
        assert_eq!(cx.windows().len(), 1);
    }

    #[gpui::test]
    fn late_windows_are_dropped(cx: &mut TestAppContext) {
        let (runner, mut cx, tx, _) = windows_runner(cx);
        let cx = &mut cx;
        cx.simulate_input(":win");
        assert_eq!(rows(&runner, cx), []);
        assert_eq!(message(&runner, cx), None);
        cx.dispatch_action(Backspace);
        assert_eq!(runner.read_with(cx, |r, _| r.mode_id()), None);
        tx.try_send(Ok(open_windows())).unwrap();
        cx.run_until_parked();
        assert!(matches!(rows(&runner, cx)[..], [Row::App(_)]));
        runner.update_in(cx, |r, window, cx| {
            r.set_windows(Ok((open_windows(), Some(1))), window, cx)
        });
        assert!(matches!(rows(&runner, cx)[..], [Row::App(_)]));
    }

    #[gpui::test]
    fn windows_unavailable_without_an_answer(cx: &mut TestAppContext) {
        let (runner, mut cx, tx, sent) = windows_runner(cx);
        let cx = &mut cx;
        let unavailable = Some(tr(Msg::RunnerWindowsUnavailable));
        enter_windows(&runner, cx);
        tx.try_send(Err(io::ErrorKind::NotConnected.into()))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(message(&runner, cx), unavailable);
        cx.simulate_input("x");
        assert_eq!(message(&runner, cx), unavailable);
        cx.dispatch_action(Activate);
        assert!(sent.borrow().is_empty());

        cx.update(|_, cx| cx.global_mut::<Services>().windows = None);
        enter_windows(&runner, cx);
        assert_eq!(message(&runner, cx), unavailable);
        assert_eq!(cx.windows().len(), 1);
    }

    fn emoji(runner: &Entity<Runner>, cx: &mut VisualTestContext) -> Vec<&'static str> {
        rows(runner, cx)
            .iter()
            .map(|row| match row {
                Row::Emoji(emoji) => emoji.text,
                row => panic!("{row:?}"),
            })
            .collect()
    }

    #[gpui::test]
    fn emoji_prefix_finds_and_copies(cx: &mut TestAppContext) {
        let (runner, mut cx) = runner(cx, Start::Search);
        let cx = &mut cx;
        cx.simulate_input(":emo fire");
        assert_eq!(content(&runner, cx), "fire");
        assert_eq!(emoji(&runner, cx)[0], "🔥");
        cx.dispatch_action(Activate);
        let copied = cx
            .read(|cx| cx.read_clipboard(ClipboardKind::Standard))
            .and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("🔥"));
        assert!(cx.windows().is_empty());
    }

    #[gpui::test]
    fn enter_copies_a_conversion_without_its_unit(cx: &mut TestAppContext) {
        let (_runner, mut cx) = runner(cx, Start::Search);
        let cx = &mut cx;
        cx.simulate_input("10 km to mi");
        cx.dispatch_action(Activate);
        let copied = cx
            .read(|cx| cx.read_clipboard(ClipboardKind::Standard))
            .and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("6.21371"));
        assert!(cx.windows().is_empty());
    }

    const SAMPLE: &str = include_str!("../../marka-rates/testdata/latest.json");

    struct FakeRates {
        dir: tempfile::TempDir,
        calls: Rc<std::cell::Cell<usize>>,
        reply: smol::channel::Sender<Result<String, String>>,
        replies: smol::channel::Receiver<Result<String, String>>,
    }

    impl FakeRates {
        fn cache(&self) -> PathBuf {
            self.dir.path().join("rates.json")
        }

        /// What a marka started now would use.
        fn store(&self) -> RateStore {
            let (calls, replies) = (self.calls.clone(), self.replies.clone());
            RateStore::new(
                self.cache(),
                Rc::new(move |cx| {
                    calls.set(calls.get() + 1);
                    let replies = replies.clone();
                    cx.background_spawn(async move { replies.recv().await.unwrap() })
                }),
            )
        }

        fn answer(&self, reply: Result<&str, &str>, cx: &mut VisualTestContext) {
            let reply = reply.map(Into::into).map_err(Into::into);
            self.reply.try_send(reply).unwrap();
            cx.run_until_parked();
        }
    }

    /// A runner whose downloads arrive when the test sends them.
    fn rates_runner(
        cx: &mut TestAppContext,
        cached: Option<&str>,
    ) -> (Entity<Runner>, VisualTestContext, FakeRates) {
        let (reply, replies) = smol::channel::unbounded();
        let fake = FakeRates {
            dir: tempfile::tempdir().unwrap(),
            calls: Rc::default(),
            reply,
            replies,
        };
        if let Some(json) = cached {
            std::fs::write(fake.cache(), json).unwrap();
        }
        cx.update(|cx| cx.set_global(fake.store()));
        let (runner, cx) = runner(cx, Start::Search);
        (runner, cx, fake)
    }

    fn type_query(text: &str, cx: &mut VisualTestContext) {
        cx.dispatch_action(Clear);
        cx.simulate_input(text);
        cx.run_until_parked();
    }

    fn math_label(runner: &Entity<Runner>, cx: &mut VisualTestContext) -> String {
        match &rows(runner, cx)[..] {
            [Row::Math { label, .. }] => label.clone(),
            rows => panic!("{rows:?}"),
        }
    }

    #[gpui::test]
    fn only_a_currency_query_fetches_and_only_once(cx: &mut TestAppContext) {
        let (runner, mut cx, fake) = rates_runner(cx, None);
        let cx = &mut cx;
        for query in ["firefox", "10 km to mi", "50 usd to"] {
            type_query(query, cx);
            assert_eq!(fake.calls.get(), 0, "{query}");
        }
        type_query("50 usd to uyu", cx);
        assert_eq!(fake.calls.get(), 1);
        let fetching = [Row::NoRates(tr(Msg::RunnerRatesFetching))];
        assert_eq!(rows(&runner, cx), fetching);
        cx.dispatch_action(Activate);
        assert_eq!(cx.windows().len(), 1);
        type_query("60 usd to uyu", cx);
        assert_eq!(rows(&runner, cx), fetching);

        fake.answer(Ok(SAMPLE), cx);
        assert_eq!(math_label(&runner, cx), "2400 UYU");
        assert!(fake.cache().exists());
        type_query("50 usd to uyu", cx);
        assert_eq!(math_label(&runner, cx), "2000 UYU");
        assert_eq!(fake.calls.get(), 1);

        cx.dispatch_action(Activate);
        let copied = cx
            .read(|cx| cx.read_clipboard(ClipboardKind::Standard))
            .and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("2000"));
        assert!(cx.windows().is_empty());
    }

    #[gpui::test]
    fn late_rates_keep_the_visible_rows(cx: &mut TestAppContext) {
        let (runner, mut cx, fake) = rates_runner(cx, None);
        let cx = &mut cx;
        set_apps(cx);
        type_query("50 usd to uyu", cx);
        type_query("calc", cx);
        let before = rows(&runner, cx);
        assert!(matches!(before[..], [Row::App(_)]));
        fake.answer(Ok(SAMPLE), cx);
        assert_eq!(rows(&runner, cx), before);
        type_query("50 usd to uyu", cx);
        assert_eq!(math_label(&runner, cx), "2000 UYU");
        assert_eq!(fake.calls.get(), 1);
    }

    #[gpui::test]
    fn failed_download_says_so_and_does_not_retry(cx: &mut TestAppContext) {
        let (runner, mut cx, fake) = rates_runner(cx, None);
        let cx = &mut cx;
        type_query("50 usd to uyu", cx);
        fake.answer(Err("offline"), cx);
        let unavailable = [Row::NoRates(tr(Msg::RunnerRatesUnavailable))];
        assert_eq!(rows(&runner, cx), unavailable);
        type_query("60 usd to uyu", cx);
        assert_eq!(rows(&runner, cx), unavailable);
        assert_eq!(fake.calls.get(), 1);
        cx.dispatch_action(Activate);
        assert_eq!(cx.windows().len(), 1);
    }

    #[gpui::test]
    fn restart_after_a_failed_download_does_not_retry(cx: &mut TestAppContext) {
        let (runner, mut cx, fake) = rates_runner(cx, None);
        let cx = &mut cx;
        type_query("50 usd to uyu", cx);
        fake.answer(Err("429"), cx);
        cx.update(|_, cx| cx.set_global(fake.store()));
        type_query("60 usd to uyu", cx);
        assert_eq!(
            rows(&runner, cx),
            [Row::NoRates(tr(Msg::RunnerRatesUnavailable))]
        );
        assert_eq!(fake.calls.get(), 1);
    }

    #[gpui::test]
    fn unwritable_try_time_does_not_block_the_download(cx: &mut TestAppContext) {
        let (runner, mut cx, fake) = rates_runner(cx, None);
        let cx = &mut cx;
        std::fs::create_dir(fake.dir.path().join("rates.try")).unwrap();
        type_query("50 usd to uyu", cx);
        fake.answer(Ok(SAMPLE), cx);
        assert_eq!(math_label(&runner, cx), "2000 UYU");
    }

    #[gpui::test]
    fn old_cache_shows_at_once_and_survives_a_bad_download(cx: &mut TestAppContext) {
        let old = SAMPLE.replace("1798849821", "1");
        let (runner, mut cx, fake) = rates_runner(cx, Some(&old));
        let cx = &mut cx;
        type_query("50 usd to uyu", cx);
        assert_eq!(math_label(&runner, cx), "2000 UYU");
        assert_eq!(fake.calls.get(), 1);
        fake.answer(Ok("<html>"), cx);
        type_query("60 usd to uyu", cx);
        assert_eq!(math_label(&runner, cx), "2400 UYU");
        assert_eq!(fake.calls.get(), 1);
        assert_eq!(std::fs::read_to_string(fake.cache()).unwrap(), old);
    }

    #[gpui::test]
    fn old_cache_is_replaced_by_the_download(cx: &mut TestAppContext) {
        let old = SAMPLE.replace("1798849821", "1");
        let (runner, mut cx, fake) = rates_runner(cx, Some(&old));
        let cx = &mut cx;
        type_query("50 usd to uyu", cx);
        fake.answer(Ok(&SAMPLE.replace("\"UYU\": 40", "\"UYU\": 41")), cx);
        assert_eq!(math_label(&runner, cx), "2050 UYU");
    }

    #[gpui::test]
    fn current_cache_is_not_refreshed(cx: &mut TestAppContext) {
        let current = SAMPLE.replace("1798849821", "99999999999");
        let (runner, mut cx, fake) = rates_runner(cx, Some(&current));
        let cx = &mut cx;
        type_query("50 usd to uyu", cx);
        assert_eq!(math_label(&runner, cx), "2000 UYU");
        assert_eq!(fake.calls.get(), 0);
    }

    #[gpui::test]
    fn emoji_mode_lists_filters_and_goes_back(cx: &mut TestAppContext) {
        let (runner, mut cx) = runner(cx, Start::Mode(ModeId::Emoji));
        let cx = &mut cx;
        let first = emoji(&runner, cx);
        assert_eq!(first.len(), MAX_EMOJI);
        cx.simulate_input("corazon rojo");
        assert_eq!(emoji(&runner, cx)[0], "❤️");
        cx.dispatch_action(Clear);
        assert_eq!(emoji(&runner, cx), first);
        cx.simulate_input("xqx");
        assert_eq!(rows(&runner, cx), []);
        assert_eq!(message(&runner, cx), Some(tr(Msg::RunnerNoMatches)));
        cx.dispatch_action(Activate);
        assert_eq!(cx.windows().len(), 1);
        cx.dispatch_action(Clear);
        cx.dispatch_action(Backspace);
        assert_eq!(runner.read_with(cx, |r, _| r.mode_id()), None);
        assert_eq!(message(&runner, cx), None);
    }

    #[gpui::test]
    fn keybind_drops_a_half_typed_prefix(cx: &mut TestAppContext) {
        let (runner, mut cx) = runner(cx, Start::Search);
        let cx = &mut cx;
        let enter = |cx: &mut VisualTestContext| {
            runner.update_in(cx, |r, window, cx| {
                r.enter_mode(ModeId::Emoji, Origin::Keybind, window, cx)
            });
            cx.run_until_parked();
        };
        cx.simulate_input(":");
        enter(cx);
        assert_eq!(content(&runner, cx), "");
        assert_eq!(emoji(&runner, cx).len(), MAX_EMOJI);

        cx.dispatch_action(Backspace);
        cx.simulate_input("fire");
        enter(cx);
        assert_eq!(content(&runner, cx), "fire");
        assert_eq!(emoji(&runner, cx)[0], "🔥");
    }

    #[test]
    fn emoji_name_follows_the_language() {
        let fire = marka_emoji::search("fire", 1)[0];
        assert_eq!(with_lang(Lang::En, || emoji_name(fire)), "fire");
        assert_eq!(with_lang(Lang::Es, || emoji_name(fire)), "fuego");
    }

    #[test]
    fn window_row_text() {
        let mut entry = WindowEntry {
            window: window("a", "foot", "", 0),
            app: None,
        };
        assert_eq!(window_title(&entry.window), tr(Msg::OverviewUntitled));
        assert_eq!(window_detail(&entry), "foot · Workspace 1");
        entry.window.workspace = -99;
        assert_eq!(window_detail(&entry), "foot");
    }

    #[gpui::test]
    fn no_bus_shows_unavailable(cx: &mut TestAppContext) {
        let (runner, mut cx) = runner(cx, Start::Mode(ModeId::Clipboard));
        let cx = &mut cx;
        let state = runner.read_with(cx, |r, _| r.clip().map(|p| p.state));
        assert_eq!(state, Some(PageState::Unavailable));
        cx.dispatch_action(Activate);
        cx.dispatch_action(TogglePin);
        cx.dispatch_action(Delete);
        assert_eq!(origin(&runner, cx), Some(Origin::Keybind));
        assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);
    }

    #[test]
    fn bad_pixels_fall_back() {
        let icon = ResultIcon::Pixels {
            width: 4,
            height: 4,
            rowstride: 16,
            has_alpha: true,
            data: vec![0; 10],
        };
        assert!(matches!(file_icon(&icon), RowIcon::Fallback));
        let ok = ResultIcon::Pixels {
            width: 1,
            height: 1,
            rowstride: 3,
            has_alpha: false,
            data: vec![10, 20, 30],
        };
        let RowIcon::Image(img) = file_icon(&ok) else {
            panic!("expected image");
        };
        assert_eq!(img.as_bytes(0).unwrap(), &[30, 20, 10, 255]);
    }

    #[test]
    fn file_path_and_missing_icons() {
        assert!(matches!(
            file_icon(&ResultIcon::File("/x/y.png".into())),
            RowIcon::Path(p) if p == std::path::Path::new("/x/y.png")
        ));
        assert!(matches!(file_icon(&ResultIcon::None), RowIcon::Fallback));
        assert!(matches!(
            file_icon(&ResultIcon::Themed(vec!["/nonexistent/marka.png".into()])),
            RowIcon::Fallback
        ));
    }

    #[test]
    fn terms_split_on_whitespace() {
        assert_eq!(search_terms("my  notes\tfile"), vec!["my", "notes", "file"]);
        assert!(search_terms("").is_empty());
    }

    #[test]
    fn child_index_counts_headers() {
        let sections = vec![
            (Section::Math, 0..1),
            (Section::Apps, 1..4),
            (Section::Files, 4..6),
        ];
        assert_eq!(child_index(&sections, 0), 1);
        assert_eq!(child_index(&sections, 1), 3);
        assert_eq!(child_index(&sections, 3), 5);
        assert_eq!(child_index(&sections, 4), 7);
        assert_eq!(child_index(&sections, 5), 8);
        assert_eq!(child_index(&[(Section::Apps, 0..2)], 1), 2);
    }

    use marka_system::clipboard::EntryKind;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn entry(id: i64, kind: EntryKind) -> Entry {
        Entry {
            id,
            created_at_ms: 0,
            pinned: false,
            kind,
            preview: format!("e{id}"),
            size: 3,
        }
    }

    fn png() -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn preview_runner(
        cx: &mut TestAppContext,
        kind: EntryKind,
        ids: &[i64],
    ) -> (Entity<Runner>, VisualTestContext, Arc<AtomicUsize>) {
        let (runner, mut cx) = runner(cx, Start::Mode(ModeId::Clipboard));
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let image = kind == EntryKind::Image;
        let bytes = png();
        let ids: Vec<i64> = ids.to_vec();
        runner.update_in(&mut cx, |r, window, cx| {
            let page = r.clip_mut().unwrap();
            page.fake = Some(Arc::new(move |id| {
                counter.fetch_add(1, Ordering::SeqCst);
                if image {
                    (vec!["image/png".into()], bytes.clone())
                } else {
                    let word = ["zero", "one", "two", "three"][id as usize];
                    (vec!["text/plain".into()], word.as_bytes().to_vec())
                }
            }));
            let generation = page.model.begin();
            let entries = ids.iter().map(|id| entry(*id, kind)).collect();
            r.apply_clip(
                generation,
                Ok(ClipState::Recording),
                Ok(entries),
                window,
                cx,
            );
        });
        (runner, cx, calls)
    }

    fn settle(cx: &mut VisualTestContext) {
        cx.advance_clock(preview::DEBOUNCE);
        cx.run_until_parked();
    }

    fn shown(runner: &Entity<Runner>, cx: &mut VisualTestContext) -> Option<(i64, String)> {
        runner.read_with(cx, |r, _| {
            r.clip().and_then(|p| match &p.preview {
                Some((id, Body::Text(t))) => Some((*id, t.to_string())),
                Some((id, _)) => Some((*id, String::new())),
                None => None,
            })
        })
    }

    #[gpui::test]
    fn preview_follows_selection_after_debounce(cx: &mut TestAppContext) {
        let (runner, mut cx, _) = preview_runner(cx, EntryKind::Text, &[1, 2]);
        let cx = &mut cx;
        cx.run_until_parked();
        assert_eq!(shown(&runner, cx), None);
        settle(cx);
        assert_eq!(shown(&runner, cx), Some((1, "one".into())));
    }

    #[gpui::test]
    fn stale_preview_dropped(cx: &mut TestAppContext) {
        let (runner, mut cx, calls) = preview_runner(cx, EntryKind::Text, &[1, 2]);
        let cx = &mut cx;
        cx.dispatch_action(SelectNext);
        settle(cx);
        assert_eq!(shown(&runner, cx), Some((2, "two".into())));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[gpui::test]
    fn cached_preview_skips_fetch(cx: &mut TestAppContext) {
        let (runner, mut cx, calls) = preview_runner(cx, EntryKind::Text, &[1, 2]);
        let cx = &mut cx;
        settle(cx);
        cx.dispatch_action(SelectNext);
        settle(cx);
        cx.dispatch_action(SelectPrev);
        assert_eq!(shown(&runner, cx), Some((1, "one".into())));
        settle(cx);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[gpui::test]
    fn leaving_releases_images(cx: &mut TestAppContext) {
        let (runner, mut cx, _) = preview_runner(cx, EntryKind::Image, &[1, 2, 3]);
        let cx = &mut cx;
        for _ in 0..2 {
            settle(cx);
            cx.dispatch_action(SelectNext);
        }
        settle(cx);
        assert_eq!(shown(&runner, cx).map(|s| s.0), Some(3));
        let before = DROPPED_IMAGES.with(|n| n.get());
        runner.update_in(cx, |r, window, cx| r.leave_mode(window, cx));
        assert_eq!(DROPPED_IMAGES.with(|n| n.get()) - before, 3);
        assert_eq!(origin(&runner, cx), None);
    }
}
