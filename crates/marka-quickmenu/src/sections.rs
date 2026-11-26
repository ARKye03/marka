use std::path::PathBuf;
use std::time::Instant;

use gpui::{
    AnyElement, ClickEvent, Context, Div, Hsla, IntoElement, MouseButton, SharedString, div, img,
    prelude::*, px,
};
use marka_gamma::Status;
use marka_settings::Mode;
use marka_system::{ChargeState, battery_line};
use marka_ui::{
    popover::{menu_item, menu_label, popover},
    segmented::segmented,
    session::{confirm_accepts, row_actions},
    theme::{ActiveTheme, Palette},
    tile::{Tile, tile},
    widgets::{icon, icon_button, icon_button_state},
};

use crate::caffeine::{CaffeineState, Preset};
use crate::clip;
use crate::layout::{
    BATTERY_H, BRIGHTNESS_H, DEGRADED_H, DIVIDER_H, SESSION_H, header_h, profiles_h, tiles_h,
};
use crate::page::Page;
use crate::services::{self, Services};
use crate::view::QuickMenu;

const AVATAR: f32 = 30.;

pub(crate) fn main_page(menu: &QuickMenu, cx: &mut Context<QuickMenu>) -> Vec<AnyElement> {
    let border = cx.theme().palette.border;
    let mut rows = vec![
        header(menu, cx).into_any_element(),
        tiles(cx).into_any_element(),
        divider(border).into_any_element(),
    ];
    if let Some(hw) = hardware(menu, cx) {
        rows.push(hw.into_any_element());
        rows.push(divider(border).into_any_element());
    }
    rows.push(session(menu, cx).into_any_element());
    rows
}

pub(crate) fn sub_page(page: Page, cx: &mut Context<QuickMenu>) -> Vec<AnyElement> {
    let muted = cx.theme().palette.muted_foreground;
    vec![
        page_header(page, cx).into_any_element(),
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(muted)
            .child("Coming soon")
            .into_any_element(),
    ]
}

pub(crate) fn page_header(page: Page, cx: &mut Context<QuickMenu>) -> Div {
    let t = cx.theme().clone();
    div()
        .h(px(header_h(&t.shape)))
        .flex()
        .items_center()
        .gap(px(t.shape.gap))
        .child(icon_button(
            &t,
            "back",
            "icons/chevron-left.svg",
            cx.listener(|this, _, _, cx| this.set_page(Page::Main, cx)),
        ))
        .child(div().text_sm().child(page.title()))
}

fn header(menu: &QuickMenu, cx: &mut Context<QuickMenu>) -> impl IntoElement {
    let t = cx.theme().clone();
    let theme_icon = match t.mode {
        Mode::Light => "icons/sun.svg",
        Mode::Dark => "icons/moon.svg",
    };
    div()
        .h(px(header_h(&t.shape)))
        .flex()
        .items_center()
        .justify_end()
        .gap(px(t.shape.gap))
        .child(icon_button(
            &t,
            "theme",
            theme_icon,
            cx.listener(|this, _, _, cx| this.set_page(Page::Theme, cx)),
        ))
        .child(caffeine_button(menu, cx))
        .child(icon_button(
            &t,
            "settings",
            "icons/settings.svg",
            cx.listener(|this, _, _, cx| this.set_page(Page::Settings, cx)),
        ))
}

fn caffeine_button(menu: &QuickMenu, cx: &mut Context<QuickMenu>) -> impl IntoElement {
    let t = cx.theme().clone();
    let available = services::caffeine_available(cx);
    let caffeine = cx.global::<Services>().live.read(cx).caffeine.clone();
    let active = caffeine.is_active();
    let open = available && menu.caffeine_menu_open;
    let dropdown = open.then(|| caffeine_menu(&caffeine, cx));
    icon_button_state(&t, "coffee", "icons/coffee.svg", active, !available)
        .when(available, |b| {
            // The popover's outside-click dismiss runs first (capture phase), so these must
            // set the state, not toggle it.
            b.on_click(cx.listener(|this, _, _, cx| {
                this.caffeine_menu_open = false;
                services::caffeine_toggle(cx);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.caffeine_menu_open = true;
                    cx.notify();
                }),
            )
        })
        .children(dropdown)
}

fn caffeine_menu(caffeine: &CaffeineState, cx: &mut Context<QuickMenu>) -> AnyElement {
    let t = cx.theme().clone();
    let mut rows = vec![menu_label(&t, caffeine.label(Instant::now())).into_any_element()];
    for preset in Preset::ALL {
        rows.push(
            menu_item(
                &t,
                preset.label(),
                preset.label(),
                false,
                cx.listener(move |this, _, _, cx| {
                    this.caffeine_menu_open = false;
                    services::caffeine_start(cx, preset);
                    cx.notify();
                }),
            )
            .into_any_element(),
        );
    }
    if caffeine.is_active() {
        rows.push(
            menu_item(
                &t,
                "caffeine-off",
                "Turn off",
                false,
                cx.listener(|this, _, _, cx| {
                    this.caffeine_menu_open = false;
                    services::caffeine_stop(cx);
                    cx.notify();
                }),
            )
            .into_any_element(),
        );
    }
    let dismiss = cx.listener(|this, _: &(), _, cx| this.close_caffeine_menu(cx));
    popover(&t, "caffeine-menu", rows, move |window, cx| {
        dismiss(&(), window, cx)
    })
    .into_any_element()
}

fn tiles(cx: &mut Context<QuickMenu>) -> impl IntoElement {
    let shape = cx.theme().shape;
    let settings = services::settings(cx);
    let gamma = services::gamma_status(cx);
    let dnd = tile(
        "dnd",
        "icons/dnd.svg",
        "Don't Disturb".into(),
        dnd_status(settings.dnd).into(),
        settings.dnd,
    )
    .on_toggle(cx.listener(|_, _, _, cx| {
        services::update_settings(cx, |s, _| services::toggle_dnd(s));
        cx.notify();
    }));
    let night = tile(
        "night-light",
        "icons/night.svg",
        "Night Light".into(),
        night_status(settings.night_light, gamma).into(),
        night_active(settings.night_light, gamma),
    )
    .disabled(night_disabled(settings.night_light, gamma))
    .on_toggle(cx.listener(|_, _, _, cx| {
        services::update_settings(cx, |s, gamma| {
            s.night_light = !s.night_light;
            gamma.set(s.night_light, s.night_temp);
        });
        cx.notify();
    }))
    .on_extras(cx.listener(|this, _, _, cx| this.set_page(Page::NightLight, cx)));
    let view = clip::tile_view(&cx.global::<Services>().live.read(cx).clip);
    let clipboard = tile(
        "clipboard",
        "icons/clipboard.svg",
        "Clipboard".into(),
        view.status.into(),
        view.active,
    )
    .disabled(view.disabled)
    .on_toggle(cx.listener(|_, _, _, cx| services::clipboard_toggle(cx)));
    let mut cells = [
        marka_network::tile(cx).on_extras(cx.listener(|this, _, _, cx| {
            this.set_page(Page::Network, cx);
            marka_network::scan(cx);
        })),
        stub_tile(
            "bluetooth",
            "icons/bluetooth.svg",
            "Bluetooth",
            Some(Page::Bluetooth),
            cx,
        ),
        marka_volume::tile(cx)
            .on_extras(cx.listener(|this, _, _, cx| this.set_page(Page::Audio, cx))),
        dnd,
        clipboard,
        night,
    ]
    .into_iter()
    .map(cell);
    let mut rows = Vec::new();
    while let (Some(a), Some(b)) = (cells.next(), cells.next()) {
        rows.push(div().flex().gap(px(shape.gap)).child(a).child(b));
    }
    div()
        .h(px(tiles_h(&shape)))
        .flex()
        .flex_col()
        .gap(px(shape.gap))
        .children(rows)
}

fn dnd_status(dnd: bool) -> &'static str {
    if dnd { "Don't disturb" } else { "Enabled" }
}

/// Only `Unavailable` is final; `Starting` counts as usable so the tile doesn't flash.
fn night_status(on: bool, gamma: Status) -> &'static str {
    match (on, gamma) {
        (_, Status::Unavailable) => "Unavailable",
        (true, _) => "On",
        (false, _) => "Off",
    }
}

fn night_active(on: bool, gamma: Status) -> bool {
    on && gamma != Status::Unavailable
}

/// Off stays reachable while unavailable; on is blocked so nothing is persisted that can't apply.
fn night_disabled(on: bool, gamma: Status) -> bool {
    !on && gamma == Status::Unavailable
}

fn cell(t: Tile) -> Div {
    div().flex_1().min_w_0().flex().flex_col().child(t)
}

fn stub_tile(
    id: &'static str,
    icon_path: &'static str,
    name: &'static str,
    extras: Option<Page>,
    cx: &mut Context<QuickMenu>,
) -> Tile {
    let mut t = tile(id, icon_path, name.into(), "Off".into(), false)
        .on_toggle(move |_, _, _| log::debug!("stub: {id}"));
    if let Some(page) = extras {
        t = t.on_extras(cx.listener(move |this, _, _, cx| this.set_page(page, cx)));
    }
    t
}

fn hardware(menu: &QuickMenu, cx: &mut Context<QuickMenu>) -> Option<impl IntoElement> {
    let v = menu.visible;
    if !(v.brightness || v.battery || v.profiles) {
        return None;
    }
    let t = cx.theme().clone();
    let live = cx.global::<Services>().live.read(cx);
    let battery = live.battery.clone().filter(|_| v.battery);
    let profiles = live.profiles.clone().filter(|_| v.profiles);
    let brightness = v.brightness.then(|| {
        div()
            .h(px(BRIGHTNESS_H))
            .flex()
            .items_center()
            .gap(px(t.shape.gap))
            .child(icon("icons/brightness.svg", t.palette.foreground))
            .child(div().flex_1().child(menu.brightness.clone()))
    });
    let battery = battery.map(|b| {
        let icon_path = match b.state {
            ChargeState::Charging => "icons/battery-charging.svg",
            _ => "icons/battery.svg",
        };
        div()
            .h(px(BATTERY_H))
            .flex()
            .items_center()
            .gap(px(t.shape.gap))
            .text_sm()
            .child(icon(icon_path, t.palette.foreground))
            .child(battery_line(&b))
    });
    let (profiles, degraded) = match profiles {
        Some(p) => {
            let items = p
                .available
                .iter()
                .map(|&pr| (pr, pr.icon(), SharedString::from(pr.label())))
                .collect();
            let row = div()
                .h(px(profiles_h(&t.shape)))
                .flex()
                .flex_col()
                .child(segmented(&t, "profiles", items, p.active, |pr, _, cx| {
                    services::set_profile(pr, cx)
                }));
            let degraded = p.degraded.filter(|_| v.degraded).map(|text| {
                div()
                    .h(px(DEGRADED_H))
                    .text_xs()
                    .text_color(t.palette.muted_foreground)
                    .truncate()
                    .child(text)
            });
            (Some(row), degraded)
        }
        None => (None, None),
    };
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(t.shape.gap))
            .children(brightness)
            .children(battery)
            .children(profiles)
            .children(degraded),
    )
}

fn session(menu: &QuickMenu, cx: &mut Context<QuickMenu>) -> impl IntoElement {
    let t = cx.theme().clone();
    let right: Vec<AnyElement> = match menu.confirming {
        None => row_actions()
            .into_iter()
            .map(|a| {
                icon_button(
                    &t,
                    a.key(),
                    a.icon(),
                    cx.listener(move |this, _, window, cx| this.session_click(a, window, cx)),
                )
                .into_any_element()
            })
            .collect(),
        Some(a) => vec![
            div()
                .text_sm()
                .text_color(t.palette.destructive)
                .child(a.confirm_prompt())
                .into_any_element(),
            icon_button(
                &t,
                "cancel",
                "icons/close.svg",
                cx.listener(|this, _, _, cx| this.cancel_confirm(cx)),
            )
            .into_any_element(),
            icon_button(
                &t,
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
        .gap(px(t.shape.gap))
        .child(avatar(menu.avatar.clone(), initials(&menu.user), t.palette))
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
                        .text_color(t.palette.muted_foreground)
                        .truncate()
                        .child(menu.uptime.clone()),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.shape.padding))
                .children(right),
        )
}

fn avatar(path: Option<PathBuf>, initials: SharedString, p: Palette) -> AnyElement {
    let Some(path) = path else {
        return initials_circle(initials, p).into_any_element();
    };
    let (a, b) = (initials.clone(), initials);
    img(path)
        .size(px(AVATAR))
        .flex_none()
        .rounded_full()
        .with_fallback(move || initials_circle(a.clone(), p).into_any_element())
        .with_loading(move || initials_circle(b.clone(), p).into_any_element())
        .into_any_element()
}

fn initials_circle(initials: SharedString, p: Palette) -> Div {
    div()
        .size(px(AVATAR))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(p.primary)
        .text_color(p.primary_foreground)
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

fn divider(color: Hsla) -> Div {
    div().h(px(DIVIDER_H)).bg(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_status_text() {
        assert_eq!(night_status(true, Status::Ready), "On");
        assert_eq!(night_status(true, Status::Starting), "On");
        assert_eq!(night_status(false, Status::Starting), "Off");
        assert_eq!(night_status(false, Status::Ready), "Off");
        assert_eq!(night_status(false, Status::Unavailable), "Unavailable");
        assert_eq!(night_status(true, Status::Unavailable), "Unavailable");
    }

    #[test]
    fn night_active_only_when_applied() {
        assert!(night_active(true, Status::Ready));
        assert!(night_active(true, Status::Starting));
        assert!(!night_active(true, Status::Unavailable));
        assert!(!night_active(false, Status::Ready));
    }

    #[test]
    fn night_toggle_enabled() {
        // Turning it off must stay possible even when another client holds gamma.
        assert!(!night_disabled(true, Status::Unavailable));
        // Turning it on is blocked so `night_light: true` isn't persisted while unavailable.
        assert!(night_disabled(false, Status::Unavailable));
        assert!(!night_disabled(false, Status::Ready));
        assert!(!night_disabled(false, Status::Starting));
    }

    #[test]
    fn dnd_status_text() {
        assert_eq!(dnd_status(true), "Don't disturb");
        assert_eq!(dnd_status(false), "Enabled");
    }
}
