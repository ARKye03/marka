use pam_client::conv_mock::Conversation;
use pam_client::{Context, Flag};
use std::path::Path;

pub fn service(exists: impl Fn(&Path) -> bool) -> &'static str {
    if exists(Path::new("/etc/pam.d/marka-lock")) {
        "marka-lock"
    } else {
        "login"
    }
}

pub fn authenticate(service: &str, user: &str, password: &str) -> Result<(), String> {
    let conv = Conversation::with_credentials(user, password);
    let mut ctx = Context::new(service, Some(user), conv).map_err(|e| e.to_string())?;
    ctx.authenticate(Flag::NONE).map_err(|e| e.to_string())?;
    ctx.acct_mgmt(Flag::NONE).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_prefers_own_file() {
        assert_eq!(service(|_| true), "marka-lock");
        assert_eq!(service(|_| false), "login");
    }

    #[test]
    #[ignore = "slow: pam_faildelay"]
    fn pam_rejects_wrong_password() {
        assert!(
            authenticate("login", &std::env::var("USER").unwrap(), "definitely-wrong").is_err()
        );
    }
}
