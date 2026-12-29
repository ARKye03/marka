use pam_client::{Context, ConversationHandler, ErrorCode, Flag};
use std::ffi::{CStr, CString};
use std::path::Path;

/// Answers every hidden prompt with the password, which it only borrows.
struct Conversation<'a> {
    user: &'a str,
    password: &'a str,
}

impl ConversationHandler for Conversation<'_> {
    fn prompt_echo_on(&mut self, _: &CStr) -> Result<CString, ErrorCode> {
        CString::new(self.user).map_err(|_| ErrorCode::CONV_ERR)
    }

    fn prompt_echo_off(&mut self, _: &CStr) -> Result<CString, ErrorCode> {
        CString::new(self.password).map_err(|_| ErrorCode::CONV_ERR)
    }

    fn text_info(&mut self, msg: &CStr) {
        log::info!("lock: PAM: {}", msg.to_string_lossy());
    }

    fn error_msg(&mut self, msg: &CStr) {
        log::warn!("lock: PAM: {}", msg.to_string_lossy());
    }

    fn radio_prompt(&mut self, _: &CStr) -> Result<bool, ErrorCode> {
        Ok(false)
    }
}

pub fn service(exists: impl Fn(&Path) -> bool) -> &'static str {
    if exists(Path::new("/etc/pam.d/marka-lock")) {
        "marka-lock"
    } else {
        "login"
    }
}

pub fn authenticate(service: &str, user: &str, password: &str) -> Result<(), String> {
    let conv = Conversation { user, password };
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
    fn answers_prompts_with_user_and_password() {
        let mut conv = Conversation {
            user: "ana",
            password: "pä ss",
        };
        assert_eq!(conv.prompt_echo_on(c"login:").unwrap().as_c_str(), c"ana");
        let hidden = conv.prompt_echo_off(c"Password:").unwrap();
        assert_eq!(hidden.to_str().unwrap(), "pä ss");
        assert_eq!(conv.radio_prompt(c"sure?"), Ok(false));
        conv.password = "a\0b";
        assert!(conv.prompt_echo_off(c"Password:").is_err());
    }

    #[test]
    #[ignore = "slow: pam_faildelay"]
    fn pam_rejects_wrong_password() {
        assert!(
            authenticate("login", &std::env::var("USER").unwrap(), "definitely-wrong").is_err()
        );
    }
}
