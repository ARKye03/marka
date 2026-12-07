use std::time::Duration;

use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, Render, Subscription, Task, Window, div,
    prelude::*, px,
};
use marka_i18n::{Msg, tr};
use marka_settings::{IdleSettings, IdleStep, Settings};
use marka_ui::input::{Changed, TextInput};
use marka_ui::settings_store::{self, SettingsStore};
use marka_ui::theme::ActiveTheme;
use marka_ui::widgets::checkbox_row;

use super::label;

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step4 {
    Dim,
    ScreenOff,
    Lock,
    Suspend,
}

impl Step4 {
    const ALL: [Step4; 4] = [Step4::Dim, Step4::ScreenOff, Step4::Lock, Step4::Suspend];

    fn title(self) -> &'static str {
        tr(match self {
            Step4::Dim => Msg::PrefsIdleDimScreen,
            Step4::ScreenOff => Msg::PrefsIdleScreensOff,
            Step4::Lock => Msg::SessionLock,
            Step4::Suspend => Msg::SessionSuspend,
        })
    }

    fn id(self) -> &'static str {
        match self {
            Step4::Dim => "idle-dim",
            Step4::ScreenOff => "idle-screen-off",
            Step4::Lock => "idle-lock",
            Step4::Suspend => "idle-suspend",
        }
    }

    fn step(self, s: &IdleSettings) -> IdleStep {
        match self {
            Step4::Dim => s.dim,
            Step4::ScreenOff => s.screen_off,
            Step4::Lock => s.lock,
            Step4::Suspend => s.suspend,
        }
    }

    fn step_mut(self, s: &mut Settings) -> &mut IdleStep {
        match self {
            Step4::Dim => &mut s.idle.dim,
            Step4::ScreenOff => &mut s.idle.screen_off,
            Step4::Lock => &mut s.idle.lock,
            Step4::Suspend => &mut s.idle.suspend,
        }
    }
}

fn parse_after(text: &str) -> Option<u16> {
    let n = text.trim().parse::<i64>().ok()?;
    Some(n.clamp(1, 1440) as u16)
}

/// Invalid text keeps the old value.
pub(crate) fn set_after(s: &mut Settings, step: Step4, text: &str) {
    if let Some(n) = parse_after(text) {
        step.step_mut(s).after = n;
    }
}

pub(crate) fn toggle(cx: &mut App, step: Step4) {
    settings_store::update(cx, |s| {
        let st = step.step_mut(s);
        st.enabled = !st.enabled;
    });
}

pub(crate) fn toggle_lock_before_sleep(cx: &mut App) {
    settings_store::update(cx, |s| s.idle.lock_before_sleep = !s.idle.lock_before_sleep);
}

pub(crate) struct IdlePage {
    inputs: [Entity<TextInput>; 4],
    save: Option<Task<()>>,
    dirty: bool,
    _subs: Vec<Subscription>,
}

impl IdlePage {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let inputs = Step4::ALL.map(|step| {
            let after = step.step(&settings_store::settings(cx).idle).after;
            cx.new(|cx| {
                let mut i = TextInput::new(tr(Msg::PrefsIdleMinutes), cx);
                i.set_content(after.to_string(), cx);
                i
            })
        });
        let mut subs: Vec<Subscription> = Step4::ALL
            .iter()
            .zip(&inputs)
            .map(|(&step, input)| {
                cx.subscribe(input, move |this, input, _: &Changed, cx| {
                    let text = input.read(cx).content().to_string();
                    this.on_minutes(step, &text, cx);
                })
            })
            .collect();
        subs.push(cx.observe_global::<SettingsStore>(|this, cx| {
            for input in &this.inputs {
                input.update(cx, |i, cx| i.set_placeholder(tr(Msg::PrefsIdleMinutes), cx));
            }
            cx.notify();
        }));
        subs.push(cx.on_release(|this, cx| {
            if this.dirty {
                settings_store::save(cx);
            }
        }));
        Self {
            inputs,
            save: None,
            dirty: false,
            _subs: subs,
        }
    }

    fn on_minutes(&mut self, step: Step4, text: &str, cx: &mut Context<Self>) {
        let parsed = parse_after(text);
        if let Some(n) = parsed
            && n != step.step(&settings_store::settings(cx).idle).after
        {
            settings_store::preview(cx, |s| set_after(s, step, text));
            self.dirty = true;
        }
        let needs_resync = parsed.is_some_and(|n| n.to_string() != text.trim());
        if self.dirty || needs_resync || self.save.is_some() {
            self.schedule_save(cx);
        }
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            this.update(cx, |this, cx| {
                this.save = None;
                if std::mem::take(&mut this.dirty) {
                    settings_store::save(cx);
                }
                // Only valid text is re-set; empty or invalid text is mid-edit and left alone.
                for input in &this.inputs {
                    input.update(cx, |i, cx| {
                        if let Some(n) = parse_after(i.content())
                            && i.content() != n.to_string()
                        {
                            i.set_content(n.to_string(), cx);
                        }
                    });
                }
            })
            .ok();
        }));
    }
}

impl Render for IdlePage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let s = t.shape;
        let idle = settings_store::settings(cx).idle.clone();
        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(s.gap))
            .child(label(&t, tr(Msg::PrefsIdleIntro)));
        for (step, input) in Step4::ALL.into_iter().zip(&self.inputs) {
            page = page.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(s.gap))
                    .child(div().flex_1().child(checkbox_row(
                        &t,
                        step.id(),
                        step.title(),
                        step.step(&idle).enabled,
                        move |cx| toggle(cx, step),
                    )))
                    .child(
                        div()
                            .w(px(80.))
                            .p(px(s.padding))
                            .rounded(px(s.inner_radius()))
                            .border(px(s.border_width))
                            .border_color(t.palette.border)
                            .bg(t.palette.surface)
                            .text_sm()
                            .child(input.clone()),
                    )
                    .child(div().w(px(28.)).child(label(&t, tr(Msg::PrefsIdleMin)))),
            );
        }
        page.child(checkbox_row(
            &t,
            "idle-lock-before-sleep",
            tr(Msg::PrefsIdleLockBeforeSleep),
            idle.lock_before_sleep,
            toggle_lock_before_sleep,
        ))
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::nav::{Group, Section};
    use crate::pages::test_util::init;

    #[test]
    fn after_parses_and_clamps() {
        let mut s = Settings::default();
        set_after(&mut s, Step4::Lock, "0");
        assert_eq!(s.idle.lock.after, 1);
        set_after(&mut s, Step4::Lock, "9999");
        assert_eq!(s.idle.lock.after, 1440);
        set_after(&mut s, Step4::Lock, "abc");
        assert_eq!(s.idle.lock.after, 1440);
        set_after(&mut s, Step4::Dim, " 7 ");
        assert_eq!(s.idle.dim.after, 7);
        set_after(&mut s, Step4::Dim, "");
        assert_eq!(s.idle.dim.after, 7);
    }

    #[gpui::test]
    fn toggle_suspend_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            toggle(cx, Step4::Suspend);
        });
        assert!(
            Settings::load(&dir.path().join("settings.toml"))
                .idle
                .suspend
                .enabled
        );
    }

    fn saved_after(dir: &tempfile::TempDir) -> u16 {
        Settings::load(&dir.path().join("settings.toml"))
            .idle
            .suspend
            .after
    }

    fn type_minutes(
        cx: &mut TestAppContext,
        page: &Entity<IdlePage>,
        text: &str,
    ) -> Entity<TextInput> {
        let input = page.read_with(cx, |p, _| p.inputs[3].clone());
        input.update(cx, |i, cx| {
            i.set_content(text, cx);
            cx.emit(Changed);
        });
        input
    }

    #[gpui::test]
    fn invalid_or_unchanged_text_does_not_write(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| init(cx, dir.path()));
        let page = cx.update(|cx| cx.new(IdlePage::new));
        type_minutes(cx, &page, "abc");
        type_minutes(cx, &page, "60");
        cx.executor().advance_clock(SAVE_DEBOUNCE);
        cx.run_until_parked();
        assert!(!dir.path().join("settings.toml").exists());
    }

    #[gpui::test]
    fn typing_minutes_saves_after_debounce(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| init(cx, dir.path()));
        let page = cx.update(|cx| cx.new(IdlePage::new));
        type_minutes(cx, &page, "4");
        cx.executor().advance_clock(SAVE_DEBOUNCE / 2);
        type_minutes(cx, &page, "45");
        cx.executor().advance_clock(SAVE_DEBOUNCE / 2);
        cx.run_until_parked();
        assert!(!dir.path().join("settings.toml").exists());
        cx.executor().advance_clock(SAVE_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(saved_after(&dir), 45);
    }

    #[gpui::test]
    fn clamped_value_is_reshown(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| init(cx, dir.path()));
        let page = cx.update(|cx| cx.new(IdlePage::new));
        let input = type_minutes(cx, &page, "9999");
        cx.executor().advance_clock(SAVE_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(saved_after(&dir), 1440);
        input.read_with(cx, |i, _| assert_eq!(i.content(), "1440"));
    }

    #[gpui::test]
    fn clamp_to_one_reshown_even_when_stored_is_one(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| init(cx, dir.path()));
        let page = cx.update(|cx| cx.new(IdlePage::new));
        type_minutes(cx, &page, "1");
        cx.executor().advance_clock(SAVE_DEBOUNCE);
        cx.run_until_parked();
        let input = type_minutes(cx, &page, "0");
        cx.executor().advance_clock(SAVE_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(saved_after(&dir), 1);
        input.read_with(cx, |i, _| assert_eq!(i.content(), "1"));
    }

    #[gpui::test]
    fn over_u16_shows_1440_even_when_stored_is_1440(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| init(cx, dir.path()));
        let page = cx.update(|cx| cx.new(IdlePage::new));
        type_minutes(cx, &page, "1440");
        cx.executor().advance_clock(SAVE_DEBOUNCE);
        cx.run_until_parked();
        let input = type_minutes(cx, &page, "70000");
        cx.executor().advance_clock(SAVE_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(saved_after(&dir), 1440);
        input.read_with(cx, |i, _| assert_eq!(i.content(), "1440"));
    }

    #[gpui::test]
    fn invalid_text_after_pending_edit_restarts_debounce_and_is_kept(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| init(cx, dir.path()));
        let page = cx.update(|cx| cx.new(IdlePage::new));
        type_minutes(cx, &page, "3");
        cx.executor().advance_clock(SAVE_DEBOUNCE * 4 / 5);
        let input = type_minutes(cx, &page, "");
        cx.executor().advance_clock(SAVE_DEBOUNCE * 4 / 5);
        cx.run_until_parked();
        assert!(!dir.path().join("settings.toml").exists());
        cx.executor().advance_clock(SAVE_DEBOUNCE / 5);
        cx.run_until_parked();
        assert_eq!(saved_after(&dir), 3);
        input.read_with(cx, |i, _| assert_eq!(i.content(), ""));
    }

    #[gpui::test]
    fn resync_leaves_other_fields_mid_edit_alone(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| init(cx, dir.path()));
        let page = cx.update(|cx| cx.new(IdlePage::new));
        let other = page.read_with(cx, |p, _| p.inputs[0].clone());
        other.update(cx, |i, cx| i.set_content("", cx));
        type_minutes(cx, &page, "45");
        cx.executor().advance_clock(SAVE_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(saved_after(&dir), 45);
        other.read_with(cx, |i, _| assert_eq!(i.content(), ""));
    }

    #[gpui::test]
    fn pending_edit_is_flushed_on_release(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| init(cx, dir.path()));
        let page = cx.update(|cx| cx.new(IdlePage::new));
        type_minutes(cx, &page, "42");
        assert!(!dir.path().join("settings.toml").exists());
        cx.update(|_| drop(page));
        assert_eq!(saved_after(&dir), 42);
    }

    #[test]
    fn step_titles_follow_language() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(Step4::Dim.title(), "Atenuar pantalla");
            assert_eq!(Step4::Suspend.title(), "Suspender");
        });
        assert_eq!(Step4::Suspend.title(), "Suspend");
    }

    #[test]
    fn idle_section_follows_lock() {
        assert_eq!(Section::Idle.group(), Group::System);
    }
}
