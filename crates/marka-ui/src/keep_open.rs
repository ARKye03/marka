use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, Render, Task};

use crate::commands;

const RETRY: Duration = Duration::from_secs(1);

/// Calls `open` whenever the last window showing a `V` has closed, once there is a display for it.
/// Only for windows that are always meant to be open.
pub fn keep_open<V: Render>(
    cx: &mut App,
    open: impl Fn(&mut App) -> Task<gpui::Result<()>> + 'static,
) {
    let open = Rc::new(open);
    let reopening = Rc::new(Cell::new(false));
    cx.on_window_closed(move |cx, _| {
        if is_open::<V>(cx) || commands::shutting_down(cx) || reopening.replace(true) {
            return;
        }
        let (open, reopening) = (open.clone(), reopening.clone());
        cx.spawn(async move |cx| {
            loop {
                // Also gives an owner that replaces its window time to do so.
                cx.background_executor().timer(RETRY).await;
                if cx.update(|cx| is_open::<V>(cx) || commands::shutting_down(cx)) {
                    break;
                }
                let opening = cx.update(|cx| (!cx.displays().is_empty()).then(|| open(cx)));
                // Checked again after `RETRY`: the new window may close before `opening` is done.
                if let Some(opening) = opening
                    && let Err(e) = opening.await
                {
                    log::warn!("reopen window: {e}");
                }
            }
            reopening.set(false);
        })
        .detach();
    })
    .detach();
}

fn is_open<V: Render>(cx: &App) -> bool {
    cx.windows().iter().any(|w| w.downcast::<V>().is_some())
}

#[cfg(test)]
mod tests {
    use gpui::{
        AppContext as _, Context, Empty, IntoElement, TestAppContext, Window, WindowOptions,
    };

    use super::*;

    struct View;

    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    fn open(cx: &mut App) -> Task<gpui::Result<()>> {
        let opening = cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| View));
        cx.spawn(async move |_| opening.await.map(drop))
    }

    fn close_all(cx: &mut TestAppContext) {
        for w in cx.windows() {
            cx.update_window(w, |_, window, _| window.remove_window())
                .unwrap();
        }
        cx.run_until_parked();
    }

    fn after_retry(cx: &mut TestAppContext) -> usize {
        cx.advance_clock(RETRY);
        cx.run_until_parked();
        cx.windows().len()
    }

    #[gpui::test]
    fn closed_window_comes_back_each_time(cx: &mut TestAppContext) {
        cx.update(|cx| {
            keep_open::<View>(cx, open);
            open(cx).detach();
        });
        cx.run_until_parked();
        for _ in 0..2 {
            close_all(cx);
            assert_eq!(cx.windows().len(), 0);
            assert_eq!(after_retry(cx), 1);
        }
    }

    #[gpui::test]
    fn window_closed_before_its_opening_is_done_comes_back(cx: &mut TestAppContext) {
        let opened = Rc::new(Cell::new(0));
        let count = opened.clone();
        cx.update(|cx| {
            keep_open::<View>(cx, move |cx| {
                count.set(count.get() + 1);
                let first = count.get() == 1;
                let opening = cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| View));
                cx.spawn(async move |cx| {
                    let window = opening.await?;
                    if first {
                        window.update(cx, |_, window, _| window.remove_window())?;
                    }
                    Ok(())
                })
            });
            open(cx).detach();
        });
        cx.run_until_parked();
        close_all(cx);
        assert_eq!(after_retry(cx), 0);
        assert_eq!(after_retry(cx), 1);
        assert_eq!(opened.get(), 2);
    }

    #[gpui::test]
    fn replaced_window_is_not_opened_twice(cx: &mut TestAppContext) {
        cx.update(|cx| {
            keep_open::<View>(cx, open);
            open(cx).detach();
        });
        cx.run_until_parked();
        close_all(cx);
        cx.update(|cx| open(cx).detach());
        assert_eq!(after_retry(cx), 1);
    }

    #[gpui::test]
    fn nothing_opens_while_shutting_down(cx: &mut TestAppContext) {
        cx.update(|cx| {
            keep_open::<View>(cx, open);
            open(cx).detach();
        });
        cx.run_until_parked();
        cx.update(|cx| commands::shutdown(cx).detach());
        close_all(cx);
        assert_eq!(after_retry(cx), 0);
    }
}
