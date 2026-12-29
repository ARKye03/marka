use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Global, RenderImage};
use image::{ImageBuffer, Rgba};
use marka_capture::desktop::{Desktop, Note};
use marka_capture::frame::Frame;
use marka_capture::wayland::Capturer;
use marka_compositor::{Compositor, Output};
use marka_i18n::{Msg, tr, trf};
use marka_system::{Clipboard, bounded};
use marka_ui::commands::register_window;
use marka_ui::window_slot::{self, WindowSlot};

use crate::overlay::{self, Overlay};

const COMP_LIMIT: Duration = Duration::from_secs(1);
const CAPTURE_LIMIT: Duration = Duration::from_secs(5);
const DBUS_LIMIT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct Picker {
    pub window: WindowSlot<Overlay>,
    pub capturing: bool,
    pub clipboard: Option<Arc<Clipboard>>,
    pub desktop: Option<Arc<Desktop>>,
}

impl Global for Picker {}

pub(crate) fn slot(cx: &mut App) -> &mut WindowSlot<Overlay> {
    &mut cx.global_mut::<Picker>().window
}

pub fn init(cx: &mut App) {
    cx.set_global(Picker::default());
    overlay::bind_keys(cx);
    register_window(cx, "colourpicker", toggle);
    cx.spawn(async move |cx| {
        let desktop = bounded(DBUS_LIMIT, Desktop::connect())
            .await
            .inspect_err(|e| log::warn!("colourpicker: desktop services unavailable: {e}"))
            .ok()
            .map(Arc::new);
        cx.update(|cx| cx.global_mut::<Picker>().desktop = desktop);
    })
    .detach();
    cx.spawn(async move |cx| {
        let clipboard = bounded(DBUS_LIMIT, Clipboard::connect())
            .await
            .inspect_err(|e| log::warn!("colourpicker: clipboard unavailable: {e}"))
            .ok()
            .map(Arc::new);
        cx.update(|cx| cx.global_mut::<Picker>().clipboard = clipboard);
    })
    .detach();
}

pub fn toggle(cx: &mut App) {
    if close(cx) || !begin_open(cx.global_mut::<Picker>()) {
        return;
    }
    cx.spawn(async move |cx| {
        let monitor = focused().await;
        let name = monitor.as_ref().map(|m| m.name.clone());
        let shot = match bounded(CAPTURE_LIMIT, Capturer::output(name, false)).await {
            Ok(frame) if frame.width > 0 && frame.height > 0 => {
                let shown = frame.clone();
                cx.background_executor()
                    .spawn(async move { render_image(&shown) })
                    .await
                    .map(|image| (frame, Arc::new(image)))
                    .ok_or_else(|| "unusable frame".to_string())
            }
            Ok(_) => Err("unusable frame".to_string()),
            Err(e) => Err(e),
        };
        cx.update(|cx| {
            cx.global_mut::<Picker>().capturing = false;
            match shot {
                Ok((frame, image)) => {
                    let opening = overlay::open(cx, frame, image, monitor.as_ref());
                    window_slot::open(cx, slot, opening, |e, cx| unavailable(cx, e.to_string()));
                }
                Err(e) => unavailable(cx, e),
            }
        });
    })
    .detach();
}

fn unavailable(cx: &mut App, body: String) {
    notify(
        cx,
        Note {
            summary: tr(Msg::ColourpickerUnavailable).into(),
            body,
            image: None,
            file_actions: false,
        },
    );
}

/// False when the overlay is open or opening, or a capture is already in flight.
pub(crate) fn begin_open(p: &mut Picker) -> bool {
    if p.capturing || p.window.is_pending() || p.window.handle().is_some() {
        return false;
    }
    p.capturing = true;
    true
}

pub(crate) fn close(cx: &mut App) -> bool {
    let handle = slot(cx).handle();
    let dismissed = handle.is_some_and(|h| h.update(cx, |o, window, _| o.dismiss(window)).is_ok());
    window_slot::close(cx, slot) || dismissed
}

pub(crate) fn copy(cx: &mut App, value: String) {
    let clipboard = cx.global::<Picker>().clipboard.clone();
    cx.spawn(async move |cx| {
        let copied = match clipboard {
            Some(c) => bounded(
                DBUS_LIMIT,
                c.put("text/plain;charset=utf-8", value.as_bytes()),
            )
            .await
            .inspect_err(|e| log::warn!("colourpicker: copy: {e}"))
            .is_ok(),
            None => false,
        };
        let (summary, body) = copy_note(copied, value);
        let note = Note {
            summary,
            body,
            image: None,
            file_actions: false,
        };
        cx.update(|cx| notify(cx, note));
    })
    .detach();
}

fn copy_note(copied: bool, value: String) -> (String, String) {
    if copied {
        (
            trf(Msg::ColourpickerCopied, &[("value", &value)]),
            String::new(),
        )
    } else {
        (tr(Msg::ColourpickerClipboardUnavailable).into(), value)
    }
}

fn notify(cx: &mut App, note: Note) {
    let Some(desktop) = cx.global::<Picker>().desktop.clone() else {
        return log::warn!("colourpicker: no notification service: {}", note.summary);
    };
    cx.spawn(async move |_| {
        if let Err(e) = bounded(DBUS_LIMIT, desktop.notify(&note)).await {
            log::warn!("colourpicker: notify: {e}");
        }
    })
    .detach();
}

async fn focused() -> Option<Output> {
    let comp = Compositor::detect()?;
    bounded(COMP_LIMIT, comp.outputs())
        .await
        .inspect_err(|e| log::warn!("colourpicker: outputs: {e}"))
        .ok()?
        .into_iter()
        .find(|o| o.focused)
}

/// GPUI renders `RenderImage` as BGRA, so the packed frame bytes go in unswapped.
pub(crate) fn render_image(frame: &Frame) -> Option<RenderImage> {
    let buf = ImageBuffer::<Rgba<u8>, _>::from_raw(frame.width, frame.height, frame.bgra_packed())?;
    Some(RenderImage::new(vec![image::Frame::new(buf)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel() -> Frame {
        Frame {
            width: 1,
            height: 1,
            stride: 4,
            format: marka_capture::frame::Format::Xrgb8888,
            bytes: vec![0; 4].into(),
        }
    }

    #[test]
    fn copy_note_spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(
                copy_note(true, "#fff".into()),
                ("Copiado #fff".into(), String::new())
            );
            assert_eq!(
                copy_note(false, "#fff".into()),
                ("Portapapeles no disponible".into(), "#fff".into())
            );
        });
    }

    #[test]
    fn second_open_while_capturing_is_ignored() {
        let mut p = Picker::default();
        assert!(begin_open(&mut p));
        assert!(!begin_open(&mut p));
    }

    #[gpui::test]
    fn open_is_ignored_while_window_opens_or_exists(cx: &mut gpui::TestAppContext) {
        let frame = pixel();
        let image = Arc::new(render_image(&frame).unwrap());
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            cx.set_global(Picker::default());
            let opening = overlay::open(cx, frame, image, None);
            window_slot::open(cx, slot, opening, |e, _| panic!("{e}"));
            assert!(slot(cx).is_pending());
            assert!(!begin_open(cx.global_mut::<Picker>()));
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(slot(cx).handle().is_some());
            assert!(!begin_open(cx.global_mut::<Picker>()));
            assert!(!cx.global::<Picker>().capturing);
            assert!(close(cx));
            assert!(!close(cx));
            assert!(begin_open(cx.global_mut::<Picker>()));
        });
    }

    #[gpui::test]
    fn picker_cancelled_before_it_reaches_the_slot_frees_the_image(cx: &mut gpui::TestAppContext) {
        let frame = pixel();
        let image = Arc::new(render_image(&frame).unwrap());
        let weak = Arc::downgrade(&image);
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            cx.set_global(Picker::default());
            let opening = overlay::open(cx, frame, image, None);
            window_slot::open(cx, slot, opening, |e, _| panic!("{e}"));
        });
        while cx.windows().is_empty() {
            assert!(cx.tick());
        }
        assert!(cx.update(|cx| slot(cx).is_pending()));
        assert!(cx.update(close));
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert!(weak.upgrade().is_none());
    }
}
