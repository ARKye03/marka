use nix::unistd::{User, getuid};

/// Login name of the real uid, so PAM never trusts a spoofable `$USER`.
pub fn uid_name() -> Option<String> {
    User::from_uid(getuid()).ok().flatten().map(|u| u.name)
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
    fn uid_name_beats_env() {
        let s = |v: &str| Some(v.to_string());
        assert_eq!(pick(s("alice"), s("mallory")), s("alice"));
        assert_eq!(pick(None, s("bob")), s("bob"));
        assert_eq!(pick(s(""), s("bob")), s("bob"));
        assert_eq!(pick(None, s("")), None);
        assert_eq!(pick(None, None), None);
    }
}
