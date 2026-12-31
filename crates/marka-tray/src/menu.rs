use std::collections::HashMap;
use std::path::Path;

use gpui::{Div, IntoElement, ParentElement, Styled, div, prelude::*, px, svg};
use marka_sni::{ItemId, MenuIcon, MenuNode, Toggle};
use marka_ui::theme::Theme;
use zbus::zvariant::OwnedValue;

use crate::icon::{TrayIcon, icon_element, lookup_name, png_image};
use crate::model::Tray;

pub(crate) const ROW_H: f32 = 28.;
const SLOT: f32 = 16.;
const RADIO_DOT: f32 = 6.;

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

/// Nodes with an icon that `have` holds no result for.
pub(crate) fn missing_icons(
    root: &MenuNode,
    have: &HashMap<i32, TrayIcon>,
) -> Vec<(i32, MenuIcon)> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if let Some(icon) = &n.icon
            && !have.contains_key(&n.id)
        {
            out.push((n.id, icon.clone()));
        }
        stack.extend(&n.children);
    }
    out
}

/// `Fallback` records a miss so it is not looked up again.
pub(crate) fn resolve_menu_icon(icon: &MenuIcon, theme: Option<&Path>) -> TrayIcon {
    match icon {
        MenuIcon::Name(name) => lookup_name(name, theme).map(TrayIcon::Path),
        MenuIcon::Png(bytes) => png_image(bytes).map(TrayIcon::Image),
    }
    .unwrap_or(TrayIcon::Fallback)
}

pub(crate) fn separator(t: &Theme) -> Div {
    div()
        .h(px(t.shape.border_width.max(1.)))
        .my(px(t.shape.gap / 2.))
        .bg(t.palette.border)
}

pub(crate) fn row(t: &Theme, node: &MenuNode, icon: Option<&TrayIcon>) -> Div {
    let fg = if node.enabled {
        t.palette.foreground
    } else {
        t.palette.muted_foreground
    };
    let marker = match node.toggle {
        Toggle::Check(true) => Some(
            svg()
                .path("icons/check.svg")
                .size(px(SLOT))
                .text_color(fg)
                .into_any_element(),
        ),
        Toggle::Radio(true) => Some(
            div()
                .size(px(RADIO_DOT))
                .rounded_full()
                .bg(fg)
                .into_any_element(),
        ),
        _ => None,
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(t.shape.gap))
        .h(px(ROW_H))
        .px(px(t.shape.padding))
        .rounded(px(t.shape.inner_radius().max(4.)))
        .text_sm()
        .text_color(fg)
        .child(
            div()
                .size(px(SLOT))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .children(marker),
        )
        .children(
            icon.filter(|i| !matches!(i, TrayIcon::Fallback))
                .map(|i| icon_element(i, SLOT, fg)),
        )
        .child(
            div()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(node.label.clone()),
        )
        .when(node.submenu, |d| {
            d.child(
                svg()
                    .path("icons/chevron-right.svg")
                    .size(px(SLOT))
                    .flex_none()
                    .text_color(fg),
            )
        })
}

#[cfg(test)]
mod tests {
    use marka_sni::{Icon, Item, Kind, MenuIcon, Status, Toggle};
    use zbus::zvariant::Value;

    use super::*;
    use crate::icon::TrayIcon;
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

    fn with_icon(id: i32, icon: Option<MenuIcon>) -> MenuNode {
        MenuNode {
            icon,
            ..node(id, "x", vec![])
        }
    }

    #[test]
    fn missing_icons_skips_cached() {
        let root = node(
            0,
            "",
            vec![
                with_icon(1, Some(MenuIcon::Name("a".into()))),
                with_icon(2, None),
                node(3, "sub", vec![with_icon(4, Some(MenuIcon::Png(vec![1])))]),
            ],
        );
        let mut have = HashMap::new();
        let ids = |m: &HashMap<i32, TrayIcon>| {
            let mut ids: Vec<_> = missing_icons(&root, m)
                .into_iter()
                .map(|(i, _)| i)
                .collect();
            ids.sort();
            ids
        };
        assert_eq!(ids(&have), [1, 4]);
        have.insert(1, TrayIcon::Fallback);
        assert_eq!(ids(&have), [4]);
    }

    #[test]
    fn menu_icon_resolution() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hit.png"), b"").unwrap();
        let hit = resolve_menu_icon(&MenuIcon::Name("hit".into()), Some(dir.path()));
        assert!(matches!(hit, TrayIcon::Path(_)));
        let miss = resolve_menu_icon(&MenuIcon::Name("no-such-icon-xyzzy".into()), None);
        assert!(matches!(miss, TrayIcon::Fallback));
        assert!(matches!(
            resolve_menu_icon(&MenuIcon::Png(vec![0, 1]), None),
            TrayIcon::Fallback
        ));
    }

    #[test]
    fn item_gone_closes() {
        let item = Item {
            id: item_id(),
            app_id: "nm-applet".into(),
            unit: None,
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
