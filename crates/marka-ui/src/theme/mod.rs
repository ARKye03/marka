use gpui::{App, Global, SharedString};
use marka_settings::Mode;

pub mod def;
pub mod discover;

pub use def::{Palette, Shape, ThemeDef, builtin, builtins, parse};
pub use discover::{discover, discover_in, find_in, themes_dir, themes_dir_from};

pub const BAR_HEIGHT: f32 = 40.;
pub const ICON: f32 = 20.;
pub const WS_ITEM_W: f32 = 32.;
pub const WS_ITEM_GAP: f32 = 5.;
pub const UNDERLINE_H: f32 = 3.;

pub const WORKSPACE_ICONS: [&str; 9] = [
    "icons/terminal.svg",
    "icons/browser.svg",
    "icons/code.svg",
    "icons/explorer.svg",
    "icons/social.svg",
    "icons/docs.svg",
    "icons/media.svg",
    "icons/settings.svg",
    "icons/gaming.svg",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub id: SharedString,
    pub mode: Mode,
    pub palette: Palette,
    pub shape: Shape,
    pub font: Option<SharedString>,
    /// Set when the theme defines only this mode; the other can't be picked.
    pub only: Option<Mode>,
    light: Palette,
    dark: Palette,
}

impl Global for Theme {}

impl Theme {
    pub fn new(def: &ThemeDef, mode: Mode) -> Self {
        let mode = def.only.unwrap_or(mode);
        Self {
            id: def.id.clone(),
            mode,
            palette: def.palette(mode),
            shape: def.shape,
            font: def.font.clone(),
            only: def.only,
            light: def.light,
            dark: def.dark,
        }
    }

    pub fn with_mode(&self, mode: Mode) -> Self {
        let mode = self.only.unwrap_or(mode);
        Self {
            mode,
            palette: match mode {
                Mode::Light => self.light,
                Mode::Dark => self.dark,
            },
            ..self.clone()
        }
    }
}

pub trait ActiveTheme {
    fn theme(&self) -> &Theme;
}

impl ActiveTheme for App {
    fn theme(&self) -> &Theme {
        self.global::<Theme>()
    }
}

pub fn apply(cx: &mut App, def: &ThemeDef, mode: Mode) {
    cx.set_global(Theme::new(def, mode));
    cx.refresh_windows();
}

/// Switches the active theme's mode without re-reading it from disk.
pub fn set_mode(cx: &mut App, mode: Mode) {
    let theme = cx.theme().with_mode(mode);
    cx.set_global(theme);
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_new_picks_mode() {
        let def = builtin();
        let t = Theme::new(def, Mode::Light);
        assert_eq!(t.palette, def.light);
        assert_eq!(t.id, "mocha");
    }

    #[test]
    fn with_mode_switches_palette_and_keeps_rest() {
        let def = builtin();
        let t = Theme::new(def, Mode::Light).with_mode(Mode::Dark);
        assert_eq!(t.mode, Mode::Dark);
        assert_eq!(t.palette, def.dark);
        assert_eq!(t.id, "mocha");
        assert_eq!(t.shape, def.shape);
        assert_eq!(t.with_mode(Mode::Light), Theme::new(def, Mode::Light));
    }

    #[test]
    fn single_mode_theme_ignores_other_mode() {
        let def = parse("x", "[light]\nprimary = \"#ff0000\"").unwrap();
        let t = Theme::new(&def, Mode::Dark);
        assert_eq!(t.mode, Mode::Light);
        assert_eq!(t.with_mode(Mode::Dark).mode, Mode::Light);
    }
}
