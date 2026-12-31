use std::convert::Infallible;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use marka_system::{BUS_TIMEOUT, Logind, bounded};
use zbus::Connection;

use crate::dbus;
use crate::state::{Caffeine, Lock};

/// systemd may list several directories, separated by colons.
fn state_file(runtime_dirs: Option<OsString>) -> Option<PathBuf> {
    let dir = std::env::split_paths(&runtime_dirs?).next()?;
    dir.is_absolute().then(|| dir.join("state"))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

async fn inhibit() -> Result<Lock, String> {
    let lock = bounded(BUS_TIMEOUT, async {
        // A fresh connection each time: a kept one could have died since the last call.
        let logind = Logind::connect().await?;
        logind.inhibit_idle("Marka", "Caffeine").await
    })
    .await?;
    Ok(Box::new(lock))
}

pub fn run() -> ExitCode {
    let Err(e) = smol::block_on(daemon());
    log::error!("{e}");
    ExitCode::FAILURE
}

/// Every way out is a failure, so systemd starts the daemon again and it resumes.
async fn daemon() -> Result<Infallible, String> {
    let file = state_file(std::env::var_os("RUNTIME_DIRECTORY"));
    if file.is_none() {
        log::warn!("RUNTIME_DIRECTORY is not set: caffeine won't survive a restart");
    }
    bounded(BUS_TIMEOUT, async {
        Logind::connect().await?.idle_inhibited().await
    })
    .await
    .map_err(|e| format!("logind unavailable: {e}"))?;

    let mut caffeine = Caffeine::new(Box::new(now_ms), Box::new(|| Box::pin(inhibit())), file);
    let resumed = caffeine.resume().await;
    resumed.map_err(|e| format!("cannot resume caffeine: {e}"))?;

    let conn = Connection::session()
        .await
        .map_err(|e| format!("cannot connect to the session bus: {e}"))?;
    let server = dbus::serve(&conn, caffeine).await.map_err(|e| match e {
        zbus::Error::NameTaken => format!("{} is taken: is another daemon running?", dbus::NAME),
        e => format!("cannot serve {}: {e}", dbus::NAME),
    })?;
    server.run().await;
    Err("lost the session bus".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_file_needs_an_absolute_runtime_directory() {
        let file = |s: &str| state_file(Some(s.into()));
        assert_eq!(file("/run/a"), Some(PathBuf::from("/run/a/state")));
        assert_eq!(file("/run/a:/run/b"), Some(PathBuf::from("/run/a/state")));
        assert_eq!(file(""), None);
        assert_eq!(file("rel"), None);
        assert_eq!(state_file(None), None);
    }
}
