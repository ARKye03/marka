use gpui::{App, Context, Render, Task, Window, WindowHandle};

type OnOpen<V> = Box<dyn FnOnce(&mut V, &mut Window, &mut Context<V>)>;

/// A window that may still be opening.
pub struct WindowSlot<V> {
    handle: Option<WindowHandle<V>>,
    /// Callbacks to run once the pending open completes; `None` when nothing is pending.
    pending: Option<Vec<OnOpen<V>>>,
    /// Bumped on every change, so an open that completes late can tell it was superseded.
    generation: u64,
}

pub type SlotFn<V> = fn(&mut App) -> &mut WindowSlot<V>;

impl<V> Default for WindowSlot<V> {
    fn default() -> Self {
        Self {
            handle: None,
            pending: None,
            generation: 0,
        }
    }
}

impl<V> WindowSlot<V> {
    pub fn handle(&self) -> Option<WindowHandle<V>> {
        self.handle
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn set(&mut self, handle: WindowHandle<V>) {
        self.clear();
        self.handle = Some(handle);
    }

    /// Forgets the window without closing it; a pending open is cancelled.
    pub fn clear(&mut self) {
        self.handle = None;
        self.pending = None;
        self.generation += 1;
    }
}

/// Tracks `opening` in the slot, replacing whatever it held.
/// `on_error` is not called for an open that was cancelled.
pub fn open<V: Render>(
    cx: &mut App,
    slot: SlotFn<V>,
    opening: Task<gpui::Result<WindowHandle<V>>>,
    on_error: impl FnOnce(anyhow::Error, &mut App) + 'static,
) {
    close(cx, slot);
    let s = slot(cx);
    s.pending = Some(Vec::new());
    let generation = s.generation;
    cx.spawn(async move |cx| {
        let opened = opening.await;
        cx.update(|cx| {
            let s = slot(cx);
            if s.generation != generation {
                // Dropping the task would not close a window that already exists.
                match opened {
                    Ok(handle) => remove(cx, handle),
                    Err(e) => {
                        log::warn!("cancelled window open: {e}");
                        false
                    }
                };
                return;
            }
            let callbacks = s.pending.take().unwrap_or_default();
            match opened {
                Ok(handle) => {
                    s.set(handle);
                    for f in callbacks {
                        let _ = handle.update(cx, f);
                    }
                }
                Err(e) => on_error(e, cx),
            }
        });
    })
    .detach();
}

/// Returns whether a live or pending window was closed.
pub fn close<V: Render>(cx: &mut App, slot: SlotFn<V>) -> bool {
    let s = slot(cx);
    let (handle, pending) = (s.handle, s.is_pending());
    s.clear();
    handle.is_some_and(|h| remove(cx, h)) || pending
}

/// Runs `f` now if the window is open, once it opens if pending, never if closed.
pub fn when_open<V: Render>(
    cx: &mut App,
    slot: SlotFn<V>,
    f: impl FnOnce(&mut V, &mut Window, &mut Context<V>) + 'static,
) {
    let s = slot(cx);
    if let Some(pending) = &mut s.pending {
        pending.push(Box::new(f));
    } else if let Some(handle) = s.handle {
        let _ = handle.update(cx, f);
    }
}

fn remove<V: Render>(cx: &mut App, handle: WindowHandle<V>) -> bool {
    handle
        .update(cx, |_, window, _| window.remove_window())
        .is_ok()
}

#[cfg(test)]
mod tests {
    use gpui::{
        AppContext as _, Empty, Global, IntoElement, Render, TestAppContext, WindowOptions,
    };
    use smol::channel::{Sender, bounded};

    use super::*;
    use crate::panel;

    #[derive(Default)]
    struct View {
        touched: u32,
    }

    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    #[derive(Default)]
    struct Slots {
        a: WindowSlot<View>,
        b: WindowSlot<View>,
        errors: Vec<String>,
    }

    impl Global for Slots {}

    fn a(cx: &mut App) -> &mut WindowSlot<View> {
        &mut cx.default_global::<Slots>().a
    }

    fn b(cx: &mut App) -> &mut WindowSlot<View> {
        &mut cx.default_global::<Slots>().b
    }

    fn new_window(cx: &mut App) -> Task<gpui::Result<WindowHandle<View>>> {
        cx.open_window(WindowOptions::default(), |_, cx| {
            cx.new(|_| View::default())
        })
    }

    fn open_with(cx: &mut App, slot: SlotFn<View>, task: Task<gpui::Result<WindowHandle<View>>>) {
        open(cx, slot, task, |e, cx| {
            cx.default_global::<Slots>().errors.push(e.to_string())
        });
    }

    /// The window is created once the sender fires; dropping the sender fails the open.
    fn open_gated(cx: &mut App, slot: SlotFn<View>) -> Sender<()> {
        let (tx, rx) = bounded(1);
        let task = cx.spawn(async move |cx| {
            rx.recv().await?;
            cx.update(new_window).await
        });
        open_with(cx, slot, task);
        tx
    }

    fn windows(cx: &mut TestAppContext) -> usize {
        cx.update(|cx| cx.windows().len())
    }

    fn errors(cx: &mut TestAppContext) -> usize {
        cx.update(|cx| cx.default_global::<Slots>().errors.len())
    }

    #[gpui::test]
    fn double_toggle_while_pending_leaves_no_window(cx: &mut TestAppContext) {
        let gate = cx.update(|cx| open_gated(cx, a));
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(a(cx).is_pending());
            assert!(close(cx, a));
            assert!(!a(cx).is_pending());
        });
        gate.try_send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
        cx.update(|cx| {
            assert!(a(cx).handle().is_none());
            assert!(!close(cx, a));
        });
    }

    #[gpui::test]
    fn close_after_window_exists_but_before_slot_is_set_removes_it(cx: &mut TestAppContext) {
        let opened = cx.add_window(|_, _| View::default());
        cx.update(|cx| {
            open_with(cx, a, Task::ready(Ok(opened)));
            assert_eq!(cx.windows().len(), 1);
            assert!(close(cx, a));
        });
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
        assert!(cx.update(|cx| a(cx).handle().is_none()));
    }

    #[gpui::test]
    fn reopen_after_cancel_keeps_only_the_new_window(cx: &mut TestAppContext) {
        let first = cx.update(|cx| open_gated(cx, a));
        let second = cx.update(|cx| {
            close(cx, a);
            open_gated(cx, a)
        });
        second.try_send(()).unwrap();
        cx.run_until_parked();
        let kept = cx.update(|cx| a(cx).handle()).unwrap();
        first.try_send(()).unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(cx.windows(), [kept.into()]);
            assert_eq!(a(cx).handle(), Some(kept));
        });
    }

    #[gpui::test]
    fn failed_open_calls_on_error_and_clears_pending(cx: &mut TestAppContext) {
        let gate = cx.update(|cx| open_gated(cx, a));
        drop(gate);
        cx.run_until_parked();
        assert_eq!(errors(cx), 1);
        cx.update(|cx| {
            assert!(!a(cx).is_pending());
            assert!(a(cx).handle().is_none());
        });
    }

    #[gpui::test]
    fn cancelled_open_that_fails_leaves_the_new_one_pending(cx: &mut TestAppContext) {
        let first = cx.update(|cx| open_gated(cx, a));
        let _second = cx.update(|cx| {
            close(cx, a);
            open_gated(cx, a)
        });
        drop(first);
        cx.run_until_parked();
        assert_eq!(errors(cx), 0);
        assert!(cx.update(|cx| a(cx).is_pending()));
    }

    #[gpui::test]
    fn when_open_runs_after_pending_open(cx: &mut TestAppContext) {
        let touch = |cx: &mut App| when_open(cx, a, |view, _, _| view.touched += 1);
        let touched = |cx: &mut TestAppContext| {
            let handle = cx.update(|cx| a(cx).handle()).unwrap();
            handle.read_with(cx, |view, _| view.touched).unwrap()
        };
        let gate = cx.update(|cx| {
            touch(cx);
            open_gated(cx, a)
        });
        cx.update(touch);
        gate.try_send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(touched(cx), 1);
        cx.update(touch);
        assert_eq!(touched(cx), 2);
    }

    #[gpui::test]
    fn when_open_is_dropped_with_a_cancelled_open(cx: &mut TestAppContext) {
        let _first = cx.update(|cx| open_gated(cx, a));
        let gate = cx.update(|cx| {
            when_open(cx, a, |view, _, _| view.touched += 1);
            close(cx, a);
            open_gated(cx, a)
        });
        gate.try_send(()).unwrap();
        cx.run_until_parked();
        let handle = cx.update(|cx| a(cx).handle()).unwrap();
        assert_eq!(handle.read_with(cx, |view, _| view.touched).unwrap(), 0);
    }

    #[gpui::test]
    fn second_panel_replaces_a_pending_first(cx: &mut TestAppContext) {
        let gates = cx.update(|cx| {
            panel::register_panel(cx, "a", |cx| {
                close(cx, a);
            });
            panel::register_panel(cx, "b", |cx| {
                close(cx, b);
            });
            panel::opening(cx, "a");
            let first = open_gated(cx, a);
            panel::opening(cx, "b");
            [first, open_gated(cx, b)]
        });
        for gate in gates {
            gate.try_send(()).unwrap();
        }
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(a(cx).handle().is_none());
            let kept = b(cx).handle().unwrap();
            assert_eq!(cx.windows(), [kept.into()]);
        });
    }
}
