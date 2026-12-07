use std::process::{Command, Stdio};

use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, Render, Subscription, Window, div,
    prelude::*, px,
};
use marka_i18n::{Msg, tr};
use marka_settings::{LockSettings, Settings};
use marka_ui::input::{Changed, TextInput};
use marka_ui::settings_store::{self, SettingsStore};
use marka_ui::slider::{Slider, SliderEvent};
use marka_ui::theme::ActiveTheme;
use marka_ui::widgets::checkbox_row;

use super::{label, text_button};

pub(crate) fn set_blur(s: &mut Settings, frac: f32) {
    s.lock.blur = (frac.clamp(0., 1.) * 100.).round() as u8;
}

pub(crate) fn set_dim(s: &mut Settings, frac: f32) {
    s.lock.dim = (frac.clamp(0., 1.) * 100.).round() as u8;
}

pub(crate) fn set_message(s: &mut Settings, text: &str) {
    let text = text.trim();
    s.lock.message = if text.is_empty() {
        LockSettings::default().message
    } else {
        text.to_string()
    };
}

pub(crate) fn toggle_clock(cx: &mut App) {
    settings_store::update(cx, |s| s.lock.clock = !s.lock.clock);
}

pub(crate) struct LockPage {
    blur: Entity<Slider>,
    dim: Entity<Slider>,
    message: Entity<TextInput>,
    _subs: Vec<Subscription>,
}

impl LockPage {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let l = &settings_store::settings(cx).lock;
        let (blur_f, dim_f, text) = (
            l.blur as f32 / 100.,
            l.dim as f32 / 100.,
            l.prompt().to_string(),
        );
        let blur = cx.new(|cx| Slider::new(blur_f, cx));
        let dim = cx.new(|cx| Slider::new(dim_f, cx));
        let message = cx.new(|cx| {
            let mut i = TextInput::new(LockSettings::default().prompt().to_string(), cx);
            i.set_content(text, cx);
            i
        });
        let slider = |s: &Entity<Slider>, set: fn(&mut Settings, f32), cx: &mut Context<Self>| {
            cx.subscribe(s, move |_, _, e: &SliderEvent, cx| match *e {
                SliderEvent::Changed(f) => settings_store::preview(cx, |s| set(s, f)),
                SliderEvent::Released(_) => settings_store::save(cx),
            })
        };
        let subs = vec![
            slider(&blur, set_blur, cx),
            slider(&dim, set_dim, cx),
            cx.subscribe(&message, |_, input, _: &Changed, cx| {
                let text = input.read(cx).content().to_string();
                settings_store::update(cx, |s| set_message(s, &text));
            }),
            cx.observe_global::<SettingsStore>(|_, cx| cx.notify()),
        ];
        Self {
            blur,
            dim,
            message,
            _subs: subs,
        }
    }
}

impl Render for LockPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let s = t.shape;
        let l = settings_store::settings(cx).lock.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(s.gap))
            .child(label(&t, tr(Msg::PrefsLockBlur)))
            .child(div().text_sm().child(format!("{}%", l.blur)))
            .child(self.blur.clone())
            .child(label(&t, tr(Msg::PrefsLockDim)))
            .child(div().text_sm().child(format!("{}%", l.dim)))
            .child(self.dim.clone())
            .child(label(&t, tr(Msg::PrefsLockMessage)))
            .child(
                div()
                    .min_w_0()
                    .p(px(s.padding))
                    .rounded(px(s.inner_radius()))
                    .border(px(s.border_width))
                    .border_color(t.palette.border)
                    .bg(t.palette.surface)
                    .text_sm()
                    .child(self.message.clone()),
            )
            .child(checkbox_row(
                &t,
                "lock-clock",
                tr(Msg::PrefsLockShowClock),
                l.clock,
                toggle_clock,
            ))
            .child(
                text_button(
                    &t,
                    "lock-test",
                    "icons/lock.svg",
                    tr(Msg::PrefsLockTest),
                    true,
                )
                .on_click(|_, _, _| {
                    match Command::new("marka-lock")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                    {
                        Ok(mut child) => {
                            std::thread::spawn(move || match child.wait() {
                                Ok(status) if !status.success() => log::log!(
                                    marka_system::lock_exit_level(status.code()),
                                    "marka-lock exited with {status}"
                                ),
                                Ok(_) => {}
                                Err(e) => log::warn!("wait for marka-lock: {e}"),
                            });
                        }
                        Err(e) => log::error!("spawn marka-lock: {e}"),
                    }
                }),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::nav::{Group, Section};
    use crate::pages::test_util::init;

    #[test]
    fn blur_from_fraction() {
        let mut s = Settings::default();
        set_blur(&mut s, 0.333);
        assert_eq!(s.lock.blur, 33);
    }

    #[test]
    fn blank_message_restores_default() {
        let mut s = Settings::default();
        set_message(&mut s, "  ");
        assert_eq!(s.lock.message, "Type password to unlock");
        set_message(&mut s, " hi ");
        assert_eq!(s.lock.message, "hi");
    }

    #[gpui::test]
    fn toggle_clock_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            toggle_clock(cx);
        });
        assert!(!Settings::load(&dir.path().join("settings.toml")).lock.clock);
    }

    #[test]
    fn lock_section_in_system_group() {
        assert_eq!(Section::Lock.group(), Group::System);
    }
}
