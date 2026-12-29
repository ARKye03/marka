use nix::unistd::{User, getuid};

/// Login name of the real uid, so PAM never trusts a spoofable `$USER`.
pub fn uid_name() -> Option<String> {
    User::from_uid(getuid())
        .ok()
        .flatten()
        .and_then(|u| intact(u.name))
}

/// nix decodes names lossily; a mangled one would lock the session for a user PAM can't find.
fn intact(name: String) -> Option<String> {
    (!name.contains(char::REPLACEMENT_CHARACTER)).then_some(name)
}

/// The uid's name wins; `$USER` only when the lookup fails.
pub fn pick(uid_name: Option<String>, env_user: Option<String>) -> Option<String> {
    uid_name
        .filter(|u| !u.is_empty())
        .or_else(|| env_user.filter(|u| !u.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uid_name_matches_id_un() {
        let out = std::process::Command::new("id")
            .arg("-un")
            .output()
            .unwrap();
        assert!(out.status.success());
        let name = String::from_utf8(out.stdout).unwrap();
        assert_eq!(uid_name().as_deref(), Some(name.trim()));
    }

    #[test]
    fn mangled_name_is_rejected() {
        let lossy = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        assert_eq!(intact(lossy(b"ren\xe9")), None);
        assert_eq!(intact(lossy("rené".as_bytes())), Some("rené".into()));
    }

    #[test]
    fn uid_name_beats_env() {
        let s = |v: &str| Some(v.to_string());
        assert_eq!(pick(s("alice"), s("mallory")), s("alice"));
        assert_eq!(pick(None, s("bob")), s("bob"));
        assert_eq!(pick(s(""), s("bob")), s("bob"));
        assert_eq!(pick(None, s("")), None);
        assert_eq!(pick(None, None), None);
    }
}
