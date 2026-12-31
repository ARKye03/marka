use crate::model::Notification;

pub const HISTORY_CAP: usize = 100;

/// Newest first.
#[derive(Debug, Clone)]
pub struct History {
    items: Vec<Notification>,
    next_id: u32,
}

impl History {
    pub fn new(next_id: u32) -> Self {
        Self {
            items: Vec::new(),
            next_id: next_id.max(1),
        }
    }

    pub fn items(&self) -> &[Notification] {
        &self.items
    }

    pub fn get(&self, id: u32) -> Option<&Notification> {
        self.items.iter().find(|n| n.id == id)
    }

    /// Inserts or replaces at the top; returns the entries evicted by the cap.
    pub fn upsert(&mut self, n: Notification) -> Vec<Notification> {
        self.items.retain(|x| x.id != n.id);
        self.next_id = self.next_id.max(n.id.saturating_add(1));
        self.items.insert(0, n);
        let mut evicted = Vec::new();
        while self.items.len() > HISTORY_CAP {
            evicted.extend(self.items.pop());
        }
        evicted
    }

    pub fn remove(&mut self, id: u32) -> Option<Notification> {
        let i = self.items.iter().position(|n| n.id == id)?;
        Some(self.items.remove(i))
    }

    pub fn clear(&mut self) -> Vec<u32> {
        self.items.drain(..).map(|n| n.id).collect()
    }

    pub fn next_id(&self) -> u32 {
        self.next_id
    }

    pub fn set_next_id(&mut self, id: u32) {
        self.next_id = id.max(1);
    }
}

#[cfg(test)]
pub(crate) fn sample(id: u32, summary: &str) -> Notification {
    use crate::markup::Markup;
    use crate::model::{Icon, SoundReq, Urgency};
    Notification {
        id,
        app_name: "app".into(),
        app_icon: Icon::None,
        image: Icon::None,
        summary: summary.into(),
        body: Markup {
            text: String::new(),
            spans: vec![],
        },
        actions: vec![],
        urgency: Urgency::Normal,
        time: 0,
        expire_timeout: -1,
        transient: false,
        resident: false,
        sound: SoundReq::Default,
        desktop_entry: None,
        sender_unit: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(h: &History) -> Vec<u32> {
        h.items().iter().map(|n| n.id).collect()
    }

    #[test]
    fn upsert_newest_first() {
        let mut h = History::new(1);
        h.upsert(sample(1, "a"));
        h.upsert(sample(2, "b"));
        assert_eq!(ids(&h), [2, 1]);
        assert_eq!(h.get(1).unwrap().summary, "a");
        assert!(h.get(9).is_none());
    }

    #[test]
    fn replace_moves_to_top() {
        let mut h = History::new(1);
        h.upsert(sample(1, "a"));
        h.upsert(sample(2, "b"));
        assert!(h.upsert(sample(1, "a2")).is_empty());
        assert_eq!(ids(&h), [1, 2]);
        assert_eq!(h.get(1).unwrap().summary, "a2");
    }

    #[test]
    fn cap_drops_oldest() {
        let mut h = History::new(1);
        let mut evicted = vec![];
        for i in 1..=105 {
            evicted.extend(h.upsert(sample(i, "x")).into_iter().map(|n| n.id));
        }
        assert_eq!(h.items().len(), HISTORY_CAP);
        assert_eq!(evicted, [1, 2, 3, 4, 5]);
        assert_eq!(h.items().last().unwrap().id, 6);
    }

    #[test]
    fn remove_and_clear() {
        let mut h = History::new(1);
        h.upsert(sample(1, "a"));
        h.upsert(sample(2, "b"));
        h.upsert(sample(3, "c"));
        assert_eq!(h.remove(2).unwrap().summary, "b");
        assert!(h.remove(2).is_none());
        assert_eq!(h.clear(), [3, 1]);
        assert!(h.items().is_empty());
    }

    #[test]
    fn next_id_never_zero_and_tracks_upserts() {
        let mut h = History::new(0);
        assert_eq!(h.next_id(), 1);
        h.set_next_id(0);
        assert_eq!(h.next_id(), 1);
        h.upsert(sample(7, "a"));
        assert_eq!(h.next_id(), 8);
        h.set_next_id(3);
        h.upsert(sample(2, "b"));
        assert_eq!(h.next_id(), 3);
        h.upsert(sample(u32::MAX, "c"));
        assert_eq!(h.next_id(), u32::MAX);
    }
}
