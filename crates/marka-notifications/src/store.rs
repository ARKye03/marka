use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Context, Entity, Global, RenderImage, Task};
use marka_notifd::history::History;
use marka_notifd::model::{CloseReason, Notification, popup_timeout};
use marka_notifd::persist;
use marka_notifd::server::{self, Event, Server};
use marka_sound::Player;
use marka_ui::settings_store;

use crate::card::CardIcon;
use crate::popups::{Popups, should_popup, should_sound};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

struct GlobalStore(Entity<Store>);

impl Global for GlobalStore {}

pub struct Store {
    pub history: History,
    pub popups: Popups,
    pub center_open: bool,
    /// Popups whose notification is not in history: transient, evicted by the cap, or removed while leaving.
    popup_only: HashMap<u32, Notification>,
    /// `NotificationClosed` still owed once these ids are gone: transient and cap-evicted entries.
    pending_close: HashMap<u32, CloseReason>,
    /// Resolved card icons (incl. decoded thumbnails), dropped with the notification.
    icons: RefCell<HashMap<u32, CardIcon>>,
    /// Evicted images still in a window's sprite atlas; windows drain this on render.
    pending_drops: Vec<Arc<RenderImage>>,
    received: HashMap<u32, Instant>,
    server: Option<Server>,
    player: Option<Player>,
    dir: PathBuf,
    save_task: Option<Task<()>>,
    wake_task: Option<Task<()>>,
    #[cfg(test)]
    closed_log: Vec<(u32, CloseReason)>,
    #[cfg(test)]
    played: Vec<u32>,
}

impl Store {
    fn new(dir: PathBuf, player: Option<Player>) -> Self {
        Self {
            history: History::new(1),
            popups: Popups::default(),
            center_open: false,
            popup_only: HashMap::new(),
            pending_close: HashMap::new(),
            icons: RefCell::new(HashMap::new()),
            pending_drops: Vec::new(),
            received: HashMap::new(),
            server: None,
            player,
            dir,
            save_task: None,
            wake_task: None,
            #[cfg(test)]
            closed_log: Vec::new(),
            #[cfg(test)]
            played: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(dir: PathBuf) -> Self {
        Self::new(dir, None)
    }

    #[cfg(test)]
    pub(crate) fn set_global(store: Entity<Store>, cx: &mut App) {
        cx.set_global(GlobalStore(store));
    }

    pub fn global(cx: &App) -> Entity<Store> {
        cx.global::<GlobalStore>().0.clone()
    }

    pub fn get(&self, id: u32) -> Option<&Notification> {
        self.history.get(id).or_else(|| self.popup_only.get(&id))
    }

    pub(crate) fn icon(&self, id: u32, make: impl FnOnce() -> CardIcon) -> CardIcon {
        self.icons
            .borrow_mut()
            .entry(id)
            .or_insert_with(make)
            .clone()
    }

    pub(crate) fn take_pending_drops(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.pending_drops)
    }

    /// When (monotonic) the popup for `id` was received, once; for the perf log.
    pub(crate) fn take_received(&mut self, id: u32) -> Option<std::time::Instant> {
        self.received.remove(&id)
    }

    fn forget_icon(&mut self, id: u32) {
        if let Some(CardIcon::Image(img)) = self.icons.get_mut().remove(&id) {
            self.pending_drops.push(img);
        }
    }

    pub(crate) fn on_event(&mut self, ev: Event, cx: &mut Context<Self>) {
        let now = now(cx);
        match ev {
            Event::Notified { n, replaced } => {
                let id = n.id;
                self.forget_icon(id);
                let dnd = settings_store::settings(cx).dnd;
                let updating = replaced && self.popups.is_shown(id);
                if should_popup(n.urgency, dnd, self.center_open) {
                    self.popups
                        .show(id, popup_timeout(n.urgency, n.expire_timeout), now);
                    self.received.insert(id, Instant::now());
                }
                if should_sound(&n.sound, dnd, updating) {
                    #[cfg(test)]
                    self.played.push(id);
                    if let Some(player) = &self.player {
                        player.play(&n.sound);
                    }
                }
                if n.transient {
                    self.history.remove(id);
                    self.history
                        .set_next_id(self.history.next_id().max(id.saturating_add(1)));
                    self.schedule_save(cx);
                    self.popup_only.insert(id, n);
                    self.pending_close.insert(id, CloseReason::Expired);
                } else {
                    self.popup_only.remove(&id);
                    self.pending_close.remove(&id);
                    let evicted = self.history.upsert(n);
                    let ids: Vec<u32> = evicted.iter().map(|e| e.id).collect();
                    for old in evicted {
                        let old_id = old.id;
                        // Still on screen: keep its content until the popup leaves, then close.
                        let reason = if self.popups.ids().any(|p| p == old_id) {
                            self.popup_only.insert(old_id, old);
                            CloseReason::Expired
                        } else {
                            CloseReason::Undefined
                        };
                        self.pending_close.insert(old_id, reason);
                    }
                    self.retire(ids, cx);
                    self.schedule_save(cx);
                }
                if self.popups_or_history(id) {
                    // Re-assert: a tick may have retired this id after the server re-used it for this event.
                    if let Some(server) = &self.server {
                        server.add_live([id]);
                    }
                } else {
                    self.retire([id], cx);
                }
            }
            Event::Closed(id) => {
                self.take(id, now, cx);
                self.emit_closed(vec![(id, CloseReason::Call)], cx);
            }
        }
        self.changed(cx);
    }

    /// Center ✕: removes from history and popups.
    pub fn dismiss(&mut self, id: u32, cx: &mut Context<Self>) {
        self.take(id, now(cx), cx);
        self.emit_closed(vec![(id, CloseReason::Dismissed)], cx);
        self.changed(cx);
    }

    /// Popup ✕: the entry stays in history.
    pub fn hide_popup(&mut self, id: u32, cx: &mut Context<Self>) {
        self.popups.dismiss(id, now(cx));
        if let Some(reason) = self.pending_close.get_mut(&id) {
            *reason = CloseReason::Dismissed;
        }
        self.changed(cx);
    }

    pub fn invoke(&mut self, id: u32, key: &str, cx: &mut Context<Self>) {
        let remove = !self.get(id).is_some_and(|n| n.resident);
        if remove {
            self.take(id, now(cx), cx);
        }
        #[cfg(test)]
        if remove {
            self.closed_log.push((id, CloseReason::Dismissed));
        }
        let key = key.to_string();
        // One task so `ActionInvoked` is emitted before `NotificationClosed`.
        self.emit(cx, move |s| async move {
            s.invoke(id, &key).await;
            if remove {
                s.closed(id, CloseReason::Dismissed).await;
            }
        });
        self.changed(cx);
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        let now = now(cx);
        let ids: Vec<u32> = self.history.items().iter().map(|n| n.id).collect();
        for &id in &ids {
            self.take(id, now, cx);
        }
        self.emit_closed(
            ids.into_iter()
                .map(|id| (id, CloseReason::Dismissed))
                .collect(),
            cx,
        );
        self.changed(cx);
    }

    pub fn hover(&mut self, id: u32, hovered: bool, cx: &mut Context<Self>) {
        self.popups.hover(id, hovered, now(cx));
        self.changed(cx);
    }

    /// Opening drops all popups for good.
    pub fn set_center_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.center_open = open;
        if open {
            let ids: Vec<u32> = self.popups.ids().collect();
            self.popups.clear();
            self.received.clear();
            self.retire(ids, cx);
        }
        self.changed(cx);
    }

    /// Removes `id` from history; a visible popup animates out, keeping its content until gone.
    /// The caller emits `NotificationClosed`.
    fn take(&mut self, id: u32, now: Instant, cx: &mut Context<Self>) {
        self.pending_close.remove(&id);
        if let Some(server) = &self.server {
            server.remove_live([id]);
        }
        if let Some(n) = self.history.remove(id) {
            self.schedule_save(cx);
            if self.popups.ids().any(|p| p == id) {
                self.popup_only.insert(id, n);
            } else {
                self.forget_icon(id);
            }
        }
        self.popups.dismiss(id, now);
    }

    fn popups_or_history(&self, id: u32) -> bool {
        self.history.get(id).is_some() || self.popups.ids().any(|p| p == id)
    }

    /// Drops ids held nowhere anymore from the server's live set.
    /// Deltas only: a reset could clobber ids the server allocated for events still queued.
    fn retire(&mut self, ids: impl IntoIterator<Item = u32>, cx: &mut Context<Self>) {
        let gone: Vec<u32> = ids
            .into_iter()
            .filter(|&id| !self.popups_or_history(id))
            .collect();
        let mut closed = Vec::new();
        for &id in &gone {
            self.popup_only.remove(&id);
            self.received.remove(&id);
            self.forget_icon(id);
            if let Some(reason) = self.pending_close.remove(&id) {
                closed.push((id, reason));
            }
        }
        if let Some(server) = &self.server
            && !gone.is_empty()
        {
            server.remove_live(gone);
        }
        self.emit_closed(closed, cx);
    }

    fn emit_closed(&mut self, closed: Vec<(u32, CloseReason)>, cx: &mut Context<Self>) {
        if closed.is_empty() {
            return;
        }
        #[cfg(test)]
        self.closed_log.extend(closed.iter().copied());
        self.emit(cx, move |s| async move {
            for (id, reason) in closed {
                s.closed(id, reason).await;
            }
        });
    }

    fn emit<F, Fut>(&self, cx: &mut Context<Self>, f: F)
    where
        F: FnOnce(Server) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        if let Some(server) = self.server.clone() {
            cx.background_spawn(f(server)).detach();
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.reschedule_wake(cx);
        cx.notify();
    }

    fn reschedule_wake(&mut self, cx: &mut Context<Self>) {
        let start = now(cx);
        let Some(at) = self.popups.next_wake(start) else {
            self.wake_task = None;
            return;
        };
        let wait = at.saturating_duration_since(start);
        self.wake_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |s, cx| {
                // Detach instead of dropping the task that is running this closure.
                if let Some(t) = s.wake_task.take() {
                    t.detach();
                }
                let before: Vec<u32> = s.popups.ids().collect();
                s.popups.tick(now(cx));
                let popups = &s.popups;
                s.received.retain(|id, _| popups.ids().any(|p| p == *id));
                s.retire(before, cx);
                s.changed(cx);
            });
        }));
    }

    pub fn flush(&mut self, cx: &mut Context<Self>) -> Task<()> {
        self.save_task = None;
        let dir = self.dir.clone();
        let history = self.history.clone();
        cx.background_spawn(async move {
            if let Err(e) = persist::save(&dir, &history) {
                log::warn!("notifications: save: {e}");
            }
        })
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        let dir = self.dir.clone();
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            let Ok(history) = this.update(cx, |s, _| s.history.clone()) else {
                return;
            };
            let saved = cx
                .background_spawn(async move { persist::save(&dir, &history) })
                .await;
            if let Err(e) = saved {
                log::warn!("notifications: save: {e}");
            }
        }));
    }
}

fn now(cx: &App) -> Instant {
    cx.background_executor().now()
}

pub fn init(cx: &mut App) {
    let dir = persist::state_dir();
    let store = cx.new(|_| Store::new(dir.clone(), Some(Player::default())));
    cx.set_global(GlobalStore(store.clone()));
    cx.spawn(async move |cx| {
        let history = cx
            .background_spawn(async move { persist::load(&dir) })
            .await;
        let next_id = history.next_id();
        let ids: Vec<u32> = history.items().iter().map(|n| n.id).collect();
        store.update(cx, |s, cx| {
            s.history = history;
            cx.notify();
        });
        let (server, rx) = match cx.background_spawn(server::start(next_id, ids)).await {
            Ok(v) => v,
            Err(e) => return log::warn!("notifications: {e}"),
        };
        store.update(cx, |s, _| s.server = Some(server));
        while let Ok(ev) = rx.recv().await {
            store.update(cx, |s, cx| s.on_event(ev, cx));
        }
    })
    .detach();
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::popups::{ANIM, Phase};
    use gpui::TestAppContext;
    use marka_notifd::model::{Icon, Markup, SoundReq, Thumb, Urgency};

    pub(crate) fn note(id: u32, urgency: Urgency) -> Notification {
        Notification {
            id,
            app_name: "app".into(),
            app_icon: Icon::None,
            image: Icon::None,
            summary: format!("n{id}"),
            body: Markup {
                text: String::new(),
                spans: vec![],
            },
            actions: vec![],
            urgency,
            time: 0,
            expire_timeout: -1,
            transient: false,
            resident: false,
            sound: SoundReq::Suppressed,
            desktop_entry: None,
            sender_unit: None,
        }
    }

    pub(crate) fn notified(n: Notification) -> Event {
        Event::Notified { n, replaced: false }
    }

    pub(crate) fn setup(cx: &mut TestAppContext) -> (Entity<Store>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let store = cx.update(|cx| {
            settings_store::init(cx, path.join("settings.toml"), path.join("dock.json"));
            cx.new(|_| Store::for_test(path.join("state")))
        });
        (store, dir)
    }

    pub(crate) fn feed(store: &Entity<Store>, cx: &mut TestAppContext, ev: Event) {
        store.update(cx, |s, cx| s.on_event(ev, cx));
    }

    pub(crate) fn history_ids(store: &Entity<Store>, cx: &mut TestAppContext) -> Vec<u32> {
        store.read_with(cx, |s, _| s.history.items().iter().map(|n| n.id).collect())
    }

    pub(crate) fn visible(store: &Entity<Store>, cx: &mut TestAppContext) -> Vec<u32> {
        store.read_with(cx, |s, _| {
            s.popups
                .iter()
                .filter(|p| !matches!(p.phase, Phase::Leaving(_)))
                .map(|p| p.id)
                .collect()
        })
    }

    #[gpui::test]
    fn notified_adds_history_and_popup(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(note(1, Urgency::Normal)));
        assert_eq!(history_ids(&store, cx), [1]);
        assert_eq!(visible(&store, cx), [1]);
        assert!(store.read_with(cx, |s, _| s.wake_task.is_some()));
    }

    #[gpui::test]
    fn transient_skips_history(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        let mut n = note(1, Urgency::Normal);
        n.transient = true;
        feed(&store, cx, notified(n));
        assert!(history_ids(&store, cx).is_empty());
        assert_eq!(visible(&store, cx), [1]);
        assert!(store.read_with(cx, |s, _| s.get(1).is_some()));
    }

    #[gpui::test]
    fn dnd_blocks_normal_popup_not_critical(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        cx.update(|cx| settings_store::update(cx, |s| s.dnd = true));
        feed(&store, cx, notified(note(1, Urgency::Normal)));
        assert_eq!(history_ids(&store, cx), [1]);
        assert!(visible(&store, cx).is_empty());
        feed(&store, cx, notified(note(2, Urgency::Critical)));
        assert_eq!(visible(&store, cx), [2]);
    }

    #[gpui::test]
    fn center_open_clears_and_blocks_popups(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(note(1, Urgency::Normal)));
        store.update(cx, |s, cx| s.set_center_open(true, cx));
        assert!(store.read_with(cx, |s, _| s.popups.is_empty()));
        feed(&store, cx, notified(note(2, Urgency::Critical)));
        assert!(store.read_with(cx, |s, _| s.popups.is_empty()));
        assert_eq!(history_ids(&store, cx), [2, 1]);
        store.update(cx, |s, cx| s.set_center_open(false, cx));
        feed(&store, cx, notified(note(3, Urgency::Normal)));
        assert_eq!(visible(&store, cx), [3]);
    }

    #[gpui::test]
    fn invoke_removes_unless_resident(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        let mut resident = note(2, Urgency::Normal);
        resident.resident = true;
        feed(&store, cx, notified(note(1, Urgency::Normal)));
        feed(&store, cx, notified(resident));
        store.update(cx, |s, cx| s.invoke(1, "default", cx));
        store.update(cx, |s, cx| s.invoke(2, "default", cx));
        assert_eq!(history_ids(&store, cx), [2]);
        assert_eq!(visible(&store, cx), [2]);
    }

    #[gpui::test]
    fn closed_event_removes_everywhere(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(note(1, Urgency::Normal)));
        assert_eq!(visible(&store, cx), [1]);
        feed(&store, cx, Event::Closed(1));
        assert!(history_ids(&store, cx).is_empty());
        assert!(visible(&store, cx).is_empty());
        cx.advance_clock(ANIM);
        cx.run_until_parked();
        assert!(store.read_with(cx, |s, _| s.popups.is_empty() && s.get(1).is_none()));
    }

    pub(crate) fn with_thumb(id: u32) -> Notification {
        let mut n = note(id, Urgency::Normal);
        n.image = Icon::Thumb(Thumb {
            width: 1,
            height: 1,
            bgra: vec![1, 2, 3, 255].into(),
        });
        n
    }

    fn cached(store: &Entity<Store>, cx: &mut TestAppContext, id: u32) -> bool {
        store.read_with(cx, |s, _| s.icons.borrow().contains_key(&id))
    }

    #[gpui::test]
    fn icon_is_cached_until_removed(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(with_thumb(1)));
        let made = std::cell::Cell::new(0);
        let make = || {
            made.set(made.get() + 1);
            CardIcon::Bell
        };
        store.read_with(cx, |s, _| {
            s.icon(1, make);
            s.icon(1, make);
        });
        assert_eq!(made.get(), 1);
        assert!(cached(&store, cx, 1));
        store.update(cx, |s, cx| s.hide_popup(1, cx));
        cx.advance_clock(ANIM);
        cx.run_until_parked();
        assert!(cached(&store, cx, 1), "still in history");
        store.update(cx, |s, cx| s.dismiss(1, cx));
        cx.advance_clock(ANIM);
        cx.run_until_parked();
        assert!(!cached(&store, cx, 1));
    }

    #[gpui::test]
    fn replaced_notification_drops_stale_icon(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(with_thumb(1)));
        store.read_with(cx, |s, _| s.icon(1, || CardIcon::Bell));
        feed(&store, cx, notified(note(1, Urgency::Normal)));
        assert!(!cached(&store, cx, 1));
    }

    fn test_image() -> Arc<RenderImage> {
        let buf = image::RgbaImage::new(1, 1);
        Arc::new(RenderImage::new(vec![image::Frame::new(buf)]))
    }

    #[gpui::test]
    fn evicted_images_are_queued_for_drop(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(with_thumb(1)));
        feed(&store, cx, notified(note(2, Urgency::Normal)));
        let img = test_image();
        store.read_with(cx, |s, _| {
            s.icon(1, || CardIcon::Image(img.clone()));
            s.icon(2, || CardIcon::Bell);
        });
        store.update(cx, |s, cx| {
            s.dismiss(1, cx);
            s.dismiss(2, cx);
        });
        cx.advance_clock(ANIM);
        cx.run_until_parked();
        let drops = store.update(cx, |s, _| s.take_pending_drops());
        assert_eq!(drops.len(), 1);
        assert!(Arc::ptr_eq(&drops[0], &img));
        assert!(store.update(cx, |s, _| s.take_pending_drops()).is_empty());
    }

    #[gpui::test]
    fn replaced_image_is_queued_for_drop(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(with_thumb(1)));
        store.read_with(cx, |s, _| s.icon(1, || CardIcon::Image(test_image())));
        feed(&store, cx, notified(with_thumb(1)));
        assert_eq!(store.update(cx, |s, _| s.take_pending_drops()).len(), 1);
    }

    #[gpui::test]
    fn idle_has_no_wake_task(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(note(1, Urgency::Normal)));
        cx.advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        assert!(store.read_with(cx, |s, _| s.wake_task.is_some()));
        cx.advance_clock(ANIM);
        cx.run_until_parked();
        assert!(store.read_with(cx, |s, _| s.popups.is_empty() && s.wake_task.is_none()));
        assert_eq!(history_ids(&store, cx), [1]);
    }

    #[gpui::test]
    fn transient_id_persists_next_id(cx: &mut TestAppContext) {
        let (store, dir) = setup(cx);
        let mut n = note(5, Urgency::Normal);
        n.transient = true;
        feed(&store, cx, notified(n));
        cx.advance_clock(SAVE_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(persist::load(&dir.path().join("state")).next_id(), 6);
    }

    #[gpui::test]
    fn flush_saves_without_debounce(cx: &mut TestAppContext) {
        let (store, dir) = setup(cx);
        let file = persist::history_path(&dir.path().join("state"));
        feed(&store, cx, notified(note(1, Urgency::Normal)));
        let task = store.update(cx, |s, cx| s.flush(cx));
        cx.run_until_parked();
        drop(task);
        assert!(file.exists());
        assert_eq!(persist::load(&dir.path().join("state")).items().len(), 1);
        assert!(store.read_with(cx, |s, _| s.save_task.is_none()));
    }

    #[gpui::test]
    fn saves_after_debounce(cx: &mut TestAppContext) {
        let (store, dir) = setup(cx);
        let file = persist::history_path(&dir.path().join("state"));
        feed(&store, cx, notified(note(1, Urgency::Normal)));
        cx.run_until_parked();
        assert!(!file.exists());
        cx.advance_clock(SAVE_DEBOUNCE);
        cx.run_until_parked();
        assert!(file.exists());
        assert_eq!(persist::load(&dir.path().join("state")).items().len(), 1);
    }
    pub(crate) fn closed_log(
        store: &Entity<Store>,
        cx: &mut TestAppContext,
    ) -> Vec<(u32, CloseReason)> {
        store.read_with(cx, |s, _| s.closed_log.clone())
    }

    fn settle(cx: &mut TestAppContext, d: Duration) {
        cx.advance_clock(d);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn evicted_entry_keeps_its_popup(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        cx.update(|cx| settings_store::update(cx, |s| s.dnd = true));
        feed(&store, cx, notified(note(1, Urgency::Critical)));
        for id in 2..=101 {
            feed(&store, cx, notified(note(id, Urgency::Normal)));
        }
        assert!(!history_ids(&store, cx).contains(&1));
        assert_eq!(visible(&store, cx), [1]);
        assert!(store.read_with(cx, |s, _| s.get(1).is_some()));
        assert!(closed_log(&store, cx).is_empty());

        store.update(cx, |s, cx| s.hide_popup(1, cx));
        settle(cx, ANIM);
        assert!(store.read_with(cx, |s, _| s.popups.is_empty() && s.get(1).is_none()));
        assert_eq!(closed_log(&store, cx), [(1, CloseReason::Dismissed)]);
    }

    #[gpui::test]
    fn evicted_entry_without_popup_is_closed(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        cx.update(|cx| settings_store::update(cx, |s| s.dnd = true));
        for id in 1..=101 {
            feed(&store, cx, notified(note(id, Urgency::Normal)));
        }
        assert_eq!(closed_log(&store, cx), [(1, CloseReason::Undefined)]);
    }

    fn transient(id: u32, urgency: Urgency) -> Notification {
        let mut n = note(id, urgency);
        n.transient = true;
        n
    }

    #[gpui::test]
    fn transient_expiry_emits_expired(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(transient(1, Urgency::Normal)));
        feed(&store, cx, notified(note(2, Urgency::Normal)));
        settle(cx, Duration::from_secs(5));
        settle(cx, ANIM);
        assert!(store.read_with(cx, |s, _| s.popups.is_empty()));
        assert_eq!(closed_log(&store, cx), [(1, CloseReason::Expired)]);
    }

    #[gpui::test]
    fn unshown_transient_emits_expired(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        cx.update(|cx| settings_store::update(cx, |s| s.dnd = true));
        feed(&store, cx, notified(transient(1, Urgency::Normal)));
        assert_eq!(closed_log(&store, cx), [(1, CloseReason::Expired)]);
    }

    #[gpui::test]
    fn transient_dropped_by_center_emits_expired(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(transient(1, Urgency::Normal)));
        store.update(cx, |s, cx| s.set_center_open(true, cx));
        assert_eq!(closed_log(&store, cx), [(1, CloseReason::Expired)]);
    }

    #[gpui::test]
    fn transient_popup_close_emits_dismissed(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(transient(1, Urgency::Normal)));
        store.update(cx, |s, cx| s.hide_popup(1, cx));
        settle(cx, ANIM);
        assert_eq!(closed_log(&store, cx), [(1, CloseReason::Dismissed)]);
    }

    #[gpui::test]
    fn transient_closed_by_app_signals_once(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(transient(1, Urgency::Normal)));
        feed(&store, cx, Event::Closed(1));
        settle(cx, ANIM);
        assert_eq!(closed_log(&store, cx), [(1, CloseReason::Call)]);
    }

    #[gpui::test]
    fn transient_made_persistent_owes_nothing(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(transient(1, Urgency::Normal)));
        feed(
            &store,
            cx,
            Event::Notified {
                n: note(1, Urgency::Normal),
                replaced: true,
            },
        );
        settle(cx, Duration::from_secs(5));
        settle(cx, ANIM);
        assert_eq!(history_ids(&store, cx), [1]);
        assert!(closed_log(&store, cx).is_empty());
    }

    #[gpui::test]
    fn popup_expiry_keeps_history_silent(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(note(1, Urgency::Normal)));
        settle(cx, Duration::from_secs(5));
        settle(cx, ANIM);
        assert!(closed_log(&store, cx).is_empty());
    }

    fn with_sound(id: u32) -> Notification {
        let mut n = note(id, Urgency::Normal);
        n.sound = SoundReq::Default;
        n
    }

    #[gpui::test]
    fn replacing_a_visible_popup_is_silent(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        let played = |store: &Entity<Store>, cx: &mut TestAppContext| {
            store.read_with(cx, |s, _| s.played.clone())
        };
        feed(&store, cx, notified(with_sound(1)));
        feed(
            &store,
            cx,
            Event::Notified {
                n: with_sound(1),
                replaced: true,
            },
        );
        assert_eq!(played(&store, cx), [1]);
        settle(cx, Duration::from_secs(5));
        settle(cx, ANIM);
        feed(
            &store,
            cx,
            Event::Notified {
                n: with_sound(1),
                replaced: true,
            },
        );
        assert_eq!(played(&store, cx), [1, 1]);
    }
}
