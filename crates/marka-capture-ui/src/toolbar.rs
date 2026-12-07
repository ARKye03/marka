use gpui::{
    AnyElement, AnyView, App, AppContext as _, ClickEvent, Context, Div, IntoElement, Render,
    Window, div, prelude::*, px,
};
use marka_capture::options::{Audio, Mode, SaveTo, Timer};
use marka_i18n::{Msg, tr};
use marka_ui::popover::{menu_item, menu_label};
use marka_ui::theme::{ActiveTheme, Theme};
use marka_ui::widgets::{icon_button, icon_button_state, pill};

use crate::overlay::Overlay;
use crate::services::state;

const MODES: [(&str, &str, Mode); 5] = [
    (
        "capture-screen",
        "icons/capture-screen.svg",
        Mode::ShotScreen,
    ),
    (
        "capture-window",
        "icons/capture-window.svg",
        Mode::ShotWindow,
    ),
    (
        "capture-region",
        "icons/capture-region.svg",
        Mode::ShotRegion,
    ),
    (
        "record-screen",
        "icons/record-screen.svg",
        Mode::RecordScreen,
    ),
    (
        "record-region",
        "icons/record-region.svg",
        Mode::RecordRegion,
    ),
];

struct Tip(&'static str);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        pill(&t)
            .text_sm()
            .text_color(t.palette.foreground)
            .child(self.0)
    }
}

fn tip(text: &'static str, cx: &mut App) -> AnyView {
    cx.new(|_| Tip(text)).into()
}

fn separator(t: &Theme) -> Div {
    div()
        .w(px(t.shape.border_width))
        .h(px(18.))
        .bg(t.palette.border)
}

pub(crate) fn toolbar(o: &Overlay, t: &Theme, cx: &mut Context<Overlay>) -> impl IntoElement {
    let mut row: Vec<AnyElement> = vec![
        icon_button(
            t,
            "capture-close",
            "icons/close.svg",
            cx.listener(|this, _, window, cx| this.close(window, cx)),
        )
        .into_any_element(),
        separator(t).into_any_element(),
    ];
    for (i, (id, path, mode)) in MODES.into_iter().enumerate() {
        if i == 3 {
            row.push(separator(t).into_any_element());
        }
        let reason = o.disabled_reason(mode, cx);
        let button = icon_button_state(t, id, path, o.mode() == mode, reason.is_some());
        row.push(match reason {
            Some(why) => button.tooltip(move |_, cx| tip(why, cx)).into_any_element(),
            None => button
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_mode(mode, cx)))
                .into_any_element(),
        });
    }
    row.push(separator(t).into_any_element());
    row.push(options_button(o, t, cx).into_any_element());
    row.push(
        pill(t)
            .id("capture-go")
            .px(px(t.shape.padding * 2.))
            .bg(t.palette.primary)
            .text_color(t.palette.primary_foreground)
            .text_sm()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| this.commit(window, cx)))
            .child(if o.mode().is_record() {
                tr(Msg::CaptureButtonRecord)
            } else {
                tr(Msg::CaptureButtonCapture)
            })
            .into_any_element(),
    );
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(px(t.shape.gap * 4.))
        .flex()
        .justify_center()
        .child(pill(t).occlude().gap(px(t.shape.gap)).children(row))
}

fn options_button(o: &Overlay, t: &Theme, cx: &mut Context<Overlay>) -> impl IntoElement {
    div()
        .relative()
        .child(
            pill(t)
                .id("capture-options")
                .px(px(t.shape.padding * 2.))
                .text_sm()
                .text_color(t.palette.foreground)
                .cursor_pointer()
                .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_card(cx)))
                .child(tr(Msg::CaptureOptions)),
        )
        .when(o.card_open(), |d| d.child(options_card(o, t, cx)))
}

fn choice<V: Copy + PartialEq + 'static>(
    t: &Theme,
    cx: &mut Context<Overlay>,
    id: &'static str,
    label: &'static str,
    current: V,
    value: V,
    set: fn(&mut marka_capture::options::Options, V),
) -> impl IntoElement {
    menu_item(
        t,
        id,
        label,
        current == value,
        cx.listener(move |this, _, _, cx| this.update_options(cx, |o| set(o, value))),
    )
}

fn options_card(o: &Overlay, t: &Theme, cx: &mut Context<Overlay>) -> impl IntoElement {
    let opts = state(cx).read(cx).options.clone();
    let label = |text: &'static str| menu_label(t, text).into_any_element();
    let mut items: Vec<AnyElement> = vec![
        label(tr(Msg::CaptureSaveTo)),
        choice(
            t,
            cx,
            "save-folder",
            tr(Msg::CaptureScreenshotsFolder),
            opts.save,
            SaveTo::Folder,
            |o, v| o.save = v,
        )
        .into_any_element(),
        choice(
            t,
            cx,
            "save-clip",
            tr(Msg::CaptureClipboardOnly),
            opts.save,
            SaveTo::ClipboardOnly,
            |o, v| o.save = v,
        )
        .into_any_element(),
        label(tr(Msg::CaptureTimer)),
        choice(
            t,
            cx,
            "timer-none",
            tr(Msg::CaptureNone),
            opts.timer,
            Timer::None,
            |o, v| o.timer = v,
        )
        .into_any_element(),
        choice(t, cx, "timer-5", "5 s", opts.timer, Timer::Five, |o, v| {
            o.timer = v
        })
        .into_any_element(),
        choice(t, cx, "timer-10", "10 s", opts.timer, Timer::Ten, |o, v| {
            o.timer = v
        })
        .into_any_element(),
        menu_item(
            t,
            "show-cursor",
            tr(Msg::CaptureShowCursor),
            opts.show_cursor,
            cx.listener(|this, _, _, cx| {
                this.update_options(cx, |o| o.show_cursor = !o.show_cursor)
            }),
        )
        .into_any_element(),
    ];
    if o.mode().is_record() {
        items.push(label(tr(Msg::CaptureAudio)));
        for (id, text, value) in [
            ("audio-system", tr(Msg::CaptureAudioSystem), Audio::System),
            ("audio-mic", tr(Msg::CaptureAudioMic), Audio::Microphone),
            ("audio-none", tr(Msg::CaptureNone), Audio::None),
        ] {
            items.push(
                choice(t, cx, id, text, opts.audio, value, |o, v| o.audio = v).into_any_element(),
            );
        }
    }
    div()
        .id("capture-options-card")
        .absolute()
        .bottom_full()
        .left_0()
        .mb(px(t.shape.gap))
        .occlude()
        .whitespace_nowrap()
        .flex()
        .flex_col()
        .gap(px(t.shape.gap))
        .p(px(t.shape.padding))
        .rounded(px(t.shape.radius))
        .border(px(t.shape.border_width))
        .border_color(t.palette.border)
        .bg(t.palette.surface)
        .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_card(cx)))
        .children(items)
}
