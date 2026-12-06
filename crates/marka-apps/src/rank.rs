use std::cmp::Reverse;
use std::sync::Arc;

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::{AppEntry, LaunchCounts};

/// k = 8: 30 launches add ~27 (beats a 10-point better match), 1000 add ~55
/// (never beats a match 100 points better).
pub fn boosted(score: u32, count: u32) -> u32 {
    let boost = 8.0 * (1.0 + count as f64).ln();
    score.saturating_add(boost as u32)
}

#[derive(Debug, Clone)]
pub struct Ranker {
    matcher: Matcher,
    buf: Vec<char>,
}

impl Default for Ranker {
    fn default() -> Self {
        Self::new()
    }
}

impl Ranker {
    pub fn new() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT),
            buf: Vec::new(),
        }
    }

    pub fn rank(
        &mut self,
        apps: &[Arc<AppEntry>],
        query: &str,
        counts: &LaunchCounts,
    ) -> Vec<Arc<AppEntry>> {
        let by_name = |a: &AppEntry| a.name.to_lowercase();
        if query.trim().is_empty() {
            let mut out = apps.to_vec();
            out.sort_by_cached_key(|a| (Reverse(counts.get(&a.id)), by_name(a)));
            return out;
        }

        let pattern = Pattern::new(
            query,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Fuzzy,
        );
        let mut scored: Vec<_> = apps
            .iter()
            .filter_map(|a| {
                let score = self.best_score(&pattern, a)?;
                Some((
                    Reverse(boosted(score, counts.get(&a.id))),
                    by_name(a),
                    a.clone(),
                ))
            })
            .collect();
        scored.sort_by(|x, y| (&x.0, &x.1).cmp(&(&y.0, &y.1)));
        scored.into_iter().map(|(_, _, a)| a).collect()
    }

    fn best_score(&mut self, pattern: &Pattern, app: &AppEntry) -> Option<u32> {
        let mut score =
            |s: &str, buf: &mut Vec<char>| pattern.score(Utf32Str::new(s, buf), &mut self.matcher);
        let buf = &mut self.buf;
        let name = score(&app.name, buf);
        let exec_base = app.exec.first().map(|e| e.rsplit('/').next().unwrap_or(e));
        let secondary = app
            .generic_name
            .iter()
            .map(String::as_str)
            .chain(app.keywords.iter().map(String::as_str))
            .chain(exec_base)
            .filter_map(|s| score(s, buf))
            .max()
            .map(|s| s / 2);
        name.max(secondary)
    }
}

#[cfg(test)]
pub(crate) fn app(id: &str, name: &str) -> AppEntry {
    AppEntry {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[Arc<AppEntry>]) -> Vec<&str> {
        v.iter().map(|a| a.name.as_str()).collect()
    }

    #[test]
    fn boost_formula() {
        assert_eq!(boosted(100, 0), 100);
        assert!(boosted(100, 5) <= boosted(100, 6));
        assert!(boosted(100, 30) > boosted(110, 0));
        assert!(boosted(100, 1000) < boosted(200, 0));
    }

    #[test]
    fn empty_query_orders_by_count_then_name() {
        let apps: Vec<_> = [("b", "B"), ("a", "a"), ("c", "C")]
            .map(|(i, n)| Arc::new(app(i, n)))
            .into();
        let mut counts = LaunchCounts::default();
        for _ in 0..3 {
            counts.bump("c");
        }
        let mut r = Ranker::new();
        assert_eq!(names(&r.rank(&apps, "", &counts)), ["C", "a", "B"]);
        assert_eq!(names(&r.rank(&apps, "   ", &counts)), ["C", "a", "B"]);
    }

    #[test]
    fn non_matches_excluded() {
        let apps = vec![Arc::new(app("firefox", "Firefox"))];
        let mut r = Ranker::new();
        assert!(r.rank(&apps, "zzz", &LaunchCounts::default()).is_empty());
    }

    #[test]
    fn name_beats_keyword() {
        let mut ff = app("firefox", "Firefox");
        ff.keywords = vec!["browser".into()];
        let apps = vec![Arc::new(ff), Arc::new(app("web", "Web Browser"))];
        let mut r = Ranker::new();
        assert_eq!(
            names(&r.rank(&apps, "browser", &LaunchCounts::default())),
            ["Web Browser", "Firefox"]
        );
    }

    #[test]
    fn secondary_fields_match() {
        let mut a = app("org.x.Files", "Files");
        a.generic_name = Some("File Manager".into());
        a.exec = vec!["/usr/bin/nautilus".into(), "--new-window".into()];
        let apps = vec![Arc::new(a)];
        let mut r = Ranker::new();
        let c = LaunchCounts::default();
        assert_eq!(r.rank(&apps, "manager", &c).len(), 1);
        assert_eq!(r.rank(&apps, "nautilus", &c).len(), 1);
        assert!(r.rank(&apps, "usr", &c).is_empty());
    }

    #[test]
    fn case_insensitive() {
        let apps = vec![Arc::new(app("firefox", "Firefox"))];
        let mut r = Ranker::new();
        assert_eq!(r.rank(&apps, "FIRE", &LaunchCounts::default()).len(), 1);
    }

    #[test]
    fn hostile_queries_do_not_panic() {
        let apps = vec![
            Arc::new(app("firefox", "Firefox")),
            Arc::new(app("emoji", "😀 Emoji ２")),
        ];
        let mut r = Ranker::new();
        let c = LaunchCounts::default();
        for q in ["😀", "２", &"a".repeat(5000), "\\", "^$!'"] {
            r.rank(&apps, q, &c);
        }
    }
}
