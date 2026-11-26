use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use smol::channel::{bounded, unbounded};
use zbus::connection::Builder;

use crate::core::run as run_core;
use crate::wayland::{Event, Status, Unavailable, Wayland};
use crate::{Db, Limits, TursoStore, dbus};

const MIB: u64 = 1024 * 1024;

#[derive(clap::Args, Debug, PartialEq, Eq)]
pub struct DaemonArgs {
    /// Maximum number of stored entries
    #[arg(long, default_value_t = 200, value_parser = clap::value_parser!(u64).range(1..))]
    pub max_entries: u64,
    /// Maximum total size in MiB (at least 10, so one entry always fits)
    #[arg(long, default_value_t = 256, value_parser = clap::value_parser!(u64).range(10..))]
    pub max_total_mib: u64,
}

pub fn limits_from(args: &DaemonArgs) -> Limits {
    Limits {
        max_entries: usize::try_from(args.max_entries).unwrap_or(usize::MAX),
        max_total_bytes: args.max_total_mib.saturating_mul(MIB),
    }
}

/// 78 (`EX_CONFIG`) when the compositor lacks the protocol, so a supervisor can stop retrying.
pub fn daemon_exit_code(status: &Status) -> Option<i32> {
    match status {
        Status::Unavailable(Unavailable::NoProtocol) => Some(78),
        Status::Unavailable(Unavailable::NoDisplay | Unavailable::Lost) => Some(1),
        Status::Starting | Status::Ready => None,
    }
}

fn db_path(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let base = env("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            let home = env("HOME").map(PathBuf::from).filter(|p| p.is_absolute())?;
            Some(home.join(".local/share"))
        })?;
    Some(base.join("marka/clipboard.db"))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

pub fn run(args: &DaemonArgs) -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let Some(path) = db_path(|k| std::env::var_os(k)) else {
        log::error!("neither XDG_DATA_HOME nor HOME is set");
        return ExitCode::FAILURE;
    };
    let code = smol::block_on(daemon(&path, limits_from(args)));
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

async fn daemon(path: &Path, limits: Limits) -> i32 {
    let db = match Db::open(path).await {
        Ok(db) => db,
        Err(e) => {
            log::error!("cannot open {}: {e}", path.display());
            return 1;
        }
    };
    let conn = match Builder::session() {
        Ok(b) => b.build().await,
        Err(e) => Err(e),
    };
    let conn = match conn {
        Ok(c) => c,
        Err(e) => {
            log::error!("cannot connect to the session bus: {e}");
            return 1;
        }
    };

    // Unbounded: the Wayland thread must never block, and events only follow user copies.
    let (events_tx, events_rx) = unbounded::<Event>();
    let (requests_tx, requests_rx) = unbounded();
    let (changed_tx, changed_rx) = unbounded::<()>();
    let (exit_tx, exit_rx) = bounded::<i32>(1);

    if let Err(e) = dbus::serve(&conn, requests_tx).await {
        match e {
            zbus::Error::NameTaken => {
                log::error!("{} is taken: is another daemon running?", dbus::NAME)
            }
            e => log::error!("cannot serve {}: {e}", dbus::NAME),
        }
        return 1;
    }

    let wayland: Arc<OnceLock<Wayland>> = Arc::new(OnceLock::new());
    let offer = {
        let wayland = wayland.clone();
        move |snapshot| {
            if let Some(w) = wayland.get() {
                w.offer(snapshot);
            }
        }
    };
    let changed = move || {
        let _ = changed_tx.try_send(());
    };
    let core = smol::spawn(run_core(
        TursoStore::new(db),
        limits,
        events_rx,
        requests_rx,
        offer,
        changed,
        now_ms,
    ));
    let _signals = smol::spawn({
        let conn = conn.clone();
        async move {
            while changed_rx.recv().await.is_ok() {
                if let Err(e) = dbus::emit_changed(&conn).await {
                    log::debug!("cannot emit Changed: {e}");
                }
            }
        }
    });

    // `spawn` may report `Lost` before it returns, so the callback owns everything it needs.
    let handle = Wayland::spawn(move |event| {
        if let Event::Status(status) = &event
            && let Some(code) = daemon_exit_code(status)
        {
            log::error!("clipboard backend unavailable ({status:?}), exiting with {code}");
            let _ = exit_tx.try_send(code);
        }
        let _ = events_tx.try_send(event);
    });
    let _ = wayland.set(handle);

    smol::future::or(async { exit_rx.recv().await.unwrap_or(1) }, async {
        core.await;
        log::error!("core stopped unexpectedly");
        1
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wayland::Unavailable;

    #[test]
    fn exit_code_mapping() {
        let u = |u| daemon_exit_code(&Status::Unavailable(u));
        assert_eq!(u(Unavailable::NoProtocol), Some(78));
        assert_eq!(u(Unavailable::NoDisplay), Some(1));
        assert_eq!(u(Unavailable::Lost), Some(1));
        assert_eq!(daemon_exit_code(&Status::Starting), None);
        assert_eq!(daemon_exit_code(&Status::Ready), None);
    }

    fn env(pairs: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn db_path_uses_xdg_data_home_then_home() {
        let tail = "marka/clipboard.db";
        let home = PathBuf::from("/h/.local/share").join(tail);
        assert_eq!(
            db_path(env(&[("XDG_DATA_HOME", "/x/data"), ("HOME", "/h")])),
            Some(PathBuf::from("/x/data").join(tail))
        );
        assert_eq!(db_path(env(&[("HOME", "/h")])), Some(home.clone()));
        assert_eq!(
            db_path(env(&[("XDG_DATA_HOME", ""), ("HOME", "/h")])),
            Some(home.clone())
        );
        assert_eq!(
            db_path(env(&[("XDG_DATA_HOME", "rel"), ("HOME", "/h")])),
            Some(home)
        );
        assert_eq!(db_path(env(&[])), None);
    }
}
