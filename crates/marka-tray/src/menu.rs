use std::collections::HashMap;

use marka_sni::{ItemId, MenuNode};
use zbus::zvariant::OwnedValue;

use crate::model::Tray;

pub(crate) enum Load {
    Loading,
    Ready(MenuNode),
    Unavailable,
}

pub(crate) struct MenuView {
    pub item: ItemId,
    pub title: String,
    pub load: Load,
    /// Open submenu ids, outermost first.
    pub stack: Vec<i32>,
}

impl MenuView {
    pub fn new(item: ItemId, title: String) -> Self {
        Self {
            item,
            title,
            load: Load::Loading,
            stack: Vec::new(),
        }
    }

    pub fn current(&self) -> Option<&MenuNode> {
        let Load::Ready(root) = &self.load else {
            return None;
        };
        Some(
            self.stack
                .last()
                .and_then(|id| root.find(*id))
                .unwrap_or(root),
        )
    }

    pub fn header(&self) -> String {
        match self.stack.last().and(self.current()) {
            Some(node) => node.label.clone(),
            None => self.title.clone(),
        }
    }

    pub fn push(&mut self, id: i32) {
        self.stack.push(id);
    }

    /// `None` at the root: the caller leaves the menu.
    pub fn pop(&mut self) -> Option<i32> {
        self.stack.pop()
    }

    pub fn set_layout(&mut self, root: MenuNode) {
        self.load = Load::Ready(root);
        self.reconcile();
    }

    pub fn patch(
        &mut self,
        updated: &[(i32, HashMap<String, OwnedValue>)],
        removed: &[(i32, Vec<String>)],
    ) {
        if let Load::Ready(root) = &mut self.load {
            root.patch(updated, removed);
        }
        self.reconcile();
    }

    /// Cuts the stack at the first submenu the layout no longer has.
    pub fn reconcile(&mut self) {
        let Load::Ready(root) = &self.load else {
            return self.stack.clear();
        };
        if let Some(gone) = self.stack.iter().position(|id| root.find(*id).is_none()) {
            self.stack.truncate(gone);
        }
    }
}

pub(crate) fn item_gone(view: &MenuView, tray: &Tray) -> bool {
    tray.get(&view.item).is_none()
}

#[cfg(test)]
mod tests {
    use marka_sni::{Icon, Item, Kind, Status, Toggle};
    use zbus::zvariant::Value;

    use super::*;
    use crate::icon::resolve;
    use crate::model::Update;

    fn node(id: i32, label: &str, children: Vec<MenuNode>) -> MenuNode {
        MenuNode {
            id,
            kind: Kind::Standard,
            label: label.into(),
            enabled: true,
            visible: true,
            icon: None,
            toggle: Toggle::None,
            submenu: !children.is_empty(),
            children,
        }
    }

    fn item_id() -> ItemId {
        ItemId {
            bus: ":1.1".into(),
            path: "/StatusNotifierItem".into(),
        }
    }

    fn view(root: MenuNode) -> MenuView {
        let mut v = MenuView::new(item_id(), "nm-applet".into());
        v.set_layout(root);
        v
    }

    fn nested() -> MenuNode {
        node(
            0,
            "",
            vec![
                node(1, "Enable Networking", vec![]),
                node(
                    7,
                    "VPN Connections",
                    vec![
                        node(8, "Off", vec![]),
                        node(9, "More", vec![node(10, "Deep", vec![])]),
                    ],
                ),
            ],
        )
    }

    #[test]
    fn push_pop() {
        let mut v = view(nested());
        assert_eq!(v.header(), "nm-applet");
        assert_eq!(v.current().unwrap().id, 0);
        v.push(7);
        assert_eq!(v.header(), "VPN Connections");
        assert_eq!(v.current().unwrap().id, 7);
        assert_eq!(v.pop(), Some(7));
        assert_eq!(v.pop(), None);
    }

    #[test]
    fn reconcile_truncates() {
        let mut v = view(nested());
        v.stack = vec![7, 9];
        let without_9 = node(
            0,
            "",
            vec![node(7, "VPN Connections", vec![node(8, "Off", vec![])])],
        );
        v.set_layout(without_9);
        assert_eq!(v.stack, [7]);
        v.set_layout(node(0, "", vec![node(1, "Enable Networking", vec![])]));
        assert!(v.stack.is_empty());
    }

    #[test]
    fn patch_updates_rows() {
        let mut v = view(nested());
        v.push(7);
        let label: OwnedValue = Value::from("On").try_into().unwrap();
        v.patch(&[(8, HashMap::from([("label".to_string(), label)]))], &[]);
        let labels: Vec<_> = v
            .current()
            .unwrap()
            .rows()
            .map(|r| r.label.as_str())
            .collect();
        assert_eq!(labels, ["On", "More"]);
    }

    #[test]
    fn item_gone_closes() {
        let item = Item {
            id: item_id(),
            title: "nm-applet".into(),
            status: Status::Active,
            icon: Icon::Name(String::new()),
            attention: None,
            overlay: None,
            tooltip: None,
            is_menu: false,
            menu: None,
            theme_path: None,
        };
        let mut tray = Tray::new();
        let icons = resolve(&item);
        tray.apply(Update::Upsert(item, icons));
        let v = MenuView::new(item_id(), "nm-applet".into());
        assert!(!item_gone(&v, &tray));
        tray.apply(Update::Removed(item_id()));
        assert!(item_gone(&v, &tray));
    }
}
