use crate::model::{Calendar, Event};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::fmt;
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

/// One kind of account. Every call blocks on the network.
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

    /// Best effort: the account is being removed whether or not this works.
    fn revoke(&self, refresh: &Secret);
}
