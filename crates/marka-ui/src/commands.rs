use std::{
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{App, FutureExt as _, Global, Task};
pub use marka_ipc::{
    BrightnessOp, CaptureMode, CaptureOp, MicOp, OsdOp, Reply, Request, Topic, VolumeOp,
};

pub type Handler = Box<dyn Fn(&Request, &mut App) -> Result<(), String>>;
pub type ShutdownHook = Box<dyn FnOnce(&mut App) -> Task<()>>;

pub const SHUTDOWN_LIMIT: Duration = Duration::from_secs(1);
const DOUBLE_TAP: Duration = Duration::from_millis(400);

#[derive(Default)]
struct Registry {
    handlers: HashMap<Topic, Rc<Handler>>,
    windows: HashMap<&'static str, fn(&mut App)>,
    openers: HashMap<&'static str, fn(&mut App)>,
    last_tap: Option<(&'static str, Instant)>,
    hooks: Vec<ShutdownHook>,
    shutting_down: bool,
}

impl Global for Registry {}

pub fn register(cx: &mut App, topic: Topic, handler: Handler) {
    let previous = cx
        .default_global::<Registry>()
        .handlers
        .insert(topic, Rc::new(handler));
    if previous.is_some() {
        log::warn!("{} handler replaced", topic.name());
    }
}

pub fn dispatch(cx: &mut App, req: &Request) -> Reply {
    let Some(topic) = req.topic() else {
        return Reply::Err("unknown request".into());
    };
    let Some(handler) = cx
        .default_global::<Registry>()
        .handlers
        .get(&topic)
        .cloned()
    else {
        return Reply::Err(format!("{} not available", topic.name()));
    };
    match handler(req, cx) {
        Ok(()) => Reply::Ok,
        Err(m) => Reply::Err(m),
    }
}

pub fn register_window(cx: &mut App, name: &'static str, toggle: fn(&mut App)) {
    if cx
        .default_global::<Registry>()
        .windows
        .insert(name, toggle)
        .is_some()
    {
        log::warn!("window {name} replaced");
    }
}

/// Open-only counterpart of `register_window`, for windows that are not panels.
pub fn register_opener(cx: &mut App, name: &'static str, open: fn(&mut App)) {
    cx.default_global::<Registry>().openers.insert(name, open);
}

pub fn open_window(cx: &mut App, name: &str) -> Reply {
    let Some(open) = cx.default_global::<Registry>().openers.get(name).copied() else {
        return Reply::Err(format!("unknown window {name}"));
    };
    open(cx);
    Reply::Ok
}

pub fn toggle_window(cx: &mut App, name: &str) -> Reply {
    let Some(toggle) = cx.default_global::<Registry>().windows.get(name).copied() else {
        return Reply::Err(format!("unknown window {name}"));
    };
    toggle(cx);
    Reply::Ok
}

/// Toggles the window on the second of two taps within `DOUBLE_TAP`.
pub fn tap_window(cx: &mut App, name: &str, now: Instant) -> Reply {
    let registry = cx.default_global::<Registry>();
    let Some((&name, &toggle)) = registry.windows.get_key_value(name) else {
        return Reply::Err(format!("unknown window {name}"));
    };
    let double = registry
        .last_tap
        .take()
        .is_some_and(|(last, at)| last == name && now.saturating_duration_since(at) <= DOUBLE_TAP);
    if double {
        toggle(cx);
    } else {
        registry.last_tap = Some((name, now));
    }
    Reply::Ok
}

pub fn on_shutdown(cx: &mut App, hook: ShutdownHook) {
    cx.default_global::<Registry>().hooks.push(hook);
}

pub fn shutting_down(cx: &App) -> bool {
    cx.try_global::<Registry>().is_some_and(|r| r.shutting_down)
}

pub fn cancel_shutdown(cx: &mut App) {
    cx.default_global::<Registry>().shutting_down = false;
}

pub fn shutdown(cx: &mut App) -> Task<()> {
    let registry = cx.default_global::<Registry>();
    registry.shutting_down = true;
    let hooks = std::mem::take(&mut registry.hooks);
    let tasks: Vec<Task<()>> = hooks.into_iter().map(|hook| hook(cx)).collect();
    let executor = cx.background_executor().clone();
    cx.spawn(async move |_| {
        let all = async {
            for task in tasks {
                task.await;
            }
        };
        if all.with_timeout(SHUTDOWN_LIMIT, &executor).await.is_err() {
            log::warn!("shutdown hooks exceeded {SHUTDOWN_LIMIT:?}, abandoning");
        }
    })
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use gpui::{AppContext as _, TestAppContext};

    use super::*;

    fn ok_handler(log: &Rc<RefCell<Vec<Request>>>) -> Handler {
        let log = log.clone();
        Box::new(move |req, _| {
            log.borrow_mut().push(req.clone());
            Ok(())
        })
    }

    #[gpui::test]
    fn unregistered_topic_not_available(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert_eq!(
                dispatch(cx, &Request::Volume(VolumeOp::Up(5))),
                Reply::Err("audio not available".into())
            );
            assert_eq!(
                dispatch(cx, &Request::Osd(OsdOp::CapsLock)),
                Reply::Err("osd not available".into())
            );
            assert_eq!(
                dispatch(cx, &Request::Quit),
                Reply::Err("unknown request".into())
            );
        });
    }

    #[gpui::test]
    fn registered_handler_runs(cx: &mut TestAppContext) {
        let log = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            register(cx, Topic::Audio, ok_handler(&log));
            assert_eq!(dispatch(cx, &Request::Mic(MicOp::Mute)), Reply::Ok);
            assert_eq!(*log.borrow(), vec![Request::Mic(MicOp::Mute)]);

            register(
                cx,
                Topic::Audio,
                Box::new(|_, _| Err("audio service unavailable".into())),
            );
            assert_eq!(
                dispatch(cx, &Request::Mic(MicOp::Mute)),
                Reply::Err("audio service unavailable".into())
            );
        });
    }

    #[gpui::test]
    fn reregistration_replaces(cx: &mut TestAppContext) {
        let first = Rc::new(RefCell::new(Vec::new()));
        let second = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            register(cx, Topic::Audio, ok_handler(&first));
            register(cx, Topic::Audio, ok_handler(&second));
            dispatch(cx, &Request::Volume(VolumeOp::Mute));
        });
        assert!(first.borrow().is_empty());
        assert_eq!(second.borrow().len(), 1);
    }

    struct Toggled(u32);
    impl Global for Toggled {}

    #[gpui::test]
    fn windows_toggle_or_err(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Toggled(0));
            assert_eq!(
                toggle_window(cx, "foo"),
                Reply::Err("unknown window foo".into())
            );
            register_window(cx, "runner", |cx| cx.global_mut::<Toggled>().0 += 1);
            assert_eq!(toggle_window(cx, "runner"), Reply::Ok);
            assert_eq!(cx.global::<Toggled>().0, 1);
        });
    }

    /// Total toggles after each `(window, milliseconds since start)` tap.
    fn tap_all(cx: &mut TestAppContext, taps: &[(&str, u64)]) -> Vec<u32> {
        cx.update(|cx| {
            cx.set_global(Toggled(0));
            register_window(cx, "emoji", |cx| cx.global_mut::<Toggled>().0 += 1);
            register_window(cx, "runner", |cx| cx.global_mut::<Toggled>().0 += 1);
            let start = Instant::now();
            taps.iter()
                .map(|(name, ms)| {
                    let now = start + Duration::from_millis(*ms);
                    assert_eq!(tap_window(cx, name, now), Reply::Ok);
                    cx.global::<Toggled>().0
                })
                .collect()
        })
    }

    #[gpui::test]
    fn one_tap_does_nothing(cx: &mut TestAppContext) {
        assert_eq!(tap_all(cx, &[("emoji", 0)]), [0]);
    }

    #[gpui::test]
    fn second_tap_within_limit_toggles(cx: &mut TestAppContext) {
        assert_eq!(tap_all(cx, &[("emoji", 0), ("emoji", 400)]), [0, 1]);
    }

    #[gpui::test]
    fn late_tap_counts_as_a_new_first(cx: &mut TestAppContext) {
        let taps = [("emoji", 0), ("emoji", 401), ("emoji", 801)];
        assert_eq!(tap_all(cx, &taps), [0, 0, 1]);
    }

    #[gpui::test]
    fn third_quick_tap_does_not_toggle_again(cx: &mut TestAppContext) {
        let taps = [("emoji", 0), ("emoji", 100), ("emoji", 200)];
        assert_eq!(tap_all(cx, &taps), [0, 1, 1]);
    }

    #[gpui::test]
    fn taps_on_different_names_do_not_combine(cx: &mut TestAppContext) {
        let taps = [("emoji", 0), ("runner", 100), ("emoji", 200)];
        assert_eq!(tap_all(cx, &taps), [0, 0, 0]);
    }

    #[gpui::test]
    fn tap_on_unknown_window_errs(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert_eq!(
                tap_window(cx, "foo", Instant::now()),
                Reply::Err("unknown window foo".into())
            );
        });
    }

    #[gpui::test]
    fn openers_open_or_err(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Toggled(0));
            assert_eq!(
                open_window(cx, "foo"),
                Reply::Err("unknown window foo".into())
            );
            register_opener(cx, "foo", |cx| cx.global_mut::<Toggled>().0 += 1);
            assert_eq!(open_window(cx, "foo"), Reply::Ok);
            assert_eq!(open_window(cx, "foo"), Reply::Ok);
            assert_eq!(cx.global::<Toggled>().0, 2);
        });
    }

    fn spawn_shutdown(cx: &mut TestAppContext) -> Rc<Cell<bool>> {
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        cx.update(|cx| {
            let task = shutdown(cx);
            cx.spawn(async move |_| {
                task.await;
                flag.set(true);
            })
            .detach();
        });
        done
    }

    #[gpui::test]
    fn shutdown_runs_every_hook(cx: &mut TestAppContext) {
        let ran = Rc::new(Cell::new(0));
        cx.update(|cx| {
            for _ in 0..2 {
                let ran = ran.clone();
                on_shutdown(
                    cx,
                    Box::new(move |_| {
                        ran.set(ran.get() + 1);
                        Task::ready(())
                    }),
                );
            }
        });
        let done = spawn_shutdown(cx);
        cx.run_until_parked();
        assert!(done.get());
        assert_eq!(ran.get(), 2);

        let done = spawn_shutdown(cx);
        cx.run_until_parked();
        assert!(done.get());
        assert_eq!(ran.get(), 2);
    }

    #[gpui::test]
    fn shutdown_abandons_hung_hook(cx: &mut TestAppContext) {
        cx.update(|cx| {
            on_shutdown(
                cx,
                Box::new(|cx| cx.background_spawn(std::future::pending())),
            );
        });
        let done = spawn_shutdown(cx);
        cx.run_until_parked();
        assert!(!done.get());
        cx.advance_clock(SHUTDOWN_LIMIT);
        cx.run_until_parked();
        assert!(done.get());
    }

    #[gpui::test]
    fn shutdown_marks_shutting_down(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(!shutting_down(cx));
            shutdown(cx).detach();
            assert!(shutting_down(cx));
        });
    }

    #[gpui::test]
    fn cancel_shutdown_clears_flag(cx: &mut TestAppContext) {
        cx.update(|cx| {
            shutdown(cx).detach();
            cancel_shutdown(cx);
            assert!(!shutting_down(cx));
        });
    }
}
