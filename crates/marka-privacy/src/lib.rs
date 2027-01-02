//! Which apps use the microphone, the camera or the screen, and the bar button that shows them.
//! The camera and the screen come from PipeWire and `/proc`. The microphone comes from
//! `marka-volume`, and from PipeWire for apps that PulseAudio does not list.

mod button;
mod graph;
mod state;
mod v4l;
mod worker;

use gpui::{AnyView, App, AppContext as _, Entity, Global};
use marka_ui::panel as exclusive;
use marka_ui::window_slot::{self, WindowSlot};
use smol::channel::{Receiver, Sender, unbounded};

use crate::button::{Menu, PrivacyButton};
pub use crate::state::{Kind, Privacy, Row, rows};

/// Where the bar button sits, so the popover opens under it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Anchor {
    pub button_right: f32,
    pub viewport_w: f32,
}

pub(crate) struct Services {
    state: Entity<Privacy>,
    button: Entity<PrivacyButton>,
    pub popover: WindowSlot<Menu>,
    pub anchor: Anchor,
}

impl Global for Services {}

/// Call after `marka_volume::init` and `marka_capture_ui::init`.
pub fn init(cx: &mut App) {
    install(cx);
    button::bind_keys(cx);
    exclusive::register_panel(cx, "privacy", close_popover);
    read_mics(cx);
    marka_volume::observe_recordings(cx, read_mics).detach();
    cx.observe(&marka_capture_ui::state(cx), |_, cx| read_mics(cx))
        .detach();
    let users = watch();
    cx.spawn(async move |cx| {
        while let Ok(users) = users.recv().await {
            cx.update(|cx| state(cx).update(cx, |s, cx| s.set_users(users, cx)));
        }
    })
    .detach();
}

fn install(cx: &mut App) {
    let state = cx.new(|_| Privacy::default());
    cx.observe(&state, |_, cx| {
        if !active(cx) {
            close_popover(cx);
        }
    })
    .detach();
    let button = cx.new(|cx| PrivacyButton::new(state.clone(), cx));
    cx.set_global(Services {
        state,
        button,
        popover: WindowSlot::default(),
        anchor: Anchor::default(),
    });
}

fn read_mics(cx: &mut App) {
    let mics = marka_volume::recordings(cx);
    let recorder = marka_capture_ui::recorder_pid(cx);
    state(cx).update(cx, |s, cx| s.set_mics(mics, recorder, cx));
}

/// Notifies when what [`button`] shows changes.
pub fn state(cx: &App) -> Entity<Privacy> {
    cx.global::<Services>().state.clone()
}

/// Whether anything is in use. The button is meant to be drawn only then.
pub fn active(cx: &App) -> bool {
    !state(cx).read(cx).rows().is_empty()
}

pub fn button(cx: &App) -> AnyView {
    cx.global::<Services>().button.clone().into()
}

fn slot(cx: &mut App) -> &mut WindowSlot<Menu> {
    &mut cx.global_mut::<Services>().popover
}

pub(crate) fn toggle_popover(cx: &mut App) {
    if window_slot::close(cx, slot) || !active(cx) {
        return;
    }
    exclusive::opening(cx, "privacy");
    let opening = button::open_popover(cx);
    window_slot::open(cx, slot, opening, |e, _| {
        log::error!("open privacy popover: {e}")
    });
}

fn close_popover(cx: &mut App) {
    window_slot::close(cx, slot);
}

/// Shows `users` without PipeWire or the other services.
#[cfg(feature = "test-util")]
pub fn install_with(cx: &mut App, users: Vec<User>) {
    install(cx);
    state(cx).update(cx, |s, cx| s.set_users(users, cx));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Device {
    /// Only apps that are missing from `marka_volume::recordings`.
    Mic,
    Camera,
    Screen,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub device: Device,
    pub app_name: String,
    pub icon: Option<String>,
    pub pid: Option<u32>,
}

enum Update {
    PipeWire(Vec<User>),
    Direct(Vec<User>),
}

fn sort(users: &mut [User]) {
    users.sort_by(|a, b| {
        (a.device, &a.app_name, a.pid, &a.icon).cmp(&(b.device, &b.app_name, b.pid, &b.icon))
    });
}

/// An app in both lists keeps the name and icon that PipeWire gives it.
fn merge(pipewire: &[User], direct: &[User]) -> Vec<User> {
    let known = |d: &&User| {
        pipewire
            .iter()
            .any(|p| p.device == d.device && p.pid.is_some() && p.pid == d.pid)
    };
    let mut users = pipewire.to_vec();
    users.extend(direct.iter().filter(|d| !known(d)).cloned());
    sort(&mut users);
    users
}

async fn combine(updates: Receiver<Update>, tx: Sender<Vec<User>>) {
    let (mut pipewire, mut direct) = (vec![], vec![]);
    let mut last = None;
    while let Ok(update) = updates.recv().await {
        match update {
            Update::PipeWire(users) => pipewire = users,
            Update::Direct(users) => direct = users,
        }
        let users = merge(&pipewire, &direct);
        if last.as_ref() == Some(&users) {
            continue;
        }
        if tx.try_send(users.clone()).is_err() {
            return;
        }
        last = Some(users);
    }
}

fn start(name: &str, run: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(run) {
        log::error!("privacy: cannot spawn {name} thread: {e}");
    }
}

/// Sends the full list on every change, sorted by device and then name. The first list, and the
/// one sent while PipeWire is away, may be empty. The threads end once the receiver is dropped.
pub fn watch() -> Receiver<Vec<User>> {
    let (updates, merged) = unbounded();
    let (tx, rx) = unbounded();
    let direct = updates.clone();
    start("marka-privacy", move || worker::run(updates));
    start("marka-v4l", move || v4l::run(direct));
    smol::spawn(combine(merged, tx)).detach();
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(device: Device, name: &str, pid: Option<u32>) -> User {
        User {
            device,
            app_name: name.into(),
            icon: None,
            pid,
        }
    }

    #[test]
    fn an_app_in_both_lists_keeps_its_pipewire_name() {
        let pipewire = [user(Device::Camera, "Brave", Some(7))];
        let direct = [user(Device::Camera, "brave", Some(7))];
        assert_eq!(merge(&pipewire, &direct), pipewire);
    }

    #[test]
    fn sharing_the_screen_does_not_hide_a_directly_opened_camera() {
        let screen = user(Device::Screen, "Brave", Some(7));
        let camera = user(Device::Camera, "brave", Some(7));
        assert_eq!(
            merge(std::slice::from_ref(&screen), std::slice::from_ref(&camera)),
            [camera, screen]
        );
    }

    #[test]
    fn merged_users_are_sorted_by_device_then_name() {
        let brave = user(Device::Camera, "Brave", None);
        let screen = user(Device::Screen, "OBS", Some(8));
        let aged = user(Device::Camera, "Aged", Some(9));
        assert_eq!(
            merge(
                &[brave.clone(), screen.clone()],
                std::slice::from_ref(&aged)
            ),
            [aged, brave, screen]
        );
    }

    #[test]
    fn each_source_keeps_its_users_when_the_other_changes() {
        let brave = user(Device::Camera, "Brave", Some(7));
        let ffmpeg = user(Device::Camera, "ffmpeg", Some(8));
        let (updates, merged) = unbounded();
        let (tx, rx) = unbounded();
        for update in [
            Update::Direct(vec![]),
            Update::PipeWire(vec![]),
            Update::PipeWire(vec![brave.clone()]),
            Update::Direct(vec![ffmpeg.clone()]),
            Update::PipeWire(vec![]),
        ] {
            updates.try_send(update).unwrap();
        }
        drop(updates);
        smol::block_on(combine(merged, tx));
        let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(
            sent,
            [
                vec![],
                vec![brave.clone()],
                vec![brave, ffmpeg.clone()],
                vec![ffmpeg],
            ]
        );
    }
}
