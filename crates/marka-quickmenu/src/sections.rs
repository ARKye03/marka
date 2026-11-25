use std::path::PathBuf;

use gpui::{
    AnyElement, ClickEvent, Context, Div, IntoElement, SharedString, div, img, prelude::*, px,
};
use marka_system::Profile;
use marka_ui::{
    segmented::segmented,
    session::row_actions,
    theme,
    tile::tile,
    widgets::{icon, icon_button},
};

use crate::layout::{BATTERY_H, BRIGHTNESS_H, DIVIDER_H, HEADER_H, PROFILES_H, SESSION_H, TILES_H};
use crate::page::Page;
use crate::view::QuickMenu;

const AVATAR: f32 = 30.;

pub(crate) fn main_page(menu: &QuickMenu, cx: &mut Context<QuickMenu>) -> Vec<AnyElement> {
    let mut rows = vec![
        header(cx).into_any_element(),
        tiles(cx).into_any_element(),
        divider().into_any_element(),
    ];
    if let Some(hw) = hardware(menu) {
        rows.push(hw.into_any_element());
        rows.push(divider().into_any_element());
    }
    rows.push(session(menu, cx).into_any_element());
    rows
}

pub(crate) fn sub_page(page: Page, cx: &mut Context<QuickMenu>) -> Vec<AnyElement> {
    vec![
        div()
            .h(px(HEADER_H))
            .flex()
            .items_center()
            .gap(px(theme::GAP))
            .child(icon_button(
                "back",
                "icons/chevron-left.svg",
                cx.listener(|this, _, _, cx| this.set_page(Page::Main, cx)),
            ))
            .child(div().text_sm().child(page.title()))
            .into_any_element(),
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(theme::empty())
            .child("Coming soon")
            .into_any_element(),
    ]
}

fn header(cx: &mut Context<QuickMenu>) -> impl IntoElement {
    div()
        .h(px(HEADER_H))
        .flex()
        .items_center()
        .justify_end()
        .gap(px(theme::GAP))
        .child(icon_button("theme", "icons/sun.svg", |_, _, _| {
            log::debug!("stub: theme")
        }))
        .child(icon_button(
            "settings",
            "icons/settings.svg",
            cx.listener(|this, _, _, cx| this.set_page(Page::Settings, cx)),
        ))
}

fn tiles(cx: &mut Context<QuickMenu>) -> impl IntoElement {
    let mut cells = [
        stub_tile("wifi", "icons/wifi.svg", "Wi-Fi", Some(Page::Network), cx),
        stub_tile(
            "bluetooth",
            "icons/bluetooth.svg",
            "Bluetooth",
            Some(Page::Bluetooth),
            cx,
        ),
        stub_tile("audio", "icons/volume.svg", "Audio", Some(Page::Audio), cx),
        stub_tile("dnd", "icons/dnd.svg", "Don't Disturb", None, cx),
        stub_tile("clipboard", "icons/clipboard.svg", "Clipboard", None, cx),
        stub_tile(
            "night-light",
            "icons/night.svg",
            "Night Light",
            Some(Page::NightLight),
            cx,
        ),
    ]
    .into_iter();
    let mut rows = Vec::new();
    while let (Some(a), Some(b)) = (cells.next(), cells.next()) {
        rows.push(div().flex().gap(px(theme::GAP)).child(a).child(b));
    }
    div()
        .h(px(TILES_H))
        .flex()
        .flex_col()
        .gap(px(theme::GAP))
        .children(rows)
}

fn stub_tile(
    id: &'static str,
    icon_path: &'static str,
    name: &'static str,
    extras: Option<Page>,
    cx: &mut Context<QuickMenu>,
) -> Div {
    let mut t = tile(id, icon_path, name.into(), "Off".into(), false)
        .on_toggle(move |_, _, _| log::debug!("stub: {id}"));
    if let Some(page) = extras {
        t = t.on_extras(cx.listener(move |this, _, _, cx| this.set_page(page, cx)));
    }
    div().flex_1().min_w_0().flex().flex_col().child(t)
}

fn hardware(menu: &QuickMenu) -> Option<impl IntoElement> {
    let v = menu.visible;
    if !(v.brightness || v.battery || v.profiles) {
        return None;
    }
    let brightness = v.brightness.then(|| {
        div()
            .h(px(BRIGHTNESS_H))
            .flex()
            .items_center()
            .gap(px(theme::GAP))
            .child(icon("icons/brightness.svg", theme::fg()))
            .child(div().flex_1().child(menu.brightness.clone()))
    });
    let battery = v.battery.then(|| {
        div()
            .h(px(BATTERY_H))
            .flex()
            .items_center()
            .gap(px(theme::GAP))
            .text_sm()
            .child(icon("icons/battery.svg", theme::fg()))
            .child("—")
    });
    let profiles = v.profiles.then(|| {
        let items = [Profile::PowerSaver, Profile::Balanced, Profile::Performance]
            .into_iter()
            .map(|p| (p, p.icon(), SharedString::from(p.label())))
            .collect();
        div().h(px(PROFILES_H)).flex().flex_col().child(segmented(
            "profiles",
            items,
            None,
            |p, _, _| log::debug!("stub: profile {}", p.id()),
        ))
    });
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(theme::GAP))
            .children(brightness)
            .children(battery)
            .children(profiles),
    )
}

fn session(menu: &QuickMenu, cx: &mut Context<QuickMenu>) -> impl IntoElement {
    let right: Vec<AnyElement> = match menu.confirming {
        None => row_actions()
            .into_iter()
            .map(|a| {
                icon_button(
                    a.key(),
                    a.icon(),
                    cx.listener(move |this, _, window, cx| this.session_click(a, window, cx)),
                )
                .into_any_element()
            })
            .collect(),
        Some(a) => vec![
            div().text_sm().child(a.confirm_prompt()).into_any_element(),
            icon_button(
                "cancel",
                "icons/close.svg",
                cx.listener(|this, _, _, cx| this.cancel_confirm(cx)),
            )
            .into_any_element(),
            icon_button(
                "confirm",
                "icons/check.svg",
                cx.listener(move |this, e: &ClickEvent, window, cx| {
                    if confirm_accepts(e.click_count()) {
                        this.run(a, window, cx);
                    }
                }),
            )
            .into_any_element(),
        ],
    };
    div()
        .h(px(SESSION_H))
        .flex()
        .items_center()
        .gap(px(theme::GAP))
        .child(avatar(menu.avatar.clone(), initials(&menu.user)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().text_sm().truncate().child(menu.user.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::empty())
                        .truncate()
                        .child(menu.uptime.clone()),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::PILL_PAD))
                .children(right),
        )
}

fn avatar(path: Option<PathBuf>, initials: SharedString) -> AnyElement {
    let Some(path) = path else {
        return initials_circle(initials).into_any_element();
    };
    let (a, b) = (initials.clone(), initials);
    img(path)
        .size(px(AVATAR))
        .flex_none()
        .rounded_full()
        .with_fallback(move || initials_circle(a.clone()).into_any_element())
        .with_loading(move || initials_circle(b.clone()).into_any_element())
        .into_any_element()
}

fn initials_circle(initials: SharedString) -> Div {
    div()
        .size(px(AVATAR))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme::accent())
        .text_sm()
        .child(initials)
}

fn initials(user: &str) -> SharedString {
    user.chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_default()
        .into()
}

fn divider() -> Div {
    div().h(px(DIVIDER_H)).bg(theme::border())
}

/// A repeat click is the tail of the click that armed the confirm (✓ sits where Shut down was).
fn confirm_accepts(click_count: usize) -> bool {
    click_count <= 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_ignores_repeat_clicks() {
        assert!(confirm_accepts(1));
        assert!(!confirm_accepts(2));
        assert!(!confirm_accepts(3));
    }
}
