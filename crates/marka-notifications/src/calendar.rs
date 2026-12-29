use chrono::{Datelike, Local, NaiveDate};
use gpui::{Context, IntoElement, Render, Window, div, prelude::*, px};
use marka_i18n::{month, weekday_short};
use marka_ui::theme::ActiveTheme;

fn title(year: i32, m: u32) -> String {
    format!("{} {year}", month(m))
}

fn weekday_header(d: u32) -> String {
    weekday_short(d).chars().take(2).collect()
}

/// Monday-first weeks of day numbers, `None` padding outside the month.
pub fn month_grid(year: i32, month: u32) -> Vec<[Option<u32>; 7]> {
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return Vec::new();
    };
    let offset = first.weekday().num_days_from_monday() as usize;
    let days = days_in_month(year, month);
    let mut weeks = vec![[None; 7]; (offset + days as usize).div_ceil(7)];
    for day in 1..=days {
        let i = offset + day as usize - 1;
        weeks[i / 7][i % 7] = Some(day);
    }
    weeks
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (y, m) = shift_month(year, month, 1);
    NaiveDate::from_ymd_opt(y, m, 1)
        .zip(NaiveDate::from_ymd_opt(year, month, 1))
        .map_or(0, |(next, first)| (next - first).num_days() as u32)
}

pub fn shift_month(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let index = year * 12 + month as i32 - 1 + delta;
    (index.div_euclid(12), index.rem_euclid(12) as u32 + 1)
}

pub struct Calendar {
    year: i32,
    month: u32,
}

impl Calendar {
    pub fn new() -> Self {
        let today = Local::now().date_naive();
        Self {
            year: today.year(),
            month: today.month(),
        }
    }

    fn shift(&mut self, delta: i32, cx: &mut Context<Self>) {
        (self.year, self.month) = shift_month(self.year, self.month, delta);
        cx.notify();
    }
}

impl Default for Calendar {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for Calendar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let p = t.palette;
        let today = Local::now().date_naive();
        let is_today =
            |day: u32| (today.year(), today.month(), today.day()) == (self.year, self.month, day);
        let title = title(self.year, self.month);
        let cell = || {
            div()
                .flex_1()
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
        };
        let nav = |id: &'static str, label: &'static str, delta: i32, cx: &mut Context<Self>| {
            div()
                .id(id)
                .w(px(28.))
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t.shape.inner_radius()))
                .cursor_pointer()
                .hover(|s| s.bg(p.foreground.opacity(0.12)))
                .on_click(cx.listener(move |this, _, _, cx| this.shift(delta, cx)))
                .child(label)
        };

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(nav("prev", "‹", -1, cx))
            .child(div().text_sm().child(title))
            .child(nav("next", "›", 1, cx));
        let weekdays = div()
            .flex()
            .text_xs()
            .text_color(p.muted_foreground)
            .children((0..7).map(|d| cell().child(weekday_header(d))));
        let weeks = month_grid(self.year, self.month).into_iter().map(|week| {
            div().flex().text_sm().children(week.into_iter().map(|day| {
                let c = cell().rounded(px(t.shape.inner_radius()));
                match day {
                    Some(d) if is_today(d) => c
                        .bg(p.primary)
                        .text_color(p.primary_foreground)
                        .child(d.to_string()),
                    Some(d) => c.child(d.to_string()),
                    None => c,
                }
            }))
        });

        div()
            .flex()
            .flex_col()
            .gap(px(t.shape.gap / 2.))
            .child(header)
            .child(weekdays)
            .children(weeks)
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_settings::Mode;
    use marka_ui::settings_store;
    use marka_ui::theme::builtin;

    use super::*;

    #[gpui::test]
    fn renders_and_navigates(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            settings_store::init(
                cx,
                dir.path().join("settings.toml"),
                dir.path().join("dock.json"),
            );
            marka_ui::theme::apply(cx, builtin(), Mode::Dark);
        });
        let (view, mut vcx) = cx.add_window_view(|_, _| Calendar::new());
        let vcx = &mut vcx;
        vcx.update(|window, cx| window.draw(cx));
        let (y, m) = view.read_with(vcx, |c, _| (c.year, c.month));
        view.update(vcx, |c, cx| c.shift(-1, cx));
        vcx.update(|window, cx| window.draw(cx));
        assert_eq!(
            view.read_with(vcx, |c, _| (c.year, c.month)),
            shift_month(y, m, -1)
        );
    }

    #[test]
    fn title_and_header_follow_language() {
        assert_eq!(title(2026, 12), "December 2026");
        assert_eq!(weekday_header(1), "Tu");
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(title(2026, 12), "diciembre 2026");
            let header: Vec<_> = (0..7).map(weekday_header).collect();
            assert_eq!(header, ["lu", "ma", "mi", "ju", "vi", "sá", "do"]);
        });
    }

    #[test]
    fn nov_2026() {
        let g = month_grid(2026, 11);
        assert_eq!(g[0], [None, None, None, None, None, None, Some(1)]);
        assert_eq!(g.len(), 6);
        assert!(g.iter().flatten().any(|d| *d == Some(30)));
    }

    #[test]
    fn feb_2027_four_rows_or_more() {
        let g = month_grid(2027, 2);
        assert_eq!(g[0][0], Some(1));
        assert!(g.len() >= 4);
        assert_eq!(g.iter().flatten().flatten().count(), 28);
    }

    #[test]
    fn shift_wraps() {
        assert_eq!(shift_month(2026, 12, 1), (2027, 1));
        assert_eq!(shift_month(2026, 1, -1), (2025, 12));
    }
}
