use gpui::{App, IntoElement, SharedString, div, prelude::*, px};
use marka_i18n::{Msg, tr};
use marka_settings::{Language, Mode};
use marka_ui::segmented::segmented;
use marka_ui::settings_store;
use marka_ui::theme::{self, Theme, ThemeDef};

pub(crate) fn select_theme(cx: &mut App, def: &ThemeDef) {
    settings_store::update(cx, |s| s.theme = def.id.to_string());
    let mode = settings_store::settings(cx).mode;
    theme::apply(cx, def, mode);
}

pub(crate) fn select_mode(cx: &mut App, mode: Mode) {
    settings_store::update(cx, |s| s.mode = mode);
    theme::set_mode(cx, mode);
}

pub(crate) fn set_language(cx: &mut App, language: Language) {
    settings_store::update(cx, |s| s.language = language);
}

fn modes(t: &Theme) -> Vec<(Mode, &'static str, SharedString)> {
    [
        (
            Mode::Light,
            "icons/sun.svg",
            SharedString::from(tr(Msg::PrefsAppearanceLight)),
        ),
        (
            Mode::Dark,
            "icons/moon.svg",
            SharedString::from(tr(Msg::PrefsAppearanceDark)),
        ),
    ]
    .into_iter()
    .filter(|(m, ..)| t.only.is_none_or(|only| only == *m))
    .collect()
}

pub(crate) fn render(themes: &[ThemeDef], t: &Theme, cx: &App) -> impl IntoElement {
    let p = t.palette;
    let rows = themes.iter().map(|def| {
        let active = def.id == t.id;
        let selected = def.clone();
        div()
            .id(def.id.clone())
            .flex_none()
            .p(px(t.shape.padding))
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
            .on_click(move |_, _, cx| select_theme(cx, &selected))
            .child(def.name.clone())
    });
    let label = |text: &'static str| {
        div()
            .flex_none()
            .text_xs()
            .text_color(p.muted_foreground)
            .child(text)
    };
    div()
        .flex()
        .flex_col()
        .gap(px(t.shape.gap))
        .child(label(tr(Msg::PrefsAppearanceMode)))
        .child(segmented(
            t,
            "mode",
            modes(t),
            Some(t.mode),
            |mode, _, cx| select_mode(cx, mode),
        ))
        .child(label(tr(Msg::PrefsAppearanceLanguage)))
        .child(segmented(
            t,
            "language",
            [
                (Language::Auto, "Auto"),
                (Language::En, "English"),
                (Language::Es, "Español"),
            ]
            .map(|(l, text)| (l, "icons/keyboard.svg", SharedString::from(text)))
            .to_vec(),
            Some(settings_store::settings(cx).language),
            |l, _, cx| set_language(cx, l),
        ))
        .child(label(tr(Msg::PrefsAppearanceTheme)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(t.shape.padding))
                .children(rows),
        )
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_settings::{Language, Settings};
    use marka_ui::theme::{ActiveTheme, builtin, parse};

    use super::*;
    use crate::pages::test_util::init;

    #[test]
    fn single_mode_theme_hides_other_mode() {
        let def = parse("x", "[light]\nprimary = \"#ff0000\"").unwrap();
        let t = Theme::new(&def, Mode::Light);
        let shown: Vec<Mode> = modes(&t).into_iter().map(|(m, ..)| m).collect();
        assert_eq!(shown, [Mode::Light]);
        let both = Theme::new(builtin(), Mode::Dark);
        assert_eq!(modes(&both).len(), 2);
    }

    #[gpui::test]
    fn set_language_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            set_language(cx, Language::En);
        });
        assert_eq!(
            Settings::load(&dir.path().join("settings.toml")).language,
            Language::En
        );
    }

    #[gpui::test]
    fn select_theme_and_mode_apply_and_persist(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            let def = parse(
                "nord",
                "[light]\nprimary = \"#ff0000\"\n[dark]\nprimary = \"#00ff00\"",
            )
            .unwrap();
            select_theme(cx, &def);
            assert_eq!(cx.theme().id, "nord");
            select_mode(cx, Mode::Light);
            assert_eq!(cx.theme().mode, Mode::Light);
        });
        let saved = Settings::load(&dir.path().join("settings.toml"));
        assert_eq!(saved.theme, "nord");
        assert_eq!(saved.mode, Mode::Light);
    }
}
