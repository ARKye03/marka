//! Which apps use the camera or share the screen, as PipeWire and `/proc` report it.

mod graph;
mod v4l;
mod worker;

use smol::channel::{Receiver, Sender, unbounded};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Device {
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
