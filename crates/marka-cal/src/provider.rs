use crate::model::{Calendar, Event};
use crate::notify::escape;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use smol::Timer;
use smol::future::or;
use smol::io::AsyncWriteExt;
use smol::net::TcpStream;
use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use zeroize::Zeroize;

/// A token or password. Prints as `***` and is wiped from memory when dropped.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// The OAuth client the user made for Marka.
#[derive(Debug, Clone)]
pub struct Client {
    pub id: String,
    pub secret: Option<Secret>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    /// The user has to sign in again; trying later won't help.
    SignedOut,
    Offline,
    /// Ask again after this long.
    Limited(Duration),
    /// The provider's error code, safe to show and log.
    Other(String),
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SignedOut => f.write_str("the sign-in has expired or was revoked"),
            Self::Offline => f.write_str("the server can't be reached"),
            Self::Limited(wait) => write!(f, "too many requests, wait {} s", wait.as_secs()),
            Self::Other(code) => f.write_str(code),
        }
    }
}

impl std::error::Error for ProviderError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginError {
    Cancelled,
    TimedOut,
    /// The user said no.
    Refused,
    /// The provider gave no lasting sign-in.
    NoRefreshToken,
    Provider(ProviderError),
}

impl fmt::Display for LoginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("the sign-in was cancelled"),
            Self::TimedOut => f.write_str("nobody signed in within 5 minutes"),
            Self::Refused => f.write_str("access to the calendar was refused"),
            Self::NoRefreshToken => f.write_str("no refresh token was returned"),
            Self::Provider(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for LoginError {}

impl From<ProviderError> for LoginError {
    fn from(e: ProviderError) -> Self {
        Self::Provider(e)
    }
}

/// Reads accounts of one kind. Every call blocks on the network.
pub trait Provider: Send + Sync {
    /// The account's id and its calendars.
    fn calendars(&self, refresh: &Secret) -> Result<(String, Vec<Calendar>), ProviderError>;

    /// Events that overlap `from..to`. Their `account` is empty: only the store knows it.
    fn events(
        &self,
        refresh: &Secret,
        calendar: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<Event>, ProviderError>;

    /// Also succeeds if the token was no longer valid.
    fn revoke(&self, refresh: &Secret) -> Result<(), ProviderError>;
}

/// A kind of account the user can add.
pub trait Service: Send + Sync {
    /// Its name in the cache, the keyring and on D-Bus.
    fn id(&self) -> &'static str;

    fn connect(&self, client: Client) -> Arc<dyn Provider>;

    fn sign_in(&self, client: Client) -> io::Result<Box<dyn SignIn>>;
}

/// Completes when the user gives up on a sign-in.
pub type Cancel = Pin<Box<dyn Future<Output = ()> + Send>>;

/// A sign-in waiting for the user to answer in the browser.
pub trait SignIn: Send {
    /// The page to open.
    fn url(&self) -> &str;

    /// Blocks until the user answers and the token is there. `cancel` only ends the wait for
    /// the user.
    fn finish(self: Box<Self>, cancel: Cancel) -> (Result<Secret, LoginError>, Tab);
}

/// The browser tab that waits to hear how the sign-in ended, if there is one.
#[derive(Default)]
pub struct Tab(Option<TcpStream>);

impl Tab {
    const TIMEOUT: Duration = Duration::from_secs(5);

    pub fn new(stream: TcpStream) -> Self {
        Self(Some(stream))
    }

    /// It may be gone by now, and that's fine.
    pub async fn show(self, text: &str) {
        let Some(mut stream) = self.0 else {
            return;
        };
        let text = escape(text);
        let page =
            format!("<!doctype html><meta charset=\"utf-8\"><title>Marka</title><p>{text}</p>");
        let late = async {
            Timer::after(Self::TIMEOUT).await;
        };
        or(respond(&mut stream, "200 OK", &page), late).await;
    }
}

pub async fn respond(stream: &mut TcpStream, status: &str, page: &str) {
    let reply = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Content-Security-Policy: default-src 'none'\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         Connection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.close().await;
}
