use std::convert::Infallible;
use std::fmt;
use std::future::Future;
use std::time::Duration;

use marka_i18n::{Msg, tr, trf};
use marka_system::clipboard::is_down;

use crate::BUS_TIMEOUT;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetError {
    NoNm,
    NoWifi,
    NoRfkill,
    Denied,
    Timeout,
    NotFound(String),
    NeedsPassword(String),
    InvalidPassword,
    WrongPassword(String),
    Unsupported(String),
    ConnectFailed(u32),
    Failed(String),
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::NoNm => f.write_str("NetworkManager isn't running"),
            NetError::NoWifi => f.write_str("No Wi-Fi adapter"),
            NetError::NoRfkill => f.write_str("Airplane mode unavailable"),
            NetError::Denied => f.write_str("Not allowed (polkit)"),
            NetError::Timeout => f.write_str("NetworkManager didn't answer"),
            NetError::NotFound(n) => write!(f, "\"{n}\" is not in range"),
            NetError::NeedsPassword(n) => write!(f, "\"{n}\" needs a password"),
            NetError::InvalidPassword => {
                f.write_str("Password must be 8–63 characters or 64 hex digits")
            }
            NetError::WrongPassword(n) => write!(f, "Wrong password for \"{n}\""),
            NetError::Unsupported(n) => write!(f, "\"{n}\" uses unsupported security"),
            NetError::ConnectFailed(r) => f.write_str(&reason_text(*r)),
            NetError::Failed(msg) => f.write_str(msg),
        }
    }
}

impl NetError {
    /// Text for the user in the current language; `Display` stays English for logs and the CLI.
    pub fn message(&self) -> String {
        match self {
            NetError::NoNm => tr(Msg::NetNoNm).into(),
            NetError::NoWifi => tr(Msg::NetNoWifi).into(),
            NetError::NoRfkill => tr(Msg::NetNoRfkill).into(),
            NetError::Denied => tr(Msg::NetDenied).into(),
            NetError::Timeout => tr(Msg::NetTimeout).into(),
            NetError::NotFound(n) => trf(Msg::NetNotFound, &[("name", n)]),
            NetError::NeedsPassword(n) => trf(Msg::NetNeedsPassword, &[("name", n)]),
            NetError::InvalidPassword => tr(Msg::NetInvalidPassword).into(),
            NetError::WrongPassword(n) => trf(Msg::NetWrongPassword, &[("name", n)]),
            NetError::Unsupported(n) => trf(Msg::NetUnsupported, &[("name", n)]),
            NetError::ConnectFailed(r) => match r {
                5 | 6 | 15 | 16 | 17 => tr(Msg::NetReasonIp).into(),
                53 => tr(Msg::NetReasonNotFound).into(),
                r => trf(Msg::NetReasonFailed, &[("reason", r)]),
            },
            NetError::Failed(msg) => msg.clone(),
        }
    }
}

impl std::error::Error for NetError {}

fn denied(name: &str) -> bool {
    name.ends_with(".PermissionDenied") || name == "org.freedesktop.DBus.Error.AccessDenied"
}

impl From<zbus::Error> for NetError {
    fn from(e: zbus::Error) -> NetError {
        match &e {
            zbus::Error::MethodError(name, ..) if denied(name) => NetError::Denied,
            zbus::Error::FDO(f) if matches!(**f, zbus::fdo::Error::AccessDenied(_)) => {
                NetError::Denied
            }
            _ if is_down(&e) => NetError::NoNm,
            zbus::Error::MethodError(_, Some(desc), _) => NetError::Failed(desc.clone()),
            _ => NetError::Failed(e.to_string()),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Connected,
    WrongPassword,
    Failed(String),
}

/// `new_state` and `reason` come from `Device.StateChanged`: 100 is ACTIVATED, 120 is FAILED.
pub fn outcome(new_state: u32, reason: u32) -> Option<Outcome> {
    match (new_state, reason) {
        (100, _) => Some(Outcome::Connected),
        (120, 7..=11) => Some(Outcome::WrongPassword),
        (120, r) => Some(Outcome::Failed(reason_text(r))),
        _ => None,
    }
}

pub fn reason_text(reason: u32) -> String {
    match reason {
        5 | 6 | 15 | 16 | 17 => "Couldn't get an IP address".into(),
        53 => "Network not found".into(),
        r => format!("Connection failed (reason {r})"),
    }
}

pub(crate) async fn call_within<T>(
    limit: Duration,
    fut: impl Future<Output = zbus::Result<T>>,
) -> Result<T, NetError> {
    match marka_system::bounded(limit, async { Ok::<_, Infallible>(fut.await) }).await {
        Ok(inner) => inner.map_err(NetError::from),
        Err(_) => Err(NetError::Timeout),
    }
}

pub(crate) async fn call<T>(fut: impl Future<Output = zbus::Result<T>>) -> Result<T, NetError> {
    call_within(BUS_TIMEOUT, fut).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn method_error(name: &str) -> zbus::Error {
        let call = zbus::Message::method_call("/", "Ping")
            .unwrap()
            .build(&())
            .unwrap();
        let reply = zbus::Message::error(&call.header(), name)
            .unwrap()
            .build(&())
            .unwrap();
        zbus::Error::from(reply)
    }

    fn method_error_with(name: &str, desc: &str) -> zbus::Error {
        let call = zbus::Message::method_call("/", "Ping")
            .unwrap()
            .build(&())
            .unwrap();
        let reply = zbus::Message::error(&call.header(), name)
            .unwrap()
            .build(&desc)
            .unwrap();
        zbus::Error::from(reply)
    }

    #[test]
    fn outcome_table() {
        assert_eq!(outcome(100, 0), Some(Outcome::Connected));
        for reason in 7..=11 {
            assert_eq!(outcome(120, reason), Some(Outcome::WrongPassword));
        }
        let failed = |s: &str| Some(Outcome::Failed(s.into()));
        assert_eq!(outcome(120, 53), failed("Network not found"));
        assert_eq!(outcome(120, 5), failed("Couldn't get an IP address"));
        assert_eq!(outcome(120, 99), failed("Connection failed (reason 99)"));
        assert_eq!(outcome(30, 0), None);
        assert_eq!(outcome(70, 0), None);
    }

    #[test]
    fn zbus_error_mapping() {
        let map = |e| NetError::from(e);
        assert_eq!(
            map(method_error(
                "org.freedesktop.NetworkManager.Settings.PermissionDenied"
            )),
            NetError::Denied
        );
        assert_eq!(
            map(method_error("org.freedesktop.DBus.Error.AccessDenied")),
            NetError::Denied
        );
        assert_eq!(
            map(zbus::Error::FDO(Box::new(zbus::fdo::Error::AccessDenied(
                "x".into()
            )))),
            NetError::Denied
        );
        assert_eq!(
            map(method_error("org.freedesktop.DBus.Error.ServiceUnknown")),
            NetError::NoNm
        );
        assert_eq!(
            map(method_error("org.freedesktop.DBus.Error.NameHasNoOwner")),
            NetError::NoNm
        );
        assert_eq!(
            map(method_error_with("org.example.Other", "boom")),
            NetError::Failed("boom".into())
        );
    }

    #[test]
    fn spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(NetError::Timeout.message(), "NetworkManager no respondió");
            assert_eq!(
                NetError::WrongPassword("Home".into()).message(),
                "Contraseña incorrecta para \"Home\""
            );
            assert_eq!(NetError::ConnectFailed(53).message(), "Red no encontrada");
            assert_eq!(
                NetError::ConnectFailed(99).message(),
                "Falló la conexión (motivo 99)"
            );
            assert_eq!(
                NetError::Timeout.to_string(),
                "NetworkManager didn't answer"
            );
            assert_eq!(NetError::ConnectFailed(53).to_string(), "Network not found");
        });
    }

    #[test]
    fn call_times_out() {
        let hung = call_within(
            Duration::from_millis(20),
            std::future::pending::<zbus::Result<()>>(),
        );
        assert_eq!(smol::block_on(hung), Err(NetError::Timeout));
        assert_eq!(
            NetError::Timeout.to_string(),
            "NetworkManager didn't answer"
        );
        assert_eq!(NetError::Denied.to_string(), "Not allowed (polkit)");
        let ok = call_within(Duration::from_millis(20), async { Ok(3) });
        assert_eq!(smol::block_on(ok), Ok(3));
    }
}
