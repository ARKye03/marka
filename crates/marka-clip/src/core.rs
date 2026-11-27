use std::sync::Arc;

use smol::channel::{Receiver, Sender};
use smol::future;

use crate::engine::{Engine, Step};
use crate::wayland::{Event, Status};
use crate::{Item, Limits, Query, Result, Snapshot, Store, Summary};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusInfo {
    pub recording: bool,
    pub available: bool,
    pub count: u64,
}

/// A client request; each carries the sender its reply goes to.
#[derive(Debug)]
pub enum Request {
    List(Query, Sender<Result<Vec<Summary>>>),
    /// `None` when the entry or the MIME type is missing.
    Data {
        id: i64,
        mime: String,
        reply: Sender<Result<Option<Vec<u8>>>>,
    },
    /// `false` when the entry is missing.
    Copy(i64, Sender<Result<bool>>),
    /// `false` when the entry is missing.
    Pin {
        id: i64,
        pinned: bool,
        reply: Sender<Result<bool>>,
    },
    /// Empty when the entry is missing.
    Mimes(i64, Sender<Result<Vec<String>>>),
    /// `false` when the entry is missing.
    Delete(i64, Sender<Result<bool>>),
    /// Replies with the number of entries removed.
    Clear {
        keep_pinned: bool,
        reply: Sender<Result<u64>>,
    },
    /// `None` when `mime` is not allowed, `data` is empty or too large. Stored and offered
    /// even while recording is paused.
    Put {
        mime: String,
        data: Vec<u8>,
        reply: Sender<Result<Option<i64>>>,
    },
    SetRecording(bool, Sender<Result<()>>),
    Status(Sender<Result<StatusInfo>>),
}

/// Owns the store and the engine; serves Wayland events and requests one at a time until
/// both channels close. Store errors are logged and replied, never fatal.
pub async fn run<S: Store>(
    store: S,
    limits: Limits,
    events: Receiver<Event>,
    requests: Receiver<Request>,
    offer: impl Fn(Arc<Snapshot>),
    changed: impl Fn(),
    now_ms: impl Fn() -> i64,
) {
    let recording = store.recording().await.unwrap_or_else(|e| {
        log::warn!("clip: reading recording state failed: {e}");
        true
    });
    let mut core = Core {
        store,
        limits,
        engine: Engine::new(recording),
        available: false,
        offer,
        changed,
        now_ms,
    };
    let (mut events_open, mut requests_open) = (true, true);
    while events_open || requests_open {
        let event = async {
            if events_open {
                Next::Event(events.recv().await.ok())
            } else {
                future::pending().await
            }
        };
        let request = async {
            if requests_open {
                Next::Request(requests.recv().await.ok())
            } else {
                future::pending().await
            }
        };
        match future::race(event, request).await {
            Next::Event(Some(e)) => core.event(e).await,
            Next::Event(None) => events_open = false,
            Next::Request(Some(r)) => core.request(r).await,
            Next::Request(None) => requests_open = false,
        }
    }
}

enum Next {
    Event(Option<Event>),
    Request(Option<Request>),
}

struct Core<S, O, C, N> {
    store: S,
    limits: Limits,
    engine: Engine,
    available: bool,
    offer: O,
    changed: C,
    now_ms: N,
}

impl<S, O, C, N> Core<S, O, C, N>
where
    S: Store,
    O: Fn(Arc<Snapshot>),
    C: Fn(),
    N: Fn() -> i64,
{
    async fn event(&mut self, e: Event) {
        match e {
            Event::Status(Status::Ready) => self.available = true,
            Event::Status(Status::Unavailable(_)) => self.available = false,
            Event::Status(Status::Starting) => {}
            Event::Selection(sel) => match self.engine.on_selection(sel) {
                Step::Nothing => {}
                Step::Record(snap) => self.record(&snap).await,
                Step::Reoffer(id) => {
                    if let Err(e) = self.reoffer(id).await {
                        log::warn!("clip: re-offering entry {id} failed: {e}");
                    }
                }
            },
        }
    }

    async fn record(&mut self, snap: &Snapshot) {
        let id = match self.store.insert(snap, (self.now_ms)()).await {
            Ok(ins) => ins.id,
            Err(e) => {
                log::warn!("clip: recording selection failed: {e}");
                return;
            }
        };
        self.engine.recorded(id);
        // An entry evicted right away (limits of zero) stays `current`; the next re-offer
        // finds it missing and drops it, which avoids reloading it here.
        if let Err(e) = self.store.evict(&self.limits).await {
            log::warn!("clip: eviction failed: {e}");
        }
        (self.changed)();
    }

    async fn reoffer(&mut self, id: i64) -> Result<()> {
        match self.store.snapshot(id).await? {
            Some(snap) => (self.offer)(Arc::new(snap)),
            None => self.engine.deleted(id),
        }
        Ok(())
    }

    async fn copy(&mut self, id: i64) -> Result<bool> {
        let Some(snap) = self.store.snapshot(id).await? else {
            return Ok(false);
        };
        self.store.touch(id, (self.now_ms)()).await?;
        (self.offer)(Arc::new(snap));
        self.engine.offered(id);
        (self.changed)();
        Ok(true)
    }

    async fn put(&mut self, mime: String, data: Vec<u8>) -> Result<Option<i64>> {
        let Some(snap) = Snapshot::new(vec![Item { mime, data }]) else {
            return Ok(None);
        };
        let id = self.store.insert(&snap, (self.now_ms)()).await?.id;
        if let Err(e) = self.store.evict(&self.limits).await {
            log::warn!("clip: eviction failed: {e}");
        }
        (self.offer)(Arc::new(snap));
        self.engine.offered(id);
        (self.changed)();
        Ok(Some(id))
    }

    async fn set_recording(&mut self, on: bool) -> Result<()> {
        self.store.set_recording(on).await?;
        if self.engine.recording() != on {
            self.engine.set_recording(on);
            (self.changed)();
        }
        Ok(())
    }

    async fn status(&self) -> Result<StatusInfo> {
        Ok(StatusInfo {
            recording: self.engine.recording(),
            available: self.available,
            count: self.store.count().await?,
        })
    }

    async fn request(&mut self, r: Request) {
        match r {
            Request::List(q, reply) => respond(reply, "list", self.store.list(&q).await),
            Request::Data { id, mime, reply } => {
                respond(reply, "data", self.store.data(id, &mime).await)
            }
            Request::Mimes(id, reply) => respond(reply, "mimes", self.store.mimes(id).await),
            Request::Copy(id, reply) => respond(reply, "copy", self.copy(id).await),
            Request::Pin { id, pinned, reply } => {
                let r = self.store.set_pinned(id, pinned).await;
                if matches!(r, Ok(true)) {
                    (self.changed)();
                }
                respond(reply, "pin", r)
            }
            Request::Delete(id, reply) => {
                let r = self.store.delete(id).await;
                if matches!(r, Ok(true)) {
                    self.engine.deleted(id);
                    (self.changed)();
                }
                respond(reply, "delete", r)
            }
            Request::Clear { keep_pinned, reply } => {
                let r = self.store.clear(keep_pinned).await;
                if matches!(r, Ok(n) if n > 0) {
                    (self.changed)();
                }
                respond(reply, "clear", r)
            }
            Request::Put { mime, data, reply } => respond(reply, "put", self.put(mime, data).await),
            Request::SetRecording(on, reply) => {
                respond(reply, "set recording", self.set_recording(on).await)
            }
            Request::Status(reply) => respond(reply, "status", self.status().await),
        }
    }
}

// The requester may be gone; its reply is dropped then.
fn respond<T>(reply: Sender<Result<T>>, what: &str, r: Result<T>) {
    if let Err(e) = &r {
        log::warn!("clip: {what} failed: {e}");
    }
    let _ = reply.try_send(r);
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use smol::channel::{bounded, unbounded};

    use super::*;
    use crate::wayland::Selection;
    use crate::{Db, Item, TursoStore};

    fn snap(s: &str) -> Snapshot {
        Snapshot::new(vec![Item {
            mime: "text/plain".into(),
            data: s.as_bytes().to_vec(),
        }])
        .unwrap()
    }

    struct Harness {
        events: Sender<Event>,
        requests: Sender<Request>,
        offered: Rc<RefCell<Vec<Arc<Snapshot>>>>,
        changed: Rc<Cell<u32>>,
    }

    impl Harness {
        async fn event(&self, e: Event) {
            self.events.send(e).await.unwrap();
            while !self.events.is_empty() {
                smol::future::yield_now().await;
            }
        }

        async fn selection(&self, s: Selection) {
            self.event(Event::Selection(s)).await;
        }

        async fn ask<T>(&self, make: impl FnOnce(Sender<T>) -> Request) -> T {
            let (tx, rx) = bounded(1);
            self.requests.send(make(tx)).await.unwrap();
            rx.recv().await.unwrap()
        }

        async fn list(&self) -> Vec<Summary> {
            let q = Query {
                text: None,
                kind: None,
                limit: 100,
            };
            self.ask(|r| Request::List(q, r)).await.unwrap()
        }

        async fn status(&self) -> StatusInfo {
            self.ask(Request::Status).await.unwrap()
        }

        fn changed(&self) -> u32 {
            self.changed.get()
        }

        fn offered(&self) -> Vec<Arc<Snapshot>> {
            self.offered.borrow().clone()
        }
    }

    async fn with_store<S: Store, F: Future<Output = ()>>(
        store: S,
        limits: Limits,
        test: impl FnOnce(Harness) -> F,
    ) {
        let (etx, erx) = unbounded();
        let (rtx, rrx) = unbounded();
        let offered = Rc::new(RefCell::new(Vec::new()));
        let changed = Rc::new(Cell::new(0));
        let clock = Cell::new(0);
        let h = Harness {
            events: etx,
            requests: rtx,
            offered: offered.clone(),
            changed: changed.clone(),
        };
        let core = run(
            store,
            limits,
            erx,
            rrx,
            |s| offered.borrow_mut().push(s),
            || changed.set(changed.get() + 1),
            || {
                clock.set(clock.get() + 1);
                clock.get()
            },
        );
        smol::future::zip(core, test(h)).await;
    }

    fn with_core<F: Future<Output = ()>>(
        limits: Limits,
        prepare: impl AsyncFnOnce(&TursoStore),
        test: impl FnOnce(Harness) -> F,
    ) {
        smol::block_on(async {
            let store = TursoStore::new(Db::memory().await.unwrap());
            prepare(&store).await;
            with_store(store, limits, test).await;
        });
    }

    async fn nothing(_: &TursoStore) {}

    #[test]
    fn captured_event_inserts_and_signals_changed() {
        with_core(Limits::DEFAULT, nothing, |h| async move {
            h.selection(Selection::Captured(snap("a"))).await;
            let l = h.list().await;
            assert_eq!(l.len(), 1);
            assert_eq!(l[0].preview, "a");
            assert_eq!(h.changed(), 1);
            assert!(h.offered().is_empty());
        });
    }

    #[test]
    fn duplicate_capture_moves_to_top() {
        with_core(Limits::DEFAULT, nothing, |h| async move {
            h.selection(Selection::Captured(snap("a"))).await;
            h.selection(Selection::Captured(snap("b"))).await;
            h.selection(Selection::Captured(snap("a"))).await;
            let l = h.list().await;
            assert_eq!(
                l.iter().map(|s| s.preview.as_str()).collect::<Vec<_>>(),
                ["a", "b"]
            );
            assert_eq!(h.changed(), 3);
            h.selection(Selection::Empty).await;
            assert_eq!(h.status().await.count, 2);
            assert_eq!(h.offered(), vec![Arc::new(snap("a"))]);
        });
    }

    #[test]
    fn empty_event_reoffers_latest_snapshot() {
        with_core(Limits::DEFAULT, nothing, |h| async move {
            let rich = Snapshot::new(vec![
                Item {
                    mime: "text/plain".into(),
                    data: b"x".to_vec(),
                },
                Item {
                    mime: "text/html".into(),
                    data: b"<b>x</b>".to_vec(),
                },
            ])
            .unwrap();
            h.selection(Selection::Empty).await;
            h.selection(Selection::Captured(snap("old"))).await;
            h.selection(Selection::Captured(rich.clone())).await;
            h.selection(Selection::Empty).await;
            h.status().await;
            assert_eq!(h.offered(), vec![Arc::new(rich)]);
            assert_eq!(h.changed(), 2);
        });
    }

    #[test]
    fn copy_request_touches_and_offers() {
        with_core(Limits::DEFAULT, nothing, |h| async move {
            h.selection(Selection::Captured(snap("a"))).await;
            h.selection(Selection::Captured(snap("b"))).await;
            let a = h.list().await[1].id;
            assert!(h.ask(|r| Request::Copy(a, r)).await.unwrap());
            assert_eq!(h.changed(), 3);
            assert_eq!(h.offered(), vec![Arc::new(snap("a"))]);
            assert_eq!(h.list().await[0].id, a);

            assert!(!h.ask(|r| Request::Copy(a + 100, r)).await.unwrap());
            assert_eq!(h.changed(), 3);

            h.selection(Selection::Own).await;
            h.selection(Selection::Empty).await;
            h.status().await;
            assert_eq!(h.offered().len(), 2);
            assert_eq!(h.offered()[1], Arc::new(snap("a")));
        });
    }

    fn put_request(
        mime: &str,
        data: Vec<u8>,
    ) -> impl FnOnce(Sender<Result<Option<i64>>>) -> Request {
        let mime = mime.to_owned();
        move |reply| Request::Put { mime, data, reply }
    }

    #[test]
    fn put_inserts_and_offers() {
        with_core(Limits::DEFAULT, nothing, |h| async move {
            h.selection(Selection::Captured(snap("a"))).await;
            let id = h
                .ask(put_request("image/png", vec![1, 2, 3]))
                .await
                .unwrap()
                .unwrap();
            let l = h.list().await;
            assert_eq!(l.len(), 2);
            assert_eq!((l[0].id, l[0].kind), (id, crate::Kind::Image));
            let want = Snapshot::new(vec![Item {
                mime: "image/png".into(),
                data: vec![1, 2, 3],
            }])
            .unwrap();
            assert_eq!(h.offered(), vec![Arc::new(want)]);
            assert_eq!(h.changed(), 2);
        });
    }

    #[test]
    fn put_rejects() {
        with_core(Limits::DEFAULT, nothing, |h| async move {
            for (mime, data) in [
                ("text/x-foo", vec![1]),
                ("image/png", vec![]),
                ("image/png", vec![0; crate::MAX_ENTRY_BYTES + 1]),
            ] {
                assert_eq!(h.ask(put_request(mime, data)).await.unwrap(), None);
            }
            assert!(h.list().await.is_empty());
            assert!(h.offered().is_empty());
            assert_eq!(h.changed(), 0);
        });
    }

    #[test]
    fn put_while_paused_still_offers() {
        with_core(Limits::DEFAULT, nothing, |h| async move {
            h.ask(|r| Request::SetRecording(false, r)).await.unwrap();
            let id = h.ask(put_request("image/png", vec![1])).await.unwrap();
            assert!(id.is_some());
            assert_eq!(h.list().await.len(), 1);
            assert_eq!(h.offered().len(), 1);
        });
    }

    #[test]
    fn eviction_runs_after_insert() {
        let limits = Limits {
            max_entries: 2,
            max_total_bytes: u64::MAX,
        };
        with_core(limits, nothing, |h| async move {
            for s in ["a", "b", "c"] {
                h.selection(Selection::Captured(snap(s))).await;
            }
            let l = h.list().await;
            assert_eq!(
                l.iter().map(|s| s.preview.as_str()).collect::<Vec<_>>(),
                ["c", "b"]
            );
        });
    }

    #[test]
    fn evicted_current_is_not_reoffered() {
        let limits = Limits {
            max_entries: 0,
            max_total_bytes: u64::MAX,
        };
        with_core(limits, nothing, |h| async move {
            h.selection(Selection::Captured(snap("a"))).await;
            h.selection(Selection::Empty).await;
            assert_eq!(h.status().await.count, 0);
            assert!(h.offered().is_empty());
        });
    }

    /// Lets a test read the store back after `run` consumed its handle.
    struct Shared(Arc<TursoStore>);

    impl Store for Shared {
        async fn insert(&self, snap: &Snapshot, now_ms: i64) -> Result<crate::Inserted> {
            self.0.insert(snap, now_ms).await
        }
        async fn list(&self, q: &Query) -> Result<Vec<Summary>> {
            self.0.list(q).await
        }
        async fn snapshot(&self, id: i64) -> Result<Option<Snapshot>> {
            self.0.snapshot(id).await
        }
        async fn data(&self, id: i64, mime: &str) -> Result<Option<Vec<u8>>> {
            self.0.data(id, mime).await
        }
        async fn mimes(&self, id: i64) -> Result<Vec<String>> {
            self.0.mimes(id).await
        }
        async fn touch(&self, id: i64, now_ms: i64) -> Result<()> {
            self.0.touch(id, now_ms).await
        }
        async fn set_pinned(&self, id: i64, pinned: bool) -> Result<bool> {
            self.0.set_pinned(id, pinned).await
        }
        async fn delete(&self, id: i64) -> Result<bool> {
            self.0.delete(id).await
        }
        async fn clear(&self, keep_pinned: bool) -> Result<u64> {
            self.0.clear(keep_pinned).await
        }
        async fn evict(&self, limits: &Limits) -> Result<u64> {
            self.0.evict(limits).await
        }
        async fn count(&self) -> Result<u64> {
            self.0.count().await
        }
        async fn recording(&self) -> Result<bool> {
            self.0.recording().await
        }
        async fn set_recording(&self, on: bool) -> Result<()> {
            self.0.set_recording(on).await
        }
    }

    #[test]
    fn set_recording_persists_and_pauses() {
        smol::block_on(async {
            let store = Arc::new(TursoStore::new(Db::memory().await.unwrap()));
            with_store(Shared(store.clone()), Limits::DEFAULT, |h| async move {
                h.selection(Selection::Captured(snap("a"))).await;
                assert!(h.status().await.recording);
                let off = |r| Request::SetRecording(false, r);
                h.ask(off).await.unwrap();
                assert!(!h.status().await.recording);
                assert_eq!(h.changed(), 2);
                h.ask(off).await.unwrap();
                assert_eq!(h.changed(), 2);

                h.selection(Selection::Captured(snap("b"))).await;
                h.selection(Selection::Empty).await;
                assert_eq!(h.status().await.count, 1);
                assert!(h.offered().is_empty());
                assert_eq!(h.changed(), 2);
            })
            .await;
            assert!(!store.recording().await.unwrap());
        });
    }

    #[test]
    fn recording_starts_from_store() {
        let paused = async |s: &TursoStore| s.set_recording(false).await.unwrap();
        with_core(Limits::DEFAULT, paused, |h| async move {
            assert!(!h.status().await.recording);
            h.selection(Selection::Captured(snap("a"))).await;
            assert_eq!(h.status().await.count, 0);
            h.ask(|r| Request::SetRecording(true, r)).await.unwrap();
            assert_eq!(h.changed(), 1);
            h.selection(Selection::Captured(snap("a"))).await;
            assert_eq!(h.status().await.count, 1);
        });
    }

    #[test]
    fn status_tracks_availability() {
        with_core(Limits::DEFAULT, nothing, |h| async move {
            assert!(!h.status().await.available);
            h.event(Event::Status(Status::Ready)).await;
            assert!(h.status().await.available);
            h.event(Event::Status(Status::Starting)).await;
            assert!(h.status().await.available);
            h.event(Event::Status(Status::Unavailable(
                crate::wayland::Unavailable::Lost,
            )))
            .await;
            assert!(!h.status().await.available);
        });
    }

    #[test]
    fn data_request_returns_bytes() {
        with_core(Limits::DEFAULT, nothing, |h| async move {
            h.selection(Selection::Captured(snap("a"))).await;
            let id = h.list().await[0].id;
            let got = h
                .ask(|reply| Request::Data {
                    id,
                    mime: "text/plain".into(),
                    reply,
                })
                .await
                .unwrap();
            assert_eq!(got.as_deref(), Some(&b"a"[..]));
            let got = h
                .ask(|reply| Request::Data {
                    id,
                    mime: "image/png".into(),
                    reply,
                })
                .await
                .unwrap();
            assert!(got.is_none());
        });
    }

    #[test]
    fn pin_delete_clear_signal_changed_only_when_effective() {
        with_core(Limits::DEFAULT, nothing, |h| async move {
            h.selection(Selection::Captured(snap("a"))).await;
            h.selection(Selection::Captured(snap("b"))).await;
            let b = h.list().await[0].id;
            let a = h.list().await[1].id;
            assert_eq!(h.changed(), 2);

            let pin = |id, pinned| move |reply| Request::Pin { id, pinned, reply };
            assert!(h.ask(pin(a, true)).await.unwrap());
            assert_eq!(h.changed(), 3);
            assert!(!h.ask(pin(a + 100, true)).await.unwrap());
            assert_eq!(h.changed(), 3);

            assert!(h.ask(|r| Request::Delete(b, r)).await.unwrap());
            assert_eq!(h.changed(), 4);
            assert!(!h.ask(|r| Request::Delete(b, r)).await.unwrap());
            assert_eq!(h.changed(), 4);
            h.selection(Selection::Empty).await;
            h.status().await;
            assert!(h.offered().is_empty());

            let clear = |keep_pinned| move |reply| Request::Clear { keep_pinned, reply };
            assert_eq!(h.ask(clear(true)).await.unwrap(), 0);
            assert_eq!(h.changed(), 4);
            assert_eq!(h.ask(clear(false)).await.unwrap(), 1);
            assert_eq!(h.changed(), 5);
            assert_eq!(h.status().await.count, 0);
        });
    }

    #[test]
    fn run_is_send_with_send_callbacks() {
        fn send<T: Send>(_: T) {}
        smol::block_on(async {
            let store = TursoStore::new(Db::memory().await.unwrap());
            let (_etx, erx) = unbounded();
            let (_rtx, rrx) = unbounded();
            send(run(store, Limits::DEFAULT, erx, rrx, |_| {}, || {}, || 0));
        });
    }

    #[test]
    fn ends_when_both_channels_close() {
        smol::block_on(async {
            let store = TursoStore::new(Db::memory().await.unwrap());
            let (etx, erx) = unbounded::<Event>();
            let (rtx, rrx) = unbounded::<Request>();
            drop(etx);
            let (tx, rx) = bounded(1);
            rtx.send(Request::Status(tx)).await.unwrap();
            drop(rtx);
            run(store, Limits::DEFAULT, erx, rrx, |_| {}, || {}, || 0).await;
            assert_eq!(rx.recv().await.unwrap().unwrap().count, 0);
        });
    }
}
