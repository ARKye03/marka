use gpui::{
    AnyElement, App, Bounds, Context, Div, Hsla, IntoElement, Pixels, Render, SharedString, Task,
    Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions,
    canvas, div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, relative, size,
};
use marka_i18n::{Msg, tr};
use marka_ui::rolling::rolling;
use marka_ui::theme::{ActiveTheme, Theme};
use marka_ui::widgets::{icon, pill, tabular_figures};

use crate::Service;
use crate::state::{BatteryEvent, Osd};

const WIDTH: f32 = 320.;
const HEIGHT: f32 = 200.;
const BAR_CARD_WIDTH: f32 = 260.;
const BAR_HEIGHT: f32 = 6.;
const PERCENT_WIDTH: f32 = 52.;
const RING_SIZE: f32 = 72.;
const RING_WIDTH: f32 = 5.;
const FULL_RING: f32 = 0.995;

pub(crate) fn open(cx: &mut App) -> Task<gpui::Result<WindowHandle<OsdView>>> {
    let margin = cx.theme().shape.gap * 4.;
    cx.open_window(
        WindowOptions {
            titlebar: None,
            focus: false,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(WIDTH), px(HEIGHT)),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.osd".into(),
                layer: Layer::Overlay,
                anchor: Anchor::BOTTOM,
                margin: Some((px(0.), px(0.), px(margin), px(0.))),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            inactive_frame_interval: None,
            ..Default::default()
        },
        |window, cx| cx.new(|_| OsdView::new(window)),
    )
}

pub(crate) struct OsdView;

impl OsdView {
    fn new(window: &mut Window) -> Self {
        window.set_input_region(Some(&[]));
        Self
    }
}

pub(crate) fn caption(osd: &Osd) -> Option<SharedString> {
    let text = match osd {
        Osd::Battery { event, .. } => match event {
            BatteryEvent::Plugged => Msg::OsdCharging,
            BatteryEvent::Unplugged => Msg::OsdOnBattery,
            BatteryEvent::Low => Msg::OsdLowBattery,
            BatteryEvent::Critical => Msg::OsdBatteryCritical,
        },
        Osd::CapsLock(true) => Msg::OsdCapsLockOn,
        Osd::CapsLock(false) => Msg::OsdCapsLockOff,
        Osd::MicMute(true) => Msg::OsdMicMuted,
        Osd::MicMute(false) => Msg::OsdMicOn,
        Osd::Volume { .. } | Osd::Brightness(_) | Osd::Layout { .. } => return None,
    };
    Some(tr(text).into())
}

pub(crate) fn percent(level: f32) -> String {
    let p = (level * 100.).round();
    format!("{}%", if p.is_nan() || p < 0. { 0. } else { p })
}

fn fill_fraction(level: f32) -> f32 {
    if level.is_nan() {
        0.
    } else {
        level.clamp(0., 1.)
    }
}

fn card_box(t: &Theme) -> Div {
    pill(t)
        .gap(px(t.shape.gap * 2.))
        .px(px(t.shape.padding * 2.))
        .py(px(t.shape.padding * 1.5))
}

fn level_card(
    t: &Theme,
    id: &'static str,
    icon_path: &'static str,
    level: f32,
    muted: bool,
    line_height: Pixels,
) -> Div {
    let p = t.palette;
    card_box(t)
        .w(px(BAR_CARD_WIDTH))
        .child(icon(icon_path, p.foreground))
        .child(
            div()
                .flex_1()
                .h(px(BAR_HEIGHT))
                .rounded_full()
                .bg(p.border)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(fill_fraction(level)))
                        .rounded_full()
                        .bg(p.primary)
                        .when(muted, |d| d.opacity(0.5)),
                ),
        )
        .child(
            div()
                .w(px(PERCENT_WIDTH))
                .flex_none()
                .flex()
                .justify_end()
                .child(rolling(id, &percent(level), line_height)),
        )
}

fn stroke_arc(window: &mut Window, bounds: Bounds<Pixels>, frac: f32, color: Hsla) {
    if frac <= 0. {
        return;
    }
    let c = bounds.center();
    let r = px((RING_SIZE - RING_WIDTH) / 2.);
    let at = |deg: f32| {
        let a = deg.to_radians();
        point(c.x + r * a.sin(), c.y - r * a.cos())
    };
    let radii = point(r, r);
    let mut b = gpui::PathBuilder::stroke(px(RING_WIDTH));
    b.move_to(at(0.));
    if frac >= FULL_RING {
        b.arc_to(radii, px(0.), false, true, at(180.));
        b.arc_to(radii, px(0.), false, true, at(0.));
    } else {
        b.arc_to(radii, px(0.), frac > 0.5, true, at(frac * 360.));
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

fn battery_card(
    t: &Theme,
    osd: &Osd,
    percent_value: f64,
    event: BatteryEvent,
    line_height: Pixels,
) -> Div {
    let p = t.palette;
    let frac = fill_fraction(percent_value as f32 / 100.);
    let arc = match event {
        BatteryEvent::Low | BatteryEvent::Critical => p.destructive,
        BatteryEvent::Plugged | BatteryEvent::Unplugged => p.primary,
    };
    let glyph = if event == BatteryEvent::Plugged {
        "icons/battery-charging.svg"
    } else {
        "icons/battery.svg"
    };
    let ring = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            stroke_arc(window, bounds, 1., p.border);
            stroke_arc(window, bounds, frac, arc);
        },
    )
    .absolute()
    .size_full();
    card_box(t)
        .flex_col()
        .child(
            div()
                .relative()
                .size(px(RING_SIZE))
                .flex()
                .items_center()
                .justify_center()
                .child(ring)
                .child(icon(glyph, p.foreground)),
        )
        .children(caption(osd))
        .child(rolling("battery", &percent(frac), line_height))
}

fn render_card(t: &Theme, osd: &Osd, line_height: Pixels) -> AnyElement {
    let p = t.palette;
    match osd {
        Osd::Volume { level, muted } => {
            let glyph = if *muted {
                "icons/volume-mute.svg"
            } else {
                "icons/volume.svg"
            };
            level_card(t, "volume", glyph, *level, *muted, line_height).into_any_element()
        }
        Osd::Brightness(level) => level_card(
            t,
            "brightness",
            "icons/brightness.svg",
            *level,
            false,
            line_height,
        )
        .into_any_element(),
        Osd::Battery { percent, event } => {
            battery_card(t, osd, *percent, *event, line_height).into_any_element()
        }
        Osd::Layout { name, code } => card_box(t)
            .flex_col()
            .child(icon("icons/keyboard.svg", p.foreground))
            .child(name.clone())
            .child(div().text_color(p.muted_foreground).child(code.clone()))
            .into_any_element(),
        Osd::CapsLock(on) => {
            let color = if *on { p.primary } else { p.muted_foreground };
            card_box(t)
                .child(icon("icons/caps-lock.svg", color))
                .children(caption(osd))
                .into_any_element()
        }
        Osd::MicMute(muted) => {
            let (glyph, color) = if *muted {
                ("icons/mic-off.svg", p.foreground)
            } else {
                ("icons/mic.svg", p.muted_foreground)
            };
            card_box(t)
                .child(icon(glyph, color))
                .children(caption(osd))
                .into_any_element()
        }
    }
}

impl Render for OsdView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let card = cx
            .global::<Service>()
            .state
            .card()
            .map(|osd| render_card(&t, osd, window.line_height()));
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .items_center()
            .text_color(t.palette.foreground)
            .font_features(tabular_figures())
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            .children(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captions() {
        let battery = |event| Osd::Battery {
            percent: 50.,
            event,
        };
        let rows = [
            (battery(BatteryEvent::Plugged), Some("Charging")),
            (battery(BatteryEvent::Unplugged), Some("On battery")),
            (battery(BatteryEvent::Low), Some("Low battery")),
            (battery(BatteryEvent::Critical), Some("Battery critical")),
            (Osd::CapsLock(true), Some("Caps Lock on")),
            (Osd::CapsLock(false), Some("Caps Lock off")),
            (Osd::MicMute(true), Some("Microphone muted")),
            (Osd::MicMute(false), Some("Microphone on")),
            (Osd::Brightness(0.5), None),
            (
                Osd::Volume {
                    level: 0.5,
                    muted: false,
                },
                None,
            ),
            (
                Osd::Layout {
                    name: "a".into(),
                    code: "b".into(),
                },
                None,
            ),
        ];
        for (osd, want) in rows {
            assert_eq!(caption(&osd).as_deref(), want, "{osd:?}");
        }
    }

    #[test]
    fn captions_spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(
                caption(&Osd::CapsLock(true)).as_deref(),
                Some("Bloq Mayús activado")
            );
            assert_eq!(
                caption(&Osd::MicMute(true)).as_deref(),
                Some("Micrófono silenciado")
            );
        });
    }

    #[test]
    fn percent_text() {
        assert_eq!(percent(0.62), "62%");
        assert_eq!(percent(1.3), "130%");
        assert_eq!(percent(0.0), "0%");
        assert_eq!(percent(f32::NAN), "0%");
        assert_eq!(percent(-0.1), "0%");
    }
}
