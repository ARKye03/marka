use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

pub struct Assets;

const ICONS: &[(&str, &[u8])] = &[
    (
        "icons/terminal.svg",
        include_bytes!("../assets/icons/terminal.svg"),
    ),
    (
        "icons/browser.svg",
        include_bytes!("../assets/icons/browser.svg"),
    ),
    ("icons/code.svg", include_bytes!("../assets/icons/code.svg")),
    (
        "icons/explorer.svg",
        include_bytes!("../assets/icons/explorer.svg"),
    ),
    (
        "icons/social.svg",
        include_bytes!("../assets/icons/social.svg"),
    ),
    ("icons/docs.svg", include_bytes!("../assets/icons/docs.svg")),
    (
        "icons/media.svg",
        include_bytes!("../assets/icons/media.svg"),
    ),
    (
        "icons/settings.svg",
        include_bytes!("../assets/icons/settings.svg"),
    ),
    (
        "icons/gaming.svg",
        include_bytes!("../assets/icons/gaming.svg"),
    ),
    ("icons/apps.svg", include_bytes!("../assets/icons/apps.svg")),
    ("icons/tray.svg", include_bytes!("../assets/icons/tray.svg")),
    (
        "icons/volume.svg",
        include_bytes!("../assets/icons/volume.svg"),
    ),
    (
        "icons/power.svg",
        include_bytes!("../assets/icons/power.svg"),
    ),
];

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::WORKSPACE_ICONS;

    #[test]
    fn every_listed_icon_is_embedded() {
        let stubs = [
            "icons/apps.svg",
            "icons/tray.svg",
            "icons/volume.svg",
            "icons/power.svg",
        ];
        for p in WORKSPACE_ICONS.iter().chain(stubs.iter()) {
            assert!(matches!(Assets.load(p), Ok(Some(_))), "missing {p}");
        }
        assert!(matches!(Assets.load("icons/nope.svg"), Ok(None)));
    }
}
