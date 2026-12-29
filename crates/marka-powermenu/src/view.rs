use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, Bounds, ClickEvent, Context, FocusHandle, IntoElement,
    KeyBinding, KeyDownEvent, Render, SharedString, Size, Subscription, Task, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, actions,
    div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_i18n::{Msg, tr};
use marka_system::{format_uptime, uptime, uptime::PROC_UPTIME};
use marka_ui::{
    session::{confirm_accepts, menu_actions},
    theme::{ActiveTheme, Shape, Theme},
    widgets::{big_icon_button, pill},
};

use crate::state::{ConfirmChoice, Key, MenuState, Outcome};
use crate::{Services, run_action};

actions!(powermenu, [Prev, Next, Activate, Back]);

const CONTEXT: &str = "PowerMenu";
const BUTTON: f32 = 96.;
const LINE_H: f32 = 20.;
const MARGIN_BOTTOM: f32 = 20.;

pub(crate) fn bind_keys(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("left", Prev, ctx),
        KeyBinding::new("right", Next, ctx),
        KeyBinding::new("enter", Activate, ctx),
        KeyBinding::new("space", Activate, ctx),
        KeyBinding::new("escape", Back, ctx),
    ]);
}

pub(crate) fn open_menu(cx: &mut App) -> Task<gpui::Result<WindowHandle<PowerMenu>>> {
    let state = MenuState::new(menu_actions(cx.global::<Services>().can_hibernate));
    let requested = panel_size(state.actions.len(), &cx.theme().shape);
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: requested,
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.powermenu".into(),
                layer: Layer::Overlay,
                anchor: Anchor::BOTTOM,
                margin: Some((px(0.), px(0.), px(MARGIN_BOTTOM), px(0.))),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::Exclusive,
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            cx.new(|cx| {
                let mut menu = PowerMenu::new(state, requested, window, cx);
                // The theme may have changed between the request and the observer in `new`.
                menu.refit(window, cx);
                menu
            })
        },
    )
}

fn panel_size(buttons: usize, s: &Shape) -> Size<gpui::Pixels> {
    let n = buttons.max(1) as f32;
    let w = n * BUTTON + (n - 1.) * button_gap(s) + 2. * (pad(s) + s.border_width);
    let h = LINE_H + s.gap + BUTTON + s.padding + LINE_H + 2. * (pad(s) + s.border_width);
    size(px(w), px(h))
}

fn button_gap(s: &Shape) -> f32 {
    2. * s.gap
}

fn pad(s: &Shape) -> f32 {
    2. * s.gap
}

fn read_uptime() -> Option<Duration> {
    uptime(&std::fs::read_to_string(PROC_UPTIME).ok()?)
}

pub struct PowerMenu {
    state: MenuState,
    focus: FocusHandle,
    uptime: SharedString,
    size: Size<gpui::Pixels>,
    _theme: Subscription,
    _tick: Task<()>,
}

impl PowerMenu {
    fn new(
        state: MenuState,
        size: Size<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let up = read_uptime();
        let theme_sub = cx.observe_global_in::<Theme>(window, |this, window, cx| {
            this.refit(window, cx);
            cx.notify();
        });
        // Wakes on each uptime minute boundary, re-reading /proc/uptime.
        let tick = cx.spawn(async move |this, cx| {
            let mut last = up;
            loop {
                let wait = last.map_or(60, |d| 60 - d.as_secs() % 60);
                cx.background_executor()
                    .timer(Duration::from_secs(wait))
                    .await;
                last = read_uptime();
                let text: SharedString = last.map(format_uptime).unwrap_or_default().into();
                let updated = this.update(cx, |menu, cx| {
                    menu.uptime = text;
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        Self {
            size,
            state,
            focus,
            uptime: up.map(format_uptime).unwrap_or_default().into(),
            _theme: theme_sub,
            _tick: tick,
        }
    }

    fn key(&mut self, k: Key, window: &mut Window, cx: &mut Context<Self>) {
        let outcome = self.state.key(k);
        self.apply(outcome, window, cx);
    }

    fn apply(&mut self, outcome: Outcome, window: &mut Window, cx: &mut Context<Self>) {
        match outcome {
            Outcome::None => {
                self.refit(window, cx);
                cx.notify();
            }
            Outcome::Close => close_window(window, cx),
            Outcome::Run(a) => {
                close_window(window, cx);
                cx.defer(move |cx| run_action(a, cx));
            }
        }
    }

    fn refit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let buttons = match self.state.confirming {
            Some(_) => MenuState::confirm_buttons().len(),
            None => self.state.actions.len(),
        };
        let s = panel_size(buttons, &cx.theme().shape);
        if s != self.size {
            self.size = s;
            window.resize(s);
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return;
        }
        let mut chars = ev.keystroke.key.chars();
        if let (Some(c), None) = (chars.next(), chars.next())
            && c.is_ascii_alphabetic()
        {
            cx.stop_propagation();
            self.key(Key::Char(c), window, cx);
        }
    }

    fn buttons(&self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let hl = self.state.highlight;
        match self.state.confirming {
            Some(action) => MenuState::confirm_buttons()
                .into_iter()
                .enumerate()
                .map(|(i, choice)| {
                    let (id, icon) = match choice {
                        ConfirmChoice::Cancel => ("cancel", "icons/close.svg"),
                        ConfirmChoice::Confirm => ("confirm", "icons/check.svg"),
                    };
                    let label = confirm_label(choice, action);
                    big_icon_button(
                        t,
                        id,
                        icon,
                        label.into(),
                        i == hl,
                        cx.listener(move |this, e: &ClickEvent, window, cx| {
                            if choice == ConfirmChoice::Confirm && !confirm_accepts(e.click_count())
                            {
                                return;
                            }
                            this.state.highlight = i;
                            this.key(Key::Enter, window, cx);
                        }),
                    )
                    .into_any_element()
                })
                .collect(),
            None => self
                .state
                .actions
                .iter()
                .enumerate()
                .map(|(i, &a)| {
                    big_icon_button(
                        t,
                        ("action", i),
                        a.icon(),
                        a.label().into(),
                        i == hl,
                        cx.listener(move |this, _, window, cx| {
                            let outcome = this.state.click(a);
                            this.apply(outcome, window, cx);
                        }),
                    )
                    .into_any_element()
                })
                .collect(),
        }
    }
}

impl Render for PowerMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let (title, color): (SharedString, _) = match self.state.confirming {
            Some(a) => (a.confirm_prompt().into(), t.palette.destructive),
            None => (self.uptime.clone(), t.palette.muted_foreground),
        };
        pill(&t)
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &Prev, w, cx| this.key(Key::Left, w, cx)))
            .on_action(cx.listener(|this, _: &Next, w, cx| this.key(Key::Right, w, cx)))
            .on_action(cx.listener(|this, _: &Activate, w, cx| this.key(Key::Enter, w, cx)))
            .on_action(cx.listener(|this, _: &Back, w, cx| this.key(Key::Escape, w, cx)))
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .p(px(pad(&t.shape)))
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(t.shape.gap))
            .text_color(t.palette.foreground)
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            .child(
                div()
                    .h(px(LINE_H))
                    .flex()
                    .items_center()
                    .text_sm()
                    .text_color(color)
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .gap(px(button_gap(&t.shape)))
                    .children(self.buttons(&t, cx)),
            )
    }
}

fn confirm_label(choice: ConfirmChoice, action: marka_ui::session::Action) -> &'static str {
    match choice {
        ConfirmChoice::Cancel => tr(Msg::PowermenuCancel),
        ConfirmChoice::Confirm => action.label(),
    }
}

fn close_window(window: &mut Window, cx: &mut App) {
    window.remove_window();
    cx.global_mut::<Services>().window.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use marka_ui::theme::builtin;

    #[test]
    fn confirm_labels_follow_language() {
        use marka_i18n::{Lang, with_lang};
        use marka_ui::session::Action;
        assert_eq!(
            confirm_label(ConfirmChoice::Cancel, Action::Logout),
            "Cancel"
        );
        with_lang(Lang::Es, || {
            assert_eq!(
                confirm_label(ConfirmChoice::Cancel, Action::Logout),
                "Cancelar"
            );
            assert_eq!(
                confirm_label(ConfirmChoice::Confirm, Action::Logout),
                "Cerrar sesión"
            );
        });
    }

    #[gpui::test]
    async fn theme_changed_while_opening_fits_the_window(cx: &mut gpui::TestAppContext) {
        let mut theme = builtin().clone();
        let opening = cx.update(|cx| {
            marka_ui::theme::apply(cx, &theme, Default::default());
            cx.set_global(Services::default());
            let opening = open_menu(cx);
            theme.shape.gap += 4.;
            marka_ui::theme::apply(cx, &theme, Default::default());
            opening
        });
        let handle = opening.await.unwrap();
        cx.run_until_parked();
        let (buttons, actual) = handle
            .update(cx, |menu, window, _| {
                (menu.state.actions.len(), window.bounds().size)
            })
            .unwrap();
        assert_eq!(actual, panel_size(buttons, &theme.shape));
    }

    #[test]
    fn panel_size_for_five_buttons() {
        // 5*96 + 4*20 + 2*(20+1) = 602; 20 + 10 + 96 + 5 + 20 + 2*(20+1) = 193
        let s = panel_size(5, &builtin().shape);
        assert_eq!(s, size(px(602.), px(193.)));
    }
}
