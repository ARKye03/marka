use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

pub struct Assets;

const ICONS: &[(&str, &[u8])] = &[
    (
        "icons/activity.svg",
        include_bytes!("../assets/icons/activity.svg"),
    ),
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
    ("icons/wifi.svg", include_bytes!("../assets/icons/wifi.svg")),
    (
        "icons/bluetooth.svg",
        include_bytes!("../assets/icons/bluetooth.svg"),
    ),
    (
        "icons/bt-headset.svg",
        include_bytes!("../assets/icons/bt-headset.svg"),
    ),
    (
        "icons/bt-headphones.svg",
        include_bytes!("../assets/icons/bt-headphones.svg"),
    ),
    (
        "icons/bt-speaker.svg",
        include_bytes!("../assets/icons/bt-speaker.svg"),
    ),
    (
        "icons/bt-keyboard.svg",
        include_bytes!("../assets/icons/bt-keyboard.svg"),
    ),
    (
        "icons/bt-mouse.svg",
        include_bytes!("../assets/icons/bt-mouse.svg"),
    ),
    (
        "icons/bt-gamepad.svg",
        include_bytes!("../assets/icons/bt-gamepad.svg"),
    ),
    (
        "icons/bt-phone.svg",
        include_bytes!("../assets/icons/bt-phone.svg"),
    ),
    (
        "icons/bt-computer.svg",
        include_bytes!("../assets/icons/bt-computer.svg"),
    ),
    (
        "icons/bt-scan.svg",
        include_bytes!("../assets/icons/bt-scan.svg"),
    ),
    ("icons/more.svg", include_bytes!("../assets/icons/more.svg")),
    (
        "icons/spinner.svg",
        include_bytes!("../assets/icons/spinner.svg"),
    ),
    (
        "icons/clipboard.svg",
        include_bytes!("../assets/icons/clipboard.svg"),
    ),
    (
        "icons/calendar.svg",
        include_bytes!("../assets/icons/calendar.svg"),
    ),
    (
        "icons/night.svg",
        include_bytes!("../assets/icons/night.svg"),
    ),
    ("icons/sun.svg", include_bytes!("../assets/icons/sun.svg")),
    ("icons/moon.svg", include_bytes!("../assets/icons/moon.svg")),
    (
        "icons/coffee.svg",
        include_bytes!("../assets/icons/coffee.svg"),
    ),
    (
        "icons/chevron-right.svg",
        include_bytes!("../assets/icons/chevron-right.svg"),
    ),
    (
        "icons/chevron-left.svg",
        include_bytes!("../assets/icons/chevron-left.svg"),
    ),
    (
        "icons/brightness.svg",
        include_bytes!("../assets/icons/brightness.svg"),
    ),
    (
        "icons/battery.svg",
        include_bytes!("../assets/icons/battery.svg"),
    ),
    (
        "icons/battery-charging.svg",
        include_bytes!("../assets/icons/battery-charging.svg"),
    ),
    (
        "icons/profile-saver.svg",
        include_bytes!("../assets/icons/profile-saver.svg"),
    ),
    (
        "icons/profile-balanced.svg",
        include_bytes!("../assets/icons/profile-balanced.svg"),
    ),
    (
        "icons/profile-performance.svg",
        include_bytes!("../assets/icons/profile-performance.svg"),
    ),
    ("icons/lock.svg", include_bytes!("../assets/icons/lock.svg")),
    (
        "icons/pipette.svg",
        include_bytes!("../assets/icons/pipette.svg"),
    ),
    (
        "icons/logout.svg",
        include_bytes!("../assets/icons/logout.svg"),
    ),
    (
        "icons/reboot.svg",
        include_bytes!("../assets/icons/reboot.svg"),
    ),
    (
        "icons/suspend.svg",
        include_bytes!("../assets/icons/suspend.svg"),
    ),
    (
        "icons/hibernate.svg",
        include_bytes!("../assets/icons/hibernate.svg"),
    ),
    (
        "icons/check.svg",
        include_bytes!("../assets/icons/check.svg"),
    ),
    (
        "icons/close.svg",
        include_bytes!("../assets/icons/close.svg"),
    ),
    ("icons/pin.svg", include_bytes!("../assets/icons/pin.svg")),
    (
        "icons/image.svg",
        include_bytes!("../assets/icons/image.svg"),
    ),
    ("icons/user.svg", include_bytes!("../assets/icons/user.svg")),
    ("icons/bell.svg", include_bytes!("../assets/icons/bell.svg")),
    (
        "icons/trash.svg",
        include_bytes!("../assets/icons/trash.svg"),
    ),
    (
        "icons/volume-mute.svg",
        include_bytes!("../assets/icons/volume-mute.svg"),
    ),
    (
        "icons/volume-low.svg",
        include_bytes!("../assets/icons/volume-low.svg"),
    ),
    ("icons/mic.svg", include_bytes!("../assets/icons/mic.svg")),
    (
        "icons/mic-off.svg",
        include_bytes!("../assets/icons/mic-off.svg"),
    ),
    (
        "icons/camera.svg",
        include_bytes!("../assets/icons/camera.svg"),
    ),
    ("icons/swap.svg", include_bytes!("../assets/icons/swap.svg")),
    (
        "icons/caps-lock.svg",
        include_bytes!("../assets/icons/caps-lock.svg"),
    ),
    (
        "icons/keyboard.svg",
        include_bytes!("../assets/icons/keyboard.svg"),
    ),
    (
        "icons/wifi-1.svg",
        include_bytes!("../assets/icons/wifi-1.svg"),
    ),
    (
        "icons/wifi-2.svg",
        include_bytes!("../assets/icons/wifi-2.svg"),
    ),
    (
        "icons/wifi-3.svg",
        include_bytes!("../assets/icons/wifi-3.svg"),
    ),
    (
        "icons/wifi-4.svg",
        include_bytes!("../assets/icons/wifi-4.svg"),
    ),
    (
        "icons/wifi-off.svg",
        include_bytes!("../assets/icons/wifi-off.svg"),
    ),
    (
        "icons/ethernet.svg",
        include_bytes!("../assets/icons/ethernet.svg"),
    ),
    ("icons/vpn.svg", include_bytes!("../assets/icons/vpn.svg")),
    (
        "icons/airplane.svg",
        include_bytes!("../assets/icons/airplane.svg"),
    ),
    (
        "icons/refresh.svg",
        include_bytes!("../assets/icons/refresh.svg"),
    ),
    (
        "icons/timer.svg",
        include_bytes!("../assets/icons/timer.svg"),
    ),
    (
        "icons/record.svg",
        include_bytes!("../assets/icons/record.svg"),
    ),
    (
        "icons/capture-screen.svg",
        include_bytes!("../assets/icons/capture-screen.svg"),
    ),
    (
        "icons/capture-window.svg",
        include_bytes!("../assets/icons/capture-window.svg"),
    ),
    (
        "icons/emoji.svg",
        include_bytes!("../assets/icons/emoji.svg"),
    ),
    (
        "icons/capture-region.svg",
        include_bytes!("../assets/icons/capture-region.svg"),
    ),
    (
        "icons/record-screen.svg",
        include_bytes!("../assets/icons/record-screen.svg"),
    ),
    (
        "icons/record-region.svg",
        include_bytes!("../assets/icons/record-region.svg"),
    ),
    ("icons/play.svg", include_bytes!("../assets/icons/play.svg")),
    (
        "icons/pause.svg",
        include_bytes!("../assets/icons/pause.svg"),
    ),
    (
        "icons/previous.svg",
        include_bytes!("../assets/icons/previous.svg"),
    ),
    ("icons/next.svg", include_bytes!("../assets/icons/next.svg")),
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
            "icons/wifi.svg",
            "icons/bluetooth.svg",
            "icons/clipboard.svg",
            "icons/calendar.svg",
            "icons/night.svg",
            "icons/sun.svg",
            "icons/moon.svg",
            "icons/coffee.svg",
            "icons/chevron-right.svg",
            "icons/chevron-left.svg",
            "icons/brightness.svg",
            "icons/battery.svg",
            "icons/battery-charging.svg",
            "icons/profile-saver.svg",
            "icons/profile-balanced.svg",
            "icons/profile-performance.svg",
            "icons/lock.svg",
            "icons/pipette.svg",
            "icons/logout.svg",
            "icons/reboot.svg",
            "icons/suspend.svg",
            "icons/hibernate.svg",
            "icons/check.svg",
            "icons/close.svg",
            "icons/pin.svg",
            "icons/image.svg",
            "icons/user.svg",
            "icons/bell.svg",
            "icons/trash.svg",
            "icons/volume-mute.svg",
            "icons/volume-low.svg",
            "icons/mic.svg",
            "icons/mic-off.svg",
            "icons/camera.svg",
            "icons/swap.svg",
            "icons/caps-lock.svg",
            "icons/keyboard.svg",
            "icons/wifi-1.svg",
            "icons/wifi-2.svg",
            "icons/wifi-3.svg",
            "icons/wifi-4.svg",
            "icons/wifi-off.svg",
            "icons/ethernet.svg",
            "icons/vpn.svg",
            "icons/airplane.svg",
            "icons/refresh.svg",
            "icons/bt-headset.svg",
            "icons/bt-headphones.svg",
            "icons/bt-speaker.svg",
            "icons/bt-keyboard.svg",
            "icons/bt-mouse.svg",
            "icons/bt-gamepad.svg",
            "icons/bt-phone.svg",
            "icons/bt-computer.svg",
            "icons/bt-scan.svg",
            "icons/more.svg",
            "icons/spinner.svg",
            "icons/timer.svg",
            "icons/record.svg",
            "icons/capture-screen.svg",
            "icons/capture-window.svg",
            "icons/emoji.svg",
            "icons/capture-region.svg",
            "icons/record-screen.svg",
            "icons/record-region.svg",
            "icons/play.svg",
            "icons/pause.svg",
            "icons/previous.svg",
            "icons/next.svg",
            "icons/activity.svg",
        ];
        for p in WORKSPACE_ICONS.iter().chain(stubs.iter()) {
            assert!(matches!(Assets.load(p), Ok(Some(_))), "missing {p}");
        }
        assert!(matches!(Assets.load("icons/nope.svg"), Ok(None)));
    }
}
