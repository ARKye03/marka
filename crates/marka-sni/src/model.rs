use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;

use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ItemId {
    pub bus: String,
    pub path: String,
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.bus, self.path)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Passive,
    Active,
    NeedsAttention,
}

impl Status {
    fn parse(s: &str) -> Status {
        match s {
            "Passive" => Status::Passive,
            "NeedsAttention" => Status::NeedsAttention,
            _ => Status::Active,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pixmap {
    pub w: i32,
    pub h: i32,
    pub argb: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Icon {
    Name(String),
    Pixmaps(Vec<Pixmap>),
    Both(String, Vec<Pixmap>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: ItemId,
    /// The `Id` property as the app sent it.
    pub app_id: String,
    /// The systemd unit of the app's process.
    pub unit: Option<String>,
    pub title: String,
    pub status: Status,
    pub icon: Icon,
    pub attention: Option<Icon>,
    pub overlay: Option<Icon>,
    pub tooltip: Option<(String, String)>,
    pub is_menu: bool,
    pub menu: Option<OwnedObjectPath>,
    pub theme_path: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TrayEvent {
    Added(ItemId, Item),
    Changed(ItemId, Item),
    Removed(ItemId),
    Unavailable,
}

type RawPixmap = (i32, i32, Vec<u8>);

fn get<'a, T>(props: &'a HashMap<String, OwnedValue>, key: &str) -> Option<T>
where
    T: TryFrom<&'a Value<'a>>,
{
    T::try_from(&**props.get(key)?).ok()
}

fn decode<T: TryFrom<OwnedValue>>(props: &HashMap<String, OwnedValue>, key: &str) -> Option<T> {
    T::try_from(props.get(key)?.try_clone().ok()?).ok()
}

fn string(props: &HashMap<String, OwnedValue>, key: &str) -> String {
    get::<&str>(props, key).unwrap_or_default().to_owned()
}

fn pixmaps(raw: Vec<RawPixmap>) -> Vec<Pixmap> {
    raw.into_iter()
        .filter(|(w, h, d)| *w > 0 && *h > 0 && (*w as usize) * (*h as usize) * 4 == d.len())
        .map(|(w, h, argb)| Pixmap { w, h, argb })
        .collect()
}

fn icon(name: String, pix: Vec<Pixmap>) -> Option<Icon> {
    match (name.is_empty(), pix.is_empty()) {
        (true, true) => None,
        (false, true) => Some(Icon::Name(name)),
        (true, false) => Some(Icon::Pixmaps(pix)),
        (false, false) => Some(Icon::Both(name, pix)),
    }
}

fn icon_prop(props: &HashMap<String, OwnedValue>, name: &str, pixmap: &str) -> Option<Icon> {
    let pix = decode::<Vec<RawPixmap>>(props, pixmap)
        .map(pixmaps)
        .unwrap_or_default();
    icon(string(props, name), pix)
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

impl Item {
    pub fn from_props(id: ItemId, props: &HashMap<String, OwnedValue>) -> Item {
        let title = match string(props, "Title") {
            t if t.is_empty() => string(props, "Id"),
            t => t,
        };
        let tooltip = decode::<(String, Vec<RawPixmap>, String, String)>(props, "ToolTip")
            .map(|(_, _, t, d)| (t, d))
            .filter(|(t, d)| !t.is_empty() || !d.is_empty());
        let menu = get::<&zbus::zvariant::ObjectPath>(props, "Menu")
            .filter(|p| !matches!(p.as_str(), "/" | "/NO_DBUSMENU"))
            .map(|p| OwnedObjectPath::from(p.to_owned()));
        let theme = string(props, "IconThemePath");
        Item {
            id,
            app_id: string(props, "Id"),
            unit: None,
            title,
            status: Status::parse(&string(props, "Status")),
            icon: icon_prop(props, "IconName", "IconPixmap")
                .unwrap_or_else(|| Icon::Name(String::new())),
            attention: icon_prop(props, "AttentionIconName", "AttentionIconPixmap"),
            overlay: icon_prop(props, "OverlayIconName", "OverlayIconPixmap"),
            tooltip,
            is_menu: get::<bool>(props, "ItemIsMenu").unwrap_or(false),
            menu,
            theme_path: (!theme.is_empty()).then(|| PathBuf::from(theme)),
        }
    }

    pub fn tooltip_text(&self) -> String {
        match &self.tooltip {
            Some((t, d)) if d.is_empty() => strip_tags(t),
            Some((t, d)) => strip_tags(&format!("{t}\n{d}")),
            None => self.title.clone(),
        }
    }
}

pub fn best(p: &[Pixmap], target_px: i32) -> Option<&Pixmap> {
    p.iter()
        .filter(|x| x.w >= target_px)
        .min_by_key(|x| x.w)
        .or_else(|| p.iter().max_by_key(|x| x.w))
}

pub fn argb_to_bgra(p: &Pixmap) -> Vec<u8> {
    p.argb
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|c| [c[3], c[2], c[1], c[0]])
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Vertical,
    Horizontal,
}

impl Orientation {
    pub fn as_str(self) -> &'static str {
        match self {
            Orientation::Vertical => "vertical",
            Orientation::Horizontal => "horizontal",
        }
    }
}

#[derive(Default)]
pub struct ScrollAccum {
    x: f32,
    y: f32,
}

fn drain(acc: &mut f32, delta: f32, axis: Orientation, out: &mut Vec<(i32, Orientation)>) {
    if !delta.is_finite() {
        return;
    }
    // Bounds the loop below: subtracting 120 from a huge f32 changes nothing.
    *acc += delta.clamp(-1200., 1200.);
    while acc.abs() >= 120. {
        let step = 120. * acc.signum();
        *acc -= step;
        out.push((step as i32, axis));
    }
}

impl ScrollAccum {
    pub fn push(&mut self, dx: f32, dy: f32) -> Vec<(i32, Orientation)> {
        let mut out = Vec::new();
        drain(&mut self.y, dy, Orientation::Vertical, &mut out);
        drain(&mut self.x, dx, Orientation::Horizontal, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Props = HashMap<String, OwnedValue>;

    fn props(pairs: Vec<(&str, Value<'_>)>) -> Props {
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.try_into().unwrap()))
            .collect()
    }

    fn id() -> ItemId {
        ItemId {
            bus: ":1.1".into(),
            path: "/StatusNotifierItem".into(),
        }
    }

    fn item(pairs: Vec<(&str, Value<'_>)>) -> Item {
        Item::from_props(id(), &props(pairs))
    }

    fn px(w: i32) -> Pixmap {
        Pixmap {
            w,
            h: w,
            argb: vec![0; (w * w * 4) as usize],
        }
    }

    fn pix_prop(sizes: &[(i32, i32, usize)]) -> Value<'static> {
        Value::from(
            sizes
                .iter()
                .map(|&(w, h, n)| (w, h, vec![0u8; n]))
                .collect::<Vec<RawPixmap>>(),
        )
    }

    #[test]
    fn props_basic() {
        let i = item(vec![
            ("Id", "nm".into()),
            ("Title", "".into()),
            ("Status", "NeedsAttention".into()),
            ("IconName", "nm-signal-75".into()),
            ("ItemIsMenu", true.into()),
        ]);
        assert_eq!(i.title, "nm");
        assert_eq!(i.app_id, "nm");
        assert_eq!(i.status, Status::NeedsAttention);
        assert_eq!(i.icon, Icon::Name("nm-signal-75".into()));
        assert!(i.is_menu);
        assert_eq!(i.id.to_string(), ":1.1/StatusNotifierItem");
    }

    #[test]
    fn pixmap_fallback_and_malformed() {
        let i = item(vec![("IconPixmap", pix_prop(&[(2, 2, 16), (2, 2, 15)]))]);
        let Icon::Pixmaps(p) = i.icon else {
            panic!("{:?}", i.icon)
        };
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn name_and_pixmap_kept() {
        let i = item(vec![
            ("IconName", "app".into()),
            ("IconPixmap", pix_prop(&[(2, 2, 16)])),
            ("AttentionIconName", "alert".into()),
            ("OverlayIconPixmap", pix_prop(&[(1, 1, 4)])),
        ]);
        assert!(matches!(&i.icon, Icon::Both(n, p) if n == "app" && p.len() == 1));
        assert_eq!(i.attention, Some(Icon::Name("alert".into())));
        assert!(matches!(i.overlay, Some(Icon::Pixmaps(_))));
    }

    #[test]
    fn no_menu_paths() {
        let menu = |p: &str| {
            item(vec![(
                "Menu",
                Value::ObjectPath(zbus::zvariant::ObjectPath::try_from(p.to_owned()).unwrap()),
            )])
            .menu
        };
        assert_eq!(menu("/"), None);
        assert_eq!(menu("/NO_DBUSMENU"), None);
        assert!(menu("/MenuBar").is_some());
    }

    #[test]
    fn tooltip_markup_stripped() {
        let i = item(vec![(
            "ToolTip",
            Value::from((
                "".to_owned(),
                Vec::<RawPixmap>::new(),
                "Telegram".to_owned(),
                "<b>3</b> unread &amp; more".to_owned(),
            )),
        )]);
        assert_eq!(i.tooltip_text(), "Telegram\n3 unread & more");
        assert_eq!(
            item(vec![("Title", "KeePassXC".into())]).tooltip_text(),
            "KeePassXC"
        );
    }

    #[test]
    fn best_pick() {
        let v = [px(16), px(22), px(48)];
        assert_eq!(best(&v, 22).unwrap().w, 22);
        assert_eq!(best(&v, 20).unwrap().w, 22);
        assert_eq!(best(&v, 64).unwrap().w, 48);
        assert_eq!(best(&[], 22), None);
    }

    #[test]
    fn argb_order() {
        let p = Pixmap {
            w: 1,
            h: 1,
            argb: vec![1, 2, 3, 4],
        };
        assert_eq!(argb_to_bgra(&p), [4, 3, 2, 1]);
    }

    #[test]
    fn scroll_accumulates() {
        use Orientation::*;
        let mut s = ScrollAccum::default();
        assert_eq!(s.push(0., 60.), []);
        assert_eq!(s.push(0., 60.), [(120, Vertical)]);
        assert_eq!(s.push(0., -250.), [(-120, Vertical), (-120, Vertical)]);
        assert_eq!(s.y, -10.);
        assert_eq!(s.push(240., 0.), [(120, Horizontal), (120, Horizontal)]);
        assert_eq!(Vertical.as_str(), "vertical");
    }

    #[test]
    fn scroll_ignores_non_finite_and_bounds_huge_deltas() {
        let mut s = ScrollAccum::default();
        assert_eq!(s.push(f32::NAN, f32::INFINITY), []);
        assert_eq!(s.push(f32::NEG_INFINITY, 0.), []);
        assert_eq!(s.push(0., f32::MAX).len(), 10);
        assert_eq!(s.push(f32::MIN, 0.).len(), 10);
    }
}
