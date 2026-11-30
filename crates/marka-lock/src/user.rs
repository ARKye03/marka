use std::ffi::CStr;
use std::mem::MaybeUninit;
use std::ptr;

/// Login name of the real uid, so PAM never trusts a spoofable `$USER`.
pub fn uid_name() -> Option<String> {
    let mut buf = vec![0 as libc::c_char; 1024];
    loop {
        let mut pw = MaybeUninit::<libc::passwd>::uninit();
        let mut out = ptr::null_mut();
        // SAFETY: every pointer is valid for the call; buf outlives the read of pw_name below.
        let rc = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                pw.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                &mut out,
            )
        };
        if rc == libc::ERANGE && buf.len() < 1 << 20 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 || out.is_null() {
            return None;
        }
        // SAFETY: out points at pw, whose pw_name points into buf.
        let name = unsafe { CStr::from_ptr((*out).pw_name) };
        return name.to_str().ok().map(String::from);
    }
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
    fn uid_name_beats_env() {
        let s = |v: &str| Some(v.to_string());
        assert_eq!(pick(s("alice"), s("mallory")), s("alice"));
        assert_eq!(pick(None, s("bob")), s("bob"));
        assert_eq!(pick(s(""), s("bob")), s("bob"));
        assert_eq!(pick(None, s("")), None);
        assert_eq!(pick(None, None), None);
    }
}
