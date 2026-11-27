use gpui::{AnyElement, Context, IntoElement, SharedString, div, prelude::*, px};
use marka_settings::Mode;
use marka_ui::{segmented::segmented, theme::ActiveTheme};

use crate::page::Page;
use crate::sections::page_header;
use crate::services;
use crate::view::QuickMenu;
use crate::wall;

pub(crate) fn page(menu: &QuickMenu, cx: &mut Context<QuickMenu>) -> Vec<AnyElement> {
    let t = cx.theme().clone();
    let p = t.palette;
    let modes = [
        (Mode::Light, "icons/sun.svg", SharedString::from("Light")),
        (Mode::Dark, "icons/moon.svg", SharedString::from("Dark")),
    ]
    .into_iter()
    .filter(|(m, ..)| t.only.is_none_or(|only| only == *m))
    .collect();
    let rows = menu.themes.iter().map(|def| {
        let active = def.id == t.id;
        let selected = def.clone();
        div()
            .id(def.id.clone())
            .flex_none()
            .px(px(t.shape.padding))
            .py(px(t.shape.padding))
            .rounded(px(t.shape.inner_radius()))
            .cursor_pointer()
            .text_sm()
            .truncate()
            .map(|d| {
                if active {
                    d.bg(p.primary).text_color(p.primary_foreground)
                } else {
                    d.hover(|s| s.bg(p.foreground.opacity(0.12)))
                }
            })
            .on_click(move |_, _, cx| services::select_theme(cx, &selected))
            .child(def.name.clone())
    });
    vec![
        page_header(Page::Theme, cx).flex_none().into_any_element(),
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(segmented(&t, "mode", modes, Some(t.mode), |mode, _, cx| {
                services::select_mode(cx, mode)
            }))
            .into_any_element(),
        wall::row(cx),
        div()
            .flex_none()
            .text_xs()
            .text_color(p.muted_foreground)
            .child("Themes")
            .into_any_element(),
        div()
            .id("themes")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(t.shape.padding))
            .children(rows)
            .into_any_element(),
    ]
}
