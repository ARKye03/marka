use zeroize::Zeroizing;

use crate::NetError;

/// A Wi-Fi passphrase: zeroed on drop, with no `Debug`, `Display`, `Clone` or `Serialize`.
///
/// ```compile_fail
/// let s = marka_net::Secret::new("password".into()).unwrap();
/// let _ = format!("{:?}", s);
/// ```
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(s: String) -> Result<Secret, NetError> {
        let s = Zeroizing::new(s);
        let len = s.chars().count();
        let hex64 = len == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
        if (8..=63).contains(&len) || hex64 {
            Ok(Secret(s))
        } else {
            Err(NetError::InvalidPassword)
        }
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(s: &str) -> bool {
        Secret::new(s.into()).is_ok()
    }

    #[test]
    fn psk_validation() {
        assert_eq!(
            Secret::new("x".repeat(7)).err(),
            Some(NetError::InvalidPassword)
        );
        assert!(ok(&"x".repeat(8)));
        assert!(ok(&"x".repeat(63)));
        assert!(!ok(&"x".repeat(64)));
        assert!(ok(&"a1".repeat(32)));
        assert!(!ok(&format!("{}a", "a1".repeat(32))));
        assert!(ok("éééééééé"));
    }

    #[test]
    fn expose_returns_the_secret() {
        assert_eq!(Secret::new("hunter22".into()).unwrap().expose(), "hunter22");
    }
}
