use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use zbus::zvariant::{OwnedValue, Type, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Standard,
    Separator,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuIcon {
    Name(String),
    Png(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    None,
    Check(bool),
    Radio(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub struct MenuNode {
    pub id: i32,
    pub kind: Kind,
    pub label: String,
    pub enabled: bool,
    pub visible: bool,
    pub icon: Option<MenuIcon>,
    pub toggle: Toggle,
    pub submenu: bool,
    pub children: Vec<MenuNode>,
}

#[derive(Debug, Serialize, Deserialize, Type)]
pub struct RawLayout(
    pub i32,
    pub HashMap<String, OwnedValue>,
    pub Vec<OwnedValue>,
);

pub fn strip_mnemonic(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '_' {
            out.push(c);
        } else if let Some(n) = it.next() {
            out.push(n);
        }
    }
    out
}

fn unwrap<'a, 'b>(mut v: &'a Value<'b>) -> &'a Value<'b> {
    while let Value::Value(inner) = v {
        v = inner;
    }
    v
}

fn state(t: Toggle) -> bool {
    matches!(t, Toggle::Check(true) | Toggle::Radio(true))
}

impl MenuNode {
    fn new(id: i32) -> MenuNode {
        MenuNode {
            id,
            kind: Kind::Standard,
            label: String::new(),
            enabled: true,
            visible: true,
            icon: None,
            toggle: Toggle::None,
            submenu: false,
            children: Vec::new(),
        }
    }

    // shortcut: icon-name / icon-data patched independently, so dropping icon-data does not restore a stale icon-name; upgrade if a client needs it
    fn apply(&mut self, key: &str, v: Option<&Value<'_>>) {
        let v = v.map(unwrap);
        let text = || match v {
            Some(Value::Str(s)) => s.as_str(),
            _ => "",
        };
        let flag = |default| match v {
            Some(Value::Bool(b)) => *b,
            _ => default,
        };
        match key {
            "type" => {
                self.kind = if text() == "separator" {
                    Kind::Separator
                } else {
                    Kind::Standard
                }
            }
            "label" => self.label = strip_mnemonic(text()),
            "enabled" => self.enabled = flag(true),
            "visible" => self.visible = flag(true),
            "icon-name" => {
                if !matches!(self.icon, Some(MenuIcon::Png(_))) {
                    self.icon = (!text().is_empty()).then(|| MenuIcon::Name(text().into()));
                }
            }
            "icon-data" => {
                let png = match v {
                    Some(Value::Array(a)) => {
                        a.try_clone().ok().and_then(|a| Vec::<u8>::try_from(a).ok())
                    }
                    _ => None,
                };
                match png.filter(|p| !p.is_empty()) {
                    Some(p) => self.icon = Some(MenuIcon::Png(p)),
                    None if matches!(self.icon, Some(MenuIcon::Png(_))) => self.icon = None,
                    None => {}
                }
            }
            "toggle-type" => {
                let on = state(self.toggle);
                self.toggle = match text() {
                    "checkmark" => Toggle::Check(on),
                    "radio" => Toggle::Radio(on),
                    _ => Toggle::None,
                };
            }
            "toggle-state" => {
                let on = matches!(v, Some(Value::I32(1)));
                self.toggle = match self.toggle {
                    Toggle::Check(_) => Toggle::Check(on),
                    Toggle::Radio(_) => Toggle::Radio(on),
                    t => t,
                };
            }
            "children-display" => self.submenu = text() == "submenu" || !self.children.is_empty(),
            _ => {}
        }
    }

    fn apply_all<'a, 'b: 'a>(&mut self, props: impl Iterator<Item = (&'a str, &'a Value<'b>)>) {
        let mut props: Vec<_> = props.collect();
        props.sort_by_key(|(k, _)| *k != "toggle-type");
        for (k, v) in props {
            self.apply(k, Some(v));
        }
    }

    pub fn find(&self, id: i32) -> Option<&MenuNode> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(id))
    }

    fn find_mut(&mut self, id: i32) -> Option<&mut MenuNode> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter_mut().find_map(|c| c.find_mut(id))
    }

    pub fn patch(
        &mut self,
        updated: &[(i32, HashMap<String, OwnedValue>)],
        removed: &[(i32, Vec<String>)],
    ) {
        for (id, keys) in removed {
            if let Some(n) = self.find_mut(*id) {
                for k in keys {
                    n.apply(k, None);
                }
            }
        }
        for (id, props) in updated {
            if let Some(n) = self.find_mut(*id) {
                n.apply_all(props.iter().map(|(k, v)| (k.as_str(), &**v)));
            }
        }
    }

    pub fn rows(&self) -> impl Iterator<Item = &MenuNode> {
        self.children.iter().filter(|c| c.visible)
    }
}

fn build<'a, 'b: 'a>(
    id: i32,
    props: impl Iterator<Item = (&'a str, &'a Value<'b>)>,
    children: Vec<MenuNode>,
) -> MenuNode {
    let mut n = MenuNode::new(id);
    n.submenu = !children.is_empty();
    n.children = children;
    n.apply_all(props);
    n
}

pub fn parse_layout(raw: &RawLayout) -> MenuNode {
    let children = raw.2.iter().filter_map(|c| parse_child(c)).collect();
    build(
        raw.0,
        raw.1.iter().map(|(k, v)| (k.as_str(), &**v)),
        children,
    )
}

pub fn parse_child(v: &Value<'_>) -> Option<MenuNode> {
    let Value::Structure(s) = unwrap(v) else {
        return None;
    };
    let [Value::I32(id), Value::Dict(props), Value::Array(kids)] = s.fields() else {
        return None;
    };
    let children = kids.iter().filter_map(parse_child).collect();
    let props: Vec<(&str, &Value<'_>)> = props
        .iter()
        .filter_map(|(k, v)| match unwrap(k) {
            Value::Str(s) => Some((s.as_str(), v)),
            _ => None,
        })
        .collect();
    Some(build(*id, props.into_iter(), children))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::{Array, Dict, Signature, StructureBuilder};

    fn dict(props: &[(&str, Value<'static>)]) -> Dict<'static, 'static> {
        let mut d = Dict::new(&Signature::Str, &Signature::Variant);
        for (k, v) in props {
            d.append(
                Value::from(k.to_string()),
                Value::Value(Box::new(v.clone())),
            )
            .unwrap();
        }
        d
    }

    fn array(children: Vec<Value<'static>>) -> Array<'static> {
        let mut a = Array::new(&Signature::Variant);
        for c in children {
            a.append(Value::Value(Box::new(c))).unwrap();
        }
        a
    }

    fn child(
        id: i32,
        props: &[(&str, Value<'static>)],
        children: Vec<Value<'static>>,
    ) -> Value<'static> {
        Value::Structure(
            StructureBuilder::new()
                .add_field(id)
                .append_field(Value::Dict(dict(props)))
                .append_field(Value::Array(array(children)))
                .build()
                .unwrap(),
        )
    }

    fn root(children: Vec<Value<'static>>) -> RawLayout {
        RawLayout(
            0,
            HashMap::new(),
            children
                .into_iter()
                .map(|c| c.try_into().unwrap())
                .collect(),
        )
    }

    fn props(pairs: &[(&str, Value<'static>)]) -> HashMap<String, OwnedValue> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone().try_into().unwrap()))
            .collect()
    }

    fn tree() -> MenuNode {
        parse_layout(&root(vec![
            child(
                1,
                &[
                    ("label", "_Enable Networking".into()),
                    ("toggle-type", "checkmark".into()),
                    ("toggle-state", 1i32.into()),
                ],
                vec![],
            ),
            child(2, &[("type", "separator".into())], vec![]),
            child(
                3,
                &[
                    ("label", "VPN Connections".into()),
                    ("children-display", "submenu".into()),
                ],
                vec![child(7, &[("label", "Off".into())], vec![])],
            ),
            child(
                4,
                &[("label", "Hidden".into()), ("visible", false.into())],
                vec![],
            ),
            child(
                5,
                &[("label", "Off".into()), ("enabled", false.into())],
                vec![],
            ),
        ]))
    }

    #[test]
    fn parse_tree() {
        let t = tree();
        let rows: Vec<_> = t.rows().collect();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].label, "Enable Networking");
        assert_eq!(rows[0].toggle, Toggle::Check(true));
        assert_eq!(rows[1].kind, Kind::Separator);
        assert!(rows[2].submenu);
        assert_eq!(rows[2].children[0].id, 7);
        assert!(!rows[3].enabled);
        assert!(!t.find(4).unwrap().visible);
        assert_eq!(t.find(9), None);
    }

    #[test]
    fn defaults() {
        let t = parse_layout(&root(vec![child(1, &[], vec![])]));
        let n = &t.children[0];
        assert_eq!(n.kind, Kind::Standard);
        assert_eq!(n.label, "");
        assert!(n.enabled && n.visible);
        assert_eq!(n.toggle, Toggle::None);
        assert!(!n.submenu);
        assert_eq!(n.icon, None);
    }

    #[test]
    fn radio_and_icons() {
        let t = parse_layout(&root(vec![
            child(
                1,
                &[
                    ("toggle-type", "radio".into()),
                    ("toggle-state", 0i32.into()),
                ],
                vec![],
            ),
            child(2, &[("icon-name", "edit".into())], vec![]),
            child(
                3,
                &[
                    ("icon-name", "edit".into()),
                    ("icon-data", Value::from(vec![137u8, 80])),
                ],
                vec![],
            ),
        ]));
        assert_eq!(t.find(1).unwrap().toggle, Toggle::Radio(false));
        assert_eq!(t.find(2).unwrap().icon, Some(MenuIcon::Name("edit".into())));
        assert_eq!(t.find(3).unwrap().icon, Some(MenuIcon::Png(vec![137, 80])));
    }

    #[test]
    fn patch_props() {
        let mut t = parse_layout(&root(vec![child(
            3,
            &[("enabled", false.into())],
            vec![child(7, &[("label", "Off".into())], vec![])],
        )]));
        t.patch(
            &[(7, props(&[("label", "On".into())]))],
            &[(3, vec!["enabled".to_string()])],
        );
        assert_eq!(t.find(7).unwrap().label, "On");
        assert!(t.find(3).unwrap().enabled);
    }

    #[test]
    fn mnemonics() {
        assert_eq!(strip_mnemonic("_File"), "File");
        assert_eq!(strip_mnemonic("Save __as"), "Save _as");
        assert_eq!(strip_mnemonic("plain"), "plain");
    }

    #[test]
    fn raw_layout_signature() {
        assert_eq!(RawLayout::SIGNATURE.to_string(), "(ia{sv}av)");
    }

    #[test]
    fn bad_value() {
        assert_eq!(parse_child(&Value::U32(1)), None);
    }
}
