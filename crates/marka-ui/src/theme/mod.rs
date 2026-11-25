use gpui::{Hsla, rgb};

pub mod def;
pub mod discover;

pub use def::{Palette, Shape, ThemeDef, builtin, builtins, parse};
pub use discover::{discover, discover_in, find_in, themes_dir, themes_dir_from};

pub const BAR_HEIGHT: f32 = 40.;
pub const PILL_RADIUS: f32 = 10.;
pub const PILL_PAD: f32 = 5.;
pub const GAP: f32 = 10.;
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

pub fn bg() -> Hsla {
    rgb(0x242424).into()
}

pub fn pill_bg() -> Hsla {
    rgb(0x303030).into()
}

pub fn border() -> Hsla {
    Hsla::from(rgb(0xffffff)).opacity(0.1)
}

pub fn fg() -> Hsla {
    rgb(0xffffff).into()
}

pub fn accent() -> Hsla {
    rgb(0x3584e4).into()
}

pub fn empty() -> Hsla {
    rgb(0x77767b).into()
}

/// Accent hue-rotated 90 degrees at half brightness.
pub fn occupied() -> Hsla {
    rgb(0x721d6b).into()
}
