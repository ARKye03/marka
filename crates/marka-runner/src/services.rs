use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext, AsyncApp, Global, Task};
use marka_apps::{
    AppEntry, AppsWatcher, LaunchCounts, Launcher, ScanOptions, UwsmLaunch, app_dirs, parse_entry,
    scan, watch,
};
use marka_compositor::{Action, Compositor, Kind, Window};
use marka_search::{SearchProvider, find_provider};
use marka_settings::UnitKind;
use marka_system::Clipboard;
use marka_ui::commands;
use marka_ui::settings_store::{self, SettingsStore};
use marka_ui::window_slot::{self, WindowSlot};

use crate::mode::{ModeId, Origin, ToggleAction, toggle_action};
use crate::rates::RateStore;
use crate::view::{Runner, Start, open_runner};

const PROVIDER_INI: &str = "org.gnome.Nautilus.search-provider.ini";
const SYSMONITOR: &str = "marka-sysmonitor.desktop";
const SYSMONITOR_ENTRY: &str = include_str!("../../../contrib/marka-sysmonitor.desktop");

#[derive(Clone, Default)]
pub(crate) enum ClipClient {
    #[default]
    Unknown,
    Ready(Arc<Clipboard>),
    Failed,
}

/// Time for the compositor to unmap the closed runner: Hyprland refuses to focus a window
/// while a layer holds the keyboard.
const UNMAP_DELAY: Duration = Duration::from_millis(50);

/// Every open window, and the active workspace when known.
pub(crate) type OpenWindows = (Vec<Window>, Option<i32>);
type ListWindows = Rc<dyn Fn(&App) -> Task<io::Result<OpenWindows>>>;
type Sink = Rc<dyn Fn(Action, &App)>;

/// What the windows mode needs from the compositor.
#[derive(Clone)]
pub(crate) struct WindowAccess {
    pub list: ListWindows,
    pub sink: Sink,
}

impl WindowAccess {
    fn detect(cx: &App) -> Option<Self> {
        let Some(comp) = Compositor::detect() else {
            log::error!("runner: no compositor detected");
            return None;
        };
        if comp.kind() == Kind::Fht {
            // fht does not report the focus order; `windows()` only knows it while a watch runs.
            let comp = comp.clone();
            cx.background_spawn(async move { comp.watch(|_| {}).await })
                .detach();
        }
        let lister = comp.clone();
        Some(Self {
            list: Rc::new(move |cx| {
                let comp = lister.clone();
                cx.background_spawn(async move {
                    let windows = comp.windows().await?;
                    let active = comp.outputs().await.map(|outputs| {
                        let focused = outputs.into_iter().find(|o| o.focused)?;
                        Some(focused.active_workspace)
                    });
                    let active = active.unwrap_or_else(|e| {
                        log::warn!("runner: active workspace: {e}");
                        None
                    });
                    Ok((windows, active))
                })
            }),
            sink: Rc::new(move |action, cx| {
                let comp = comp.clone();
                let unmapped = cx.background_executor().timer(UNMAP_DELAY);
                cx.background_spawn(async move {
                    unmapped.await;
                    if let Err(e) = comp.dispatch(&action).await {
                        log::error!("dispatch {action:?}: {e}");
                    }
                })
                .detach();
            }),
        })
    }
}

#[derive(Default)]
pub(crate) struct Services {
    pub counts: LaunchCounts,
    pub launcher: Option<Arc<Launcher>>,
    pub provider: Option<Arc<SearchProvider>>,
    pub window: WindowSlot<Runner>,
    /// Mode the window will be in once a pending open completes.
    pending_start: Option<Start>,
    pub clip: ClipClient,
    /// `None` without a compositor.
    pub windows: Option<WindowAccess>,
    _watcher: Option<AppsWatcher>,
}

impl Global for Services {}

#[derive(Default)]
pub struct AppIndex {
    pub apps: Vec<Arc<AppEntry>>,
}

impl Global for AppIndex {}

pub fn init(cx: &mut App) {
    marka_ui::input::bind_keys(cx);
    crate::view::bind_keys(cx);
    commands::register_window(cx, "runner", toggle);
    commands::register_window(cx, "clipboard", toggle_clipboard);
    commands::register_window(cx, "windows", toggle_windows);
    commands::register_window(cx, "emoji", toggle_emoji);
    commands::register_opener(cx, "sysmonitor", open_sysmonitor);

    let dirs = app_dirs();
    let (tx, rx) = smol::channel::unbounded::<()>();
    let watcher = match watch(dirs.clone(), move || {
        let _ = tx.try_send(());
    }) {
        Ok(w) => Some(w),
        Err(e) => {
            log::warn!("desktop entries will not reload: {e}");
            None
        }
    };
    let windows = WindowAccess::detect(cx);
    cx.set_global(Services {
        windows,
        _watcher: watcher,
        ..Default::default()
    });
    cx.set_global(AppIndex::default());
    cx.set_global(RateStore::detect());

    // Waits on the watcher channel only; idle costs no wakeups.
    cx.spawn(async move |cx| {
        loop {
            let d = dirs.clone();
            let apps = cx
                .background_executor()
                .spawn(async move { load_apps(&d) })
                .await;
            cx.update(|cx| cx.set_global(AppIndex { apps }));
            if rx.recv().await.is_err() {
                return;
            }
            while rx.try_recv().is_ok() {}
        }
    })
    .detach();

    cx.spawn(async move |cx| {
        let (counts, provider) = cx
            .background_executor()
            .spawn(async {
                let counts = LaunchCounts::load(&LaunchCounts::default_path());
                let provider = find_provider(PROVIDER_INI, &data_roots());
                if provider.is_none() {
                    log::warn!("{PROVIDER_INI} not found; file search disabled");
                }
                (counts, provider.map(|p| Arc::new(SearchProvider::new(p))))
            })
            .await;
        cx.update(|cx| {
            let s = cx.global_mut::<Services>();
            s.counts = counts;
            s.provider = provider;
        });
    })
    .detach();

    cx.spawn(async move |cx: &mut AsyncApp| {
        let launcher = cx.background_executor().spawn(Launcher::detect()).await;
        cx.update(|cx| cx.global_mut::<Services>().launcher = Some(Arc::new(launcher)));
    })
    .detach();
}

fn entry_stem(id: &str) -> &str {
    id.strip_suffix(".desktop").unwrap_or(id)
}

fn find_app(apps: &[Arc<AppEntry>], id: &str) -> Option<Arc<AppEntry>> {
    let id = entry_stem(id);
    apps.iter().find(|a| entry_stem(&a.id) == id).cloned()
}

/// The index has no entry while it loads, or when the user hid it from the launcher.
fn sysmonitor_app(apps: &[Arc<AppEntry>]) -> Option<Arc<AppEntry>> {
    find_app(apps, SYSMONITOR)
        .or_else(|| parse_entry(SYSMONITOR, SYSMONITOR_ENTRY, "").map(Arc::new))
}

fn open_sysmonitor(cx: &mut App) {
    if let Some(app) = sysmonitor_app(&cx.global::<AppIndex>().apps) {
        launch_app(cx, app);
    }
}

pub fn launch_app(cx: &mut App, app: Arc<AppEntry>) {
    let services = cx.global_mut::<Services>();
    services.counts.bump(&app.id);
    let counts = services.counts.clone();
    let launcher = services.launcher.clone();
    let uwsm = if cx.has_global::<SettingsStore>() {
        settings_store::settings(cx).uwsm.clone()
    } else {
        Default::default()
    };
    let mode = match (uwsm.launch, uwsm.unit) {
        (false, _) => UwsmLaunch::Off,
        (true, UnitKind::Scope) => UwsmLaunch::Scope,
        (true, UnitKind::Service) => UwsmLaunch::Service,
    };
    cx.background_spawn(async move {
        if let Err(e) = counts.save(&LaunchCounts::default_path()) {
            log::warn!("save launch counts: {e}");
        }
    })
    .detach();
    cx.background_spawn(async move {
        let launcher = match launcher {
            Some(l) => l,
            None => Arc::new(Launcher::detect().await),
        };
        if let Err(e) = launcher.launch(&app, mode).await {
            log::error!("launch {}: {e}", app.id);
        }
    })
    .detach();
}

fn slot(cx: &mut App) -> &mut WindowSlot<Runner> {
    &mut cx.global_mut::<Services>().window
}

pub fn toggle(cx: &mut App) {
    let received = Instant::now();
    if window_slot::close(cx, slot) {
        return;
    }
    open(received, Start::Search, cx);
}

pub fn toggle_clipboard(cx: &mut App) {
    toggle_mode(cx, ModeId::Clipboard);
}

pub fn toggle_windows(cx: &mut App) {
    toggle_mode(cx, ModeId::Windows);
}

pub fn toggle_emoji(cx: &mut App) {
    toggle_mode(cx, ModeId::Emoji);
}

pub(crate) fn toggle_mode(cx: &mut App, mode: ModeId) {
    let received = Instant::now();
    let handle = slot(cx).handle();
    let showing = if slot(cx).is_pending() {
        Some(match cx.global::<Services>().pending_start {
            Some(Start::Mode(pending)) => Some(pending),
            Some(Start::Search) | None => None,
        })
    } else {
        handle.and_then(|h| h.update(cx, |runner, _, _| runner.mode_id()).ok())
    };
    match toggle_action(showing, mode) {
        ToggleAction::Open => open(received, Start::Mode(mode), cx),
        ToggleAction::Switch => {
            cx.global_mut::<Services>().pending_start = Some(Start::Mode(mode));
            window_slot::when_open(cx, slot, move |runner, window, cx| {
                runner.enter_mode(mode, Origin::Keybind, window, cx)
            });
        }
        ToggleAction::Close => {
            if let Some(handle) = handle {
                let _ = handle.update(cx, |runner, window, cx| {
                    runner.close_from_toggle(window, cx)
                });
            }
            window_slot::close(cx, slot);
        }
    }
}

fn open(received: Instant, start: Start, cx: &mut App) {
    cx.global_mut::<Services>().pending_start = Some(start);
    let opening = open_runner(received, start, cx);
    window_slot::open(cx, slot, opening, |e, _| log::error!("open runner: {e}"));
}

fn load_apps(dirs: &[PathBuf]) -> Vec<Arc<AppEntry>> {
    let start = Instant::now();
    let apps: Vec<_> = scan(dirs, &ScanOptions::detect())
        .into_iter()
        .map(Arc::new)
        .collect();
    log::debug!("indexed {} apps in {:?}", apps.len(), start.elapsed());
    apps
}

/// `$XDG_DATA_HOME` then `$XDG_DATA_DIRS`, as the search-provider lookup expects.
fn data_roots() -> Vec<PathBuf> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let home = env("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let system = env("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    home.into_iter()
        .chain(
            system
                .split(':')
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    fn app(id: &str) -> Arc<AppEntry> {
        let src = "[Desktop Entry]\nType=Application\nName=Foo\nExec=foo\n";
        Arc::new(parse_entry(id, src, "Hyprland").unwrap())
    }

    #[test]
    fn find_app_ignores_the_desktop_suffix_on_either_side() {
        for installed in ["marka-sysmonitor", "marka-sysmonitor.desktop"] {
            let apps = [app("foo"), app(installed)];
            for id in ["marka-sysmonitor", "marka-sysmonitor.desktop"] {
                let found = find_app(&apps, id).map(|a| a.id.clone());
                assert_eq!(found.as_deref(), Some(installed), "looking for {id}");
            }
        }
    }

    #[test]
    fn find_app_is_none_when_not_installed() {
        let apps = [app("foo"), app("marka-sysmonitor-extra")];
        assert!(find_app(&apps, "marka-sysmonitor").is_none());
        assert!(find_app(&[], "marka-sysmonitor").is_none());
    }

    #[test]
    fn sysmonitor_opens_without_an_indexed_entry() {
        let app = sysmonitor_app(&[app("foo")]).unwrap();
        assert_eq!(app.exec, ["marka-sysmonitor"]);
    }

    fn setup(cx: &mut App) {
        marka_ui::theme::apply(cx, marka_ui::theme::builtin(), Default::default());
        cx.set_global(Services::default());
        cx.set_global(AppIndex::default());
    }

    #[gpui::test]
    fn clipboard_toggle_switches_a_pending_runner(cx: &mut TestAppContext) {
        cx.update(|cx| {
            setup(cx);
            toggle(cx);
            toggle_clipboard(cx);
            // Keeps the clipboard page off the real session bus.
            cx.global_mut::<Services>().clip = ClipClient::Failed;
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(cx.windows().len(), 1);
            let handle = slot(cx).handle().unwrap();
            assert!(handle.read(cx).unwrap().is_clipboard());
        });
    }

    #[gpui::test]
    fn windows_toggle_switches_mode_then_closes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            setup(cx);
            toggle_clipboard(cx);
            // Keeps the clipboard page off the real session bus.
            cx.global_mut::<Services>().clip = ClipClient::Failed;
        });
        cx.run_until_parked();
        cx.update(toggle_windows);
        cx.run_until_parked();
        cx.update(|cx| {
            let handle = slot(cx).handle().unwrap();
            assert_eq!(handle.read(cx).unwrap().mode_id(), Some(ModeId::Windows));
            toggle_windows(cx);
        });
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.windows()).is_empty());
    }

    #[gpui::test]
    fn emoji_toggle_switches_mode_then_closes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            setup(cx);
            toggle_windows(cx);
        });
        cx.run_until_parked();
        cx.update(toggle_emoji);
        cx.run_until_parked();
        cx.update(|cx| {
            let handle = slot(cx).handle().unwrap();
            assert_eq!(handle.read(cx).unwrap().mode_id(), Some(ModeId::Emoji));
            toggle_emoji(cx);
        });
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.windows()).is_empty());
    }

    #[gpui::test]
    fn second_clipboard_toggle_cancels_a_pending_switch(cx: &mut TestAppContext) {
        cx.update(|cx| {
            setup(cx);
            toggle(cx);
            toggle_clipboard(cx);
            toggle_clipboard(cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(cx.windows().is_empty());
            assert!(slot(cx).handle().is_none());
        });
    }
}
