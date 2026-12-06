use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{AnyElement, Context, ObjectFit, ScrollHandle, SharedString, div, img, prelude::*, px};
use marka_i18n::{Msg, tr};
use marka_system::clipboard::{ClipState, Entry, EntryKind};
use marka_ui::{
    segmented::segmented,
    theme::{ActiveTheme, Theme},
    widgets::{icon, pill},
};

use super::model::{FILTER_H, Filter, Group, LIST_W, age, footer};
use super::page::{ClipPage, FOOTER_H, PageState};
use super::preview::Body;
use crate::model::{HEADER_H, LIST_PAD, ROW_H};
use crate::view::Runner;

const SEGMENTED_W: f32 = 300.;

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Index among the list's children (headers included) of row `row`.
pub(crate) fn child_index(groups: &[(Group, Range<usize>)], row: usize) -> usize {
    row + groups.iter().filter(|(_, r)| r.start <= row).count()
}

pub(crate) fn chip(t: &Theme) -> AnyElement {
    div()
        .flex_none()
        .mr(px(t.shape.gap))
        .px(px(t.shape.gap))
        .py(px(t.shape.padding))
        .rounded(px(t.shape.inner_radius()))
        .bg(t.palette.primary)
        .text_color(t.palette.primary_foreground)
        .text_sm()
        .child(tr(Msg::QuickmenuClipboard))
        .into_any_element()
}

fn button(t: &Theme, id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    pill(t)
        .id(id)
        .px(px(t.shape.gap))
        .cursor_pointer()
        .text_sm()
        .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
        .child(label)
}

fn kind_icon(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Files => "icons/explorer.svg",
        EntryKind::Image => "icons/image.svg",
        _ => "icons/docs.svg",
    }
}

fn banner(state: PageState) -> Option<(&'static str, bool)> {
    match state {
        PageState::Daemon(ClipState::Paused) => Some((tr(Msg::RunnerBannerPaused), true)),
        PageState::Daemon(ClipState::Unavailable) => {
            Some((tr(Msg::RunnerBannerNoDataControl), false))
        }
        _ => None,
    }
}

fn message(page: &ClipPage, query_empty: bool) -> Option<&'static str> {
    match page.state {
        PageState::Loading => Some(""),
        PageState::Starting => Some(tr(Msg::RunnerStarting)),
        PageState::Unavailable => Some(tr(Msg::ColourpickerClipboardUnavailable)),
        PageState::StartFailed | PageState::Daemon(ClipState::NotRunning) => {
            Some(tr(Msg::RunnerDaemonNotRunning))
        }
        PageState::Daemon(_) if page.model.rows().is_empty() && page.model.loaded() => {
            if query_empty && page.model.filter() == Filter::All {
                Some(tr(Msg::RunnerNoHistory))
            } else {
                Some(tr(Msg::RunnerNoMatches))
            }
        }
        PageState::Daemon(_) => None,
    }
}

fn row(
    ix: usize,
    entry: &Entry,
    selected: bool,
    now: i64,
    t: &Theme,
    cx: &mut Context<Runner>,
) -> AnyElement {
    let p = t.palette;
    let (text, dim) = if selected {
        (p.primary_foreground, p.primary_foreground.opacity(0.75))
    } else {
        (p.foreground, p.muted_foreground)
    };
    let preview: SharedString = entry.preview.clone().into();
    div()
        .id(ix)
        .h(px(ROW_H))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(t.shape.gap))
        .px(px(t.shape.gap))
        .rounded(px(t.shape.radius))
        .text_color(text)
        .when(selected, |d| d.bg(p.primary))
        .when(!selected, |d| d.hover(|s| s.bg(p.foreground.opacity(0.08))))
        .on_click(cx.listener(move |this, _, window, cx| this.click_clip_row(ix, window, cx)))
        .child(icon(kind_icon(entry.kind), text))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .whitespace_nowrap()
                .text_ellipsis()
                .overflow_hidden()
                .child(preview),
        )
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(dim)
                .child(age(entry.created_at_ms, now)),
        )
        .when(entry.pinned, |d| d.child(icon("icons/pin.svg", dim)))
        .into_any_element()
}

fn group_header(group: Group, t: &Theme) -> AnyElement {
    div()
        .h(px(HEADER_H))
        .flex_none()
        .flex()
        .items_center()
        .px(px(t.shape.gap))
        .text_xs()
        .text_color(t.palette.muted_foreground)
        .child(match group {
            Group::Pinned => tr(Msg::RunnerGroupPinned),
            Group::Recent => tr(Msg::RunnerGroupRecent),
        })
        .into_any_element()
}

fn filter_bar(page: &ClipPage, t: &Theme, cx: &mut Context<Runner>) -> AnyElement {
    let this = cx.entity();
    let items = vec![
        (
            Filter::All,
            "icons/clipboard.svg",
            Filter::All.label().into(),
        ),
        (Filter::Text, "icons/docs.svg", Filter::Text.label().into()),
        (
            Filter::Images,
            "icons/image.svg",
            Filter::Images.label().into(),
        ),
    ];
    let bar = segmented(
        t,
        "clip-filter",
        items,
        Some(page.model.filter()),
        move |filter, window, cx| {
            this.update(cx, |runner, cx| runner.set_clip_filter(filter, window, cx))
        },
    );
    div()
        .h(px(FILTER_H))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(t.shape.gap))
        .px(px(LIST_PAD))
        .child(div().w(px(SEGMENTED_W)).flex_none().child(bar))
        .child(div().flex_1())
        .when_some(banner(page.state), |d, (text, resumable)| {
            d.child(
                div()
                    .text_sm()
                    .text_color(t.palette.muted_foreground)
                    .child(text),
            )
            .when(resumable, |d| {
                d.child(
                    button(t, "clip-resume", tr(Msg::RunnerResume)).on_click(
                        cx.listener(|this, _, window, cx| this.resume_recording(window, cx)),
                    ),
                )
            })
        })
        .into_any_element()
}

pub(crate) fn render(
    page: &ClipPage,
    scroll: &ScrollHandle,
    query_empty: bool,
    cx: &mut Context<Runner>,
) -> AnyElement {
    let t = cx.theme().clone();
    let bar = filter_bar(page, &t, cx);
    let body = if let Some(text) = message(page, query_empty) {
        let needs_start = page.needs_start();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(t.shape.gap))
            .text_color(t.palette.muted_foreground)
            .child(text)
            .when(needs_start, |d| {
                d.child(
                    button(&t, "clip-start", tr(Msg::RunnerStart))
                        .on_click(cx.listener(|this, _, window, cx| this.start_daemon(window, cx))),
                )
            })
            .into_any_element()
    } else {
        let now = now_ms();
        let mut list: Vec<AnyElement> = Vec::new();
        for (group, range) in page.model.groups() {
            list.push(group_header(group, &t));
            for ix in range {
                let selected = ix == page.model.selected_index();
                list.push(row(ix, &page.model.rows()[ix], selected, now, &t, cx));
            }
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(
                div()
                    .w(px(LIST_W))
                    .flex_none()
                    .h_full()
                    .p(px(LIST_PAD))
                    .child(
                        div()
                            .id("clip-list")
                            .size_full()
                            .flex()
                            .flex_col()
                            .overflow_y_scroll()
                            .track_scroll(scroll)
                            .children(list),
                    ),
            )
            .child(preview_column(page, now, &t))
            .into_any_element()
    };
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(bar)
        .child(body)
        .into_any_element()
}

fn preview_column(page: &ClipPage, now: i64, t: &Theme) -> AnyElement {
    let p = t.palette;
    let footer = page.preview.as_ref().and_then(|(id, _)| {
        page.model
            .rows()
            .iter()
            .find(|e| e.id == *id)
            .map(|e| footer(e, now))
    });
    let content = match page.preview.as_ref().map(|(_, body)| body) {
        None => div().into_any_element(),
        Some(Body::Text(text)) => div()
            .id("clip-preview")
            .size_full()
            .overflow_y_scroll()
            .p(px(t.shape.gap))
            .text_sm()
            .child(text.clone())
            .into_any_element(),
        Some(Body::Image(image)) => div()
            .size_full()
            .p(px(t.shape.gap))
            .child(
                img(image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element(),
        Some(Body::Message(text)) => div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(p.muted_foreground)
            .child(tr(*text))
            .into_any_element(),
    };
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .border_l(px(t.shape.border_width))
        .border_color(p.border)
        .child(div().flex_1().min_h_0().child(content))
        .child(
            div()
                .h(px(FOOTER_H))
                .flex_none()
                .flex()
                .items_center()
                .px(px(t.shape.gap))
                .text_xs()
                .text_color(p.muted_foreground)
                .children(footer),
        )
        .into_any_element()
}
