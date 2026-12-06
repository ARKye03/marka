use marka_i18n::{Msg, tr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    Main,
    Network,
    Bluetooth,
    Audio,
    NightLight,
}

impl Page {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Page::Main => "",
            Page::Network => tr(Msg::QuickmenuWifi),
            Page::Bluetooth => tr(Msg::QuickmenuBluetooth),
            Page::Audio => tr(Msg::QuickmenuAudio),
            Page::NightLight => tr(Msg::QuickmenuNightLight),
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
    }

    #[test]
    fn titles_follow_language() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(Page::NightLight.title(), "Luz nocturna");
        });
    }
}
