pub mod state;
mod view;

use std::process::{Command, Stdio};
use std::sync::Arc;

use gpui::{App, AppContext as _, Global, WindowHandle};
use marka_system::Logind;
use marka_ui::session::Action;
use marka_ui::{commands, panel};

use crate::view::{PowerMenu, open_menu};

#[derive(Default)]
pub(crate) struct Services {
    pub logind: Option<Arc<Logind>>,
    pub can_hibernate: bool,
    pub uwsm: bool,
    pub window: Option<WindowHandle<PowerMenu>>,
}

impl Global for Services {}

pub fn init(cx: &mut App) {
    view::bind_keys(cx);
    cx.set_global(Services::default());
    commands::register_window(cx, "powermenu", toggle);
    panel::register_panel(cx, "powermenu", close);

    cx.spawn(async move |cx| {
        let uwsm = cx
            .background_executor()
            .spawn(async {
                match zbus::Connection::session().await {
                    Ok(conn) => marka_system::uwsm::session_active(&conn).await,
                    Err(e) => {
                        log::debug!("session bus unavailable; assuming no uwsm: {e}");
                        false
                    }
                }
            })
            .await;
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
            s.uwsm = uwsm;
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
    panel::opening(cx, "powermenu");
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

pub(crate) fn lock_command() -> Command {
    let mut cmd = Command::new("marka-lock");
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

fn logout_via_uwsm(uwsm_session: bool) -> bool {
    uwsm_session
}

fn stop_command() -> Command {
    let mut cmd = Command::new("uwsm");
    cmd.arg("stop")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

pub fn run_action(action: Action, cx: &mut App) {
    if action == Action::Lock {
        match lock_command().spawn() {
            Ok(mut child) => {
                // Blocking wait on its own thread: lock can last hours.
                std::thread::spawn(move || match child.wait() {
                    Ok(status) if !status.success() => log::log!(
                        marka_system::lock_exit_level(status.code()),
                        "marka-lock exited with {status}"
                    ),
                    Ok(_) => {}
                    Err(e) => log::warn!("wait for marka-lock: {e}"),
                });
            }
            Err(e) => log::error!("spawn marka-lock: {e}"),
        }
        return;
    }
    if action == Action::Logout && logout_via_uwsm(cx.global::<Services>().uwsm) {
        match stop_command().spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || match child.wait() {
                    Ok(status) if !status.success() => log::warn!("uwsm stop exited with {status}"),
                    Ok(_) => {}
                    Err(e) => log::warn!("wait for uwsm stop: {e}"),
                });
                return;
            }
            Err(e) => log::warn!("spawn uwsm stop: {e}; using logind"),
        }
    }
    let Some(logind) = cx.global::<Services>().logind.clone() else {
        log::warn!("logind unavailable; ignoring {action:?}");
        return;
    };
    cx.background_spawn(async move {
        let result = match action {
            Action::Lock => unreachable!("handled above"),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_runs_marka_lock() {
        assert_eq!(lock_command().get_program(), "marka-lock");
    }

    #[test]
    fn logout_uses_uwsm_only_in_uwsm_session() {
        assert!(logout_via_uwsm(true));
        assert!(!logout_via_uwsm(false));
        assert_eq!(stop_command().get_program(), "uwsm");
    }
}
