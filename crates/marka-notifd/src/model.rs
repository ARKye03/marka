use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use crate::markup::{Markup, Span};

pub const SUMMARY_MAX: usize = 200;
pub const BODY_MAX: usize = 2000;
pub const ACTIONS_MAX: usize = 3;
/// Display strings (app name, action labels) are truncated to this many chars.
pub const LABEL_MAX: usize = 64;
/// Identifiers that can't be truncated meaningfully are dropped past these.
pub const KEY_MAX: usize = 256;
pub const NAME_MAX: usize = 256;
pub const PATH_MAX: usize = 4096;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(5000);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Urgency {
    Low,
    #[default]
    Normal,
    Critical,
}

impl Urgency {
    pub fn from_byte(b: u8) -> Self {
        match b {
            0 => Self::Low,
            2 => Self::Critical,
            _ => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumb {
    pub width: u32,
    pub height: u32,
    pub bgra: Arc<[u8]>,
}

/// Client-named files never stay paths: they are thumbnailed on arrival.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Icon {
    #[default]
    None,
    Themed(String),
    Thumb(Thumb),
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SoundReq {
    #[default]
    Default,
    File(PathBuf),
    Named(String),
    Suppressed,
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    Expired = 1,
    Dismissed = 2,
    Call = 3,
    Undefined = 4,
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub id: u32,
    pub app_name: String,
    pub app_icon: Icon,
    pub image: Icon,
    pub summary: String,
    pub body: Markup,
    pub actions: Vec<(String, String)>,
    pub urgency: Urgency,
    pub time: i64,
    pub expire_timeout: i32,
    pub transient: bool,
    pub resident: bool,
    pub sound: SoundReq,
    pub desktop_entry: Option<String>,
    /// The systemd unit of the process that sent it, as systemd escapes it.
    pub sender_unit: Option<String>,
}

impl Notification {
    /// Only `image` thumbnails are persisted; with no `image`, an `app_icon` one renders the same there.
    pub fn promote_app_icon_thumb(&mut self) {
        if self.image == Icon::None && matches!(self.app_icon, Icon::Thumb(_)) {
            self.image = std::mem::take(&mut self.app_icon);
        }
    }
}

/// A bare freedesktop icon or desktop-entry name: never a path.
/// Icon-theme lookups join the name onto theme dirs, so `/` or `..` would escape them.
pub fn is_icon_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= NAME_MAX
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// `None` means the popup stays until dismissed.
pub fn popup_timeout(urgency: Urgency, expire_timeout: i32) -> Option<Duration> {
    match u64::try_from(expire_timeout) {
        Ok(ms) if ms > 0 => Some(Duration::from_millis(ms)),
        _ if urgency == Urgency::Critical => None,
        _ => Some(DEFAULT_TIMEOUT),
    }
}

/// The first `default` action is always kept; only non-default ones count toward the cap.
/// Pairs with an overlong key are dropped: a truncated key would invoke an action the app never offered.
pub fn actions_from_flat(flat: &[String]) -> Vec<(String, String)> {
    let mut has_default = false;
    let mut others = 0;
    flat.as_chunks::<2>()
        .0
        .iter()
        .filter(|p| p[0].len() <= KEY_MAX)
        .filter(|p| {
            if p[0] == "default" {
                return !std::mem::replace(&mut has_default, true);
            }
            others += 1;
            others <= ACTIONS_MAX
        })
        .map(|p| (p[0].clone(), truncate_chars(&p[1], LABEL_MAX)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_timeout_rules() {
        let s = |n| Some(Duration::from_secs(n));
        assert_eq!(popup_timeout(Urgency::Normal, 3000), s(3));
        assert_eq!(popup_timeout(Urgency::Normal, -1), s(5));
        assert_eq!(popup_timeout(Urgency::Normal, 0), s(5));
        assert_eq!(popup_timeout(Urgency::Critical, 0), None);
        assert_eq!(popup_timeout(Urgency::Critical, -1), None);
        assert_eq!(popup_timeout(Urgency::Critical, 4000), s(4));
        assert_eq!(popup_timeout(Urgency::Low, -1), s(5));
    }

    #[test]
    fn truncate_on_char_boundary() {
        assert_eq!(truncate_chars(&"é".repeat(300), 200).chars().count(), 200);
        assert_eq!(truncate_chars("abc", 200), "abc");
    }

    fn flat(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn pair(a: &str, b: &str) -> (String, String) {
        (a.to_string(), b.to_string())
    }

    #[test]
    fn icon_name_rules() {
        for ok in [
            "firefox",
            "org.gnome.Nautilus",
            "dialog-information",
            "a_b+c",
            "x.desktop",
        ] {
            assert!(is_icon_name(ok), "{ok}");
        }
        for bad in [
            "",
            "/dev/zero",
            "../x",
            "..",
            "a/b",
            "a\\b",
            "a..b",
            "a b",
            "é",
            &"x".repeat(NAME_MAX + 1),
        ] {
            assert!(!is_icon_name(bad), "{bad}");
        }
    }

    #[test]
    fn actions_capped() {
        let long = "k".repeat(KEY_MAX + 1);
        let label = "é".repeat(100);
        let got = actions_from_flat(&flat(&[
            "default", "One", "default", "Two", &long, "L", "ok", &label,
        ]));
        assert_eq!(
            got,
            vec![pair("default", "One"), pair("ok", &"é".repeat(LABEL_MAX))]
        );
    }

    #[test]
    fn actions_pairs() {
        let got = actions_from_flat(&flat(&["default", "Open", "reply", "Reply", "x"]));
        assert_eq!(got, vec![pair("default", "Open"), pair("reply", "Reply")]);

        let got = actions_from_flat(&flat(&[
            "a", "A", "b", "B", "default", "D", "c", "C", "d", "D2", "e", "E",
        ]));
        assert_eq!(
            got,
            vec![
                pair("a", "A"),
                pair("b", "B"),
                pair("default", "D"),
                pair("c", "C")
            ]
        );
    }
}
