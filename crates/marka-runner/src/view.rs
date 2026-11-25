use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext as _, Bounds, ClipboardItem, Context, Entity, Focusable, Hsla,
    IntoElement, KeyBinding, Render, RenderImage, ScrollHandle, SharedString, Subscription, Task,
    Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions,
    actions, div, img,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size, svg,
};
use image::{Frame, RgbaImage};
use marka_apps::{LaunchCounts, Launcher, Ranker, icons};
use marka_search::{ResultIcon, SearchResult};
use marka_ui::{
    theme::{ActiveTheme, Theme},
    widgets::pill,
};

use crate::input::{Changed, TextInput};
use crate::model::{ENTRY_H, HEADER_H, LIST_PAD, MAX_FILES, ROW_H, Row, RunnerModel, Section};
use crate::services::Services;

actions!(runner, [SelectPrev, SelectNext, Activate, Close, Clear]);

const CONTEXT: &str = "Runner";
const WIDTH: f32 = 600.;
const ICON_SIZE: f32 = 32.;
const DEBOUNCE: Duration = Duration::from_millis(150);
const PLACEHOLDER: &str = "Search apps, files, or type math";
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
    ]);
}

pub(crate) fn open_runner(received: Instant, cx: &mut App) -> gpui::Result<WindowHandle<Runner>> {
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
                size: size(px(WIDTH), px(ENTRY_H)),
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
        |window, cx| cx.new(|cx| Runner::new(received, window, cx)),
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
    height: f32,
    opened_at: Option<Instant>,
    edited_at: Option<Instant>,
    _subscriptions: [Subscription; 2],
}

impl Runner {
    fn new(received: Instant, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new(PLACEHOLDER, cx));
        let sub = cx.subscribe_in(&input, window, |this, _, _: &Changed, window, cx| {
            this.edited_at = Some(Instant::now());
            this.requery(window, cx);
        });
        let theme_sub = cx.observe_global_in::<Theme>(window, |this, window, cx| {
            this.after_change(window, cx);
        });
        window.focus(&input.focus_handle(cx), cx);
        let mut this = Self {
            input,
            model: RunnerModel::new(),
            ranker: Ranker::new(),
            file_icons: Vec::new(),
            scroll: ScrollHandle::new(),
            file_search: None,
            height: ENTRY_H,
            opened_at: Some(received),
            edited_at: None,
            _subscriptions: [sub, theme_sub],
        };
        this.requery(window, cx);
        this
    }

    fn requery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).content().to_owned();
        let services = cx.global::<Services>();
        self.model
            .set_query(&text, &services.apps, &mut self.ranker, &services.counts);
        let provider = services.provider.clone();

        // Replacing the task drops (cancels) any pending search.
        self.file_search = None;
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
        let h = self.model.panel_height() + 2. * cx.theme().shape.border_width;
        if h != self.height {
            self.height = h;
            window.resize(size(px(WIDTH), px(h)));
        }
        self.scroll_to_selected();
        cx.notify();
    }

    fn scroll_to_selected(&self) {
        if self.model.selected().is_some() {
            let sections = self.model.sections();
            self.scroll
                .scroll_to_item(child_index(&sections, self.model.selected_index()));
        }
    }

    fn select_prev(&mut self, _: &SelectPrev, _: &mut Window, cx: &mut Context<Self>) {
        self.model.select_prev();
        self.scroll_to_selected();
        cx.notify();
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.model.select_next();
        self.scroll_to_selected();
        cx.notify();
    }

    fn activate(&mut self, _: &Activate, window: &mut Window, cx: &mut Context<Self>) {
        self.activate_row(self.model.selected_index(), window, cx);
    }

    fn close(&mut self, _: &Close, window: &mut Window, cx: &mut Context<Self>) {
        close_window(window, cx);
    }

    fn clear(&mut self, _: &Clear, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.reset(window, cx));
    }

    fn activate_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.model.rows().get(ix).cloned() else {
            return;
        };
        match row {
            Row::App(app) => {
                let services = cx.global_mut::<Services>();
                services.counts.bump(&app.id);
                let counts = services.counts.clone();
                let launcher = services.launcher.clone();
                cx.background_spawn(async move {
                    if let Err(e) = counts.save(&LaunchCounts::default_path()) {
                        log::warn!("save launch counts: {e}");
                    }
                })
                .detach();
                cx.background_spawn(async move {
                    let launcher = match launcher {
                        Some(l) => l,
                        None => Arc::new(Launcher::detect().await),
                    };
                    if let Err(e) = launcher.launch(&app).await {
                        log::error!("launch {}: {e}", app.id);
                    }
                })
                .detach();
            }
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
            Row::Math { value } => cx.write_to_clipboard(ClipboardItem::new_string(value)),
        }
        close_window(window, cx);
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
            Row::Math { value } => (
                div().size(px(ICON_SIZE)).flex_none().into_any_element(),
                format!("= {value}").into(),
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
        let sections = self.model.sections();
        let mut list: Vec<AnyElement> =
            Vec::with_capacity(self.model.rows().len() + sections.len());
        for (section, range) in &sections {
            list.push(section_header(*section, &t));
            for ix in range.clone() {
                let row = &self.model.rows()[ix];
                list.push(self.render_row(ix, row, ix - range.start, cx));
            }
        }

        pill(&t)
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::select_prev))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(Self::close))
            .on_action(cx.listener(Self::clear))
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
                    .child(self.input.clone()),
            )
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
        Section::Math => "MATH",
        Section::Apps => "APPLICATIONS",
        Section::Files => "FILES",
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
        RowIcon::Path(p) => img(p)
            .size(px(ICON_SIZE))
            .flex_none()
            .with_fallback(generic)
            .into_any_element(),
        RowIcon::Image(i) => img(i).size(px(ICON_SIZE)).flex_none().into_any_element(),
        RowIcon::Fallback => generic(),
    }
}

fn close_window(window: &mut Window, cx: &mut App) {
    window.remove_window();
    cx.global_mut::<Services>().window = None;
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
        } => pixels_to_bgra(width, height, rowstride, has_alpha, data)
            .and_then(|bgra| RgbaImage::from_raw(width, height, bgra))
            .map_or(RowIcon::Fallback, |buf| {
                RowIcon::Image(Arc::new(RenderImage::new(vec![Frame::new(buf)])))
            }),
        ResultIcon::None => RowIcon::Fallback,
    }
}

/// GdkPixbuf-style 8-bit RGB(A) rows (with `rowstride` padding) to tightly packed BGRA,
/// which `RenderImage` expects. `None` when the dimensions don't fit `data`.
pub(crate) fn pixels_to_bgra(
    width: u32,
    height: u32,
    rowstride: u32,
    has_alpha: bool,
    data: &[u8],
) -> Option<Vec<u8>> {
    let channels = if has_alpha { 4 } else { 3 };
    let (w, h, stride) = (width as usize, height as usize, rowstride as usize);
    if w == 0 || h == 0 {
        return None;
    }
    let row_bytes = w.checked_mul(channels)?;
    if stride < row_bytes {
        return None;
    }
    let needed = stride.checked_mul(h - 1)?.checked_add(row_bytes)?;
    if data.len() < needed {
        return None;
    }
    let mut out = Vec::with_capacity(w.checked_mul(h)?.checked_mul(4)?);
    for y in 0..h {
        let row = &data[y * stride..y * stride + row_bytes];
        for px in row.chunks_exact(channels) {
            out.extend_from_slice(&[px[2], px[1], px[0], if has_alpha { px[3] } else { 255 }]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_with_padding_to_bgra() {
        // 2x2 RGBA, rowstride 12 (4 bytes padding per row).
        let data = [
            1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0, //
            9, 10, 11, 12, 13, 14, 15, 16,
        ];
        assert_eq!(
            pixels_to_bgra(2, 2, 12, true, &data).unwrap(),
            vec![3, 2, 1, 4, 7, 6, 5, 8, 11, 10, 9, 12, 15, 14, 13, 16]
        );
    }

    #[test]
    fn rgb_gets_opaque_alpha() {
        let data = [1, 2, 3, 4, 5, 6];
        assert_eq!(
            pixels_to_bgra(1, 2, 3, false, &data).unwrap(),
            vec![3, 2, 1, 255, 6, 5, 4, 255]
        );
    }

    #[test]
    fn bad_pixel_data_rejected() {
        assert!(pixels_to_bgra(2, 2, 8, true, &[0; 15]).is_none());
        assert!(pixels_to_bgra(2, 2, 4, true, &[0; 64]).is_none());
        assert!(pixels_to_bgra(0, 2, 8, true, &[0; 64]).is_none());
        assert!(pixels_to_bgra(2, 0, 8, true, &[0; 64]).is_none());
        assert!(pixels_to_bgra(u32::MAX, u32::MAX, u32::MAX, true, &[0; 64]).is_none());
    }

    #[test]
    fn short_last_row_is_enough() {
        // Last row needs no padding.
        assert!(pixels_to_bgra(2, 2, 12, true, &[0; 20]).is_some());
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
}
