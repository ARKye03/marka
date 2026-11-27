use gpui::{AnyElement, Context, IntoElement, div, prelude::*};
use marka_ui::theme::ActiveTheme;

use crate::page::Page;
use crate::sections::page_header;
use crate::view::QuickMenu;

pub(crate) fn page(_menu: &QuickMenu, cx: &mut Context<QuickMenu>) -> Vec<AnyElement> {
    let muted = cx.theme().palette.muted_foreground;
    vec![
        page_header(Page::Theme, cx).flex_none().into_any_element(),
        div()
            .flex_none()
            .text_sm()
            .text_color(muted)
            .child("Moved to Settings")
            .into_any_element(),
    ]
}
