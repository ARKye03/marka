use sha2::{Digest, Sha256};

pub const MAX_ENTRY_BYTES: usize = 10 * 1024 * 1024;
pub const OWN_MIME: &str = "application/x-marka-clip";
pub const SECRET_MIME: &str = "x-kde-passwordManagerHint";
pub const ALLOWLIST: [&str; 10] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "text/html",
    "text/uri-list",
    "x-special/gnome-copied-files",
    "image/png",
    "image/jpeg",
    "image/bmp",
    "image/webp",
];

const PREVIEW_CHARS: usize = 200;
const PLAIN_MIMES: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];
const FILE_MIMES: [&str; 2] = ["text/uri-list", "x-special/gnome-copied-files"];
const IMAGE_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/bmp", "image/webp"];
const BLOCK_TAGS: [&str; 17] = [
    "br",
    "p",
    "div",
    "li",
    "ul",
    "ol",
    "tr",
    "td",
    "th",
    "table",
    "blockquote",
    "pre",
    "hr",
    "h1",
    "h2",
    "h3",
    "section",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Rich,
    Image,
    Files,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Rich => "rich",
            Kind::Image => "image",
            Kind::Files => "files",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "text" => Some(Kind::Text),
            "rich" => Some(Kind::Rich),
            "image" => Some(Kind::Image),
            "files" => Some(Kind::Files),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub mime: String,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub id: i64,
    pub created_at: i64,
    pub pinned: bool,
    pub kind: Kind,
    pub preview: String,
    pub size: u64,
}

impl Snapshot {
    pub fn new(items: Vec<Item>) -> Option<Snapshot> {
        let items: Vec<Item> = items
            .into_iter()
            .filter(|i| ALLOWLIST.contains(&i.mime.as_str()))
            .collect();
        if items.is_empty() || items.iter().any(|i| i.data.is_empty()) {
            return None;
        }
        let total: usize = items.iter().map(|i| i.data.len()).sum();
        (total <= MAX_ENTRY_BYTES).then_some(Snapshot { items })
    }

    pub fn kind(&self) -> Kind {
        if self.find(&IMAGE_MIMES).is_some() {
            Kind::Image
        } else if self.find(&FILE_MIMES).is_some() {
            Kind::Files
        } else if self.find(&["text/html"]).is_some() {
            Kind::Rich
        } else {
            Kind::Text
        }
    }

    pub fn hash(&self) -> [u8; 32] {
        let mut items: Vec<&Item> = self.items.iter().collect();
        items.sort_by(|a, b| a.mime.cmp(&b.mime));
        let mut h = Sha256::new();
        for i in items {
            h.update((i.mime.len() as u64).to_le_bytes());
            h.update(i.mime.as_bytes());
            h.update((i.data.len() as u64).to_le_bytes());
            h.update(&i.data);
        }
        h.finalize().into()
    }

    pub fn size(&self) -> usize {
        self.items.iter().map(|i| i.data.len()).sum()
    }

    pub fn preview(&self) -> String {
        let line = match self.kind() {
            Kind::Image => {
                let img = self.find_item(&IMAGE_MIMES).expect("image kind has item");
                format!("Image · {} · {}", img.mime, human_size(img.data.len()))
            }
            Kind::Files => self.file_names().join(", "),
            Kind::Rich => self
                .html_text()
                .filter(|t| !t.trim().is_empty())
                .or_else(|| self.plain_text())
                .unwrap_or_default(),
            Kind::Text => self.plain_text().unwrap_or_default(),
        };
        collapse(&line, PREVIEW_CHARS)
    }

    pub fn search_text(&self) -> String {
        if self.kind() == Kind::Image {
            return String::new();
        }
        self.plain_text()
            .or_else(|| self.html_text())
            .unwrap_or_else(|| self.file_names().join(" "))
    }

    fn find_item(&self, mimes: &[&str]) -> Option<&Item> {
        mimes
            .iter()
            .find_map(|m| self.items.iter().find(|i| i.mime == *m))
    }

    fn find(&self, mimes: &[&str]) -> Option<&[u8]> {
        self.find_item(mimes).map(|i| i.data.as_slice())
    }

    fn plain_text(&self) -> Option<String> {
        self.find(&PLAIN_MIMES)
            .map(|d| String::from_utf8_lossy(d).into_owned())
    }

    fn html_text(&self) -> Option<String> {
        self.find(&["text/html"])
            .map(|d| strip_html(&String::from_utf8_lossy(d)))
    }

    fn file_names(&self) -> Vec<String> {
        let Some(data) = self.find(&FILE_MIMES) else {
            return Vec::new();
        };
        String::from_utf8_lossy(data)
            .lines()
            .filter_map(|l| file_name(l.trim()))
            .collect()
    }
}

fn human_size(n: usize) -> String {
    const KIB: f64 = 1024.0;
    let f = n as f64;
    if f < KIB {
        format!("{n} B")
    } else if f < KIB * KIB {
        format!("{:.1} KiB", f / KIB)
    } else {
        format!("{:.1} MiB", f / (KIB * KIB))
    }
}

/// Collapses whitespace runs to one space and stops at `max` chars (not bytes).
fn collapse(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut n = 0;
    for word in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
            n += 1;
        }
        for c in word.chars() {
            if n == max {
                return out;
            }
            out.push(c);
            n += 1;
        }
        if n >= max {
            break;
        }
    }
    out
}

/// Non-`file://` lines (comments, the gnome `copy`/`cut` header, other URIs) yield `None`.
fn file_name(line: &str) -> Option<String> {
    let rest = line.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let name = percent_decode(path.trim_end_matches('/').rsplit('/').next()?);
    (!name.is_empty()).then_some(name)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

fn strip_html(html: &str) -> String {
    // ASCII lowering keeps byte offsets aligned with `html`.
    let lower = html.to_ascii_lowercase();
    let mut out = String::new();
    let mut i = 0;
    while i < html.len() {
        let Some(off) = html[i..].find('<') else {
            decode_entities(&html[i..], &mut out);
            break;
        };
        decode_entities(&html[i..i + off], &mut out);
        i += off;
        if lower[i..].starts_with("<!--") {
            i = lower[i + 4..]
                .find("-->")
                .map_or(html.len(), |e| i + 4 + e + 3);
            continue;
        }
        let closing = lower[i + 1..].starts_with('/');
        let name: String = lower[i + 1..]
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if !closing && (name == "script" || name == "style") {
            let close = format!("</{name}");
            i = match lower[i..].find(&close) {
                Some(c) => html[i + c..]
                    .find('>')
                    .map_or(html.len(), |e| i + c + e + 1),
                None => html.len(),
            };
            continue;
        }
        if BLOCK_TAGS.contains(&name.as_str()) {
            out.push(' ');
        }
        i = html[i..].find('>').map_or(html.len(), |e| i + e + 1);
    }
    out
}

fn decode_entities(s: &str, out: &mut String) {
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let decoded = rest[1..]
            .find(';')
            .filter(|&e| e <= 8)
            .and_then(|e| entity(&rest[1..1 + e]).map(|c| (c, e + 2)));
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
}

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => {
            let num = name.strip_prefix('#')?;
            let code = match num.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => num.parse().ok()?,
            };
            char::from_u32(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(mime: &str, data: &[u8]) -> Item {
        Item {
            mime: mime.into(),
            data: data.to_vec(),
        }
    }

    fn snap(items: Vec<Item>) -> Snapshot {
        Snapshot { items }
    }

    #[test]
    fn new_filters_allowlist() {
        let s = Snapshot::new(vec![item("text/x-foo", b"x"), item("text/plain", b"hi")]).unwrap();
        assert_eq!(s.items, vec![item("text/plain", b"hi")]);
        assert!(Snapshot::new(vec![item("text/x-foo", b"x")]).is_none());
        assert!(Snapshot::new(vec![]).is_none());
    }

    #[test]
    fn new_rejects_oversize_and_empty_item() {
        assert!(Snapshot::new(vec![item("text/plain", b"")]).is_none());
        assert!(Snapshot::new(vec![item("text/plain", b"a"), item("text/html", b"")]).is_none());
        let big = vec![b'a'; MAX_ENTRY_BYTES];
        assert!(Snapshot::new(vec![item("text/plain", &big)]).is_some());
        assert!(Snapshot::new(vec![item("text/plain", &big), item("text/html", b"a")]).is_none());
    }

    #[test]
    fn hash_ignores_item_order() {
        let a = snap(vec![
            item("text/plain", b"a"),
            item("text/html", b"<b>a</b>"),
        ]);
        let b = snap(vec![
            item("text/html", b"<b>a</b>"),
            item("text/plain", b"a"),
        ]);
        assert_eq!(a.hash(), b.hash());
    }

    #[test]
    fn hash_differs_on_bytes() {
        let a = snap(vec![item("text/plain", b"a")]);
        let b = snap(vec![item("text/plain", b"b")]);
        let c = snap(vec![item("text/plain;charset=utf-8", b"a")]);
        assert_ne!(a.hash(), b.hash());
        assert_ne!(a.hash(), c.hash());
    }

    #[test]
    fn kind_precedence() {
        let k = |items| snap(items).kind();
        assert_eq!(
            k(vec![item("text/html", b"x"), item("image/png", b"x")]),
            Kind::Image
        );
        assert_eq!(
            k(vec![item("text/html", b"x"), item("text/plain", b"x")]),
            Kind::Rich
        );
        assert_eq!(k(vec![item("text/uri-list", b"file:///a")]), Kind::Files);
        assert_eq!(k(vec![item("text/plain", b"x")]), Kind::Text);
    }

    #[test]
    fn kind_round_trips() {
        for k in [Kind::Text, Kind::Rich, Kind::Image, Kind::Files] {
            assert_eq!(Kind::parse(k.as_str()), Some(k));
        }
        assert_eq!(Kind::parse("nope"), None);
    }

    #[test]
    fn preview_text_collapses_whitespace_and_caps_200() {
        let s = snap(vec![item("text/plain", b"  a \n\t b\r\n  c  ")]);
        assert_eq!(s.preview(), "a b c");
        let long = "é".repeat(500);
        let p = snap(vec![item("text/plain", long.as_bytes())]).preview();
        assert_eq!(p.chars().count(), 200);
        let words = "ab ".repeat(200);
        let p = snap(vec![item("text/plain", words.as_bytes())]).preview();
        assert_eq!(p.chars().count(), 200);
    }

    #[test]
    fn preview_html_strips_tags_and_decodes_entities() {
        let html = b"<p><b>a &amp; b</b></p><script>var x = '<b>';</script><style>p{}</style>\
            &lt;c&gt; &quot;d&quot; &#39;e&#39; &#x41;&nbsp;f<!-- hidden -->";
        let s = snap(vec![item("text/html", html)]);
        assert_eq!(s.preview(), "a & b <c> \"d\" 'e' A f");
        let s = snap(vec![item("text/html", b"<b>a &amp; b</b>")]);
        assert_eq!(s.preview(), "a & b");
    }

    #[test]
    fn html_edge_cases() {
        assert_eq!(strip_html("a<br>b"), "a b");
        assert_eq!(strip_html("x &bogus; y & z <unclosed"), "x &bogus; y & z ");
        assert_eq!(strip_html("<SCRIPT>no</SCRIPT>yes"), "yes");
        assert_eq!(strip_html("<script>never closed"), "");
    }

    #[test]
    fn preview_files() {
        let s = snap(vec![item("text/uri-list", b"file:///home/u/a%20b.txt\r\n")]);
        assert_eq!(s.preview(), "a b.txt");
        let list = b"# comment\nfile:///home/u/a.txt\nfile://host/home/u/dir/\nhttps://x.y/z\n";
        let s = snap(vec![item("text/uri-list", list)]);
        assert_eq!(s.preview(), "a.txt, dir");
        let g = b"copy\nfile:///home/u/%C3%A9.txt";
        let s = snap(vec![item("x-special/gnome-copied-files", g)]);
        assert_eq!(s.preview(), "é.txt");
        assert_eq!(s.search_text(), "é.txt");
    }

    #[test]
    fn human_size_iec() {
        for (n, want) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (1536, "1.5 KiB"),
            (1_048_576, "1.0 MiB"),
        ] {
            assert_eq!(human_size(n), want);
        }
    }

    #[test]
    fn preview_image_describes_type_and_size() {
        let s = snap(vec![item("image/png", &vec![0; 1_258_291])]);
        assert_eq!(s.preview(), "Image · image/png · 1.2 MiB");
        let s = snap(vec![item("image/png", &[0; 10])]);
        assert_eq!(s.preview(), "Image · image/png · 10 B");
        let s = snap(vec![item("image/webp", &[0; 2048])]);
        assert_eq!(s.preview(), "Image · image/webp · 2.0 KiB");
    }

    #[test]
    fn search_text_empty_for_image() {
        let s = snap(vec![item("image/png", b"x"), item("text/plain", b"hi")]);
        assert_eq!(s.search_text(), "");
    }

    #[test]
    fn search_text_prefers_plain_then_html() {
        let s = snap(vec![
            item("text/html", b"<b>h</b>"),
            item("text/plain", b"p"),
        ]);
        assert_eq!(s.search_text(), "p");
        let s = snap(vec![item("text/html", b"<b>h</b>")]);
        assert_eq!(s.search_text(), "h");
    }

    #[test]
    fn size_sums_items() {
        let s = snap(vec![item("text/plain", b"abc"), item("text/html", b"de")]);
        assert_eq!(s.size(), 5);
    }
}
