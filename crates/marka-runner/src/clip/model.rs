use std::ops::Range;

use marka_i18n::{Msg, tr, trf};
use marka_system::clipboard::{Entry, EntryKind};

use crate::model::{ENTRY_H, LIST_PAD, MAX_ROWS, ROW_H};

pub(crate) const CLIP_WIDTH: f32 = 840.;
pub(crate) const LIST_W: f32 = 340.;
pub(crate) const FILTER_H: f32 = 44.;

pub(crate) fn clip_height() -> f32 {
    ENTRY_H + FILTER_H + 2. * LIST_PAD + MAX_ROWS as f32 * ROW_H
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Filter {
    #[default]
    All,
    Text,
    Images,
}

impl Filter {
    pub(crate) fn next(self) -> Filter {
        match self {
            Filter::All => Filter::Text,
            Filter::Text => Filter::Images,
            Filter::Images => Filter::All,
        }
    }

    pub(crate) fn prev(self) -> Filter {
        match self {
            Filter::All => Filter::Images,
            Filter::Text => Filter::All,
            Filter::Images => Filter::Text,
        }
    }

    pub(crate) fn matches(self, kind: EntryKind) -> bool {
        match self {
            Filter::All => true,
            Filter::Text => kind != EntryKind::Image,
            Filter::Images => kind == EntryKind::Image,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Filter::All => tr(Msg::RunnerClipAll),
            Filter::Text => tr(Msg::RunnerClipText),
            Filter::Images => tr(Msg::RunnerClipImages),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Pinned,
    Recent,
}

#[derive(Default)]
pub(crate) struct ClipModel {
    all: Vec<Entry>,
    rows: Vec<Entry>,
    filter: Filter,
    selected: usize,
    generation: u64,
    loaded: bool,
}

impl ClipModel {
    pub(crate) fn begin(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    pub(crate) fn apply(&mut self, generation: u64, entries: Vec<Entry>) -> bool {
        if generation != self.generation {
            return false;
        }
        self.all = entries;
        self.loaded = true;
        self.rebuild();
        true
    }

    pub(crate) fn loaded(&self) -> bool {
        self.loaded
    }

    pub(crate) fn rows(&self) -> &[Entry] {
        &self.rows
    }

    pub(crate) fn groups(&self) -> Vec<(Group, Range<usize>)> {
        let pinned = self.rows.iter().take_while(|e| e.pinned).count();
        [
            (Group::Pinned, 0..pinned),
            (Group::Recent, pinned..self.rows.len()),
        ]
        .into_iter()
        .filter(|(_, r)| !r.is_empty())
        .collect()
    }

    pub(crate) fn filter(&self) -> Filter {
        self.filter
    }

    pub(crate) fn set_filter(&mut self, filter: Filter) {
        if self.filter != filter {
            self.filter = filter;
            self.rebuild();
        }
    }

    pub(crate) fn cycle(&mut self, forward: bool) {
        self.filter = if forward {
            self.filter.next()
        } else {
            self.filter.prev()
        };
        self.rebuild();
    }

    pub(crate) fn selected(&self) -> Option<&Entry> {
        self.rows.get(self.selected)
    }

    pub(crate) fn selected_index(&self) -> usize {
        self.selected
    }

    pub(crate) fn select(&mut self, ix: usize) {
        if ix < self.rows.len() {
            self.selected = ix;
        }
    }

    pub(crate) fn select_next(&mut self) {
        self.select(self.selected + 1);
    }

    pub(crate) fn select_prev(&mut self) {
        self.select(self.selected.saturating_sub(1));
    }

    fn rebuild(&mut self) {
        let prev_id = self.selected().map(|e| e.id);
        let filter = self.filter();
        let visible = |pinned| {
            self.all
                .iter()
                .filter(move |e| e.pinned == pinned && filter.matches(e.kind))
                .cloned()
        };
        let rows: Vec<Entry> = visible(true).chain(visible(false)).collect();
        self.selected = prev_id
            .and_then(|id| rows.iter().position(|e| e.id == id))
            .unwrap_or_else(|| self.selected.min(rows.len().saturating_sub(1)));
        self.rows = rows;
    }
}

pub(crate) fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1024.;
    let mut unit = 0;
    while v >= 1024. && unit < UNITS.len() - 1 {
        v /= 1024.;
        unit += 1;
    }
    format!("{v:.1} {}", UNITS[unit])
}

pub(crate) fn age(created_at_ms: i64, now_ms: i64) -> String {
    let secs = (now_ms - created_at_ms).max(0) / 1000;
    match secs {
        0..60 => tr(Msg::RunnerAgoNow).into(),
        60..3600 => trf(Msg::RunnerAgoMin, &[("n", &(secs / 60))]),
        3600..86400 => trf(Msg::RunnerAgoH, &[("n", &(secs / 3600))]),
        _ => trf(Msg::RunnerAgoD, &[("n", &(secs / 86400))]),
    }
}

pub(crate) fn footer(e: &Entry, now_ms: i64) -> String {
    let kind = match e.kind {
        EntryKind::Text => tr(Msg::RunnerClipText),
        EntryKind::Rich => tr(Msg::RunnerClipRich),
        EntryKind::Image => tr(Msg::RunnerClipImage),
        EntryKind::Files => tr(Msg::RunnerClipFiles),
        EntryKind::Other => tr(Msg::RunnerClipOther),
    };
    format!(
        "{kind} · {} · {}",
        human_size(e.size),
        age(e.created_at_ms, now_ms)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(id: i64, pinned: bool, kind: EntryKind) -> Entry {
        Entry {
            id,
            created_at_ms: 0,
            pinned,
            kind,
            preview: String::new(),
            size: 0,
        }
    }

    fn t(id: i64, pinned: bool) -> Entry {
        e(id, pinned, EntryKind::Text)
    }

    fn ids(m: &ClipModel) -> Vec<i64> {
        m.rows().iter().map(|e| e.id).collect()
    }

    fn loaded(entries: Vec<Entry>) -> ClipModel {
        let mut m = ClipModel::default();
        let g = m.begin();
        m.apply(g, entries);
        m
    }

    #[test]
    fn partition_keeps_order() {
        let m = loaded(vec![t(3, false), t(1, true), t(2, false), t(4, true)]);
        assert_eq!(ids(&m), [1, 4, 3, 2]);
        assert_eq!(m.groups(), [(Group::Pinned, 0..2), (Group::Recent, 2..4)]);
    }

    #[test]
    fn filter_cycles_both_ways() {
        assert_eq!(Filter::All.next(), Filter::Text);
        assert_eq!(Filter::Text.next(), Filter::Images);
        assert_eq!(Filter::Images.next(), Filter::All);
        assert_eq!(Filter::All.prev(), Filter::Images);
        assert_eq!(Filter::Images.prev(), Filter::Text);
        assert_eq!(Filter::Text.prev(), Filter::All);
    }

    #[test]
    fn text_filter_includes_rich_files_other() {
        for k in [
            EntryKind::Text,
            EntryKind::Rich,
            EntryKind::Files,
            EntryKind::Other,
        ] {
            assert!(Filter::Text.matches(k));
        }
        assert!(!Filter::Text.matches(EntryKind::Image));
    }

    #[test]
    fn images_filter_only_images() {
        assert!(Filter::Images.matches(EntryKind::Image));
        assert!(!Filter::Images.matches(EntryKind::Text));
        assert!(!Filter::Images.matches(EntryKind::Rich));
    }

    #[test]
    fn selection_kept_by_id() {
        let mut m = loaded(vec![t(1, false), t(2, false)]);
        m.select(1);
        let g = m.begin();
        m.apply(g, vec![t(9, false), t(1, false), t(2, false)]);
        assert_eq!(m.selected().unwrap().id, 2);
    }

    #[test]
    fn selection_clamps_when_gone() {
        let mut m = loaded(vec![t(1, false), t(2, false), t(3, false)]);
        m.select(1);
        let g = m.begin();
        m.apply(g, vec![t(1, false), t(3, false)]);
        assert_eq!(m.selected().unwrap().id, 3);
        let g = m.begin();
        m.apply(g, vec![t(1, false)]);
        assert_eq!(m.selected().unwrap().id, 1);
    }

    #[test]
    fn stale_generation_dropped() {
        let mut m = ClipModel::default();
        let g1 = m.begin();
        let g2 = m.begin();
        assert!(!m.apply(g1, vec![t(1, false)]));
        assert!(m.rows().is_empty() && !m.loaded());
        assert!(m.apply(g2, vec![t(2, false)]));
        assert_eq!(ids(&m), [2]);
    }

    #[test]
    fn empty_view_has_no_selection() {
        let mut m = loaded(vec![t(1, false), t(2, false)]);
        m.cycle(false);
        assert_eq!(m.filter(), Filter::Images);
        assert!(m.selected().is_none());
        m.select_next();
        m.select_prev();
        assert!(m.selected().is_none());
    }

    #[test]
    fn cycle_keeps_selection_when_visible() {
        let mut m = loaded(vec![t(1, false), e(2, false, EntryKind::Image)]);
        m.select(1);
        m.cycle(true);
        assert_eq!(ids(&m), [1]);
        assert_eq!(m.selected().unwrap().id, 1);
    }

    #[test]
    fn sizes_match_cli() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KiB");
        assert_eq!(human_size(1536), "1.5 KiB");
        assert_eq!(human_size(1 << 20), "1.0 MiB");
        assert_eq!(age(0, 30_000), "just now");
        assert_eq!(age(0, 120_000), "2 min ago");
        assert_eq!(age(0, 2 * 3_600_000), "2 h ago");
        assert_eq!(age(0, 3 * 86_400_000), "3 d ago");
        assert_eq!(age(10_000, 0), "just now");
        let mut x = t(1, false);
        x.size = 31;
        assert_eq!(footer(&x, 120_000), "Text · 31 B · 2 min ago");
    }

    #[test]
    fn spanish_labels() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(Filter::Images.label(), "Imágenes");
            assert_eq!(age(0, 30_000), "justo ahora");
            assert_eq!(age(0, 120_000), "hace 2 min");
            let mut x = e(1, false, EntryKind::Rich);
            x.size = 2048;
            assert_eq!(
                footer(&x, 3 * 3_600_000),
                "Texto enriquecido · 2.0 KiB · hace 3 h"
            );
        });
    }
}
