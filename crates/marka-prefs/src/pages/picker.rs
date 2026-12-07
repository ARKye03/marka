use gpui::{App, IntoElement, SharedString, div, prelude::*, px};
use marka_i18n::{Msg, tr};
use marka_settings::PickerFormat;
use marka_ui::segmented::segmented;
use marka_ui::settings_store;
use marka_ui::theme::Theme;

use super::label;

pub(crate) fn set_format(cx: &mut App, f: PickerFormat) {
    settings_store::update(cx, |s| s.picker.format = f);
}

pub(crate) fn render(t: &Theme, cx: &App) -> impl IntoElement {
    let item = |f, text: &'static str| (f, "icons/pipette.svg", SharedString::from(text));
    let items = vec![
        item(PickerFormat::Hex, "#c39e88"),
        item(PickerFormat::Rgb, "RGB"),
        item(PickerFormat::Hsl, "HSL"),
    ];
    div()
        .flex()
        .flex_col()
        .gap(px(t.shape.gap))
        .child(label(t, tr(Msg::PrefsPickerCopyFormat)))
        .child(segmented(
            t,
            "picker-format",
            items,
            Some(settings_store::settings(cx).picker.format),
            |f, _, cx| set_format(cx, f),
        ))
        .child(label(t, tr(Msg::PrefsPickerHint)))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_settings::{PickerFormat, Settings};

    use super::*;
    use crate::pages::test_util::init;

    #[gpui::test]
    fn set_format_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            set_format(cx, PickerFormat::Rgb);
        });
        assert_eq!(
            Settings::load(&dir.path().join("settings.toml"))
                .picker
                .format,
            PickerFormat::Rgb
        );
    }
}
