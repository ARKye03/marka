use crate::model::{Icon, SoundReq, Urgency};
use crate::thumb;
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use zbus::zvariant::{OwnedValue, Value};

/// An icon as a client named it; a file is only read by `load`, off the async executor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageRef {
    Icon(Icon),
    File(PathBuf),
}

impl Default for ImageRef {
    fn default() -> Self {
        Self::Icon(Icon::None)
    }
}

impl ImageRef {
    pub fn is_file(&self) -> bool {
        matches!(self, Self::File(_))
    }

    pub fn load(self) -> Icon {
        match self {
            Self::Icon(i) => i,
            Self::File(p) => thumb::from_file(&p).map_or(Icon::None, Icon::Thumb),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Hints {
    pub urgency: Urgency,
    pub image: ImageRef,
    pub sound: SoundReq,
    pub transient: bool,
    pub resident: bool,
    pub desktop_entry: Option<String>,
}

pub fn parse(hints: &HashMap<String, OwnedValue>) -> Hints {
    let get = |key: &str| hints.get(key).map(|v| strip_variants(v));
    let string = |key: &str| match get(key) {
        Some(Value::Str(s)) if !s.is_empty() => Some(s.as_str().to_string()),
        _ => None,
    };
    let flag = |key: &str| matches!(get(key), Some(Value::Bool(true)));

    let urgency = match get("urgency") {
        Some(Value::U8(b)) => Urgency::from_byte(*b),
        _ => Urgency::Normal,
    };

    let sound = if flag("suppress-sound") {
        SoundReq::Suppressed
    } else if let Some(file) = string("sound-file") {
        SoundReq::File(PathBuf::from(file))
    } else if let Some(name) = string("sound-name") {
        SoundReq::Named(name)
    } else {
        SoundReq::Default
    };

    let image = ["image-data", "image_data"]
        .iter()
        .find_map(|k| get(k).and_then(raw_pixels))
        .or_else(|| {
            ["image-path", "image_path"]
                .iter()
                .find_map(|k| string(k).map(|s| image_ref(&s)))
        })
        .or_else(|| get("icon_data").and_then(raw_pixels))
        .unwrap_or_default();

    Hints {
        urgency,
        image,
        sound,
        transient: flag("transient"),
        resident: flag("resident"),
        desktop_entry: string("desktop-entry"),
    }
}

pub(crate) fn strip_variants<'a, 'b>(mut v: &'b Value<'a>) -> &'b Value<'a> {
    while let Value::Value(inner) = v {
        v = inner;
    }
    v
}

pub(crate) fn image_ref(s: &str) -> ImageRef {
    if s.starts_with("file://") || s.contains('/') {
        ImageRef::File(uri_to_path(s))
    } else {
        ImageRef::Icon(Icon::Themed(s.to_string()))
    }
}

pub(crate) fn uri_to_path(uri: &str) -> PathBuf {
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

fn raw_pixels(v: &Value<'_>) -> Option<ImageRef> {
    thumb::from_value(v).map(|t| ImageRef::Icon(Icon::Thumb(t)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Icon, SoundReq, Urgency};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use zbus::zvariant::{OwnedValue, Value};

    fn map(items: Vec<(&str, Value<'static>)>) -> HashMap<String, OwnedValue> {
        items
            .into_iter()
            .map(|(k, v)| (k.to_string(), OwnedValue::try_from(v).unwrap()))
            .collect()
    }

    fn s(v: &str) -> Value<'static> {
        Value::from(v.to_string())
    }

    #[test]
    fn urgency_hint() {
        assert_eq!(
            parse(&map(vec![("urgency", Value::U8(2))])).urgency,
            Urgency::Critical
        );
        assert_eq!(
            parse(&map(vec![("urgency", Value::U8(0))])).urgency,
            Urgency::Low
        );
        assert_eq!(parse(&map(vec![])).urgency, Urgency::Normal);
        assert_eq!(
            parse(&map(vec![("urgency", Value::U8(9))])).urgency,
            Urgency::Normal
        );
    }

    #[test]
    fn sound_hints() {
        let h = parse(&map(vec![
            ("suppress-sound", Value::Bool(true)),
            ("sound-name", s("bell")),
        ]));
        assert_eq!(h.sound, SoundReq::Suppressed);
        let h = parse(&map(vec![("sound-file", s("/a.ogg"))]));
        assert_eq!(h.sound, SoundReq::File(PathBuf::from("/a.ogg")));
        let h = parse(&map(vec![("sound-name", s("bell"))]));
        assert_eq!(h.sound, SoundReq::Named("bell".into()));
        assert_eq!(parse(&map(vec![])).sound, SoundReq::Default);
    }

    #[test]
    fn flags_and_entry() {
        let h = parse(&map(vec![
            ("transient", Value::Bool(true)),
            ("resident", Value::Bool(true)),
            ("desktop-entry", s("firefox")),
        ]));
        assert!(h.transient && h.resident);
        assert_eq!(h.desktop_entry.as_deref(), Some("firefox"));
        let h = parse(&map(vec![]));
        assert!(!h.transient && !h.resident);
        assert_eq!(h.desktop_entry, None);
    }

    #[test]
    fn nested_variants_unwrapped() {
        let nested = Value::Value(Box::new(Value::Value(Box::new(Value::U8(2)))));
        assert_eq!(
            parse(&map(vec![("urgency", nested)])).urgency,
            Urgency::Critical
        );
    }

    #[test]
    fn image_ref_loads_files_safely() {
        assert_eq!(ImageRef::File("/dev/zero".into()).load(), Icon::None);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        image::RgbaImage::new(2, 2).save(&path).unwrap();
        assert!(matches!(ImageRef::File(path).load(), Icon::Thumb(_)));
    }

    #[test]
    fn image_path_precedence() {
        let file = |p: &str| ImageRef::File(PathBuf::from(p));
        let h = parse(&map(vec![("image-path", s("/a.png"))]));
        assert_eq!(h.image, file("/a.png"));
        let h = parse(&map(vec![("image-path", s("dialog-info"))]));
        assert_eq!(h.image, ImageRef::Icon(Icon::Themed("dialog-info".into())));
        let h = parse(&map(vec![("image-path", s("file:///a.png"))]));
        assert_eq!(h.image, file("/a.png"));
        let h = parse(&map(vec![
            ("image_path", s("/b.png")),
            ("image-path", s("/a.png")),
        ]));
        assert_eq!(h.image, file("/a.png"));
        assert_eq!(parse(&map(vec![])).image, ImageRef::default());
    }

    #[test]
    fn image_data_hint() {
        let arr = zbus::zvariant::Array::from(vec![9u8, 8, 7, 255]);
        let st = zbus::zvariant::Structure::from((
            1i32,
            1i32,
            4i32,
            true,
            8i32,
            4i32,
            Value::Array(arr),
        ));
        let h = parse(&map(vec![("image-data", Value::Structure(st))]));
        let ImageRef::Icon(Icon::Thumb(t)) = h.image else {
            panic!("expected thumb");
        };
        assert_eq!((t.width, t.height), (1, 1));
        assert_eq!(&t.bgra[..], &[7, 8, 9, 255]);
    }
}
