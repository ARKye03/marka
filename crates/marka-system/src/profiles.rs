use std::collections::HashMap;

use marka_i18n::{Msg, tr, trf};
use smol::stream::{Stream, StreamExt};
use zbus::Connection;
use zbus::zvariant::OwnedValue;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    PowerSaver,
    Balanced,
    Performance,
}

impl Profile {
    const ALL: [Profile; 3] = [Profile::PowerSaver, Profile::Balanced, Profile::Performance];

    pub fn from_id(id: &str) -> Option<Profile> {
        Profile::ALL.into_iter().find(|p| p.id() == id)
    }

    pub fn id(self) -> &'static str {
        match self {
            Profile::PowerSaver => "power-saver",
            Profile::Balanced => "balanced",
            Profile::Performance => "performance",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Profile::PowerSaver => tr(Msg::SystemProfileSaver),
            Profile::Balanced => tr(Msg::SystemProfileBalanced),
            Profile::Performance => tr(Msg::SystemProfilePerformance),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Profile::PowerSaver => "icons/profile-saver.svg",
            Profile::Balanced => "icons/profile-balanced.svg",
            Profile::Performance => "icons/profile-performance.svg",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProfilesInfo {
    pub available: Vec<Profile>,
    pub active: Option<Profile>,
    /// The raw `PerformanceDegraded` reason; render it with `degraded_message`.
    pub degraded: Option<String>,
}

pub fn degraded_message(reason: &str) -> Option<String> {
    match reason {
        "" => None,
        "lap-detected" => Some(tr(Msg::SystemDegradedLap).into()),
        "high-operating-temperature" => Some(tr(Msg::SystemDegradedHot).into()),
        other => Some(trf(Msg::SystemDegradedOther, &[("reason", &other)])),
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower.PowerProfiles",
    default_service = "org.freedesktop.UPower.PowerProfiles",
    default_path = "/org/freedesktop/UPower/PowerProfiles",
    gen_blocking = false
)]
trait PowerProfilesDaemon {
    #[zbus(property)]
    fn active_profile(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn set_active_profile(&self, profile: &str) -> zbus::Result<()>;
    #[zbus(property)]
    fn performance_degraded(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn profiles(&self) -> zbus::Result<Vec<HashMap<String, OwnedValue>>>;
}

pub struct PowerProfiles {
    proxy: PowerProfilesDaemonProxy<'static>,
}

impl PowerProfiles {
    pub async fn connect() -> zbus::Result<PowerProfiles> {
        let conn = Connection::system().await?;
        Ok(PowerProfiles {
            proxy: PowerProfilesDaemonProxy::new(&conn).await?,
        })
    }

    pub async fn get(&self) -> zbus::Result<ProfilesInfo> {
        let p = &self.proxy;
        let ids: Vec<String> = p
            .profiles()
            .await?
            .iter()
            .filter_map(|entry| String::try_from(entry.get("Profile")?.try_clone().ok()?).ok())
            .collect();
        Ok(ProfilesInfo {
            available: Profile::ALL
                .into_iter()
                .filter(|pr| ids.iter().any(|id| id == pr.id()))
                .collect(),
            active: Profile::from_id(&p.active_profile().await?),
            degraded: Some(p.performance_degraded().await?).filter(|r| !r.is_empty()),
        })
    }

    pub async fn set(&self, profile: Profile) -> zbus::Result<()> {
        log::info!("power profiles: set {}", profile.id());
        self.proxy.set_active_profile(profile.id()).await
    }

    pub async fn changes(&self) -> zbus::Result<impl Stream<Item = ()> + Unpin + use<>> {
        let p = &self.proxy;
        Ok(p.receive_active_profile_changed()
            .await
            .map(|_| ())
            .or(p.receive_performance_degraded_changed().await.map(|_| ()))
            .or(p.receive_profiles_changed().await.map(|_| ())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degraded() {
        assert_eq!(degraded_message(""), None);
        assert_eq!(
            degraded_message("lap-detected").as_deref(),
            Some("Performance limited: on lap")
        );
        assert_eq!(
            degraded_message("high-operating-temperature").as_deref(),
            Some("Performance limited: too hot")
        );
    }

    #[test]
    fn spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(Profile::Balanced.label(), "Equilibrado");
            assert_eq!(
                degraded_message("high-operating-temperature").as_deref(),
                Some("Rendimiento limitado: temperatura alta")
            );
            assert_eq!(
                degraded_message("x").as_deref(),
                Some("Rendimiento limitado: x")
            );
        });
    }

    #[test]
    fn ids_round_trip() {
        for p in [Profile::PowerSaver, Profile::Balanced, Profile::Performance] {
            assert_eq!(Profile::from_id(p.id()), Some(p));
        }
        assert_eq!(Profile::from_id("custom"), None);
    }
}
