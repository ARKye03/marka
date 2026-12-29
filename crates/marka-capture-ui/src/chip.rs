use std::time::Instant;

use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, Render, Subscription, Task, Window, div,
    prelude::*, px,
};
use marka_ui::theme::ActiveTheme;
use marka_ui::widgets::{icon, pill};

use crate::phase::{Phase, label, next_tick};
use crate::services::{Capture, state};

pub struct Chip {
    capture: Entity<Capture>,
    tick: Option<Task<()>>,
    _sub: Subscription,
}

pub fn chip(cx: &mut App) -> Entity<Chip> {
    cx.new(Chip::new)
}

impl Chip {
    fn new(cx: &mut Context<Self>) -> Self {
        let capture = state(cx);
        let sub = cx.observe(&capture, |this, _, cx| {
            this.schedule(cx);
            cx.notify();
        });
        let mut chip = Self {
            capture,
            tick: None,
            _sub: sub,
        };
        chip.schedule(cx);
        chip
    }

    fn phase(&self, cx: &App) -> Phase {
        self.capture.read(cx).phase
    }

    pub fn visible(&self, cx: &App) -> bool {
        self.phase(cx) != Phase::Idle
    }

    fn schedule(&mut self, cx: &mut Context<Self>) {
        self.tick = next_tick(self.phase(cx), Instant::now()).map(|wait| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |this, cx| {
                    this.schedule(cx);
                    cx.notify();
                })
                .ok();
            })
        });
    }
}

impl Render for Chip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let phase = self.phase(cx);
        let Some(text) = label(phase, Instant::now()) else {
            return div().hidden();
        };
        let t = cx.theme().clone();
        let lead = match phase {
            Phase::Countdown { .. } => {
                icon("icons/timer.svg", t.palette.foreground).into_any_element()
            }
            _ => div()
                .size(px(8.))
                .rounded_full()
                .bg(t.palette.destructive)
                .into_any_element(),
        };
        div().child(
            pill(&t)
                .id("capture-chip")
                .h(px(t.shape.control_height()))
                .gap(px(t.shape.gap))
                .cursor_pointer()
                .on_click(|_, _, cx| {
                    cx.defer(|cx| {
                        if let Err(e) = crate::stop(cx) {
                            log::debug!("capture: {e}");
                        }
                    })
                })
                .child(lead)
                .child(text),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{TestAppContext, WindowOptions};

    use super::*;

    fn setup(cx: &mut TestAppContext) -> Entity<Capture> {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            let capture = cx.new(|_| Capture::new(Default::default(), None));
            cx.set_global(crate::services::State(capture.clone()));
            capture
        })
    }

    #[gpui::test]
    fn chip_hidden_when_idle(cx: &mut TestAppContext) {
        let capture = setup(cx);
        let chip = cx.update(chip);
        assert!(!cx.read_entity(&chip, |c, cx| c.visible(cx)));
        capture.update(cx, |c, cx| {
            c.phase = Phase::Recording {
                since: Instant::now() - Duration::from_secs(3),
            };
            cx.notify();
        });
        assert!(cx.read_entity(&chip, |c, cx| c.visible(cx)));
    }

    #[gpui::test]
    async fn chip_renders_each_phase(cx: &mut TestAppContext) {
        let capture = setup(cx);
        let window = cx
            .update(|cx| cx.open_window(WindowOptions::default(), |_, cx| chip(cx)))
            .await
            .unwrap();
        for phase in [
            Phase::Idle,
            Phase::Countdown {
                ends: Instant::now() + Duration::from_secs(5),
            },
            Phase::Recording {
                since: Instant::now(),
            },
        ] {
            capture.update(cx, |c, cx| {
                c.phase = phase;
                cx.notify();
            });
            cx.update_window(window.into(), |_, window, cx| window.draw(cx))
                .unwrap();
        }
    }
}
