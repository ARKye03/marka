use gpui::{App, KeyBinding, actions};
use marka_bluez::{PromptKind, PromptReply};
use marka_i18n::{Msg, trf};

actions!(bluetooth_prompt, [Submit]);

pub(crate) const CONTEXT: &str = "BluetoothPrompt";

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("enter", Submit, Some(CONTEXT))]);
}

pub(crate) fn max_digits(kind: &PromptKind) -> usize {
    match kind {
        PromptKind::EnterPasskey => 6,
        PromptKind::EnterPin => 16,
        _ => 0,
    }
}

pub(crate) fn filter_digits(s: &str, max: usize) -> String {
    s.chars().filter(char::is_ascii_digit).take(max).collect()
}

pub(crate) fn reply_for(kind: &PromptKind, text: &str) -> Option<PromptReply> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    match kind {
        PromptKind::Confirm { .. } => Some(PromptReply::Accept),
        PromptKind::EnterPin if digits && text.len() <= 16 => Some(PromptReply::Pin(text.into())),
        PromptKind::EnterPasskey if digits && text.len() <= 6 => {
            text.parse().ok().map(PromptReply::Passkey)
        }
        _ => None,
    }
}

pub(crate) fn prompt_text(kind: &PromptKind, alias: &str) -> String {
    match kind {
        PromptKind::Confirm { passkey } => {
            let code = format!("{passkey:06}");
            trf(
                Msg::BluetoothPromptConfirm,
                &[("alias", &alias), ("code", &code)],
            )
        }
        PromptKind::EnterPin => trf(Msg::BluetoothPromptPin, &[("alias", &alias)]),
        PromptKind::EnterPasskey => trf(Msg::BluetoothPromptPasskey, &[("alias", &alias)]),
        PromptKind::DisplayPin { pin } => trf(
            Msg::BluetoothPromptType,
            &[("alias", &alias), ("code", pin)],
        ),
        PromptKind::DisplayPasskey { passkey, .. } => {
            let code = format!("{passkey:06}");
            trf(
                Msg::BluetoothPromptType,
                &[("alias", &alias), ("code", &code)],
            )
        }
    }
}

/// The padded passkey split after the digits already typed on the remote device.
pub(crate) fn split_entered(passkey: u32, entered: u16) -> (String, String) {
    let code = format!("{passkey:06}");
    let (done, rest) = code.split_at(usize::from(entered).min(code.len()));
    (done.into(), rest.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_digits_strips_and_caps() {
        assert_eq!(filter_digits("12a3 4", 6), "1234");
        assert_eq!(filter_digits(&"7".repeat(20), 16).len(), 16);
        assert_eq!(filter_digits("١٢٣", 6), "");
    }

    #[test]
    fn max_digits_per_kind() {
        assert_eq!(max_digits(&PromptKind::EnterPasskey), 6);
        assert_eq!(max_digits(&PromptKind::EnterPin), 16);
        assert_eq!(max_digits(&PromptKind::Confirm { passkey: 1 }), 0);
    }

    #[test]
    fn reply_for_passkey() {
        let k = PromptKind::EnterPasskey;
        assert_eq!(reply_for(&k, "123456"), Some(PromptReply::Passkey(123456)));
        assert_eq!(reply_for(&k, "000042"), Some(PromptReply::Passkey(42)));
        assert_eq!(reply_for(&k, ""), None);
        assert_eq!(reply_for(&k, "1234567"), None);
        assert_eq!(reply_for(&k, "12a"), None);
    }

    #[test]
    fn reply_for_pin() {
        let k = PromptKind::EnterPin;
        assert_eq!(reply_for(&k, "0000"), Some(PromptReply::Pin("0000".into())));
        assert_eq!(
            reply_for(&k, &"1".repeat(16)),
            Some(PromptReply::Pin("1".repeat(16)))
        );
        assert_eq!(reply_for(&k, &"1".repeat(17)), None);
        assert_eq!(reply_for(&k, ""), None);
    }

    #[test]
    fn reply_for_confirm_accepts() {
        assert_eq!(
            reply_for(&PromptKind::Confirm { passkey: 7 }, ""),
            Some(PromptReply::Accept)
        );
    }

    #[test]
    fn reply_for_display_none() {
        assert_eq!(
            reply_for(&PromptKind::DisplayPin { pin: "0000".into() }, "0000"),
            None
        );
        let k = PromptKind::DisplayPasskey {
            passkey: 1,
            entered: 0,
        };
        assert_eq!(reply_for(&k, "1"), None);
    }

    #[test]
    fn prompt_text_spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            let kind = PromptKind::Confirm { passkey: 42 };
            assert_eq!(prompt_text(&kind, "Pixel 8"), "¿Ves 000042 en Pixel 8?");
        });
    }

    #[test]
    fn prompt_text_pads() {
        let alias = "Pixel 8";
        assert_eq!(
            prompt_text(&PromptKind::Confirm { passkey: 42 }, alias),
            "Does Pixel 8 show 000042?"
        );
        assert_eq!(
            prompt_text(&PromptKind::EnterPin, alias),
            "Enter the PIN for Pixel 8"
        );
        assert_eq!(
            prompt_text(&PromptKind::EnterPasskey, alias),
            "Enter the passkey shown on Pixel 8"
        );
        assert_eq!(
            prompt_text(&PromptKind::DisplayPin { pin: "0000".into() }, alias),
            "Type 0000 on Pixel 8"
        );
        let k = PromptKind::DisplayPasskey {
            passkey: 42,
            entered: 2,
        };
        assert_eq!(prompt_text(&k, alias), "Type 000042 on Pixel 8");
    }

    #[test]
    fn split_entered_clamps() {
        assert_eq!(split_entered(123456, 2), ("12".into(), "3456".into()));
        assert_eq!(split_entered(42, 0), (String::new(), "000042".into()));
        assert_eq!(split_entered(42, 9), ("000042".into(), String::new()));
    }
}
