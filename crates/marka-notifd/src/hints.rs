use crate::model::{Icon, NAME_MAX, PATH_MAX, SoundReq, Thumb, Urgency, is_icon_name};
use crate::thumb;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use zbus::zvariant::{OwnedValue, Signature, Type};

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

/// A hint value reduced to what Marka reads. Nested variants are flattened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HintValue {
    Bool(bool),
    Byte(u8),
    Str(String),
    /// Only from the image keys, already thumbnailed.
    Image(Thumb),
    Other,
}

const IMAGE_KEYS: [&str; 3] = ["image-data", "image_data", "icon_data"];

/// The `a{sv}` hints argument. Decoded by hand: zvariant's `Value` turns each byte of an
/// `ay` into a ~40-byte element, so a large `image-data` would cost ~50x its size.
/// Image data is thumbnailed straight from the message buffer; other non-scalar values are skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawHints(pub HashMap<String, HintValue>);

impl Type for RawHints {
    const SIGNATURE: &'static Signature = <HashMap<String, OwnedValue> as Type>::SIGNATURE;
}

impl<'de> de::Deserialize<'de> for RawHints {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(MapVisitor)
    }
}

struct MapVisitor;

impl<'de> Visitor<'de> for MapVisitor {
    type Value = RawHints;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a{sv}")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<RawHints, A::Error> {
        let mut out = HashMap::new();
        while let Some(key) = map.next_key::<String>()? {
            let image = IMAGE_KEYS.contains(&key.as_str());
            let value = map.next_value_seed(VariantSeed { image })?;
            out.insert(key, value);
        }
        Ok(RawHints(out))
    }
}

#[derive(Clone, Copy)]
struct VariantSeed {
    image: bool,
}

impl<'de> DeserializeSeed<'de> for VariantSeed {
    type Value = HintValue;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<HintValue, D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for VariantSeed {
    type Value = HintValue;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a variant")
    }

    // A variant is read as (signature, value); every branch must consume the value.
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<HintValue, A::Error> {
        let sig: Signature = seq
            .next_element()?
            .ok_or_else(|| de::Error::custom("variant without signature"))?;
        let value = match sig {
            Signature::Variant => seq.next_element_seed(self)?,
            Signature::Bool => seq.next_element()?.map(HintValue::Bool),
            Signature::U8 => seq.next_element()?.map(HintValue::Byte),
            Signature::Str => seq.next_element()?.map(HintValue::Str),
            Signature::Structure(_) if self.image && sig == *IMAGE_SIG => seq
                .next_element_seed(ImageSeed)?
                .map(|t| t.map_or(HintValue::Other, HintValue::Image)),
            _ => seq.next_element::<IgnoredAny>()?.map(|_| HintValue::Other),
        };
        value.ok_or_else(|| de::Error::custom("variant without value"))
    }
}

static IMAGE_SIG: std::sync::LazyLock<Signature> =
    std::sync::LazyLock::new(|| Signature::try_from("(iiibiiay)").expect("valid signature"));

struct ImageSeed;

impl<'de> DeserializeSeed<'de> for ImageSeed {
    type Value = Option<Thumb>;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Option<Thumb>, D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for ImageSeed {
    type Value = Option<Thumb>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("(iiibiiay)")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Option<Thumb>, A::Error> {
        fn field<'de, T: de::Deserialize<'de>, A: SeqAccess<'de>>(
            seq: &mut A,
        ) -> Result<T, A::Error> {
            seq.next_element()?
                .ok_or_else(|| de::Error::custom("short image-data struct"))
        }
        let (w, h, stride) = (field(&mut seq)?, field(&mut seq)?, field(&mut seq)?);
        let alpha = field(&mut seq)?;
        let (bits, channels) = (field(&mut seq)?, field(&mut seq)?);
        let pixels = PixelsSeed {
            w,
            h,
            stride,
            alpha,
            bits,
            channels,
        };
        seq.next_element_seed(pixels)?
            .ok_or_else(|| de::Error::custom("image-data without pixels"))
    }
}

struct PixelsSeed {
    w: i32,
    h: i32,
    stride: i32,
    alpha: bool,
    bits: i32,
    channels: i32,
}

impl PixelsSeed {
    fn thumb(&self, data: &[u8]) -> Option<Thumb> {
        thumb::from_raw(
            self.w,
            self.h,
            self.stride,
            self.alpha,
            self.bits,
            self.channels,
            data,
        )
    }
}

impl<'de> DeserializeSeed<'de> for PixelsSeed {
    type Value = Option<Thumb>;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Option<Thumb>, D::Error> {
        // The D-Bus deserializer hands `ay` over as one borrowed slice.
        d.deserialize_bytes(self)
    }
}

impl<'de> Visitor<'de> for PixelsSeed {
    type Value = Option<Thumb>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ay")
    }

    fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Option<Thumb>, E> {
        Ok(self.thumb(v))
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

pub fn parse(hints: &RawHints) -> Hints {
    let get = |key: &str| hints.0.get(key);
    let string = |key: &str| match get(key) {
        Some(HintValue::Str(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    };
    // Identifiers past their cap are dropped, not truncated into a different name.
    let ident = |key: &str, max: usize| string(key).filter(|s| s.len() <= max).map(str::to_string);
    let flag = |key: &str| matches!(get(key), Some(HintValue::Bool(true)));
    let image_data = |key: &str| match get(key) {
        Some(HintValue::Image(t)) => Some(ImageRef::Icon(Icon::Thumb(t.clone()))),
        _ => None,
    };

    let urgency = match get("urgency") {
        Some(HintValue::Byte(b)) => Urgency::from_byte(*b),
        _ => Urgency::Normal,
    };

    let sound = if flag("suppress-sound") {
        SoundReq::Suppressed
    } else if let Some(file) = ident("sound-file", PATH_MAX) {
        SoundReq::File(PathBuf::from(file))
    } else if let Some(name) = ident("sound-name", NAME_MAX) {
        SoundReq::Named(name)
    } else {
        SoundReq::Default
    };

    let image = ["image-data", "image_data"]
        .into_iter()
        .find_map(image_data)
        .or_else(|| {
            ["image-path", "image_path"]
                .into_iter()
                .find_map(|k| string(k).map(image_ref))
        })
        .or_else(|| image_data("icon_data"))
        .unwrap_or_default();

    Hints {
        urgency,
        image,
        sound,
        transient: flag("transient"),
        resident: flag("resident"),
        desktop_entry: ident("desktop-entry", NAME_MAX).filter(|s| is_icon_name(s)),
    }
}

pub(crate) fn image_ref(s: &str) -> ImageRef {
    if s.starts_with("file://") || s.contains('/') {
        file_ref(s)
    } else {
        themed_ref(s)
    }
}

pub(crate) fn file_ref(s: &str) -> ImageRef {
    if s.len() > PATH_MAX {
        return ImageRef::default();
    }
    ImageRef::File(uri_to_path(s))
}

pub(crate) fn themed_ref(s: &str) -> ImageRef {
    if !is_icon_name(s) {
        return ImageRef::default();
    }
    ImageRef::Icon(Icon::Themed(s.to_string()))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Icon, NAME_MAX, PATH_MAX, SoundReq, Urgency};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use zbus::zvariant::serialized::Context;
    use zbus::zvariant::{LE, Value};

    /// Round-trips through the D-Bus wire format, as hints arrive from a client.
    fn map(items: Vec<(&str, Value<'static>)>) -> RawHints {
        let m: HashMap<&str, Value<'static>> = items.into_iter().collect();
        let data = zbus::zvariant::to_bytes(Context::new_dbus(LE, 0), &m).unwrap();
        data.deserialize::<RawHints>().unwrap().0
    }

    fn image(w: i32, h: i32, bits: i32, data: Vec<u8>) -> Value<'static> {
        let st = zbus::zvariant::Structure::from((w, h, w * 4, true, bits, 4i32, data));
        Value::Structure(st)
    }

    #[test]
    fn large_image_data_is_thumbnailed() {
        let h = map(vec![(
            "image-data",
            image(640, 480, 8, vec![7; 640 * 480 * 4]),
        )]);
        let Some(HintValue::Image(t)) = h.0.get("image-data") else {
            panic!("expected image, got {h:?}");
        };
        assert_eq!((t.width, t.height), (64, 48));
    }

    #[test]
    fn non_scalar_values_are_skipped() {
        let h = map(vec![
            ("big", Value::from(vec![0u8; 1 << 20])),
            ("image-data", image(2, 2, 16, vec![0; 16])),
            ("x-image", image(1, 1, 8, vec![0; 4])),
            ("huge", image(5000, 5000, 8, vec![0; 4])),
            ("urgency", Value::U8(2)),
            ("count", Value::I32(3)),
        ]);
        assert_eq!(h.0["big"], HintValue::Other);
        assert_eq!(h.0["image-data"], HintValue::Other);
        assert_eq!(h.0["x-image"], HintValue::Other);
        assert_eq!(h.0["huge"], HintValue::Other);
        assert_eq!(h.0["count"], HintValue::Other);
        assert_eq!(h.0["urgency"], HintValue::Byte(2));
        assert_eq!(parse(&h).urgency, Urgency::Critical);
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
    fn path_like_names_dropped() {
        for bad in ["/dev/zero", "../x", "..", "a\\b"] {
            let h = parse(&map(vec![("desktop-entry", s(bad))]));
            assert_eq!(h.desktop_entry, None, "{bad}");
            assert_eq!(themed_ref(bad), ImageRef::default(), "{bad}");
        }
        let h = parse(&map(vec![("image-path", s(".."))]));
        assert_eq!(h.image, ImageRef::default());
    }

    #[test]
    fn overlong_identifiers_dropped() {
        let long = "x".repeat(NAME_MAX + 1);
        let h = parse(&map(vec![
            ("desktop-entry", s(&long)),
            ("sound-name", s(&long)),
            ("image-path", s(&long)),
        ]));
        assert_eq!(h.desktop_entry, None);
        assert_eq!(h.sound, SoundReq::Default);
        assert_eq!(h.image, ImageRef::default());
        let h = parse(&map(vec![(
            "sound-file",
            s(&format!("/{}", "a".repeat(PATH_MAX))),
        )]));
        assert_eq!(h.sound, SoundReq::Default);
        let ok = "y".repeat(NAME_MAX);
        let h = parse(&map(vec![("desktop-entry", s(&ok))]));
        assert_eq!(h.desktop_entry, Some(ok));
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
        let h = parse(&map(vec![(
            "image-data",
            image(1, 1, 8, vec![9, 8, 7, 255]),
        )]));
        let ImageRef::Icon(Icon::Thumb(t)) = h.image else {
            panic!("expected thumb");
        };
        assert_eq!((t.width, t.height), (1, 1));
        assert_eq!(&t.bgra[..], &[7, 8, 9, 255]);
    }
}
