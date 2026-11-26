pub(crate) fn device_icon(icon: Option<&str>) -> &'static str {
    match icon {
        Some("audio-headset") => "icons/bt-headset.svg",
        Some("audio-headphones") => "icons/bt-headphones.svg",
        Some("audio-card") => "icons/bt-speaker.svg",
        Some("input-keyboard") => "icons/bt-keyboard.svg",
        Some("input-mouse") => "icons/bt-mouse.svg",
        Some("input-gaming") => "icons/bt-gamepad.svg",
        Some("phone") => "icons/bt-phone.svg",
        Some("computer") => "icons/bt-computer.svg",
        _ => "icons/bluetooth.svg",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_icon_table() {
        let cases = [
            ("audio-headset", "icons/bt-headset.svg"),
            ("audio-headphones", "icons/bt-headphones.svg"),
            ("audio-card", "icons/bt-speaker.svg"),
            ("input-keyboard", "icons/bt-keyboard.svg"),
            ("input-mouse", "icons/bt-mouse.svg"),
            ("input-gaming", "icons/bt-gamepad.svg"),
            ("phone", "icons/bt-phone.svg"),
            ("computer", "icons/bt-computer.svg"),
            ("printer", "icons/bluetooth.svg"),
        ];
        for (name, want) in cases {
            assert_eq!(device_icon(Some(name)), want, "{name}");
        }
        assert_eq!(device_icon(None), "icons/bluetooth.svg");
    }
}
