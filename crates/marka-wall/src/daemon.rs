use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};

use smol::channel::{bounded, unbounded};
use zbus::connection::Builder;

use crate::core::run as run_core;
use crate::store::{load, save, state_path};
use crate::wayland::{Event, Status, Unavailable, Wayland};
use crate::{State, dbus, startup};

#[derive(clap::Args, Debug, PartialEq, Eq)]
pub struct DaemonArgs {
    /// Images to show instead of the saved playlist
    pub images: Vec<PathBuf>,
}

/// 78 (`EX_CONFIG`) when the compositor lacks the protocol, so a supervisor can stop retrying.
pub fn daemon_exit_code(status: &Status) -> Option<i32> {
    match status {
        Status::Unavailable(Unavailable::NoProtocol) => Some(78),
        Status::Unavailable(Unavailable::NoDisplay | Unavailable::Lost) => Some(1),
        Status::Starting | Status::Ready => None,
    }
}

/// Canonical paths of the arguments that can go into the playlist; the state file is JSON,
/// so non-UTF-8 paths cannot.
fn usable_images(args: &[PathBuf]) -> Vec<PathBuf> {
    args.iter()
        .filter_map(|arg| match std::fs::canonicalize(arg) {
            Ok(path) if path.to_str().is_some() => Some(path),
            Ok(path) => {
                log::warn!("skipping {}: the path is not valid UTF-8", path.display());
                None
            }
            Err(e) => {
                log::warn!("skipping {}: {e}", arg.display());
                None
            }
        })
        .collect()
}

fn save_state(state: &State, path: &Path) {
    if let Err(e) = save(state, path) {
        log::warn!("cannot save {}: {e}", path.display());
    }
}

pub fn run(args: &DaemonArgs) -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let Some(path) = state_path(|k| std::env::var_os(k)) else {
        log::error!("neither XDG_STATE_HOME nor HOME is set");
        return ExitCode::FAILURE;
    };
    let code = smol::block_on(daemon(&args.images, path));
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

async fn daemon(images: &[PathBuf], path: PathBuf) -> i32 {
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

    // Only after the name is ours: a second daemon must not touch the running one's state.
    let state = startup(load(&path), usable_images(images));
    save_state(&state, &path);

    let wayland: Arc<OnceLock<Wayland>> = Arc::new(OnceLock::new());
    let paint = {
        let wayland = wayland.clone();
        move |cmd| {
            if let Some(w) = wayland.get() {
                w.send(cmd);
            }
        }
    };
    let changed = move || {
        let _ = changed_tx.try_send(());
    };
    let core = smol::spawn(run_core(
        state,
        events_rx,
        requests_rx,
        paint,
        changed,
        move |state: &State| save_state(state, &path),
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
            log::error!("wayland backend unavailable ({status:?}), exiting with {code}");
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
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    use super::*;

    #[test]
    fn exit_code_mapping() {
        let u = |u| daemon_exit_code(&Status::Unavailable(u));
        assert_eq!(u(Unavailable::NoProtocol), Some(78));
        assert_eq!(u(Unavailable::NoDisplay), Some(1));
        assert_eq!(u(Unavailable::Lost), Some(1));
        assert_eq!(daemon_exit_code(&Status::Starting), None);
        assert_eq!(daemon_exit_code(&Status::Ready), None);
    }

    #[test]
    fn usable_images_skips_bad_args() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("a.png");
        std::fs::write(&good, b"x").unwrap();
        let odd = dir.path().join(OsString::from_vec(b"b\xff.png".to_vec()));
        std::fs::write(&odd, b"x").unwrap();
        let args = [good.clone(), dir.path().join("missing.png"), odd];
        assert_eq!(usable_images(&args), [std::fs::canonicalize(good).unwrap()]);
        assert!(usable_images(&[]).is_empty());
    }
}
