use std::ops::Range;
use std::sync::Arc;

use marka_apps::{AppEntry, LaunchCounts, Ranker};
use marka_emoji::Emoji;
use marka_i18n::{Msg, tr};
use marka_math::{
    convert, evaluate, format_converted, format_result, looks_like_math, parse_query,
};
use marka_search::SearchResult;

use crate::mode::ModeId;
use crate::windows::WindowEntry;

pub const ENTRY_H: f32 = 50.;
pub const ROW_H: f32 = 44.;
pub const HEADER_H: f32 = 24.;
pub const LIST_PAD: f32 = 8.;
pub const MAX_ROWS: usize = 9;
pub const MAX_FILES: usize = 5;
pub const MIN_FILE_QUERY: usize = 2;

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Math {
        /// Copied on Enter.
        value: String,
        label: String,
        /// Second line.
        note: Option<String>,
    },
    App(Arc<AppEntry>),
    File(SearchResult),
    Mode(ModeId),
    Window(Arc<WindowEntry>),
    Emoji(&'static Emoji),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Math,
    Apps,
    Files,
    Modes,
    Windows,
    Emoji,
}

#[derive(Debug, Clone, Default)]
pub struct RunnerModel {
    query: String,
    math: Option<Row>,
    apps: Vec<Arc<AppEntry>>,
    files: Vec<SearchResult>,
    rows: Vec<Row>,
    /// Set while `rows` came from `set_rows` rather than from the search results.
    only: Option<Section>,
    selected: usize,
}

impl RunnerModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_query(
        &mut self,
        q: &str,
        apps: &[Arc<AppEntry>],
        ranker: &mut Ranker,
        counts: &LaunchCounts,
    ) {
        // Stored trimmed, so `set_files` callers pass back `query()` verbatim.
        self.query = q.trim().to_string();
        self.only = None;
        self.math = math_row(&self.query);
        self.apps = ranker.rank(apps, &self.query, counts);
        if !self.wants_file_search() {
            self.files.clear();
        }
        self.selected = 0;
        self.rebuild();
    }

    /// Shows exactly `rows` under one header until the next `set_query`.
    pub fn set_rows(&mut self, query: &str, section: Section, rows: Vec<Row>) {
        self.query = query.trim().to_string();
        self.math = None;
        self.apps.clear();
        self.files.clear();
        self.only = Some(section);
        self.rows = rows;
        self.selected = 0;
    }

    pub fn set_files(&mut self, for_query: &str, mut files: Vec<SearchResult>) {
        if for_query != self.query || self.only.is_some() {
            return;
        }
        files.truncate(MAX_FILES);
        self.files = files;
        self.rebuild();
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn wants_file_search(&self) -> bool {
        !self.query.starts_with(':') && self.query.chars().count() >= MIN_FILE_QUERY
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn sections(&self) -> Vec<(Section, Range<usize>)> {
        if let Some(section) = self.only {
            return match self.rows.len() {
                0 => Vec::new(),
                len => vec![(section, 0..len)],
            };
        }
        let mut out = Vec::new();
        let mut start = 0;
        for (section, len) in [
            (Section::Math, usize::from(self.math.is_some())),
            (Section::Apps, self.apps.len()),
            (Section::Files, self.files.len()),
        ] {
            if len > 0 {
                out.push((section, start..start + len));
                start += len;
            }
        }
        out
    }

    pub fn selected(&self) -> Option<&Row> {
        self.rows.get(self.selected)
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn select(&mut self, ix: usize) {
        self.selected = ix.min(self.rows.len().saturating_sub(1));
    }

    pub fn select_next(&mut self) {
        if self.selected + 1 < self.rows.len() {
            self.selected += 1;
        }
    }

    pub fn select_prev(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub fn panel_height(&self) -> f32 {
        if self.rows.is_empty() {
            return ENTRY_H;
        }
        let list = self.rows.len() as f32 * ROW_H + self.sections().len() as f32 * HEADER_H;
        ENTRY_H + 2. * LIST_PAD + list.min(MAX_ROWS as f32 * ROW_H)
    }

    fn rebuild(&mut self) {
        self.rows.clear();
        self.rows.extend(
            self.math
                .iter()
                .cloned()
                .chain(self.apps.iter().cloned().map(Row::App))
                .chain(self.files.iter().cloned().map(Row::File)),
        );
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
    }
}

fn math_row(query: &str) -> Option<Row> {
    if let Some(converted) = parse_query(query).and_then(|q| convert(&q)) {
        let value = format_converted(converted.value);
        return Some(Row::Math {
            label: format!("{value} {}", unit_label(converted.unit)),
            value,
            note: None,
        });
    }
    if !looks_like_math(query) {
        return None;
    }
    let value = format_result(evaluate(query).ok()?);
    Some(Row::Math {
        label: value.clone(),
        value,
        note: None,
    })
}

/// Most unit symbols are the same in every language.
fn unit_label(unit: &'static str) -> &'static str {
    match unit {
        "wk" => tr(Msg::RunnerUnitWeek),
        "yr" => tr(Msg::RunnerUnitYear),
        "cup" => tr(Msg::RunnerUnitCup),
        "tsp" => tr(Msg::RunnerUnitTeaspoon),
        "tbsp" => tr(Msg::RunnerUnitTablespoon),
        unit => unit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marka_i18n::{Lang, with_lang};
    use marka_search::ResultIcon;

    fn app(id: &str, name: &str) -> Arc<AppEntry> {
        Arc::new(AppEntry {
            id: id.into(),
            name: name.into(),
            generic_name: None,
            comment: None,
            keywords: Vec::new(),
            exec: vec![id.into()],
            icon_name: None,
            icon: None,
            terminal: false,
            path: None,
            startup_wm_class: None,
            actions: Vec::new(),
            action: None,
        })
    }

    fn apps() -> Vec<Arc<AppEntry>> {
        vec![
            app("firefox", "Firefox"),
            app("files", "Files"),
            app("calculator", "Calculator"),
        ]
    }

    fn file(n: usize) -> SearchResult {
        SearchResult {
            id: format!("f{n}"),
            name: format!("doc{n}.txt"),
            description: String::new(),
            icon: ResultIcon::None,
        }
    }

    fn files(n: usize) -> Vec<SearchResult> {
        (0..n).map(file).collect()
    }

    fn math(value: &str, label: &str) -> Row {
        Row::Math {
            value: value.into(),
            label: label.into(),
            note: None,
        }
    }

    fn model_for(q: &str, apps: &[Arc<AppEntry>]) -> RunnerModel {
        let mut m = RunnerModel::new();
        m.set_query(q, apps, &mut Ranker::new(), &LaunchCounts::default());
        m
    }

    fn count(m: &RunnerModel, f: impl Fn(&Row) -> bool) -> usize {
        m.rows().iter().filter(|r| f(r)).count()
    }

    fn is_file(r: &Row) -> bool {
        matches!(r, Row::File(_))
    }

    fn is_math(r: &Row) -> bool {
        matches!(r, Row::Math { .. })
    }

    #[test]
    fn empty_query_lists_all_apps() {
        let m = model_for("", &apps());
        assert_eq!(m.rows().len(), 3);
        assert!(m.rows().iter().all(|r| matches!(r, Row::App(_))));
        assert_eq!(m.selected_index(), 0);
        assert!(m.selected().is_some());
    }

    #[test]
    fn math_row_first_and_selected() {
        let m = model_for("2+3", &apps());
        assert_eq!(m.rows()[0], math("5", "5"));
        assert_eq!(m.selected_index(), 0);
        assert_eq!(m.selected(), Some(&math("5", "5")));
        assert_eq!(m.sections()[0], (Section::Math, 0..1));
    }

    #[test]
    fn conversion_row_first_and_selected() {
        let mut m = model_for("10 km to mi", &apps());
        m.set_files("10 km to mi", files(2));
        assert_eq!(m.rows()[0], math("6.21371", "6.21371 mi"));
        assert_eq!(m.selected_index(), 0);
        assert_eq!(m.sections()[0], (Section::Math, 0..1));
        let m = model_for("100 km/h to mph", &[]);
        assert_eq!(m.rows(), [math("62.1371", "62.1371 mph")]);
    }

    #[test]
    fn conversion_units_follow_the_language() {
        let row = |lang| with_lang(lang, || model_for("14 days to weeks", &[]).rows().to_vec());
        assert_eq!(row(Lang::En), [math("2", "2 wk")]);
        assert_eq!(row(Lang::Es), [math("2", "2 sem")]);
    }

    #[test]
    fn near_conversions_stay_app_searches() {
        let apps = [app("docker", "Python in Docker")];
        let m = model_for("python in docker", &apps);
        assert_eq!(m.rows(), [Row::App(apps[0].clone())]);
        for q in ["10 to 20", "10 km to kg", "10 km to", "km to mi"] {
            assert_eq!(count(&model_for(q, &apps), is_math), 0, "{q}");
        }
    }

    #[test]
    fn half_typed_math_has_no_math_row() {
        let m = model_for("2+1 *", &apps());
        assert_eq!(count(&m, is_math), 0);
    }

    #[test]
    fn stale_files_ignored() {
        let mut m = model_for("doc", &apps());
        m.set_files("do", files(1));
        assert_eq!(count(&m, is_file), 0);
    }

    #[test]
    fn files_capped_and_last() {
        let mut m = model_for("doc", &apps());
        m.set_files("doc", files(8));
        assert_eq!(count(&m, is_file), MAX_FILES);
        assert!(is_file(m.rows().last().unwrap()));
        let (section, range) = m.sections().pop().unwrap();
        assert_eq!(section, Section::Files);
        assert_eq!(range.end, m.rows().len());
        assert!(m.rows()[range].iter().all(is_file));
    }

    #[test]
    fn sections_in_order_and_non_empty_only() {
        let mut m = model_for("2+3", &apps());
        assert_eq!(
            m.sections().iter().map(|s| s.0).collect::<Vec<_>>(),
            [Section::Math]
        );
        m.set_files("2+3", files(2));
        assert_eq!(
            m.sections(),
            [(Section::Math, 0..1), (Section::Files, 1..3)]
        );
        let m = model_for("", &apps());
        assert_eq!(m.sections(), [(Section::Apps, 0..3)]);
    }

    #[test]
    fn set_rows_replaces_everything_until_the_next_query() {
        let mut m = model_for("fi", &apps());
        m.set_files("fi", files(2));
        m.select_next();
        let row = Row::Mode(ModeId::Clipboard);
        m.set_rows(" : ", Section::Modes, vec![row.clone()]);
        assert_eq!(m.query(), ":");
        assert_eq!(m.rows(), std::slice::from_ref(&row));
        assert_eq!(m.sections(), [(Section::Modes, 0..1)]);
        assert_eq!(m.selected(), Some(&row));
        m.set_files("fi", files(1));
        m.set_files(":", files(1));
        assert_eq!(m.rows(), [row]);

        m.set_rows(":z", Section::Modes, Vec::new());
        assert!(m.sections().is_empty());
        assert_eq!(m.panel_height(), ENTRY_H);

        m.set_query("", &apps(), &mut Ranker::new(), &LaunchCounts::default());
        assert_eq!(m.sections(), [(Section::Apps, 0..3)]);
        assert_eq!(m.rows().len(), 3);
    }

    #[test]
    fn files_dont_move_selection() {
        let mut m = model_for("fi", &apps());
        assert!(m.rows().len() >= 2);
        m.select_next();
        m.set_files("fi", files(3));
        assert_eq!(m.selected_index(), 1);
    }

    #[test]
    fn files_shrink_clamps_selection() {
        let mut m = model_for("zzzz", &[]);
        m.set_files("zzzz", files(3));
        m.select_next();
        m.select_next();
        assert_eq!(m.selected_index(), 2);
        m.set_files("zzzz", files(1));
        assert_eq!(m.selected_index(), 0);
        m.set_files("zzzz", Vec::new());
        assert_eq!(m.selected_index(), 0);
        assert!(m.selected().is_none());
    }

    #[test]
    fn short_query_clears_files() {
        let mut m = model_for("doc", &apps());
        m.set_files("doc", files(2));
        assert_eq!(count(&m, is_file), 2);
        m.set_query("d", &apps(), &mut Ranker::new(), &LaunchCounts::default());
        assert_eq!(count(&m, is_file), 0);
        assert!(!m.wants_file_search());
    }

    #[test]
    fn longer_query_keeps_previous_files_until_replaced() {
        let mut m = model_for("doc", &apps());
        m.set_files("doc", files(2));
        m.set_query(
            "docs",
            &apps(),
            &mut Ranker::new(),
            &LaunchCounts::default(),
        );
        assert_eq!(count(&m, is_file), 2);
        assert!(m.wants_file_search());
        m.set_files("docs", files(1));
        assert_eq!(count(&m, is_file), 1);
    }

    #[test]
    fn colon_queries_skip_file_search() {
        assert!(!model_for(":c", &[]).wants_file_search());
        assert!(model_for("ab", &[]).wants_file_search());
    }

    #[test]
    fn wants_file_search_counts_chars_of_trimmed_query() {
        assert!(!model_for("  é ", &[]).wants_file_search());
        assert!(model_for(" éé ", &[]).wants_file_search());
        assert!(!model_for("", &[]).wants_file_search());
    }

    #[test]
    fn query_is_trimmed_and_set_files_matches_it() {
        let mut m = model_for("  doc ", &apps());
        assert_eq!(m.query(), "doc");
        m.set_files("doc", files(1));
        assert_eq!(count(&m, is_file), 1);
    }

    #[test]
    fn selection_clamps() {
        let mut m = model_for("", &apps());
        m.select_prev();
        assert_eq!(m.selected_index(), 0);
        for _ in 0..10 {
            m.select_next();
        }
        assert_eq!(m.selected_index(), 2);
        m.select_prev();
        assert_eq!(m.selected_index(), 1);
    }

    #[test]
    fn select_clamps_to_the_rows() {
        let mut m = model_for("", &apps());
        m.select(1);
        assert_eq!(m.selected_index(), 1);
        m.select(9);
        assert_eq!(m.selected_index(), 2);
        let mut empty = model_for("zzzzzz", &apps());
        empty.select(1);
        assert_eq!(empty.selected_index(), 0);
    }

    #[test]
    fn set_query_resets_selection() {
        let mut m = model_for("", &apps());
        m.select_next();
        m.set_query("f", &apps(), &mut Ranker::new(), &LaunchCounts::default());
        assert_eq!(m.selected_index(), 0);
    }

    #[test]
    fn no_rows_has_no_selection() {
        let mut m = model_for("zzzzzz", &apps());
        assert!(m.rows().is_empty());
        assert!(m.selected().is_none());
        m.select_next();
        m.select_prev();
        assert_eq!(m.selected_index(), 0);
    }

    #[test]
    fn heights() {
        let empty = model_for("zzzzzz", &apps());
        assert_eq!(empty.panel_height(), 50.);

        let math_only = model_for("2+3", &[]);
        assert_eq!(math_only.panel_height(), 134.);

        let many_apps: Vec<_> = (0..40)
            .map(|i| app(&format!("a{i}"), &format!("App {i}")))
            .collect();
        let many = model_for("", &many_apps);
        assert_eq!(many.panel_height(), 50. + 16. + 9. * 44.);
    }

    #[test]
    fn hostile_queries_do_not_panic() {
        let long = "(".repeat(5000);
        let long_digits = "9".repeat(5000);
        let long_ops = "1+".repeat(2500);
        for q in [
            "🦀🦀+🦀",
            "１２＋３",
            "2 + １",
            "-é",
            "\u{0}+1",
            long.as_str(),
            long_digits.as_str(),
            long_ops.as_str(),
        ] {
            let m = model_for(q, &apps());
            let _ = (
                m.rows(),
                m.sections(),
                m.panel_height(),
                m.wants_file_search(),
            );
        }
    }
}
