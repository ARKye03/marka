use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext as _, Entity, Global};
use marka_audio::{Audio, Change, MAX_NORMAL, Origin, Snapshot, Target};
use marka_system::{Coalescer, bounded};
use smol::channel::{Receiver, Sender};

use crate::format::degraded;
use crate::page::AudioPage;

const ACK_TIMEOUT: Duration = Duration::from_secs(2);

pub struct AudioStore {
    pub(crate) snapshot: Arc<Snapshot>,
    pub(crate) audio: Audio,
    pub(crate) max: f32,
    master: [Arc<Coalescer<f32>>; 2],
    streams: Arc<Coalescer<(u32, f32)>>,
    subscribers: Vec<Sender<Change>>,
    pub(crate) page: Option<Entity<AudioPage>>,
}

struct AudioGlobal(Entity<AudioStore>);

impl Global for AudioGlobal {}

pub(crate) fn store(cx: &App) -> Entity<AudioStore> {
    cx.global::<AudioGlobal>().0.clone()
}

fn slot(t: Target) -> usize {
    match t {
        Target::Speaker => 0,
        Target::Mic => 1,
    }
}

impl AudioStore {
    pub(crate) fn subscribe(&mut self) -> Receiver<Change> {
        let (tx, rx) = smol::channel::unbounded();
        self.subscribers.push(tx);
        rx
    }

    #[cfg(test)]
    fn master_idle(&self, t: Target) -> bool {
        let c = &self.master[slot(t)];
        let idle = c.offer(0.0).is_some();
        c.done();
        idle
    }
}

pub(crate) fn install(
    cx: &mut App,
    audio: Audio,
    snaps: Receiver<Arc<Snapshot>>,
    changes: Receiver<Change>,
) {
    let entity = cx.new(|_| AudioStore {
        snapshot: Arc::new(Snapshot::default()),
        audio,
        max: MAX_NORMAL,
        master: Default::default(),
        streams: Default::default(),
        subscribers: Vec::new(),
        page: None,
    });
    cx.set_global(AudioGlobal(entity.clone()));

    let target = entity.clone();
    cx.spawn(async move |cx| {
        while let Ok(mut latest) = snaps.recv().await {
            while let Ok(next) = snaps.try_recv() {
                latest = next;
            }
            target.update(cx, |s, cx| {
                s.snapshot = latest;
                cx.notify();
            });
        }
    })
    .detach();

    cx.spawn(async move |cx| {
        while let Ok(change) = changes.recv().await {
            entity.update(cx, |s, _| {
                s.subscribers
                    .retain(|tx| tx.try_send(change.clone()).is_ok());
            });
        }
    })
    .detach();
}

/// One write in flight per coalescer; slider drags collapse to the latest value.
fn send_latest<T: Send + 'static>(
    cx: &mut App,
    coalescer: Arc<Coalescer<T>>,
    first: T,
    send: impl Fn(T) -> smol::channel::Receiver<bool> + 'static,
) {
    cx.spawn(async move |_| {
        let mut value = first;
        loop {
            let _ = bounded(ACK_TIMEOUT, send(value).recv()).await;
            match coalescer.done() {
                Some(next) => value = next,
                None => break,
            }
        }
    })
    .detach();
}

pub(crate) fn set_master(cx: &mut App, t: Target, slider: f32) {
    let store = store(cx);
    let s = store.read(cx);
    let coalescer = s.master[slot(t)].clone();
    let Some(first) = coalescer.offer(slider * s.max) else {
        return;
    };
    let audio = s.audio.clone();
    send_latest(cx, coalescer, first, move |v| {
        audio.set_volume(t, v, Origin::Ui)
    });
}

pub(crate) fn set_stream(cx: &mut App, index: u32, slider: f32) {
    let store = store(cx);
    let s = store.read(cx);
    let coalescer = s.streams.clone();
    let Some(first) = coalescer.offer((index, slider * s.max)) else {
        return;
    };
    let audio = s.audio.clone();
    send_latest(cx, coalescer, first, move |(index, v)| {
        audio.set_stream_volume(index, v)
    });
}

pub(crate) fn toggle_mute(cx: &mut App, t: Target, origin: Origin) {
    let store = store(cx);
    let s = store.read(cx);
    if !degraded(&s.snapshot) {
        s.audio.toggle_mute(t, origin);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use marka_audio::{Device, Recording, Status};

    use super::*;

    fn change(volume: f32) -> Change {
        Change {
            target: Target::Speaker,
            volume,
            muted: false,
            origin: Origin::External,
            baseline: false,
        }
    }

    #[gpui::test]
    fn changes_fan_out(cx: &mut gpui::TestAppContext) {
        let (_snap_tx, snap_rx) = smol::channel::unbounded();
        let (change_tx, change_rx) = smol::channel::unbounded();
        let (a, b) = cx.update(|cx| {
            install(cx, Audio::disconnected(), snap_rx, change_rx);
            (crate::changes(cx), crate::changes(cx))
        });
        change_tx.try_send(change(0.3)).unwrap();
        cx.run_until_parked();
        assert_eq!(a.try_recv().unwrap(), change(0.3));
        assert_eq!(b.try_recv().unwrap(), change(0.3));

        drop(a);
        change_tx.try_send(change(0.4)).unwrap();
        cx.run_until_parked();
        assert_eq!(b.try_recv().unwrap(), change(0.4));
    }

    #[gpui::test]
    fn snapshot_updates_store(cx: &mut gpui::TestAppContext) {
        let (snap_tx, snap_rx) = smol::channel::unbounded();
        let (_change_tx, change_rx) = smol::channel::unbounded();
        cx.update(|cx| install(cx, Audio::disconnected(), snap_rx, change_rx));
        snap_tx
            .try_send(Arc::new(Snapshot {
                status: Status::Ready,
                ..Snapshot::default()
            }))
            .unwrap();
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(store(cx).read(cx).snapshot.status, Status::Ready));
    }

    #[gpui::test]
    fn recordings_observer_ignores_other_changes(cx: &mut gpui::TestAppContext) {
        let (snap_tx, snap_rx) = smol::channel::unbounded();
        let (_change_tx, change_rx) = smol::channel::unbounded();
        let calls = Rc::new(Cell::new(0));
        let seen = calls.clone();
        let _subscription = cx.update(|cx| {
            install(cx, Audio::disconnected(), snap_rx, change_rx);
            crate::observe_recordings(cx, move |_| seen.set(seen.get() + 1))
        });
        let send = |volume: f32, recordings: &[Recording]| {
            let sink = Device {
                index: 1,
                name: "out".into(),
                description: String::new(),
                icon: None,
                volume,
                muted: false,
                channels: 2,
            };
            let snapshot = Snapshot {
                sinks: vec![sink],
                recordings: recordings.to_vec(),
                ..Snapshot::default()
            };
            snap_tx.try_send(Arc::new(snapshot)).unwrap();
            cx.run_until_parked();
            assert_eq!(cx.update(|cx| crate::recordings(cx)), recordings);
            calls.get()
        };
        let app = Recording {
            index: 5,
            app_name: "app".into(),
            icon: None,
            pid: Some(7),
        };
        assert_eq!(send(0.5, &[]), 0);
        assert_eq!(send(0.5, std::slice::from_ref(&app)), 1);
        assert_eq!(send(0.6, &[app]), 1);
        assert_eq!(send(0.6, &[]), 2);
    }

    #[gpui::test]
    fn coalescer_recovers_after_dropped_ack(cx: &mut gpui::TestAppContext) {
        let (_snap_tx, snap_rx) = smol::channel::unbounded();
        let (_change_tx, change_rx) = smol::channel::unbounded();
        cx.update(|cx| install(cx, Audio::disconnected(), snap_rx, change_rx));
        for slider in [0.3, 0.4] {
            cx.update(|cx| set_master(cx, Target::Speaker, slider));
            cx.run_until_parked();
            cx.update(|cx| assert!(store(cx).read(cx).master_idle(Target::Speaker)));
        }
    }
}
