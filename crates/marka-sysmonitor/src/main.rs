mod graph;
mod view;

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui::{
    App, AppContext as _, Bounds, Task, WindowBounds, WindowDecorations, WindowHandle,
    WindowOptions, px, size,
};
use marka_compositor::{Action, Compositor, Window};
use marka_sysmonitor::{Roots, read};
use marka_ui::assets::Assets;
use marka_ui::settings_store;
use marka_ui::theme::{ThemeDef, apply, discover, find_in};
use notify_debouncer_mini::notify::{self, RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{DebounceEventResult, DebouncedEventBatch, Debouncer, new_debouncer};
use view::{Monitor, Reading};

const APP_ID: &str = "marka-sysmonitor";
const COMPOSITOR_TIMEOUT: Duration = Duration::from_secs(1);

fn main() -> ExitCode {
    env_logger::init();
    if let Some(compositor) = Compositor::detect()
        && smol::block_on(focus_existing(&compositor, COMPOSITOR_TIMEOUT))
    {
        return ExitCode::SUCCESS;
    }
    gpui_platform::application().with_assets(Assets).run(|cx| {
        settings_store::init(
            cx,
            marka_settings::default_path(),
            marka_settings::pins_path(),
        );
        settings_store::init_language(cx);
        apply_theme(cx, &discover());
        follow_settings(cx);
        let window = open(cx);
        cx.spawn(async move |_| {
            if let Err(e) = window.await {
                log::error!("open window: {e}");
                std::process::exit(1);
            }
        })
        .detach();
    });
    ExitCode::SUCCESS
}

fn open(cx: &mut App) -> Task<gpui::Result<WindowHandle<Monitor>>> {
    let roots = Roots::default();
    let reader = Arc::new(move || {
        Ok(Reading {
            raw: read(&roots, Instant::now())?,
            wall: SystemTime::now(),
        })
    });
    let bounds = Bounds::centered(None, size(px(560.), px(680.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(320.), px(240.))),
            window_decorations: Some(WindowDecorations::Server),
            app_id: Some(APP_ID.into()),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Monitor::new(reader, window, cx)),
    )
}

fn existing(windows: &[Window]) -> Option<&Window> {
    windows.iter().find(|w| w.class == APP_ID)
}

/// Whether a window was already open and now has the focus.
async fn focus_existing(compositor: &Compositor, timeout: Duration) -> bool {
    let focus = async {
        let windows = compositor.windows().await?;
        let Some(window) = existing(&windows) else {
            return Ok(false);
        };
        let action = Action::FocusWindow(window.id.clone());
        compositor.dispatch(&action).await?;
        Ok(true)
    };
    let give_up = async {
        smol::Timer::after(timeout).await;
        Err(std::io::ErrorKind::TimedOut.into())
    };
    smol::future::or(focus, give_up)
        .await
        .unwrap_or_else(|e: std::io::Error| {
            log::warn!("cannot look for an open window: {e}");
            false
        })
}

fn follow_settings(cx: &mut App) {
    let path = marka_settings::default_path();
    let (tx, rx) = smol::channel::bounded(1);
    let watcher = watch(&path, move || {
        let _ = tx.try_send(());
    });
    let watcher = match watcher {
        Ok(watcher) => watcher,
        Err(e) => {
            log::warn!("cannot watch {}: {e}", path.display());
            return;
        }
    };
    cx.spawn(async move |cx| {
        let _watcher = watcher;
        while rx.recv().await.is_ok() {
            cx.update(|cx| reload(cx, &discover()));
        }
    })
    .detach();
}

/// Watches the directory: saving replaces the file, which would end a watch on the file itself.
fn watch(
    path: &Path,
    on_change: impl Fn() + Send + 'static,
) -> notify::Result<Debouncer<RecommendedWatcher>> {
    let name = path.file_name().map(ToOwned::to_owned);
    let mut debouncer = new_debouncer(
        Duration::from_millis(200),
        move |res: DebounceEventResult| match res {
            Ok(DebouncedEventBatch::Events(events)) => {
                if events.iter().any(|e| e.path.file_name() == name.as_deref()) {
                    on_change();
                }
            }
            Ok(_) => on_change(),
            Err(e) => log::debug!("settings watcher: {e}"),
        },
    )?;
    let dir = path.parent().unwrap_or(path);
    // Missing until the first save; without it a later save would go unnoticed.
    std::fs::create_dir_all(dir)?;
    debouncer
        .watcher()
        .watch(dir, RecursiveMode::NonRecursive)?;
    Ok(debouncer)
}

fn reload(cx: &mut App, themes: &[ThemeDef]) {
    match settings_store::reload(cx) {
        Ok(()) => apply_theme(cx, themes),
        Err(e) => log::warn!("{e}"),
    }
}

fn apply_theme(cx: &mut App, themes: &[ThemeDef]) {
    let settings = settings_store::settings(cx);
    let (theme, mode) = (find_in(themes, &settings.theme), settings.mode);
    apply(cx, &theme, mode);
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;

    use gpui::TestAppContext;
    use marka_compositor::Fht;
    use marka_settings::{Mode, Settings};
    use marka_ui::theme::{ActiveTheme, builtin, builtins};

    use super::*;

    fn window(id: &str, class: &str) -> Window {
        Window {
            id: id.into(),
            order: 0,
            class: class.into(),
            initial_class: class.into(),
            title: APP_ID.into(),
            workspace: 1,
            at: (0, 0),
            size: (1, 1),
            floating: false,
            fullscreen: false,
            hidden: false,
            focus_history: 0,
            identifier: None,
        }
    }

    #[test]
    fn existing_matches_the_class() {
        let other = window("1", "marka");
        let ours = window("2", "marka-sysmonitor");
        assert_eq!(existing(&[other.clone(), ours.clone()]), Some(&ours));
        assert_eq!(existing(&[other]), None);
        assert_eq!(existing(&[]), None);
    }

    #[test]
    fn a_silent_compositor_does_not_block_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("fht.sock");
        let missing = Compositor::Fht(Fht::new(sock.clone()));
        let timeout = Duration::from_millis(50);
        assert!(!smol::block_on(focus_existing(&missing, timeout)));
        let _listener = UnixListener::bind(&sock).unwrap();
        assert!(!smol::block_on(focus_existing(&missing, timeout)));
    }

    #[test]
    fn watch_reports_only_the_settings_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let (tx, rx) = mpsc::channel();
        let _watcher = watch(&path, move || {
            let _ = tx.send(());
        })
        .unwrap();
        std::fs::write(dir.path().join("other.toml"), "").unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(600)).is_err());
        Settings::default().save(&path).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
    }

    #[test]
    fn watch_works_before_the_first_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("marka/settings.toml");
        let (tx, rx) = mpsc::channel();
        let _watcher = watch(&path, move || {
            let _ = tx.send(());
        })
        .unwrap();
        Settings::default().save(&path).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
    }

    #[gpui::test]
    fn reload_applies_the_theme(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let saved = Settings {
            theme: "vercel".into(),
            mode: Mode::Light,
            ..Settings::default()
        };
        cx.update(|cx| {
            settings_store::init(cx, path.clone(), dir.path().join("dock.json"));
            apply(cx, builtin(), Mode::Dark);
            saved.save(&path).unwrap();
            reload(cx, builtins());
            assert_eq!(cx.theme().id, "vercel");
            assert_eq!(cx.theme().mode, Mode::Light);
            std::fs::write(&path, "not = [toml").unwrap();
            reload(cx, builtins());
            assert_eq!(cx.theme().id, "vercel");
        });
    }
}
