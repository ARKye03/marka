use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use zbus::zvariant::{OwnedValue, Value};

#[derive(Debug, Clone, PartialEq)]
pub enum ResultIcon {
    Themed(Vec<String>),
    File(PathBuf),
    Pixels {
        width: u32,
        height: u32,
        rowstride: u32,
        has_alpha: bool,
        data: Vec<u8>,
    },
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchResult {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon: ResultIcon,
}

pub fn parse_meta(meta: &HashMap<String, OwnedValue>) -> SearchResult {
    let get = |key: &str| meta.get(key).map(|v| strip_variants(v));
    let string = |key: &str| match get(key) {
        Some(Value::Str(s)) => s.as_str().to_string(),
        _ => String::new(),
    };
    let icon = get("icon")
        .and_then(serialized_gicon)
        .or_else(|| get("icon-data").and_then(icon_data))
        .or_else(|| get("gicon").and_then(gicon_string))
        .unwrap_or(ResultIcon::None);
    SearchResult {
        id: string("id"),
        name: string("name"),
        description: string("description"),
        icon,
    }
}

fn strip_variants<'a, 'b>(mut v: &'b Value<'a>) -> &'b Value<'a> {
    while let Value::Value(inner) = v {
        v = inner;
    }
    v
}

fn serialized_gicon(v: &Value<'_>) -> Option<ResultIcon> {
    let Value::Structure(st) = v else { return None };
    let [kind, payload] = st.fields() else {
        return None;
    };
    let (Value::Str(kind), payload) = (strip_variants(kind), strip_variants(payload)) else {
        return None;
    };
    match (kind.as_str(), payload) {
        ("themed", Value::Array(names)) => {
            let names: Vec<String> = names
                .inner()
                .iter()
                .filter_map(|n| match strip_variants(n) {
                    Value::Str(s) => Some(s.as_str().to_string()),
                    _ => None,
                })
                .collect();
            (!names.is_empty()).then_some(ResultIcon::Themed(names))
        }
        ("file", Value::Str(uri)) => Some(ResultIcon::File(uri_to_path(uri.as_str()))),
        _ => None,
    }
}

fn icon_data(v: &Value<'_>) -> Option<ResultIcon> {
    let Value::Structure(st) = v else { return None };
    let [w, h, stride, alpha, _bits, _channels, data] = st.fields() else {
        return None;
    };
    let dim = |v: &Value<'_>| match strip_variants(v) {
        Value::I32(n) => u32::try_from(*n).ok(),
        _ => None,
    };
    let Value::Bool(has_alpha) = strip_variants(alpha) else {
        return None;
    };
    let Value::Array(data) = strip_variants(data) else {
        return None;
    };
    let data = data
        .inner()
        .iter()
        .map(|b| match strip_variants(b) {
            Value::U8(b) => Some(*b),
            _ => None,
        })
        .collect::<Option<Vec<u8>>>()?;
    Some(ResultIcon::Pixels {
        width: dim(w)?,
        height: dim(h)?,
        rowstride: dim(stride)?,
        has_alpha: *has_alpha,
        data,
    })
}

fn gicon_string(v: &Value<'_>) -> Option<ResultIcon> {
    let Value::Str(s) = v else { return None };
    let s = s.as_str().trim();
    if s.starts_with("file://") {
        Some(ResultIcon::File(uri_to_path(s)))
    } else if s.starts_with('/') {
        Some(ResultIcon::File(PathBuf::from(s)))
    } else {
        let names: Vec<String> = s.split_whitespace().map(str::to_string).collect();
        (!names.is_empty()).then_some(ResultIcon::Themed(names))
    }
}

fn uri_to_path(uri: &str) -> PathBuf {
    let rest = uri.strip_prefix("file://").unwrap_or(uri);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let decoded = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match decoded {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    PathBuf::from(OsString::from_vec(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::{Structure, StructureBuilder};

    fn ov(v: Value<'_>) -> OwnedValue {
        OwnedValue::try_from(v).unwrap()
    }

    fn s(v: &str) -> Value<'static> {
        Value::from(v.to_string())
    }

    fn base(extra: Vec<(&str, OwnedValue)>) -> HashMap<String, OwnedValue> {
        let mut m = HashMap::new();
        m.insert("id".to_string(), ov(s("file:///tmp/a")));
        m.insert("name".to_string(), ov(s("a")));
        m.insert("description".to_string(), ov(s("/tmp")));
        for (k, v) in extra {
            m.insert(k.to_string(), v);
        }
        m
    }

    fn gicon(kind: &str, payload: Value<'static>) -> OwnedValue {
        let st: Structure = StructureBuilder::new()
            .append_field(s(kind))
            .append_field(Value::Value(Box::new(payload)))
            .build()
            .unwrap();
        ov(Value::Structure(st))
    }

    #[test]
    fn meta_themed_icon() {
        let names = Value::from(vec!["folder".to_string(), "folder-symbolic".to_string()]);
        let r = parse_meta(&base(vec![("icon", gicon("themed", names))]));
        assert_eq!(r.id, "file:///tmp/a");
        assert_eq!(r.name, "a");
        assert_eq!(r.description, "/tmp");
        assert_eq!(
            r.icon,
            ResultIcon::Themed(vec!["folder".into(), "folder-symbolic".into()])
        );
    }

    #[test]
    fn meta_file_icon() {
        let r = parse_meta(&base(vec![("icon", gicon("file", s("file:///tmp/a.png")))]));
        assert_eq!(r.icon, ResultIcon::File(PathBuf::from("/tmp/a.png")));
        let r = parse_meta(&base(vec![(
            "icon",
            gicon("file", s("file:///tmp/a%20b.png")),
        )]));
        assert_eq!(r.icon, ResultIcon::File(PathBuf::from("/tmp/a b.png")));
    }

    #[test]
    fn meta_icon_data() {
        let bytes = Value::from(vec![0u8; 8]);
        let st = StructureBuilder::new()
            .add_field(2i32)
            .add_field(1i32)
            .add_field(8i32)
            .add_field(true)
            .add_field(8i32)
            .add_field(4i32)
            .append_field(bytes)
            .build()
            .unwrap();
        let r = parse_meta(&base(vec![("icon-data", ov(Value::Structure(st)))]));
        assert_eq!(
            r.icon,
            ResultIcon::Pixels {
                width: 2,
                height: 1,
                rowstride: 8,
                has_alpha: true,
                data: vec![0u8; 8]
            }
        );
    }

    #[test]
    fn meta_icon_priority() {
        let names = Value::from(vec!["folder".to_string()]);
        let r = parse_meta(&base(vec![
            ("gicon", ov(s("text-x-generic"))),
            ("icon", gicon("themed", names)),
        ]));
        assert_eq!(r.icon, ResultIcon::Themed(vec!["folder".into()]));
    }

    #[test]
    fn meta_gicon_string_and_missing() {
        let r = parse_meta(&base(vec![("gicon", ov(s("text-x-generic")))]));
        assert_eq!(r.icon, ResultIcon::Themed(vec!["text-x-generic".into()]));
        let r = parse_meta(&base(vec![("gicon", ov(s("/tmp/x.svg")))]));
        assert_eq!(r.icon, ResultIcon::File(PathBuf::from("/tmp/x.svg")));
        let r = parse_meta(&base(vec![("gicon", ov(s("file:///tmp/y.png")))]));
        assert_eq!(r.icon, ResultIcon::File(PathBuf::from("/tmp/y.png")));
        let r = parse_meta(&base(vec![("gicon", ov(s("a b")))]));
        assert_eq!(r.icon, ResultIcon::Themed(vec!["a".into(), "b".into()]));

        let r = parse_meta(&HashMap::new());
        assert_eq!(
            r,
            SearchResult {
                id: String::new(),
                name: String::new(),
                description: String::new(),
                icon: ResultIcon::None
            }
        );
    }

    #[test]
    fn meta_garbage_is_total() {
        let wrong = vec![
            ("icon", ov(Value::from(7u32))),
            ("icon-data", ov(Value::from("nope".to_string()))),
            ("gicon", ov(Value::from(true))),
            ("name", ov(Value::from(3i32))),
        ];
        let r = parse_meta(&base(wrong));
        assert_eq!(r.icon, ResultIcon::None);
        assert_eq!(r.name, "");

        let short = StructureBuilder::new().add_field(1i32).build().unwrap();
        let r = parse_meta(&base(vec![("icon-data", ov(Value::Structure(short)))]));
        assert_eq!(r.icon, ResultIcon::None);

        let neg = StructureBuilder::new()
            .add_field(-2i32)
            .add_field(1i32)
            .add_field(8i32)
            .add_field(true)
            .add_field(8i32)
            .add_field(4i32)
            .append_field(Value::from(vec![0u8; 8]))
            .build()
            .unwrap();
        let r = parse_meta(&base(vec![("icon-data", ov(Value::Structure(neg)))]));
        assert_eq!(r.icon, ResultIcon::None);

        let bad = StructureBuilder::new()
            .append_field(s("themed"))
            .append_field(Value::Value(Box::new(Value::from(5u32))))
            .build()
            .unwrap();
        let r = parse_meta(&base(vec![("icon", ov(Value::Structure(bad)))]));
        assert_eq!(r.icon, ResultIcon::None);
    }
}
