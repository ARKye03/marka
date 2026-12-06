use std::sync::Arc;

use gpui::{AnyElement, Context, FontFeatures, IntoElement, div, prelude::*, px};
use marka_i18n::{Msg, tr};
use marka_ui::theme::ActiveTheme;

use crate::page::Page;
use crate::sections::page_header;
use crate::services;
use crate::view::QuickMenu;

const TEMP_LINE: f32 = 40.;

pub(crate) fn page(menu: &QuickMenu, cx: &mut Context<QuickMenu>) -> Vec<AnyElement> {
    let temp = services::settings(cx).night_temp;
    let (p, s) = (cx.theme().palette, cx.theme().shape);
    let dim = |text: &'static str| div().text_xs().text_color(p.muted_foreground).child(text);
    vec![
        page_header(Page::NightLight, cx).into_any_element(),
        div()
            .flex()
            .flex_col()
            .gap(px(s.gap))
            .child(dim(tr(Msg::QuickmenuColorTemperature)))
            .child(
                div()
                    .text_3xl()
                    .line_height(px(TEMP_LINE))
                    .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
                    .child(format!("{temp}K")),
            )
            .child(menu.night.clone())
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(dim(tr(Msg::QuickmenuWarmer)))
                    .child(dim(tr(Msg::QuickmenuCooler))),
            )
            .into_any_element(),
    ]
}
