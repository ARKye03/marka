use marka_i18n::Lang;
use marka_settings::Language;
use marka_ui::settings_store::{init, init_language, update};

#[gpui::test]
fn language_change_refreshes(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("settings.toml"), "language = \"en\"\n").unwrap();
    cx.update(|cx| {
        init(
            cx,
            dir.path().join("settings.toml"),
            dir.path().join("dock.json"),
        );
        init_language(cx);
    });
    assert_eq!(marka_i18n::current(), Lang::En);
    cx.update(|cx| update(cx, |s| s.language = Language::Es));
    assert_eq!(marka_i18n::current(), Lang::Es);
    cx.update(|cx| update(cx, |s| s.language = Language::En));
    assert_eq!(marka_i18n::current(), Lang::En);
}
