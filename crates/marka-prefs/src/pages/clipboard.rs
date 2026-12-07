use std::sync::Arc;

use gpui::{AsyncApp, Context, IntoElement, Render, Task, WeakEntity, Window, div, prelude::*, px};
use marka_i18n::{Msg, plural, tr, trf};
use marka_system::{
    BUS_TIMEOUT, ClipState, ClipUi, Clipboard, Toggle, apply_read, bounded, next_burst, run_toggle,
    toggle_action,
};
use marka_ui::theme::ActiveTheme;
use marka_ui::widgets::checkbox_row;

use super::{label, text_button};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ClearStep {
    #[default]
    Idle,
    Confirm,
}

impl ClearStep {
    fn ask(&mut self) {
        *self = ClearStep::Confirm;
    }

    /// True only when a pending confirmation is accepted; consumes it.
    fn confirm(&mut self) -> bool {
        std::mem::take(self) == ClearStep::Confirm
    }

    fn cancel(&mut self) {
        *self = ClearStep::Idle;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClearView {
    Disabled,
    Ask,
    Confirm,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ClipView {
    pub notice: Option<&'static str>,
    pub recording: bool,
    pub toggle: Option<Toggle>,
    pub count: Option<String>,
    pub clear: ClearView,
}

pub(crate) fn view(ui: &ClipUi, count: Option<u64>, step: ClearStep) -> ClipView {
    let live = matches!(ui.state, Some(ClipState::Recording | ClipState::Paused));
    let ready = live && !ui.failed;
    let notice = match ui.state {
        Some(ClipState::NotRunning) => Some(tr(Msg::PrefsClipboardNotRunning)),
        _ if ui.failed => Some(tr(Msg::PrefsClipboardNotResponding)),
        Some(ClipState::Unavailable) => Some(tr(Msg::PrefsClipboardUnavailable)),
        _ => None,
    };
    let clear = match step {
        _ if !ready || ui.busy || count == Some(0) => ClearView::Disabled,
        ClearStep::Idle => ClearView::Ask,
        ClearStep::Confirm => ClearView::Confirm,
    };
    ClipView {
        notice,
        recording: ui.state == Some(ClipState::Recording),
        toggle: toggle_action(ui).filter(|a| ready && matches!(a, Toggle::Pause | Toggle::Resume)),
        count: ready.then(|| match count {
            None => "…".to_owned(),
            Some(n) => trf(
                plural(
                    n,
                    Msg::PrefsClipboardEntryOne,
                    Msg::PrefsClipboardEntryOther,
                ),
                &[("n", &n)],
            ),
        }),
        clear,
    }
}

async fn refresh(clip: &Clipboard, this: &WeakEntity<ClipPage>, cx: &mut AsyncApp) -> bool {
    let state = bounded(BUS_TIMEOUT, clip.state()).await;
    if let Err(e) = &state {
        log::warn!("clipboard: read state: {e}");
    }
    let count = match &state {
        Ok(ClipState::Recording | ClipState::Paused) => bounded(BUS_TIMEOUT, clip.count())
            .await
            .inspect_err(|e| log::warn!("clipboard: count: {e}"))
            .ok(),
        _ => None,
    };
    this.update(cx, |page, cx| {
        apply_read(&mut page.ui, state.map_err(|_| ()));
        page.count = count;
        if view(&page.ui, page.count, page.clear).clear == ClearView::Disabled {
            page.clear.cancel();
        }
        cx.notify();
    })
    .is_ok()
}

#[derive(Default)]
pub(crate) struct ClipPage {
    ui: ClipUi,
    count: Option<u64>,
    clear: ClearStep,
    client: Option<Arc<Clipboard>>,
    task: Option<Task<()>>,
}

impl ClipPage {
    /// Connects and follows the daemon until the view is dropped. Idempotent.
    pub(crate) fn start(&mut self, cx: &mut Context<Self>) {
        if self.task.is_some() {
            return;
        }
        self.task = Some(cx.spawn(async move |this, cx| {
            let clip = match bounded(BUS_TIMEOUT, Clipboard::connect()).await {
                Ok(c) => Arc::new(c),
                Err(e) => {
                    log::warn!("clipboard unavailable: {e}");
                    this.update(cx, |page, cx| {
                        page.ui.state = Some(ClipState::NotRunning);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            // Subscribed before the first read so no event falls in the gap.
            let changes = bounded(BUS_TIMEOUT, clip.changes()).await;
            let client = clip.clone();
            if this
                .update(cx, |page, _| page.client = Some(client))
                .is_err()
            {
                return;
            }
            if !refresh(&clip, &this, cx).await {
                return;
            }
            let mut changes = match changes {
                Ok(c) => c,
                Err(e) => return log::warn!("clipboard changes: {e}"),
            };
            while next_burst(&mut changes).await {
                if !refresh(&clip, &this, cx).await {
                    return;
                }
            }
        }));
    }

    fn run(
        &mut self,
        cx: &mut Context<Self>,
        call: impl AsyncFnOnce(Arc<Clipboard>) -> Result<(), String> + 'static,
    ) {
        let Some(clip) = self.client.clone() else {
            return;
        };
        self.ui.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            if let Err(e) = call(clip.clone()).await {
                log::warn!("clipboard: {e}");
            }
            this.update(cx, |page, _| page.ui.busy = false).ok();
            refresh(&clip, &this, cx).await;
        })
        .detach();
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        let Some(action) = view(&self.ui, self.count, self.clear).toggle else {
            return;
        };
        self.run(cx, async move |c| run_toggle(&c, action).await);
    }

    fn ask_clear(&mut self, cx: &mut Context<Self>) {
        if view(&self.ui, self.count, self.clear).clear == ClearView::Ask {
            self.clear.ask();
            cx.notify();
        }
    }

    fn cancel_clear(&mut self, cx: &mut Context<Self>) {
        self.clear.cancel();
        cx.notify();
    }

    fn confirm_clear(&mut self, cx: &mut Context<Self>) {
        if view(&self.ui, self.count, self.clear).clear != ClearView::Confirm
            || !self.clear.confirm()
        {
            return;
        }
        self.run(cx, async move |c| {
            bounded(BUS_TIMEOUT, c.clear(true)).await.map(drop)
        });
    }
}

impl Render for ClipPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let p = t.palette;
        let v = view(&self.ui, self.count, self.clear);
        let toggle_on = v.toggle.is_some();
        let clear_row = match v.clear {
            ClearView::Confirm => div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(t.shape.padding))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .child(tr(Msg::PrefsClipboardConfirm)),
                )
                .child(
                    text_button(
                        &t,
                        "clip-clear-yes",
                        "icons/trash.svg",
                        tr(Msg::PrefsClipboardClear),
                        true,
                    )
                    .on_click(cx.listener(|page, _, _, cx| page.confirm_clear(cx))),
                )
                .child(
                    text_button(
                        &t,
                        "clip-clear-no",
                        "icons/close.svg",
                        tr(Msg::PowermenuCancel),
                        true,
                    )
                    .on_click(cx.listener(|page, _, _, cx| page.cancel_clear(cx))),
                ),
            clear => {
                let enabled = clear == ClearView::Ask;
                div().flex_none().flex().child(
                    text_button(
                        &t,
                        "clip-clear",
                        "icons/trash.svg",
                        tr(Msg::PrefsClipboardClearHistory),
                        enabled,
                    )
                    .when(enabled, |d| {
                        d.on_click(cx.listener(|page, _, _, cx| page.ask_clear(cx)))
                    }),
                )
            }
        };
        let this = cx.entity();
        div()
            .flex()
            .flex_col()
            .gap(px(t.shape.gap))
            .children(v.notice.map(|n| {
                div()
                    .flex_none()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child(n)
            }))
            .child(
                div()
                    .when(!toggle_on, |d| d.opacity(0.5))
                    .child(checkbox_row(
                        &t,
                        "clip-recording",
                        tr(Msg::PrefsClipboardRecord),
                        v.recording,
                        move |cx| {
                            this.update(cx, |page, cx| page.toggle(cx));
                        },
                    )),
            )
            .children(v.count.map(|c| {
                div()
                    .flex_none()
                    .child(label(&t, tr(Msg::PrefsClipboardHistory)))
                    .child(div().text_sm().child(c))
            }))
            .child(clear_row)
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::pages::test_util::init;
    use ClipState::*;

    fn ui(state: Option<ClipState>) -> ClipUi {
        ClipUi {
            state,
            ..ClipUi::default()
        }
    }

    #[test]
    fn daemon_down_disables_controls() {
        for state in [NotRunning, Unavailable] {
            let v = view(&ui(Some(state)), Some(7), ClearStep::Confirm);
            assert_eq!(v.toggle, None, "{state:?}");
            assert_eq!(v.clear, ClearView::Disabled, "{state:?}");
            assert_eq!(v.count, None, "{state:?}");
            assert!(v.notice.is_some());
        }
        let v = view(&ui(Some(NotRunning)), None, ClearStep::Idle);
        assert_eq!(v.notice, Some("marka-clip isn't running"));
        let loading = view(&ui(None), None, ClearStep::Idle);
        assert_eq!((loading.toggle, loading.clear), (None, ClearView::Disabled));
        let mut stale = ui(Some(Recording));
        stale.failed = true;
        let v = view(&stale, Some(3), ClearStep::Idle);
        assert_eq!(v.notice, Some("marka-clip isn't responding"));
        assert_eq!((v.toggle, v.clear), (None, ClearView::Disabled));
    }

    #[test]
    fn ready_view_states() {
        let v = view(&ui(Some(Recording)), Some(12), ClearStep::Idle);
        assert!(v.recording && v.notice.is_none());
        assert_eq!(v.toggle, Some(Toggle::Pause));
        assert_eq!(v.count.as_deref(), Some("12 entries"));
        assert_eq!(v.clear, ClearView::Ask);
        let v = view(&ui(Some(Paused)), Some(1), ClearStep::Confirm);
        assert!(!v.recording);
        assert_eq!(v.toggle, Some(Toggle::Resume));
        assert_eq!(v.count.as_deref(), Some("1 entry"));
        assert_eq!(v.clear, ClearView::Confirm);
        let v = view(&ui(Some(Paused)), Some(0), ClearStep::Idle);
        assert_eq!(v.clear, ClearView::Disabled);
        assert_eq!(
            view(&ui(Some(Paused)), None, ClearStep::Idle)
                .count
                .as_deref(),
            Some("…")
        );
        let mut busy = ui(Some(Recording));
        busy.busy = true;
        let v = view(&busy, Some(5), ClearStep::Idle);
        assert_eq!((v.toggle, v.clear), (None, ClearView::Disabled));
    }

    #[test]
    fn view_text_follows_language() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            let v = view(&ui(Some(NotRunning)), None, ClearStep::Idle);
            assert_eq!(v.notice, Some("marka-clip no está en ejecución"));
            let count = |n| view(&ui(Some(Recording)), Some(n), ClearStep::Idle).count;
            assert_eq!(count(0).as_deref(), Some("0 entradas"));
            assert_eq!(count(1).as_deref(), Some("1 entrada"));
            assert_eq!(count(12).as_deref(), Some("12 entradas"));
        });
    }

    #[test]
    fn clear_needs_confirm() {
        let mut step = ClearStep::default();
        assert!(!step.confirm());
        step.ask();
        assert!(step.confirm());
        assert!(!step.confirm());
        step.ask();
        step.cancel();
        assert!(!step.confirm());
    }

    #[gpui::test]
    fn renders_down_ready_and_confirm(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| init(cx, dir.path()));
        let cases = [
            (ui(Some(NotRunning)), None, ClearStep::Idle),
            (ui(Some(Recording)), Some(4), ClearStep::Idle),
            (ui(Some(Paused)), Some(4), ClearStep::Confirm),
        ];
        for (ui, count, clear) in cases {
            let window = cx.add_window(|_, _| ClipPage {
                ui,
                count,
                clear,
                ..ClipPage::default()
            });
            cx.update_window(window.into(), |_, w, cx| w.draw(cx).clear(cx))
                .unwrap();
        }
    }
}
