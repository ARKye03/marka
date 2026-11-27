use gpui::{AnyElement, Context, IntoElement, Styled as _};

use crate::page::Page;
use crate::sections::page_header;
use crate::view::QuickMenu;
use crate::wall;

pub(crate) fn page(_menu: &QuickMenu, cx: &mut Context<QuickMenu>) -> Vec<AnyElement> {
    vec![
        page_header(Page::Theme, cx).flex_none().into_any_element(),
        wall::row(cx),
    ]
}
