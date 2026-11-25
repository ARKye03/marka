pub mod state;
mod view;

use std::sync::{Arc, Mutex};

use gpui::{App, AppContext as _, Global, WindowHandle};
use marka_system::Logind;
use marka_ui::session::Action;

use crate::view::{PowerMenu, open_menu};

#[derive(Default)]
pub(crate) struct Services {
    pub logind: Option<Arc<Logind>>,
    pub can_hibernate: bool,
    pub window: Option<WindowHandle<PowerMenu>>,
}

impl Global for Services {}

static ON_OPEN: Mutex<Option<fn(&mut App)>> = Mutex::new(None);

/// Runs `f` each time the menu opens; lets another menu close itself without a crate cycle.
pub fn set_on_open(f: fn(&mut App)) {
    *ON_OPEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
}

pub fn init(cx: &mut App) {
    view::bind_keys(cx);
    cx.set_global(Services::default());

    cx.spawn(async move |cx| {
        let (logind, can_hibernate) = cx
            .background_executor()
            .spawn(async {
                let logind = match Logind::connect().await {
                    Ok(l) => l,
                    Err(e) => {
                        log::warn!("logind unavailable; power actions disabled: {e}");
                        return (None, false);
                    }
                };
                let can_hibernate = logind.can_hibernate().await.unwrap_or_else(|e| {
                    log::warn!("logind CanHibernate: {e}");
                    false
                });
                (Some(Arc::new(logind)), can_hibernate)
            })
            .await;
        cx.update(|cx| {
            let s = cx.global_mut::<Services>();
            s.logind = logind;
            s.can_hibernate = can_hibernate;
        });
    })
    .detach();
}

pub fn toggle(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<Services>().window.take()
        && handle
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
    {
        return;
    }
    let on_open = *ON_OPEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = on_open {
        f(cx);
    }
    match open_menu(cx) {
        Ok(handle) => cx.global_mut::<Services>().window = Some(handle),
        Err(e) => log::error!("open power menu: {e}"),
    }
}

pub fn close(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<Services>().window.take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

pub fn run_action(action: Action, cx: &mut App) {
    let Some(logind) = cx.global::<Services>().logind.clone() else {
        log::warn!("logind unavailable; ignoring {action:?}");
        return;
    };
    cx.background_spawn(async move {
        let result = match action {
            Action::Lock => logind.lock().await,
            Action::Shutdown => logind.power_off().await,
            Action::Restart => logind.reboot().await,
            Action::Suspend => logind.suspend().await,
            Action::Hibernate => logind.hibernate().await,
            Action::Logout => logind.terminate().await,
        };
        if let Err(e) = result {
            log::error!("{action:?}: {e}");
        }
    })
    .detach();
}
