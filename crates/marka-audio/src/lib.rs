mod levels;
mod model;
mod origin;
mod props;
mod reducer;
mod volume;
mod worker;

pub use model::*;
pub use volume::{MAX_BOOST, MAX_NORMAL, display_fraction};

use std::num::NonZeroUsize;
use std::sync::{Arc, mpsc};

use levels::Request;
use worker::Cmd;

pub type Ack = smol::channel::Receiver<bool>;

struct Guard(mpsc::Sender<Cmd>);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.send(Cmd::Quit);
    }
}

/// Live levels of the default output. Dropping it stops the capture.
pub struct Levels {
    /// The latest frame only, with one value from 0 to 1 per bar.
    pub rx: smol::channel::Receiver<Vec<f32>>,
    id: u64,
    tx: mpsc::Sender<Cmd>,
}

impl Drop for Levels {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::StopLevels(self.id));
    }
}

/// Command handle for the pulse worker thread. The thread exits when the last clone drops.
#[derive(Clone)]
pub struct Audio {
    tx: mpsc::Sender<Cmd>,
    _guard: Option<Arc<Guard>>,
}

impl Audio {
    pub fn spawn() -> (
        Audio,
        smol::channel::Receiver<Arc<Snapshot>>,
        smol::channel::Receiver<Change>,
    ) {
        let (tx, rx) = mpsc::channel();
        let (snap_tx, snap_rx) = smol::channel::unbounded();
        let (change_tx, change_rx) = smol::channel::unbounded();
        let worker_tx = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("marka-audio".into())
            .spawn(move || worker::run(rx, worker_tx, snap_tx, change_tx));
        if let Err(e) = spawned {
            log::error!("audio: cannot spawn worker thread: {e}");
        }
        let audio = Audio {
            _guard: Some(Arc::new(Guard(tx.clone()))),
            tx,
        };
        (audio, snap_rx, change_rx)
    }

    /// Drops every command; for tests of dependents.
    pub fn disconnected() -> Audio {
        let (tx, _) = mpsc::channel();
        Audio { tx, _guard: None }
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn set_volume(&self, target: Target, volume: f32, origin: Origin) -> Ack {
        let (ack, rx) = smol::channel::bounded(1);
        self.send(Cmd::SetVolume {
            target,
            volume,
            origin,
            ack,
        });
        rx
    }

    pub fn step(&self, target: Target, delta: f32, origin: Origin) {
        self.send(Cmd::Step {
            target,
            delta,
            origin,
        });
    }

    pub fn set_mute(&self, target: Target, muted: bool, origin: Origin) {
        self.send(Cmd::SetMute {
            target,
            muted,
            origin,
        });
    }

    pub fn toggle_mute(&self, target: Target, origin: Origin) {
        self.send(Cmd::ToggleMute { target, origin });
    }

    pub fn set_default(&self, kind: Kind, name: String) {
        self.send(Cmd::SetDefault { kind, name });
    }

    pub fn set_stream_volume(&self, index: u32, volume: f32) -> Ack {
        let (ack, rx) = smol::channel::bounded(1);
        self.send(Cmd::SetStreamVolume { index, volume, ack });
        rx
    }

    pub fn set_stream_mute(&self, index: u32, muted: bool) {
        self.send(Cmd::SetStreamMute { index, muted });
    }

    pub fn move_stream(&self, index: u32, sink: u32) {
        self.send(Cmd::MoveStream { index, sink });
    }

    pub fn set_max(&self, max: f32) {
        self.send(Cmd::SetMax(max));
    }

    /// Captures the default output, never the microphone. Only one capture runs: a newer call
    /// replaces it and closes the older `Levels::rx`.
    pub fn levels(&self, bars: NonZeroUsize) -> Levels {
        let id = levels::next_id();
        let (tx, rx) = smol::channel::bounded(1);
        self.send(Cmd::StartLevels(Request { id, bars, tx }));
        Levels {
            rx,
            id,
            tx: self.tx.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::levels::Demand;
    use super::*;

    #[test]
    fn disconnected_ack_closes() {
        let ack = Audio::disconnected().set_volume(Target::Speaker, 0.5, Origin::Ui);
        assert!(smol::block_on(ack.recv()).is_err());
    }

    const BARS: NonZeroUsize = NonZeroUsize::new(8).unwrap();

    fn run_commands(rx: &mpsc::Receiver<Cmd>, demand: &mut Demand) {
        for cmd in rx.try_iter() {
            match cmd {
                Cmd::StartLevels(r) => demand.start(r),
                Cmd::StopLevels(id) => demand.stop(id),
                _ => panic!("unexpected command"),
            }
        }
    }

    #[test]
    fn dropping_the_older_levels_keeps_the_newer_running() {
        let (tx, cmds) = mpsc::channel();
        let audio = Audio { tx, _guard: None };
        let mut demand = Demand::default();

        let first = audio.levels(BARS);
        run_commands(&cmds, &mut demand);
        assert!(demand.current().is_some());

        let second = audio.levels(BARS);
        drop(first);
        run_commands(&cmds, &mut demand);
        demand.current().expect("still wanted").send(vec![0.5]);
        assert_eq!(second.rx.try_recv(), Ok(vec![0.5]));

        drop(second);
        run_commands(&cmds, &mut demand);
        assert!(demand.current().is_none());
    }

    #[test]
    fn levels_receiver_holds_only_the_latest_frame() {
        let (tx, cmds) = mpsc::channel();
        let levels = Audio { tx, _guard: None }.levels(BARS);
        let mut demand = Demand::default();
        run_commands(&cmds, &mut demand);
        for v in [0.1, 0.2, 0.3] {
            demand.current().unwrap().send(vec![v]);
        }
        assert_eq!(levels.rx.try_recv(), Ok(vec![0.3]));
        assert!(levels.rx.try_recv().is_err());
    }

    #[test]
    fn disconnected_levels_close() {
        let levels = Audio::disconnected().levels(BARS);
        assert!(smol::block_on(levels.rx.recv()).is_err());
    }

    #[test]
    #[ignore = "needs a pulse server"]
    fn connects_and_reports_ready() {
        let (_audio, snaps, _changes) = Audio::spawn();
        let ready = async {
            while let Ok(s) = snaps.recv().await {
                if s.status == Status::Ready {
                    return true;
                }
            }
            false
        };
        let timeout = async {
            smol::Timer::after(Duration::from_secs(5)).await;
            false
        };
        assert!(smol::block_on(smol::future::or(ready, timeout)));
    }

    #[test]
    #[ignore = "needs a pulse server"]
    fn worker_exits_when_handle_drops() {
        let (audio, snaps, _changes) = Audio::spawn();
        let clone = audio.clone();
        drop(audio);
        drop(clone);
        let closed = async {
            while snaps.recv().await.is_ok() {}
            true
        };
        let timeout = async {
            smol::Timer::after(Duration::from_secs(5)).await;
            false
        };
        assert!(smol::block_on(smol::future::or(closed, timeout)));
    }
}
