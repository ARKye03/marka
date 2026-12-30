use std::time::Duration;

use chrono::{DateTime, Datelike, Local, Timelike};
use gpui::{Context, IntoElement, Render, Task, Window, prelude::*, px};
use marka_ui::{
    rolling::rolling,
    theme::ActiveTheme,
    widgets::{pill, tabular_figures},
};

pub fn format_clock(t: &DateTime<Local>) -> String {
    format!(
        "{} {} {:02}",
        t.format("%H:%M"),
        marka_i18n::month_short(t.month()),
        t.day()
    )
}

/// Exactly on a minute boundary this returns 60s, never 0.
pub fn until_next_minute(t: &DateTime<Local>) -> Duration {
    let elapsed = Duration::new(
        u64::from(t.second().min(59)),
        t.nanosecond().min(999_999_999),
    );
    Duration::from_secs(60) - elapsed
}

pub struct Clock {
    _tick: Task<()>,
}

impl Clock {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let tick = cx.spawn(async move |this, cx| {
            loop {
                let wait = until_next_minute(&Local::now());
                cx.background_executor().timer(wait).await;
                let updated = this.update(cx, |_, cx| cx.notify());
                if updated.is_err() {
                    break;
                }
            }
        });
        Self { _tick: tick }
    }
}

impl Render for Clock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        pill(t)
            .id("clock")
            .cursor_pointer()
            .on_click(|_, _, cx| cx.defer(marka_notifications::toggle))
            .h(px(t.shape.control_height()))
            .px_2()
            .font_features(tabular_figures())
            .text_color(t.palette.foreground)
            .child(rolling(
                "time",
                &format_clock(&Local::now()),
                window.line_height(),
            ))
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn at(h: u32, m: u32, s: u32, ms: i64) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 11, 23, h, m, s).unwrap() + chrono::Duration::milliseconds(ms)
    }

    #[test]
    fn formats_time_and_date() {
        assert_eq!(format_clock(&at(12, 34, 56, 500)), "12:34 Nov 23");
    }

    #[test]
    fn formats_spanish_month() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(format_clock(&at(12, 34, 56, 500)), "12:34 nov 23");
        });
    }

    #[test]
    fn sleeps_until_next_minute() {
        assert_eq!(
            until_next_minute(&at(12, 34, 56, 500)),
            Duration::from_millis(3500)
        );
    }

    #[test]
    fn exact_boundary_waits_full_minute() {
        assert_eq!(
            until_next_minute(&at(12, 34, 0, 0)),
            Duration::from_secs(60)
        );
    }
}
