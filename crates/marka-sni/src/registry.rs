use crate::ItemId;

const DEFAULT_PATH: &str = "/StatusNotifierItem";

fn parse(service: &str, sender: Option<&str>) -> Option<ItemId> {
    let (bus, path) = if service.starts_with('/') {
        (sender?, service)
    } else if let Some(i) = service.find('/') {
        service.split_at(i)
    } else {
        (service, DEFAULT_PATH)
    };
    (!bus.is_empty()).then(|| ItemId {
        bus: bus.into(),
        path: path.into(),
    })
}

pub fn parse_service(service: &str, sender: &str) -> Option<ItemId> {
    parse(service, Some(sender))
}

pub fn parse_entry(entry: &str) -> Option<ItemId> {
    parse(entry, None)
}

#[derive(Default)]
pub struct Registry {
    items: Vec<ItemId>,
    hosts: Vec<String>,
}

pub struct Removed {
    pub items: Vec<ItemId>,
    pub last_host_gone: bool,
}

impl Registry {
    pub fn register_item(&mut self, id: ItemId) -> bool {
        let new = !self.items.contains(&id);
        if new {
            self.items.push(id);
        }
        new
    }

    pub fn register_host(&mut self, bus: &str) -> bool {
        if self.hosts.iter().any(|h| h == bus) {
            return false;
        }
        self.hosts.push(bus.into());
        self.hosts.len() == 1
    }

    pub fn remove_owner(&mut self, bus: &str) -> Removed {
        let (gone, kept) = std::mem::take(&mut self.items)
            .into_iter()
            .partition(|i| i.bus == bus);
        self.items = kept;
        let had_host = self.hosts.iter().any(|h| h == bus);
        self.hosts.retain(|h| h != bus);
        Removed {
            items: gone,
            last_host_gone: had_host && self.hosts.is_empty(),
        }
    }

    pub fn items(&self) -> Vec<String> {
        self.items.iter().map(ToString::to_string).collect()
    }

    pub fn has_host(&self) -> bool {
        !self.hosts.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(bus: &str, path: &str) -> ItemId {
        ItemId {
            bus: bus.into(),
            path: path.into(),
        }
    }

    #[test]
    fn parse_bus_name() {
        assert_eq!(
            parse_service(":1.42", ":1.42"),
            Some(id(":1.42", "/StatusNotifierItem"))
        );
        let n = "org.kde.StatusNotifierItem-1234-1";
        assert_eq!(parse_service(n, ":1.9").unwrap().bus, n);
    }

    #[test]
    fn parse_object_path() {
        let p = "/org/ayatana/NotificationItem/x";
        assert_eq!(parse_service(p, ":1.7"), Some(id(":1.7", p)));
        assert_eq!(parse_service("", ":1.7"), None);
    }

    #[test]
    fn parse_entry_forms() {
        let want = Some(id(":1.5", "/StatusNotifierItem"));
        assert_eq!(parse_entry(":1.5/StatusNotifierItem"), want);
        assert_eq!(parse_entry(":1.5"), want);
        assert_eq!(parse_entry(""), None);
    }

    #[test]
    fn duplicate_register_ignored() {
        let mut r = Registry::default();
        assert!(r.register_item(id(":1.1", "/a")));
        assert!(!r.register_item(id(":1.1", "/a")));
        assert_eq!(r.items().len(), 1);
    }

    #[test]
    fn owner_loss_drops_items_and_host() {
        let mut r = Registry::default();
        r.register_item(id(":1.1", "/a"));
        r.register_item(id(":1.2", "/b"));
        assert!(r.register_host(":1.1"));
        assert!(r.has_host());
        let gone = r.remove_owner(":1.1");
        assert_eq!(gone.items, [id(":1.1", "/a")]);
        assert!(gone.last_host_gone);
        assert_eq!(r.items(), [":1.2/b"]);
        assert!(!r.has_host());
    }

    #[test]
    fn order_kept() {
        let mut r = Registry::default();
        for b in [":1.3", ":1.1", ":1.2"] {
            r.register_item(id(b, "/p"));
        }
        assert_eq!(r.items(), [":1.3/p", ":1.1/p", ":1.2/p"]);
    }
}
