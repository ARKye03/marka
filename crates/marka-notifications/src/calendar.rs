use std::collections::BTreeSet;
use std::pin::Pin;
use std::sync::Arc;

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveTime, TimeZone};
use gpui::{
    AnyElement, Context, Hsla, IntoElement, Render, Rgba, SharedString, Task, Window, div,
    prelude::*, px,
};
use marka_i18n::{Msg, month, tr, weekday_short};
use marka_settings::theme::parse_hex;
use marka_system::{BUS_TIMEOUT, CalAgenda, CalEvent, Calendar as Client, bounded};
use marka_ui::theme::{ActiveTheme, Theme};
use marka_ui::widgets::{icon, tabular_figures};

/// Every month and day takes the same room, so that the arrows stay under the pointer.
const WEEKS: usize = 6;
const DETAILS_HEIGHT: f32 = 120.;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

fn title(year: i32, m: u32) -> String {
    format!("{} {year}", month(m))
}

fn weekday_header(d: u32) -> String {
    weekday_short(d).chars().take(2).collect()
}

/// Monday-first weeks of day numbers, `None` padding outside the month.
pub fn month_grid(year: i32, month: u32) -> [[Option<u32>; 7]; WEEKS] {
    let mut weeks = [[None; 7]; WEEKS];
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return weeks;
    };
    let offset = first.weekday().num_days_from_monday() as usize;
    let days = days_in_month(year, month);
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

/// Unix ms around a month, with a day to spare on both sides for any time zone.
fn month_range(year: i32, month: u32) -> Option<(i64, i64)> {
    let start = |(y, m)| {
        let first = NaiveDate::from_ymd_opt(y, m, 1)?;
        Some(first.and_time(NaiveTime::MIN).and_utc().timestamp_millis())
    };
    let from = start((year, month))?;
    let to = start(shift_month(year, month, 1))?;
    Some((from - DAY_MS, to + DAY_MS))
}

pub fn shift_month(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let index = year * 12 + month as i32 - 1 + delta;
    (index.div_euclid(12), index.rem_euclid(12) as u32 + 1)
}

fn local<Z: TimeZone>(ms: i64, tz: &Z) -> Option<DateTime<Z>> {
    DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(tz))
}

/// First and last day of `start..end`, in Unix ms.
fn days_of<Z: TimeZone>(start: i64, end: i64, tz: &Z) -> Option<(NaiveDate, NaiveDate)> {
    let last = end.saturating_sub(1).max(start);
    Some((
        local(start, tz)?.date_naive(),
        local(last, tz)?.date_naive(),
    ))
}

fn touches(event: &CalEvent, day: NaiveDate) -> bool {
    days_of(event.start, event.end, &Local).is_some_and(|(first, last)| first <= day && day <= last)
}

/// The days of a month that `events` touch, in local time.
pub fn days_with_events(events: &[CalEvent], year: i32, month: u32) -> BTreeSet<u32> {
    let spans: Vec<_> = events
        .iter()
        .filter_map(|e| days_of(e.start, e.end, &Local))
        .collect();
    (1..=days_in_month(year, month))
        .filter(|day| {
            NaiveDate::from_ymd_opt(year, month, *day).is_some_and(|day| {
                spans
                    .iter()
                    .any(|(first, last)| *first <= day && day <= *last)
            })
        })
        .collect()
}

/// What an event's row says about its time on `day`.
fn time_label(event: &CalEvent, day: NaiveDate) -> SharedString {
    let at = |ms| local(ms, &Local).filter(|t| !event.all_day && t.date_naive() == day);
    if let Some(start) = at(event.start) {
        start.format("%H:%M").to_string().into()
    } else if let Some(end) = at(event.end) {
        end.format("– %H:%M").to_string().into()
    } else {
        tr(Msg::CalendarAllDay).into()
    }
}

/// Links come from strangers: only `https` ones count.
fn usable(url: &Option<String>) -> Option<&str> {
    const SCHEME: &str = "https://";
    url.as_deref().filter(|url| {
        url.get(..SCHEME.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(SCHEME))
            && !url.contains(|c: char| c.is_whitespace() || c.is_control())
    })
}

/// A title is shown on one line, whatever its author put in it.
fn title_line(title: &str) -> SharedString {
    let words = title.split(|c: char| c.is_whitespace() || c.is_control());
    let line = words.filter(|w| !w.is_empty()).collect::<Vec<_>>();
    if line.is_empty() {
        tr(Msg::CalendarNoTitle).into()
    } else {
        line.join(" ").into()
    }
}

/// `None` without a daemon or an account.
type Answer = Result<Option<CalAgenda>, String>;
/// Reads what there is between two times in Unix ms.
type Reader = Box<dyn Fn(i64, i64) -> Pin<Box<dyn Future<Output = Answer>>>>;

pub struct Calendar {
    year: i32,
    month: u32,
    /// Of the shown month. While it is `None` the days can't be clicked.
    agenda: Option<CalAgenda>,
    /// Stays while another month is being read.
    has_account: bool,
    selected: Option<u32>,
    /// Until the user picks something or the first events arrive.
    select_today: bool,
    read: Option<Reader>,
    _reading: Option<Task<()>>,
    _following: Option<Task<()>>,
}

impl Calendar {
    pub fn new() -> Self {
        let today = Local::now().date_naive();
        Self {
            year: today.year(),
            month: today.month(),
            agenda: None,
            has_account: false,
            selected: None,
            select_today: true,
            read: None,
            _reading: None,
            _following: None,
        }
    }

    fn with_reader(read: Reader) -> Self {
        Self {
            read: Some(read),
            ..Self::new()
        }
    }

    /// Draws at once; the events follow when the daemon answers.
    pub fn connected(client: Option<Arc<Client>>, cx: &mut Context<Self>) -> Self {
        let Some(client) = client else {
            return Self::new();
        };
        let reader = client.clone();
        let mut calendar = Self::with_reader(Box::new(move |from, to| {
            let client = reader.clone();
            Box::pin(async move { bounded(BUS_TIMEOUT, client.agenda(from, to)).await })
        }));
        calendar._following = Some(cx.spawn(async move |this, cx| {
            let report = || {
                // Gone once the panel closes, and this task with it.
                let _ = this.update(cx, |this, cx| this.refresh(cx));
            };
            client.follow(report).await;
        }));
        calendar
    }

    /// Reads the shown month again. Drops a read in progress, so that it can't answer for a
    /// month that is no longer shown.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let (Some(read), Some((from, to))) = (&self.read, month_range(self.year, self.month))
        else {
            return;
        };
        let answer = read(from, to);
        self._reading = Some(cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| this.take(answer, cx));
        }));
    }

    fn take(&mut self, answer: Answer, cx: &mut Context<Self>) {
        match answer {
            Ok(agenda) => self.agenda = agenda.filter(|a| !a.accounts.is_empty()),
            Err(e) => return log::warn!("calendar: cannot read the events: {e}"),
        }
        self.has_account = self.agenda.is_some();
        match &self.agenda {
            None => self.selected = None,
            Some(agenda) if self.select_today && agenda.loaded.is_some() => {
                self.select_today = false;
                let today = Local::now().date_naive();
                self.selected = ((today.year(), today.month()) == (self.year, self.month)
                    && !self.day_events(today.day()).is_empty())
                .then(|| today.day());
            }
            Some(_) => {}
        }
        cx.notify();
    }

    /// Selecting the selected day closes its list.
    fn select(&mut self, day: u32, cx: &mut Context<Self>) {
        self.select_today = false;
        self.selected = (self.selected != Some(day)).then_some(day);
        cx.notify();
    }

    fn date(&self, day: u32) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(self.year, self.month, day)
    }

    /// All-day events first, then by start.
    fn day_events(&self, day: u32) -> Vec<&CalEvent> {
        let (Some(agenda), Some(day)) = (&self.agenda, self.date(day)) else {
            return Vec::new();
        };
        let mut events: Vec<_> = agenda.events.iter().filter(|e| touches(e, day)).collect();
        events.sort_by_key(|e| (!e.all_day, e.start));
        events
    }

    /// Why there are no events to see.
    fn note(&self) -> Option<SharedString> {
        let agenda = self.agenda.as_ref()?;
        let Some((from, to)) = agenda.loaded else {
            let trouble = agenda.accounts.iter().find(|a| !a.message.is_empty());
            return Some(match trouble {
                Some(account) => account.message.clone().into(),
                None => tr(Msg::CalendarLoading).into(),
            });
        };
        let (first, last) = match self.selected {
            Some(day) if !self.day_events(day).is_empty() => return None,
            Some(day) => (day, day),
            None => (1, days_in_month(self.year, self.month)),
        };
        let (first, last) = (self.date(first)?, self.date(last)?);
        let kept = days_of(from, to, &Local).is_some_and(|(from, to)| from <= last && first <= to);
        if !kept {
            Some(tr(Msg::CalendarNotKept).into())
        } else {
            self.selected.map(|_| tr(Msg::CalendarNoEvents).into())
        }
    }

    fn shift(&mut self, delta: i32, cx: &mut Context<Self>) {
        (self.year, self.month) = shift_month(self.year, self.month, delta);
        self.agenda = None;
        self.selected = None;
        self.select_today = false;
        self.refresh(cx);
        cx.notify();
    }

    fn event_row(&self, i: usize, event: &CalEvent, day: NaiveDate, t: &Theme) -> AnyElement {
        let p = t.palette;
        let join = usable(&event.join_url);
        let link = join.or_else(|| usable(&event.page_url)).map(String::from);
        div()
            .id(("event", i))
            .debug_selector(|| format!("event-{i}"))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.shape.gap))
            .p(px(t.shape.gap / 2.))
            .rounded(px(t.shape.inner_radius()))
            .text_sm()
            .child(
                div()
                    .flex_none()
                    .size(px(8.))
                    .rounded_full()
                    .bg(self.color(event).unwrap_or(p.primary)),
            )
            .child(
                div()
                    .flex_none()
                    .min_w(px(48.))
                    .text_xs()
                    .font_features(tabular_figures())
                    .text_color(p.muted_foreground)
                    .child(time_label(event, day)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(title_line(&event.title)),
            )
            .when(join.is_some(), |d| {
                d.child(
                    div()
                        .debug_selector(|| format!("join-{i}"))
                        .flex_none()
                        .child(icon("icons/media.svg", p.muted_foreground)),
                )
            })
            .when_some(link, |d, link| {
                d.cursor_pointer()
                    .hover(|s| s.bg(p.foreground.opacity(0.12)))
                    .on_click(move |_, _, cx| cx.open_url(&link))
            })
            .into_any_element()
    }

    fn color(&self, event: &CalEvent) -> Option<Hsla> {
        let calendars = &self.agenda.as_ref()?.calendars;
        let calendar = calendars
            .iter()
            .find(|c| (&c.account, &c.id) == (&event.account, &event.calendar))?;
        let [r, g, b, a] = parse_hex(&calendar.color)?;
        Some(Rgba { r, g, b, a }.into())
    }

    /// What goes under the month: the events of the selected day, or why there are none.
    fn details(&self, t: &Theme) -> Option<AnyElement> {
        if let Some(note) = self.note() {
            return Some(
                div()
                    .debug_selector(|| "note".into())
                    .text_xs()
                    .text_color(t.palette.muted_foreground)
                    .child(note)
                    .into_any_element(),
            );
        }
        let day = self.selected?;
        let date = self.date(day)?;
        let events = self.day_events(day).into_iter().enumerate();
        Some(
            div()
                // Another day starts at the top again.
                .id(("day-events", day))
                .debug_selector(|| "day-events".into())
                .flex()
                .flex_col()
                .size_full()
                .overflow_y_scroll()
                .children(events.map(|(i, event)| self.event_row(i, event, date, t)))
                .into_any_element(),
        )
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
        let details = self.details(&t);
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
        let marks = self.agenda.as_ref().map(|agenda| {
            let days = days_with_events(&agenda.events, self.year, self.month);
            (days, self.selected)
        });
        let weeks = month_grid(self.year, self.month).into_iter().map(|week| {
            div().flex().text_sm().children(week.into_iter().map(|day| {
                let c = cell().rounded(px(t.shape.inner_radius()));
                let c = match day {
                    Some(d) if is_today(d) => c
                        .bg(p.primary)
                        .text_color(p.primary_foreground)
                        .child(d.to_string()),
                    Some(d) => c.child(d.to_string()),
                    None => c,
                };
                let (Some(d), Some((marked, selected))) = (day, &marks) else {
                    return c.into_any_element();
                };
                let dot = if is_today(d) {
                    p.primary_foreground
                } else {
                    p.primary
                };
                c.id(("day", d))
                    .debug_selector(|| format!("day-{d}"))
                    .relative()
                    .cursor_pointer()
                    .when(!is_today(d), |c| {
                        c.hover(|s| s.bg(p.foreground.opacity(0.12)))
                    })
                    .when(*selected == Some(d), |c| {
                        c.border_1().border_color(p.foreground)
                    })
                    .when(marked.contains(&d), |c| {
                        c.child(
                            div()
                                .debug_selector(|| format!("mark-{d}"))
                                .absolute()
                                .bottom(px(2.))
                                .left_0()
                                .right_0()
                                .flex()
                                .justify_center()
                                .child(div().size(px(4.)).rounded_full().bg(dot)),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.select(d, cx)))
                    .into_any_element()
            }))
        });

        div()
            .flex()
            .flex_col()
            .gap(px(t.shape.gap / 2.))
            .child(header)
            .child(weekdays)
            .children(weeks)
            .when(self.has_account, |d| {
                d.child(
                    div()
                        .debug_selector(|| "details".into())
                        .flex_none()
                        .h(px(DETAILS_HEIGHT))
                        .children(details),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use chrono::{FixedOffset, TimeDelta};
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use marka_settings::Mode;
    use marka_system::{CalAccount, CalInfo, CalState};
    use marka_ui::settings_store;
    use marka_ui::theme::builtin;
    use smol::channel::{Sender, bounded as channel};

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
    fn every_month_has_as_many_rows() {
        let g = month_grid(2027, 2);
        assert_eq!(g[0][0], Some(1));
        assert_eq!(g.iter().flatten().flatten().count(), 28);
        // Starts on a Sunday and needs all six.
        let g = month_grid(2026, 11);
        assert_eq!(g[5][0], Some(30));
    }

    #[test]
    fn shift_wraps() {
        assert_eq!(shift_month(2026, 12, 1), (2027, 1));
        assert_eq!(shift_month(2026, 1, -1), (2025, 12));
    }

    fn ms(y: i32, m: u32, d: u32, h: u32) -> i64 {
        let local = Local.with_ymd_and_hms(y, m, d, h, 0, 0);
        local.earliest().unwrap().timestamp_millis()
    }

    fn timed(title: &str, start: i64, end: i64) -> CalEvent {
        CalEvent {
            account: "ana".into(),
            calendar: "work".into(),
            id: title.into(),
            start,
            end,
            all_day: false,
            title: title.into(),
            location: String::new(),
            join_url: None,
            page_url: None,
        }
    }

    fn whole_day(title: &str, start: i64, end: i64) -> CalEvent {
        CalEvent {
            all_day: true,
            ..timed(title, start, end)
        }
    }

    fn agenda(events: Vec<CalEvent>) -> CalAgenda {
        CalAgenda {
            accounts: vec![CalAccount {
                id: "ana".into(),
                provider: "google".into(),
                state: CalState::Ok,
                message: String::new(),
            }],
            calendars: vec![CalInfo {
                account: "ana".into(),
                id: "work".into(),
                name: "Work".into(),
                color: "#123456".into(),
                shown: true,
            }],
            events,
            loaded: Some((ms(2000, 1, 1, 0), ms(2100, 1, 1, 0))),
        }
    }

    type Asked = Rc<RefCell<VecDeque<(i64, i64, Sender<Answer>)>>>;

    fn mount(cx: &mut TestAppContext) -> (Entity<Calendar>, Asked, VisualTestContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            settings_store::init(
                cx,
                dir.path().join("settings.toml"),
                dir.path().join("dock.json"),
            );
            marka_ui::theme::apply(cx, builtin(), Mode::Dark);
        });
        let asked = Asked::default();
        let log = asked.clone();
        let (view, vcx) = cx.add_window_view(|_, cx| {
            let mut c = Calendar::with_reader(Box::new(move |from, to| {
                let (tx, rx) = channel(1);
                log.borrow_mut().push_back((from, to, tx));
                Box::pin(async move { rx.recv().await.unwrap_or(Ok(None)) })
            }));
            c.refresh(cx);
            c
        });
        (view, asked, vcx)
    }

    fn settle(vcx: &mut VisualTestContext) {
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx));
    }

    /// Answers the oldest question.
    fn answer(asked: &Asked, vcx: &mut VisualTestContext, answer: Answer) {
        let (.., tx) = asked.borrow_mut().pop_front().expect("nothing was asked");
        let _ = tx.try_send(answer);
        settle(vcx);
    }

    /// Shows November 2026 with `events`.
    fn november(
        cx: &mut TestAppContext,
        events: Vec<CalEvent>,
    ) -> (Entity<Calendar>, Asked, VisualTestContext) {
        let (view, asked, mut owned) = mount(cx);
        let vcx = &mut owned;
        view.update(vcx, |c, cx| {
            let months = (2026 - c.year) * 12 + 11 - c.month as i32;
            c.shift(months, cx);
        });
        let stale = asked.borrow().len() - 1;
        asked.borrow_mut().drain(..stale);
        answer(&asked, vcx, Ok(Some(agenda(events))));
        (view, asked, owned)
    }

    fn click(vcx: &mut VisualTestContext, selector: &'static str) {
        let at = vcx.debug_bounds(selector).expect(selector).center();
        vcx.simulate_click(at, Modifiers::default());
        settle(vcx);
    }

    fn listed(view: &Entity<Calendar>, vcx: &mut VisualTestContext) -> Vec<String> {
        view.read_with(vcx, |c, _| {
            let day = c.selected.map(|d| c.day_events(d)).unwrap_or_default();
            day.iter().map(|e| e.title.clone()).collect()
        })
    }

    #[test]
    fn days_touched_by_events() {
        let days = |e: CalEvent| Vec::from_iter(days_with_events(&[e], 2026, 11));
        let over_midnight = timed("a", ms(2026, 11, 5, 23), ms(2026, 11, 6, 1));
        assert_eq!(days(over_midnight), [5, 6]);
        let three = whole_day("a", ms(2026, 11, 10, 0), ms(2026, 11, 13, 0));
        assert_eq!(days(three), [10, 11, 12]);
        let to_midnight = timed("a", ms(2026, 11, 5, 22), ms(2026, 11, 6, 0));
        assert_eq!(days(to_midnight), [5]);
        let moment = timed("a", ms(2026, 11, 7, 0), ms(2026, 11, 7, 0));
        assert_eq!(days(moment), [7]);
        let from_before = timed("a", ms(2026, 10, 30, 9), ms(2026, 11, 2, 9));
        assert_eq!(days(from_before), [1, 2]);
        let past_the_end = timed("a", ms(2026, 11, 30, 9), ms(2026, 12, 3, 9));
        assert_eq!(days(past_the_end), [30]);
        assert_eq!(
            days(timed("a", ms(2025, 11, 5, 9), ms(2025, 11, 5, 10))),
            [0; 0]
        );
        assert_eq!(days(timed("a", i64::MAX - 1, i64::MAX)), [0; 0]);
    }

    #[test]
    fn days_follow_the_zone() {
        let start = DateTime::parse_from_rfc3339("2026-11-05T23:30:00Z").unwrap();
        let end = start + TimeDelta::hours(1);
        let days = |hours: i32| {
            let tz = FixedOffset::east_opt(hours * 3600).unwrap();
            let (first, last) =
                days_of(start.timestamp_millis(), end.timestamp_millis(), &tz).unwrap();
            (first.day(), last.day())
        };
        assert_eq!(days(0), (5, 6));
        assert_eq!(days(-3), (5, 5));
        assert_eq!(days(9), (6, 6));
    }

    #[test]
    fn times_on_each_day_of_an_event() {
        let on = |e: &CalEvent, d| time_label(e, NaiveDate::from_ymd_opt(2026, 11, d).unwrap());
        let long = timed("a", ms(2026, 11, 5, 23), ms(2026, 11, 7, 1));
        assert_eq!(on(&long, 5), "23:00");
        assert_eq!(on(&long, 6), "All day");
        assert_eq!(on(&long, 7), "– 01:00");
        let whole = whole_day("a", ms(2026, 11, 5, 0), ms(2026, 11, 6, 0));
        assert_eq!(on(&whole, 5), "All day");
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(on(&whole, 5), "Todo el día");
        });
    }

    #[test]
    fn titles_stay_on_one_line() {
        assert_eq!(title_line(" Plan\nB\t<b>x</b>\u{7} "), "Plan B <b>x</b>");
        assert_eq!(title_line(" \n"), "(No title)");
    }

    #[gpui::test]
    fn asks_for_the_whole_month(cx: &mut TestAppContext) {
        let (view, asked, mut vcx) = mount(cx);
        let vcx = &mut vcx;
        let (y, m) = view.read_with(vcx, |c, _| (c.year, c.month));
        let (next_y, next_m) = shift_month(y, m, 1);
        let (from, to, _) = asked.borrow()[0].clone();
        assert!(from <= ms(y, m, 1, 0) && to >= ms(next_y, next_m, 1, 0));
    }

    #[gpui::test]
    fn clicking_a_day_lists_it(cx: &mut TestAppContext) {
        let (view, _asked, mut vcx) = november(
            cx,
            vec![
                timed("late", ms(2026, 11, 5, 15), ms(2026, 11, 5, 16)),
                timed("early", ms(2026, 11, 5, 9), ms(2026, 11, 5, 10)),
                whole_day("trip", ms(2026, 11, 5, 0), ms(2026, 11, 7, 0)),
                timed("other", ms(2026, 11, 8, 9), ms(2026, 11, 8, 10)),
            ],
        );
        let vcx = &mut vcx;
        assert!(vcx.debug_bounds("day-events").is_none());
        for (mark, shown) in [("mark-6", true), ("mark-7", false), ("mark-8", true)] {
            assert_eq!(vcx.debug_bounds(mark).is_some(), shown, "{mark}");
        }
        click(vcx, "day-5");
        assert_eq!(listed(&view, vcx), ["trip", "early", "late"]);
        assert!(vcx.debug_bounds("event-2").is_some());
        assert!(vcx.debug_bounds("event-3").is_none());
        click(vcx, "day-6");
        assert_eq!(listed(&view, vcx), ["trip"]);
        click(vcx, "day-6");
        assert!(vcx.debug_bounds("day-events").is_none());

        click(vcx, "day-5");
        view.update(vcx, |c, cx| c.shift(1, cx));
        settle(vcx);
        assert_eq!(view.read_with(vcx, |c, _| c.selected), None);
        assert!(vcx.debug_bounds("day-events").is_none());
    }

    #[gpui::test]
    fn the_height_never_changes(cx: &mut TestAppContext) {
        let event = timed("a", ms(2026, 11, 5, 9), ms(2026, 11, 5, 10));
        let (view, asked, mut vcx) = november(cx, vec![event]);
        let vcx = &mut vcx;
        // The details come last, so where they end is where the calendar ends.
        let end = |vcx: &mut VisualTestContext| vcx.debug_bounds("details").unwrap().bottom();
        let expected = end(vcx);
        click(vcx, "day-5");
        assert_eq!(end(vcx), expected, "a day with events");
        for _ in 0..4 {
            view.update(vcx, |c, cx| c.shift(1, cx));
            settle(vcx);
            assert_eq!(end(vcx), expected, "while reading");
            answer(&asked, vcx, Ok(Some(agenda(Vec::new()))));
            assert_eq!(end(vcx), expected);
        }
    }

    #[gpui::test]
    fn a_long_list_scrolls(cx: &mut TestAppContext) {
        let many =
            (0..40).map(|i| timed(&format!("{i:02}"), ms(2026, 11, 5, 9), ms(2026, 11, 5, 10)));
        let (_view, _asked, mut vcx) = november(cx, many.collect());
        let vcx = &mut vcx;
        click(vcx, "day-5");
        let list = vcx.debug_bounds("day-events").unwrap();
        assert_eq!(f32::from(list.size.height), DETAILS_HEIGHT);
    }

    #[gpui::test]
    fn event_opens_its_link(cx: &mut TestAppContext) {
        const JOIN: &str = "https://meet.example.com/1";
        const PAGE: &str = "https://calendar.example.com/1";
        let event = |hour, join: Option<&str>, page: Option<&str>| CalEvent {
            join_url: join.map(Into::into),
            page_url: page.map(Into::into),
            ..timed("a", ms(2026, 11, 5, hour), ms(2026, 11, 5, hour + 1))
        };
        let (_view, _asked, mut vcx) = november(
            cx,
            vec![
                event(1, None, None),
                event(
                    2,
                    Some("http://meet.example.com"),
                    Some("file:///etc/passwd"),
                ),
                event(3, Some("javascript:alert(1)"), None),
                event(4, Some(JOIN), Some(PAGE)),
                CalEvent {
                    page_url: Some(PAGE.into()),
                    ..timed("b", ms(2026, 11, 6, 1), ms(2026, 11, 6, 2))
                },
            ],
        );
        let vcx = &mut vcx;
        click(vcx, "day-5");
        for row in ["event-0", "event-1", "event-2"] {
            click(vcx, row);
            assert_eq!(vcx.platform().opened_url(), None, "{row}");
        }
        click(vcx, "event-3");
        assert_eq!(vcx.platform().opened_url().as_deref(), Some(JOIN));
        for row in 0..4 {
            let mark: &'static str = ["join-0", "join-1", "join-2", "join-3"][row];
            assert_eq!(vcx.debug_bounds(mark).is_some(), row == 3, "{mark}");
        }
        click(vcx, "day-6");
        assert!(vcx.debug_bounds("join-0").is_none());
        click(vcx, "event-0");
        assert_eq!(vcx.platform().opened_url().as_deref(), Some(PAGE));
    }

    #[test]
    fn only_https_links_are_usable() {
        for ok in ["https://x.y/p?a=1", "HTTPS://x.y"] {
            assert_eq!(usable(&Some(ok.into())), Some(ok));
        }
        for bad in [
            "http://x.y",
            "https:x.y",
            " https://x.y",
            "https://x.y\n--flag",
            "https://x.y a",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ñññññññ",
            "",
        ] {
            assert_eq!(usable(&Some(bad.into())), None, "{bad}");
        }
    }

    #[gpui::test]
    fn panel_without_daemon(cx: &mut TestAppContext) {
        let no_account = CalAgenda {
            accounts: Vec::new(),
            calendars: Vec::new(),
            events: Vec::new(),
            loaded: None,
        };
        let (view, asked, mut vcx) = mount(cx);
        let vcx = &mut vcx;
        for reply in [Ok(None), Ok(Some(no_account)), Err("no reply".into())] {
            answer(&asked, vcx, reply);
            view.read_with(vcx, |c, _| {
                assert!(c.agenda.is_none() && c.note().is_none() && c.selected.is_none());
            });
            assert!(vcx.debug_bounds("day-1").is_none());
            view.update(vcx, |c, cx| c.refresh(cx));
        }
        let month = view.read_with(vcx, |c, _| (c.year, c.month));
        view.update(vcx, |c, cx| c.shift(-1, cx));
        assert_eq!(
            view.read_with(vcx, |c, _| (c.year, c.month)),
            shift_month(month.0, month.1, -1)
        );
    }

    #[gpui::test]
    fn a_stopped_daemon_takes_the_marks_away_but_a_failed_read_keeps_them(cx: &mut TestAppContext) {
        let event = timed("a", ms(2026, 11, 5, 9), ms(2026, 11, 5, 10));
        let (view, asked, mut vcx) = november(cx, vec![event]);
        let vcx = &mut vcx;
        click(vcx, "day-5");
        view.update(vcx, |c, cx| c.refresh(cx));
        answer(&asked, vcx, Err("no reply".into()));
        assert_eq!(listed(&view, vcx), ["a"]);
        view.update(vcx, |c, cx| c.refresh(cx));
        answer(&asked, vcx, Ok(None));
        assert_eq!(view.read_with(vcx, |c, _| c.selected), None);
        assert!(vcx.debug_bounds("day-5").is_none());
    }

    #[gpui::test]
    fn late_answer_is_dropped(cx: &mut TestAppContext) {
        let (view, asked, mut vcx) = mount(cx);
        let vcx = &mut vcx;
        view.update(vcx, |c, cx| c.shift(1, cx));
        settle(vcx);
        assert_eq!(asked.borrow().len(), 2);
        answer(&asked, vcx, Ok(Some(agenda(Vec::new()))));
        assert!(view.read_with(vcx, |c, _| c.agenda.is_none()));
        answer(&asked, vcx, Ok(Some(agenda(Vec::new()))));
        assert!(view.read_with(vcx, |c, _| c.agenda.is_some()));
    }

    fn event_today() -> CalEvent {
        let now = Local::now().timestamp_millis();
        timed("now", now, now + 1)
    }

    #[gpui::test]
    fn today_is_selected_when_it_has_events(cx: &mut TestAppContext) {
        let (view, asked, mut vcx) = mount(cx);
        let vcx = &mut vcx;
        answer(&asked, vcx, Ok(Some(agenda(vec![event_today()]))));
        assert_eq!(listed(&view, vcx), ["now"]);

        view.update(vcx, |c, cx| {
            c.select(Local::now().day(), cx);
            c.refresh(cx);
        });
        answer(&asked, vcx, Ok(Some(agenda(vec![event_today()]))));
        assert_eq!(view.read_with(vcx, |c, _| c.selected), None);
    }

    #[gpui::test]
    fn today_is_not_selected_without_events(cx: &mut TestAppContext) {
        let (view, asked, mut vcx) = mount(cx);
        let vcx = &mut vcx;
        answer(&asked, vcx, Ok(Some(agenda(Vec::new()))));
        assert_eq!(view.read_with(vcx, |c, _| c.selected), None);
        assert!(vcx.debug_bounds("note").is_none());
    }

    #[gpui::test]
    fn notes_explain_missing_events(cx: &mut TestAppContext) {
        let (view, asked, mut vcx) = november(cx, Vec::new());
        let vcx = &mut vcx;
        let note = |vcx: &mut VisualTestContext| view.read_with(vcx, |c, _| c.note());
        let reply = |vcx: &mut VisualTestContext, agenda| {
            view.update(vcx, |c, cx| c.refresh(cx));
            answer(&asked, vcx, Ok(Some(agenda)));
        };
        let kept = Some(SharedString::from(tr(Msg::CalendarNotKept)));
        assert_eq!(note(vcx), None);
        click(vcx, "day-5");
        assert_eq!(note(vcx).unwrap(), "No events");
        assert!(vcx.debug_bounds("note").is_some());

        let from = |d| CalAgenda {
            loaded: Some((ms(2026, 11, d, 0), ms(2027, 6, 1, 0))),
            ..agenda(Vec::new())
        };
        reply(vcx, from(6));
        assert_eq!(note(vcx), kept);
        reply(vcx, from(5));
        assert_eq!(note(vcx).unwrap(), "No events");
        click(vcx, "day-5");
        reply(vcx, from(30));
        assert_eq!(note(vcx), None);
        reply(
            vcx,
            CalAgenda {
                loaded: Some((ms(2026, 12, 1, 0), ms(2027, 6, 1, 0))),
                ..agenda(Vec::new())
            },
        );
        assert_eq!(note(vcx), kept);

        let mut unsynced = CalAgenda {
            loaded: None,
            ..agenda(Vec::new())
        };
        reply(vcx, unsynced.clone());
        assert_eq!(note(vcx).unwrap(), "Loading events...");
        unsynced.accounts[0].message = "No keyring is available".into();
        reply(vcx, unsynced);
        assert_eq!(note(vcx).unwrap(), "No keyring is available");
    }
}
