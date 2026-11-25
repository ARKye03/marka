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
}

impl Global for Theme {}

impl Theme {
    pub fn new(def: &ThemeDef, mode: Mode) -> Self {
        Self {
            id: def.id.clone(),
            mode,
            palette: def.palette(mode),
            shape: def.shape,
            font: def.font.clone(),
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
}
