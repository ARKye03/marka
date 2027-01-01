//! Which apps use the camera or share the screen, as PipeWire reports it.

mod graph;
mod worker;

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

/// Sends the full list on every change, sorted by device and then name. The first list, and the
/// one sent while PipeWire is away, may be empty. The thread ends once the receiver is dropped.
pub fn watch() -> smol::channel::Receiver<Vec<User>> {
    let (tx, rx) = smol::channel::unbounded();
    let spawned = std::thread::Builder::new()
        .name("marka-privacy".into())
        .spawn(move || worker::run(tx));
    if let Err(e) = spawned {
        log::error!("privacy: cannot spawn worker thread: {e}");
    }
    rx
}
