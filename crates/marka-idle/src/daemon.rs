use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::time::Duration;

use marka_settings::{IdleSettings, Settings};
use marka_system::{Inhibitor, Logind};
use notify_debouncer_mini::notify::RecursiveMode;
use notify_debouncer_mini::{DebounceEventResult, DebouncedEventBatch, new_debouncer};
use smithay_client_toolkit::reexports::calloop::channel::{self, Event, Sender};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{EventLoop, LoopHandle};
use smol::stream::StreamExt;

use crate::dim::Dimmer;
use crate::engine::{Effect, Engine};
use crate::steps;
use crate::wayland::{Idle, IdleError, IdleEvent};

const RECHECK: Duration = Duration::from_secs(30);
const SETTINGS_FILE: &str = "settings.toml";

enum LogindEvent {
    Lock,
    Sleep(bool),
}

struct Daemon {
    idle: Idle,
    engine: Engine,
    dimmer: Dimmer,
    logind: Arc<Logind>,
    settings: IdleSettings,
    sleep_lock: Option<Inhibitor>,
    recheck_armed: bool,
    handle: LoopHandle<'static, Daemon>,
}

/// 78 (`EX_CONFIG`) when the compositor lacks ext-idle-notify, so systemd stops retrying.
pub fn exit_code(e: &IdleError) -> u8 {
    match e {
        IdleError::NoNotifier => 78,
        _ => 1,
    }
}

fn lock_command() -> Command {
    let mut cmd = Command::new("marka-lock");
    // stderr inherits so lock errors reach the journal.
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    cmd
}

pub fn spawn_lock() {
    match lock_command().spawn() {
        Ok(mut child) => {
            // Blocking wait on its own thread: lock can last hours.
            std::thread::spawn(move || match child.wait() {
                Ok(status) if !status.success() => {
                    log::log!(
                        lock_exit_level(status.code()),
                        "marka-lock exited with {status}"
                    )
                }
                Ok(_) => {}
                Err(e) => log::warn!("wait for marka-lock: {e}"),
            });
        }
        Err(e) => log::error!("spawn marka-lock: {e}"),
    }
}

/// marka-lock exits 1 when a lock is already running.
fn lock_exit_level(code: Option<i32>) -> log::Level {
    if code == Some(1) {
        log::Level::Info
    } else {
        log::Level::Warn
    }
}

/// Whether to lock before sleep, and whether to wait for it: waiting only helps
/// while the delay inhibitor holds sleep back.
fn sleep_plan(lock_before_sleep: bool, inhibitor_held: bool) -> Option<bool> {
    lock_before_sleep.then_some(inhibitor_held)
}

fn is_settings_file(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == SETTINGS_FILE)
}

pub fn run() -> ExitCode {
    let (idle, source, idle_rx) = match Idle::connect() {
        Ok(v) => v,
        Err(e) => {
            log::error!("idle: {e}");
            return ExitCode::from(exit_code(&e));
        }
    };
    let logind = match smol::block_on(Logind::connect()) {
        Ok(l) => Arc::new(l),
        Err(e) => {
            log::error!("idle: cannot connect to logind: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut event_loop = match EventLoop::<Daemon>::try_new() {
        Ok(l) => l,
        Err(e) => {
            log::error!("idle: event loop: {e}");
            return ExitCode::FAILURE;
        }
    };
    let handle = event_loop.handle();
    let path = marka_settings::default_path();
    let settings = Settings::load(&path).idle;
    let mut d = Daemon {
        idle,
        engine: Engine::new(),
        dimmer: Dimmer::find(),
        logind: logind.clone(),
        settings: settings.clone(),
        sleep_lock: None,
        recheck_armed: false,
        handle: handle.clone(),
    };
    d.idle.set_steps(&steps(&settings));
    // A previous instance may have died with the outputs off.
    d.idle.screens(true);
    d.sync_sleep_lock();

    let (logind_tx, logind_rx) = channel::channel();
    let (reload_tx, reload_rx) = channel::channel();
    let inserted = handle
        .insert_source(source, |_, queue, d| queue.dispatch_pending(&mut d.idle))
        .map_err(|e| e.error.to_string())
        .and(
            handle
                .insert_source(idle_rx, |e, _, d| {
                    if let Event::Msg(e) = e {
                        d.on_idle(e);
                    }
                })
                .map_err(|e| e.error.to_string()),
        )
        .and(
            handle
                .insert_source(logind_rx, |e, _, d| {
                    if let Event::Msg(e) = e {
                        d.on_logind(e);
                    }
                })
                .map_err(|e| e.error.to_string()),
        )
        .and(
            handle
                .insert_source(reload_rx, move |e, _, d| {
                    if let Event::Msg(()) = e {
                        match Settings::try_load(&marka_settings::default_path()) {
                            Ok(s) => d.reload(&s.idle),
                            Err(e) => log::warn!("idle: keeping current settings: {e}"),
                        }
                    }
                })
                .map_err(|e| e.error.to_string()),
        );
    if let Err(e) = inserted {
        log::error!("idle: event loop: {e}");
        return ExitCode::FAILURE;
    }

    std::thread::spawn(move || smol::block_on(forward_logind(&logind, logind_tx)));
    let _watcher = watch_settings(&path, reload_tx);

    log::info!("idle: running");
    match event_loop.run(None, &mut d, |_| {}) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::error!("idle: event loop: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn forward_logind(logind: &Logind, tx: Sender<LogindEvent>) {
    let lock = async {
        match logind.lock_requests().await {
            Ok(s) => {
                let mut s = pin!(s);
                while s.next().await.is_some() {
                    let _ = tx.send(LogindEvent::Lock);
                }
                log::warn!("idle: logind lock requests ended; loginctl lock-session will not lock");
            }
            Err(e) => log::warn!(
                "idle: cannot subscribe to logind lock requests ({e}); loginctl lock-session will not lock"
            ),
        }
    };
    let sleep = async {
        match logind.prepare_for_sleep().await {
            Ok(s) => {
                let mut s = pin!(s);
                while let Some(start) = s.next().await {
                    let _ = tx.send(LogindEvent::Sleep(start));
                }
                log::warn!("idle: logind PrepareForSleep stream ended");
            }
            Err(e) => log::warn!("idle: cannot subscribe to PrepareForSleep: {e}"),
        }
    };
    smol::future::zip(lock, sleep).await;
}

fn watch_settings(
    path: &Path,
    tx: Sender<()>,
) -> Option<notify_debouncer_mini::Debouncer<notify_debouncer_mini::notify::RecommendedWatcher>> {
    let dir = path.parent().map(PathBuf::from)?;
    let debouncer = new_debouncer(
        Duration::from_millis(200),
        move |res: DebounceEventResult| match res {
            Ok(DebouncedEventBatch::Events(events)) => {
                if events.iter().any(|e| is_settings_file(&e.path)) {
                    let _ = tx.send(());
                }
            }
            Ok(_) => {
                let _ = tx.send(());
            }
            Err(e) => log::debug!("idle: settings watcher error: {e}"),
        },
    );
    let mut debouncer = match debouncer {
        Ok(d) => d,
        Err(e) => {
            log::warn!("idle: cannot watch settings, reload disabled: {e}");
            return None;
        }
    };
    if let Err(e) = debouncer.watcher().watch(&dir, RecursiveMode::NonRecursive) {
        log::warn!("idle: cannot watch {}, reload disabled: {e}", dir.display());
        return None;
    }
    Some(debouncer)
}

impl Daemon {
    fn idle_inhibited(&self) -> bool {
        smol::block_on(self.logind.idle_inhibited()).unwrap_or_else(|e| {
            log::warn!("idle: cannot read inhibitors: {e}");
            false
        })
    }

    fn on_idle(&mut self, event: IdleEvent) {
        let effects = match event {
            IdleEvent::Idled(step) => {
                let inhibited = self.idle_inhibited();
                if inhibited {
                    log::info!("idle: {step:?} pending, idle inhibited");
                }
                self.engine.idled(step, inhibited)
            }
            IdleEvent::Resumed(step) => self.engine.resumed(step),
        };
        self.apply(effects);
        self.arm_recheck();
    }

    fn arm_recheck(&mut self) {
        if self.recheck_armed || !self.engine.has_pending() {
            return;
        }
        let added = self
            .handle
            .insert_source(Timer::from_duration(RECHECK), |_, _, d| {
                let inhibited = d.idle_inhibited();
                let effects = d.engine.recheck(inhibited);
                d.apply(effects);
                if d.engine.has_pending() {
                    TimeoutAction::ToDuration(RECHECK)
                } else {
                    d.recheck_armed = false;
                    TimeoutAction::Drop
                }
            });
        match added {
            Ok(_) => self.recheck_armed = true,
            Err(e) => log::warn!("idle: recheck timer: {}", e.error),
        }
    }

    fn apply(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            log::info!("idle: {effect:?}");
            match effect {
                Effect::Dim => self.dimmer.dim(&self.logind),
                Effect::Undim => self.dimmer.undim(&self.logind),
                Effect::ScreensOff => self.idle.screens(false),
                Effect::ScreensOn => self.idle.screens(true),
                Effect::Lock => spawn_lock(),
                Effect::Suspend => {
                    if let Err(e) = smol::block_on(self.logind.suspend()) {
                        log::warn!("idle: suspend: {e}");
                    }
                }
            }
        }
    }

    fn on_logind(&mut self, event: LogindEvent) {
        match event {
            LogindEvent::Lock => {
                log::info!("idle: lock requested");
                spawn_lock();
            }
            LogindEvent::Sleep(true) => {
                let Some(wait) =
                    sleep_plan(self.settings.lock_before_sleep, self.sleep_lock.is_some())
                else {
                    return;
                };
                spawn_lock();
                if wait {
                    self.wait_locked();
                }
                self.sleep_lock = None;
            }
            LogindEvent::Sleep(false) => {
                let effects = self.engine.screens_on_after_sleep();
                self.apply(effects);
                self.sync_sleep_lock();
            }
        }
    }

    /// Gives the locker up to 2 s to cover the screen before sleep proceeds.
    fn wait_locked(&self) {
        for _ in 0..20 {
            if matches!(smol::block_on(self.logind.locked_hint()), Ok(true)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        log::warn!("idle: session not locked after 2 s, letting sleep proceed");
    }

    fn sync_sleep_lock(&mut self) {
        if !self.settings.lock_before_sleep {
            self.sleep_lock = None;
            return;
        }
        if self.sleep_lock.is_some() {
            return;
        }
        let taken = smol::block_on(
            self.logind
                .inhibit_sleep_delay("Marka idle", "Lock before sleep"),
        );
        match taken {
            Ok(i) => self.sleep_lock = Some(i),
            Err(e) => log::warn!("idle: cannot take sleep inhibitor: {e}"),
        }
    }

    fn reload(&mut self, new: &IdleSettings) {
        if *new == self.settings {
            return;
        }
        log::info!("idle: settings reloaded");
        self.settings = new.clone();
        let effects = self.engine.reset();
        self.apply(effects);
        self.idle.set_steps(&steps(new));
        self.sync_sleep_lock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_stops_retry_without_protocol() {
        assert_eq!(exit_code(&IdleError::NoNotifier), 78);
    }

    #[test]
    fn only_settings_toml_triggers_reload() {
        assert!(is_settings_file(Path::new("/c/marka/settings.toml")));
        assert!(!is_settings_file(Path::new("/c/marka/settings.toml.bak")));
        assert!(!is_settings_file(Path::new("/c/marka/.settings.toml.tmp")));
    }

    #[test]
    fn locks_before_sleep_even_without_inhibitor() {
        assert_eq!(sleep_plan(true, true), Some(true));
        assert_eq!(sleep_plan(true, false), Some(false));
        assert_eq!(sleep_plan(false, false), None);
    }

    #[test]
    fn already_running_lock_is_not_a_warning() {
        assert_eq!(lock_exit_level(Some(1)), log::Level::Info);
        assert_eq!(lock_exit_level(Some(2)), log::Level::Warn);
        assert_eq!(lock_exit_level(None), log::Level::Warn);
    }

    #[test]
    fn lock_command_runs_marka_lock() {
        assert_eq!(lock_command().get_program(), "marka-lock");
    }
}
