mod cli;

use gpui::{App, AppContext as _};
use marka_bar::open_bar;
use marka_ipc::{BindError, Command, bind, send, serve, socket_path};
use marka_ui::assets::Assets;
use marka_ui::settings_store;
use marka_ui::theme::{apply, discover, find_in};

const USAGE: &str = "usage: marka [-t <window>]";

fn main() {
    env_logger::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => run_shell(),
        [flag, window]
            if flag == "-t" && !window.is_empty() && !window.contains(char::is_whitespace) =>
        {
            run_client(window)
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}

fn run_client(window: &str) {
    let sent = socket_path().and_then(|path| send(&path, &Command::Toggle(window.to_owned())));
    if sent.is_err() {
        eprintln!("marka is not running");
        std::process::exit(1);
    }
}

fn run_shell() {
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
            std::process::exit(1);
        }
        Err(BindError::Io(e)) => {
            log::error!("cannot bind {}: {e}", path.display());
            std::process::exit(1);
        }
    };

    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx| {
            settings_store::init(cx, marka_settings::default_path());
            let settings = settings_store::settings(cx).clone();
            apply(cx, &find_in(&discover(), &settings.theme), settings.mode);
            open_bar(cx).expect("open bar");
            marka_runner::init(cx);
            marka_dock::init(cx);
            marka_powermenu::init(cx);
            marka_quickmenu::init(cx);
            marka_notifications::init(cx);

            let (tx, rx) = smol::channel::unbounded();
            cx.background_spawn(async move {
                serve(listener, move |cmd| {
                    let _ = tx.send_blocking(cmd);
                })
                .await
            })
            .detach();
            cx.spawn(async move |cx| {
                while let Ok(cmd) = rx.recv().await {
                    cx.update(|cx| handle(cmd, cx));
                }
            })
            .detach();
        });
}

fn handle(cmd: Command, cx: &mut App) {
    match cmd {
        Command::Toggle(window) => {
            log::debug!(target: "marka_runner::perf", "toggle {window} received");
            match window.as_str() {
                "runner" => marka_runner::toggle(cx),
                "powermenu" => marka_powermenu::toggle(cx),
                "quickmenu" => marka_quickmenu::toggle(cx),
                "notifications" => marka_notifications::toggle(cx),
                _ => log::error!("unknown window {window}"),
            }
        }
    }
}
