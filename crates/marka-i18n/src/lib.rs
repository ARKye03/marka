use std::fmt::Display;
use std::sync::atomic::{AtomicU8, Ordering};

include!(concat!(env!("OUT_DIR"), "/msg.rs"));

#[cfg(test)]
#[path = "../build/gen.rs"]
mod catalog;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Es,
}

static LANG: AtomicU8 = AtomicU8::new(Lang::En as u8);

#[cfg(any(test, feature = "test-util"))]
thread_local! {
    static OVERRIDE: std::cell::Cell<Option<Lang>> = const { std::cell::Cell::new(None) };
}

pub fn set(lang: Lang) {
    LANG.store(lang as u8, Ordering::Relaxed);
}

pub fn current() -> Lang {
    #[cfg(any(test, feature = "test-util"))]
    if let Some(l) = OVERRIDE.with(|o| o.get()) {
        return l;
    }
    match LANG.load(Ordering::Relaxed) {
        1 => Lang::Es,
        _ => Lang::En,
    }
}

/// Runs `f` with `tr` pinned to `lang` on this thread, leaving the global untouched.
#[cfg(any(test, feature = "test-util"))]
pub fn with_lang<R>(lang: Lang, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Lang>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OVERRIDE.with(|o| o.set(self.0));
        }
    }
    let _restore = Restore(OVERRIDE.with(|o| o.replace(Some(lang))));
    f()
}

pub fn tr(m: Msg) -> &'static str {
    match current() {
        Lang::En => EN[m as usize],
        Lang::Es => ES[m as usize],
    }
}

pub fn trf(m: Msg, args: &[(&str, &dyn Display)]) -> String {
    let mut rest = tr(m);
    let mut out = String::with_capacity(rest.len());
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('}') {
            Some(j) => match args.iter().find(|(n, _)| *n == &after[..j]) {
                Some((_, v)) => {
                    use std::fmt::Write;
                    let _ = write!(out, "{v}");
                    rest = &after[j + 1..];
                }
                None => {
                    out.push('{');
                    rest = after;
                }
            },
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn plural(n: u64, one: Msg, other: Msg) -> Msg {
    if n == 1 { one } else { other }
}

const MONTHS: [Msg; 12] = [
    Msg::DateMonth1,
    Msg::DateMonth2,
    Msg::DateMonth3,
    Msg::DateMonth4,
    Msg::DateMonth5,
    Msg::DateMonth6,
    Msg::DateMonth7,
    Msg::DateMonth8,
    Msg::DateMonth9,
    Msg::DateMonth10,
    Msg::DateMonth11,
    Msg::DateMonth12,
];

const MONTHS_SHORT: [Msg; 12] = [
    Msg::DateMonthShort1,
    Msg::DateMonthShort2,
    Msg::DateMonthShort3,
    Msg::DateMonthShort4,
    Msg::DateMonthShort5,
    Msg::DateMonthShort6,
    Msg::DateMonthShort7,
    Msg::DateMonthShort8,
    Msg::DateMonthShort9,
    Msg::DateMonthShort10,
    Msg::DateMonthShort11,
    Msg::DateMonthShort12,
];

const WEEKDAYS: [Msg; 7] = [
    Msg::DateWeekday0,
    Msg::DateWeekday1,
    Msg::DateWeekday2,
    Msg::DateWeekday3,
    Msg::DateWeekday4,
    Msg::DateWeekday5,
    Msg::DateWeekday6,
];

const WEEKDAYS_SHORT: [Msg; 7] = [
    Msg::DateWeekdayShort0,
    Msg::DateWeekdayShort1,
    Msg::DateWeekdayShort2,
    Msg::DateWeekdayShort3,
    Msg::DateWeekdayShort4,
    Msg::DateWeekdayShort5,
    Msg::DateWeekdayShort6,
];

/// `m` is 1-12; out-of-range values wrap.
pub fn month(m: u32) -> &'static str {
    tr(MONTHS[(m as usize + 11) % 12])
}

pub fn month_short(m: u32) -> &'static str {
    tr(MONTHS_SHORT[(m as usize + 11) % 12])
}

/// `d` is 0 for Monday; out-of-range values wrap.
pub fn weekday(d: u32) -> &'static str {
    tr(WEEKDAYS[d as usize % 7])
}

pub fn weekday_short(d: u32) -> &'static str {
    tr(WEEKDAYS_SHORT[d as usize % 7])
}

/// POSIX precedence: `LC_ALL`, `LC_MESSAGES`, `LANG`, then `LANG=` in `locale_conf`; empty values are skipped.
pub fn resolve(
    choice: Option<Lang>,
    env: impl Fn(&str) -> Option<String>,
    locale_conf: Option<&str>,
) -> Lang {
    if let Some(l) = choice {
        return l;
    }
    let from_env = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| env(k))
        .find(|v| !v.is_empty());
    let value = from_env.or_else(|| {
        locale_conf?
            .lines()
            .find_map(|l| l.trim().strip_prefix("LANG="))
            .map(|v| v.trim().trim_matches(['"', '\'']).to_string())
    });
    match value.as_deref().and_then(|v| v.strip_prefix("es")) {
        Some(rest) if rest.is_empty() || rest.starts_with(['_', '.', '@']) => Lang::Es,
        _ => Lang::En,
    }
}

pub fn system(choice: Option<Lang>) -> Lang {
    let conf = std::fs::read_to_string("/etc/locale.conf").ok();
    resolve(choice, |k| std::env::var(k).ok(), conf.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static GLOBAL: Mutex<()> = Mutex::new(());

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn resolve_precedence() {
        let r = |c, e: &[(&str, &str)], conf| resolve(c, env(e), conf);
        assert_eq!(
            r(None, &[("LC_ALL", ""), ("LANG", "es_AR.UTF-8")], None),
            Lang::Es
        );
        assert_eq!(
            r(None, &[("LC_ALL", "C"), ("LANG", "es_ES.UTF-8")], None),
            Lang::En
        );
        assert_eq!(r(None, &[], Some("LANG=\"es_MX.UTF-8\"\n")), Lang::Es);
        assert_eq!(r(None, &[("LANG", "est_EE")], None), Lang::En);
        assert_eq!(r(Some(Lang::En), &[("LANG", "es")], None), Lang::En);
    }

    #[test]
    fn tr_switches_with_set() {
        let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        set(Lang::Es);
        assert_eq!(tr(Msg::DateMonth1), "enero");
        set(Lang::En);
        assert_eq!(tr(Msg::DateMonth1), "January");
    }

    #[test]
    fn with_lang_overrides_and_restores() {
        let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        set(Lang::En);
        with_lang(Lang::Es, || {
            assert_eq!(month(3), "marzo");
            with_lang(Lang::En, || assert_eq!(month(3), "March"));
            assert_eq!(weekday_short(2), "mié");
        });
        assert_eq!(current(), Lang::En);
    }

    #[test]
    fn plural_zero_is_other() {
        assert_eq!(
            plural(0, Msg::TestCountOne, Msg::TestCountOther),
            Msg::TestCountOther
        );
        assert_eq!(
            plural(1, Msg::TestCountOne, Msg::TestCountOther),
            Msg::TestCountOne
        );
        with_lang(Lang::En, || {
            assert_eq!(trf(Msg::TestCountOther, &[("n", &0)]), "0 items");
        });
        with_lang(Lang::Es, || {
            assert_eq!(trf(Msg::TestCountOther, &[("n", &0)]), "0 elementos");
        });
    }

    #[test]
    fn trf_substitutes_once() {
        with_lang(Lang::En, || {
            let s = trf(
                Msg::DateWeekdayDayMonth,
                &[("weekday", &"{month}"), ("month", &"X"), ("day", &1)],
            );
            assert_eq!(s, "{month}, 1 X");
            assert_eq!(
                trf(Msg::DateWeekdayDayMonth, &[("day", &1)]),
                "{weekday}, 1 {month}"
            );
        });
    }

    #[test]
    fn es_differs_from_en() {
        let en = catalog::load(include_str!("../locales/en.toml"), "en.toml").unwrap();
        let allowed: std::collections::BTreeSet<&str> = include_str!("../locales/same.txt")
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let mut bad = Vec::new();
        for (i, key) in en.keys().enumerate() {
            let same = EN[i] == ES[i];
            if same != allowed.contains(key.as_str()) {
                bad.push(format!(
                    "{key}: {}",
                    if same {
                        "same, not in same.txt"
                    } else {
                        "listed in same.txt but differs"
                    }
                ));
            }
        }
        bad.extend(
            allowed
                .iter()
                .filter(|k| !en.contains_key(**k))
                .map(|k| format!("{k}: in same.txt but no such key")),
        );
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn tables_same_len() {
        assert_eq!(EN.len(), ES.len());
    }
}
