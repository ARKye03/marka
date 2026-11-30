use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, Render, Subscription, Window, div,
    prelude::*, px,
};
use marka_settings::{IdleStep, Settings};
use marka_ui::input::{Changed, TextInput};
use marka_ui::settings_store::{self, SettingsStore};
use marka_ui::theme::ActiveTheme;
use marka_ui::widgets::checkbox_row;

use super::label;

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
        match self {
            Step4::Dim => "Dim screen",
            Step4::ScreenOff => "Turn screens off",
            Step4::Lock => "Lock",
            Step4::Suspend => "Suspend",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Step4::Dim => "idle-dim",
            Step4::ScreenOff => "idle-screen-off",
            Step4::Lock => "idle-lock",
            Step4::Suspend => "idle-suspend",
        }
    }

    fn step(self, s: &Settings) -> IdleStep {
        match self {
            Step4::Dim => s.idle.dim,
            Step4::ScreenOff => s.idle.screen_off,
            Step4::Lock => s.idle.lock,
            Step4::Suspend => s.idle.suspend,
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

/// Invalid text keeps the old value.
pub(crate) fn set_after(s: &mut Settings, step: Step4, text: &str) {
    if let Ok(n) = text.trim().parse::<u16>() {
        step.step_mut(s).after = n.clamp(1, 1440);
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
    _subs: Vec<Subscription>,
}

impl IdlePage {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let inputs = Step4::ALL.map(|step| {
            let after = step.step(settings_store::settings(cx)).after;
            cx.new(|cx| {
                let mut i = TextInput::new("minutes", cx);
                i.set_content(after.to_string(), cx);
                i
            })
        });
        let mut subs: Vec<Subscription> = Step4::ALL
            .iter()
            .zip(&inputs)
            .map(|(&step, input)| {
                cx.subscribe(input, move |_, input, _: &Changed, cx| {
                    let text = input.read(cx).content().to_string();
                    settings_store::update(cx, |s| set_after(s, step, &text));
                })
            })
            .collect();
        subs.push(cx.observe_global::<SettingsStore>(|_, cx| cx.notify()));
        Self {
            inputs,
            _subs: subs,
        }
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
            .child(label(&t, "Minutes of inactivity before each step"));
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
                        step.step(settings_store::settings(cx)).enabled,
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
                    .child(div().w(px(28.)).child(label(&t, "min"))),
            );
        }
        page.child(checkbox_row(
            &t,
            "idle-lock-before-sleep",
            "Lock before sleep",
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

    #[gpui::test]
    fn typing_minutes_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| init(cx, dir.path()));
        let page = cx.update(|cx| cx.new(IdlePage::new));
        let input = page.read_with(cx, |p, _| p.inputs[3].clone());
        input.update(cx, |i, cx| {
            i.set_content("42", cx);
            cx.emit(Changed);
        });
        assert_eq!(
            Settings::load(&dir.path().join("settings.toml"))
                .idle
                .suspend
                .after,
            42
        );
    }

    #[test]
    fn idle_section_follows_lock() {
        assert_eq!(Section::Idle.group(), Group::System);
    }
}
