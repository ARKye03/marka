use gpui::{
    Context, Entity, IntoElement, Render, Subscription, Window, canvas, div, prelude::*, px,
};
use marka_ui::theme::ActiveTheme;
use marka_ui::widgets::icon_button_state;

use crate::model::Tray;
use crate::{Anchor, Services};

const DOT: f32 = 6.;

pub(crate) struct TrayButton {
    tray: Entity<Tray>,
    _sub: Subscription,
}

impl TrayButton {
    pub fn new(tray: Entity<Tray>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&tray, |_, _, cx| cx.notify());
        Self { tray, _sub: sub }
    }
}

impl Render for TrayButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let (available, attention) = {
            let tray = self.tray.read(cx);
            (tray.available, tray.needs_attention())
        };
        let anchor = canvas(
            |bounds, window, cx| {
                cx.global_mut::<Services>().anchor = Anchor {
                    button_center: f32::from(bounds.center().x),
                    viewport_w: f32::from(window.viewport_size().width),
                };
            },
            |_, _, _, _| (),
        )
        .absolute()
        .size_full();
        icon_button_state(&t, "tray", "icons/tray.svg", false, !available)
            .on_click(|_, _, cx| cx.defer(crate::toggle))
            .child(anchor)
            .when(attention, |b| {
                b.child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .right(px(2.))
                        .size(px(DOT))
                        .rounded_full()
                        .bg(t.palette.primary),
                )
            })
    }
}
