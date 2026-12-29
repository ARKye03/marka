mod cli;

use std::ffi::{OsString, c_void};
use std::os::unix::process::CommandExt;
use std::process::ExitCode;

use clap::Parser;
use cli::Cli;
use gpui::{App, AppContext as _};
use marka_bar::open_bar;
use marka_ipc::{BindError, Reply, Request, Responder, SendError, bind, send, serve, socket_path};
use marka_ui::assets::Assets;
use marka_ui::theme::{apply, discover, find_in};
use marka_ui::{commands, settings_store};

/// `EX_TEMPFAIL`: lets the unit's `RestartPreventExitStatus` stop a second bar from looping.
pub const ALREADY_RUNNING: u8 = 75;

fn main() -> ExitCode {
    env_logger::init();
    match Cli::parse().request() {
        Ok(None) => run_shell(),
        Ok(Some(req)) => run_client(&req),
        Err(e) => e.exit(),
    }
}

fn run_client(req: &Request) -> ExitCode {
    let sent = socket_path()
        .map_err(SendError::Connect)
        .and_then(|path| send(&path, req));
    let out = cli::outcome(req, sent);
    if let Some(msg) = out.stderr {
        eprintln!("{msg}");
    }
    ExitCode::from(out.code)
}

/// gpui asks wgpu for Vulkan and GL, and GL maps Mesa's whole driver stack (~115 MB RSS) even
/// though Vulkan draws. glvnd reads its EGL vendor list once per process, so loading it while the
/// list is empty hides GL from marka; the variable is gone before any thread or child can see it.
/// Setting `__EGL_VENDOR_LIBRARY_FILENAMES` yourself keeps GL available.
fn hide_egl_vendors() {
    const VAR: &str = "__EGL_VENDOR_LIBRARY_FILENAMES";
    if std::env::var_os(VAR).is_some() {
        return;
    }
    // SAFETY: runs before marka spawns any thread.
    unsafe { std::env::set_var(VAR, "/nonexistent") };
    // SAFETY: libEGL's constructor and eglGetDisplay(EGL_DEFAULT_DISPLAY) have no preconditions.
    if let Ok(egl) = unsafe { libloading::Library::new("libEGL.so.1") } {
        type GetDisplay = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
        if let Ok(get_display) = unsafe { egl.get::<GetDisplay>(b"eglGetDisplay\0") } {
            unsafe { get_display(std::ptr::null_mut()) };
        }
        // Unloading would drop glvnd's cached, empty vendor list.
        std::mem::forget(egl);
    }
    // SAFETY: still single-threaded.
    unsafe { std::env::remove_var(VAR) };
}

fn run_shell() -> ExitCode {
    hide_egl_vendors();
    let path = match socket_path() {
        Ok(p) => p,
        Err(e) => {
            log::error!("control socket: {e}");
            std::process::exit(1);
        }
    };
    let listener = match bind(&path) {
        Ok(l) => l,
        Err(BindError::AlreadyRunning) => {
            log::error!("marka is already running");
            std::process::exit(ALREADY_RUNNING.into());
        }
        Err(BindError::Io(e)) => {
            log::error!("cannot bind {}: {e}", path.display());
            std::process::exit(1);
        }
    };

    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx| {
            let (config, pins) = (marka_settings::default_path(), marka_settings::pins_path());
            match marka_settings::migrate(&marka_settings::legacy_path(), &config, &pins) {
                Ok(true) => log::info!("settings: migrated settings.json to {}", config.display()),
                Ok(false) => {}
                Err(e) => log::error!("settings: migration failed: {e}"),
            }
            settings_store::init(cx, config, pins);
            settings_store::init_language(cx);
            let settings = settings_store::settings(cx).clone();
            apply(cx, &find_in(&discover(), &settings.theme), settings.mode);
            marka_volume::init(cx);
            marka_network::init(cx);
            marka_tray::init(cx);
            marka_caffeine::init(cx);
            marka_capture_ui::init(cx);
            marka_colourpicker::init(cx);
            let bar = open_bar(cx);
            cx.spawn(async move |_| {
                if let Err(e) = bar.await {
                    log::error!("open bar: {e}");
                    std::process::exit(1);
                }
            })
            .detach();
            marka_runner::init(cx);
            marka_dock::init(cx);
            marka_overview::init(cx);
            marka_powermenu::init(cx);
            marka_quickmenu::init(cx);
            marka_prefs::init(cx);
            marka_bluetooth::init(cx);
            marka_notifications::init(cx);
            marka_osd::init(cx);

            let (tx, rx) = smol::channel::unbounded();
            cx.background_spawn(async move {
                serve(listener, move |req, responder| {
                    let _ = tx.send_blocking((req, responder));
                })
                .await
            })
            .detach();
            cx.spawn(async move |cx| {
                while let Ok((req, responder)) = rx.recv().await {
                    cx.update(|cx| handle(req, responder, cx));
                }
            })
            .detach();
        });
    ExitCode::SUCCESS
}

fn handle(req: Request, responder: Responder, cx: &mut App) {
    match req {
        Request::Toggle(window) => {
            log::debug!(target: "marka_runner::perf", "toggle {window} received");
            responder.send(commands::toggle_window(cx, &window));
        }
        Request::Quit | Request::Restart if commands::shutting_down(cx) => {
            responder.send(Reply::Err("already shutting down".into()));
        }
        Request::Quit => stop(responder, false, cx),
        Request::Restart => stop(responder, true, cx),
        Request::Reload => responder.send(reload(cx)),
        _ => responder.send(commands::dispatch(cx, &req)),
    }
}

fn reload(cx: &mut App) -> Reply {
    if let Err(m) = settings_store::reload(cx) {
        return Reply::Err(m);
    }
    let settings = settings_store::settings(cx).clone();
    apply(cx, &find_in(&discover(), &settings.theme), settings.mode);
    Reply::Ok
}

fn stop(responder: Responder, restart: bool, cx: &mut App) {
    responder.send(Reply::Ok);
    let done = commands::shutdown(cx);
    cx.spawn(async move |cx| {
        done.await;
        cx.update(|cx| {
            if !restart {
                cx.quit();
                return;
            }
            let err = match restart_command(std::env::args_os()) {
                Some(mut cmd) => cmd.exec(),
                None => std::io::Error::other("no program name"),
            };
            log::error!("restart failed: {err}");
            commands::cancel_shutdown(cx);
        });
    })
    .detach();
}

fn restart_command(args: impl IntoIterator<Item = OsString>) -> Option<std::process::Command> {
    let mut args = args.into_iter();
    let mut cmd = std::process::Command::new(args.next()?);
    cmd.args(args);
    Some(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn already_running_code_is_75() {
        assert_eq!(ALREADY_RUNNING, 75);
    }

    #[test]
    fn unit_does_not_restart_on_already_running() {
        let unit = include_str!("../../../contrib/systemd/marka.service");
        assert!(unit.contains(&format!("RestartPreventExitStatus={ALREADY_RUNNING}")));
    }

    #[test]
    fn restart_command_keeps_args() {
        let cmd = restart_command(["marka", "-v"].map(OsString::from)).unwrap();
        assert_eq!(cmd.get_program(), "marka");
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["-v"]);
        assert!(restart_command(Vec::<OsString>::new()).is_none());
    }
}
