#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    Main,
    Network,
    Bluetooth,
    Audio,
    NightLight,
    Settings,
    Theme,
}

impl Page {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Page::Main => "",
            Page::Network => "Wi-Fi",
            Page::Bluetooth => "Bluetooth",
            Page::Audio => "Audio",
            Page::NightLight => "Night Light",
            Page::Settings => "Settings",
            Page::Theme => "Theme",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        assert_eq!(Page::Main.title(), "");
        assert_eq!(Page::Network.title(), "Wi-Fi");
        assert_eq!(Page::Bluetooth.title(), "Bluetooth");
        assert_eq!(Page::Audio.title(), "Audio");
        assert_eq!(Page::NightLight.title(), "Night Light");
        assert_eq!(Page::Settings.title(), "Settings");
        assert_eq!(Page::Theme.title(), "Theme");
    }
}
