use std::ops::Range;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Markup {
    pub text: String,
    pub spans: Vec<Span>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Span {
    pub range: Range<usize>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub href: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Bold,
    Italic,
    Underline,
    Anchor,
}

#[derive(Clone, Default, PartialEq)]
struct Style {
    bold: bool,
    italic: bool,
    underline: bool,
    href: Option<String>,
}

#[derive(Default)]
struct Builder {
    text: String,
    spans: Vec<Span>,
    stack: Vec<(Kind, Option<String>)>,
    cur: Style,
    start: usize,
}

impl Builder {
    fn style(&self) -> Style {
        let has = |k| self.stack.iter().any(|(kind, _)| *kind == k);
        Style {
            bold: has(Kind::Bold),
            italic: has(Kind::Italic),
            underline: has(Kind::Underline),
            href: self.stack.iter().rev().find_map(|(_, h)| h.clone()),
        }
    }

    fn restyle(&mut self) {
        let new = self.style();
        if new != self.cur {
            self.flush();
            self.cur = new;
            self.start = self.text.len();
        }
    }

    fn flush(&mut self) {
        let range = self.start..self.text.len();
        if range.is_empty() || self.cur == Style::default() {
            return;
        }
        let Style {
            bold,
            italic,
            underline,
            href,
        } = self.cur.clone();
        if let Some(last) = self.spans.last_mut()
            && last.range.end == range.start
            && (last.bold, last.italic, last.underline, &last.href)
                == (bold, italic, underline, &href)
        {
            last.range.end = range.end;
            return;
        }
        self.spans.push(Span {
            range,
            bold,
            italic,
            underline,
            href,
        });
    }

    fn open(&mut self, kind: Kind, href: Option<String>) {
        self.stack.push((kind, href));
        self.restyle();
    }

    fn close(&mut self, kind: Kind) {
        if let Some(i) = self.stack.iter().rposition(|(k, _)| *k == kind) {
            self.stack.remove(i);
            self.restyle();
        }
    }
}

pub fn parse(body: &str) -> Markup {
    let mut b = Builder::default();
    let mut rest = body;
    while let Some(i) = rest.find(['<', '&']) {
        b.text.push_str(&rest[..i]);
        rest = &rest[i..];
        let used = if rest.starts_with('<') {
            tag(rest, &mut b)
        } else {
            entity(rest).map(|(c, n)| {
                b.text.push(c);
                n
            })
        };
        // A lone `<` or `&` is plain text; both are one byte.
        let used = used.unwrap_or_else(|| {
            b.text.push_str(&rest[..1]);
            1
        });
        rest = &rest[used..];
    }
    b.text.push_str(rest);
    b.flush();
    Markup {
        text: b.text,
        spans: b.spans,
    }
}

/// Handles a tag at the start of `rest`; returns bytes consumed, or `None` if it isn't one.
fn tag(rest: &str, b: &mut Builder) -> Option<usize> {
    let end = tag_end(rest)?;
    let inner = &rest[1..end];
    let (closing, inner) = match inner.strip_prefix('/') {
        Some(r) => (true, r),
        None => (false, inner),
    };
    if !inner.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let name_len = inner
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(inner.len());
    let attrs = &inner[name_len..];
    if !attrs.is_empty() && !attrs.starts_with(|c: char| c.is_whitespace() || c == '/') {
        return None;
    }
    let name = inner[..name_len].to_ascii_lowercase();
    let self_closing = attrs.trim_end().ends_with('/');

    let kind = match name.as_str() {
        "b" => Some(Kind::Bold),
        "i" => Some(Kind::Italic),
        "u" => Some(Kind::Underline),
        "a" => Some(Kind::Anchor),
        _ => None,
    };
    match (kind, closing) {
        (Some(k), true) => b.close(k),
        (Some(_), false) if self_closing => {}
        (Some(Kind::Anchor), false) => {
            b.open(Kind::Anchor, attr(attrs, "href").filter(|h| !h.is_empty()))
        }
        (Some(k), false) => b.open(k, None),
        (None, false) if name == "br" => b.text.push('\n'),
        (None, false) if name == "img" => {
            if let Some(alt) = attr(attrs, "alt") {
                b.text.push_str(&alt);
            }
        }
        _ => {}
    }
    Some(end + 1)
}

/// Index of the closing `>`, skipping quoted attribute values (a quote opens only after `=`).
fn tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    let mut prev = ' ';
    for (i, c) in rest.char_indices().skip(1) {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '>' => return Some(i),
            None if (c == '"' || c == '\'') && prev == '=' => quote = Some(c),
            None => {}
        }
        if !c.is_whitespace() {
            prev = c;
        }
    }
    None
}

fn attr(attrs: &str, key: &str) -> Option<String> {
    let mut rest = attrs;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let name_end = rest
            .find(|c: char| c.is_whitespace() || c == '=' || c == '/')
            .unwrap_or(rest.len());
        let name = &rest[..name_end];
        rest = rest[name_end..].trim_start();
        let mut value = "";
        if let Some(r) = rest.strip_prefix('=') {
            let r = r.trim_start();
            let (v, after) = match r.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    let r = &r[1..];
                    r.find(q).map_or((r, ""), |j| (&r[..j], &r[j + 1..]))
                }
                _ => r.split_at(r.find(char::is_whitespace).unwrap_or(r.len())),
            };
            value = v;
            rest = after;
        }
        if name.eq_ignore_ascii_case(key) {
            return Some(decode(value));
        }
    }
}

fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match entity(rest) {
            Some((c, n)) => {
                out.push(c);
                rest = &rest[n..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Decodes the entity at the start of `rest` (which begins with `&`); returns char and bytes consumed.
fn entity(rest: &str) -> Option<(char, usize)> {
    let semi = rest.bytes().take(12).position(|b| b == b';')?;
    let c = match &rest[1..semi] {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        num => {
            let num = num.strip_prefix('#')?;
            let code = match num.strip_prefix(['x', 'X']) {
                Some(h) if h.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    u32::from_str_radix(h, 16).ok()?
                }
                Some(_) => return None,
                None if num.bytes().all(|b| b.is_ascii_digit()) => num.parse().ok()?,
                None => return None,
            };
            char::from_u32(code)?
        }
    };
    Some((c, semi + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(range: Range<usize>, bold: bool, italic: bool) -> Span {
        Span {
            range,
            bold,
            italic,
            underline: false,
            href: None,
        }
    }

    fn assert_valid(m: &Markup) {
        let mut prev_end = 0;
        for s in &m.spans {
            assert!(s.range.start < s.range.end, "empty span {s:?}");
            assert!(s.range.start >= prev_end, "overlap/unsorted {s:?}");
            assert!(m.text.is_char_boundary(s.range.start), "start {s:?}");
            assert!(m.text.is_char_boundary(s.range.end), "end {s:?}");
            assert!(s.range.end <= m.text.len());
            prev_end = s.range.end;
        }
    }

    #[test]
    fn plain_passthrough() {
        let m = parse("hello");
        assert_eq!(m.text, "hello");
        assert!(m.spans.is_empty());
    }

    #[test]
    fn nested_styles() {
        let m = parse("a <b>b <i>c</i></b> d");
        assert_eq!(m.text, "a b c d");
        assert_eq!(
            m.spans,
            vec![span(2..4, true, false), span(4..5, true, true)]
        );
    }

    #[test]
    fn link() {
        let m = parse("<a href=\"https://x.y\">site</a>");
        assert_eq!(m.text, "site");
        assert_eq!(m.spans.len(), 1);
        assert_eq!(m.spans[0].range, 0..4);
        assert_eq!(m.spans[0].href.as_deref(), Some("https://x.y"));
    }

    #[test]
    fn underline_and_single_quoted_href() {
        let m = parse("<u>x</u><a href='/p?a=1&amp;b=2'>y</a>");
        assert_eq!(m.text, "xy");
        assert!(m.spans[0].underline);
        assert_eq!(m.spans[1].href.as_deref(), Some("/p?a=1&b=2"));
    }

    #[test]
    fn entities() {
        assert_eq!(parse("&lt;3 &amp; &#65;&#x42;").text, "<3 & AB");
        assert_eq!(parse("&quot;&apos;&gt;").text, "\"'>");
    }

    #[test]
    fn decoded_entities_are_not_reparsed() {
        let m = parse("&lt;b&gt;x");
        assert_eq!(m.text, "<b>x");
        assert!(m.spans.is_empty());
    }

    #[test]
    fn img_alt() {
        assert_eq!(parse("<img src=\"x\" alt=\"pic\"/>").text, "pic");
        assert_eq!(parse("a<img src=\"x\">b").text, "ab");
    }

    #[test]
    fn br_becomes_newline() {
        assert_eq!(parse("a<br>b<br/>c<br />d").text, "a\nb\nc\nd");
    }

    #[test]
    fn malformed_falls_back() {
        let m = parse("<b>unclosed");
        assert_eq!(m.text, "unclosed");
        assert_eq!(m.spans, vec![span(0..8, true, false)]);
        assert_eq!(parse("a < b & c").text, "a < b & c");
        assert_eq!(parse("<script>x</script>").text, "x");
        assert_eq!(parse("&bogus;").text, "&bogus;");
    }

    #[test]
    fn odd_input_keeps_characters() {
        assert_eq!(parse("<b").text, "<b");
        assert_eq!(parse("a &amp").text, "a &amp");
        assert_eq!(parse("&#99999999;").text, "&#99999999;");
        assert_eq!(parse("&#xZZ;").text, "&#xZZ;");
        assert_eq!(parse("&#;").text, "&#;");
        assert_eq!(parse("<<b>>").text, "<>");
        assert_eq!(parse("<a href=>x").text, "x");
        assert_eq!(parse("<a>").text, "");
        assert_eq!(parse("</b>x</i>").text, "x");
    }

    #[test]
    fn misnested_and_adjacent_tags() {
        let m = parse("<b>a<i>b</b>c</i>d");
        assert_eq!(m.text, "abcd");
        assert_eq!(
            m.spans,
            vec![
                span(0..1, true, false),
                span(1..2, true, true),
                span(2..3, false, true)
            ]
        );
        let m = parse("<b>a</b><b>b</b>");
        assert_eq!(m.spans, vec![span(0..2, true, false)]);
    }

    #[test]
    fn spans_on_char_boundaries() {
        let m = parse("<b>é</b>ü<i>日本<u>語</u></i>🙂");
        assert_eq!(m.text, "éü日本語🙂");
        assert_valid(&m);
        assert_eq!(m.spans[0].range, 0..2);
    }

    #[test]
    fn never_panics() {
        let inputs = [
            "<<b>>",
            "<a href=>x",
            "<a>",
            "<b",
            "&#99999999;",
            "&#xZZ;",
            "<",
            "&",
            ">",
            "<>",
            "</>",
            "<a href=\"x",
            "<a href=\"x>y",
            "<b><b><b>é",
            "é<é>é",
            "&é;",
            "&#xD800;",
            "<br",
            "</",
            "<img alt=",
            "<img alt=\"é",
            "<b>\u{0}</b>",
            "<a href=\"é\">é</a",
            "<  b>",
        ];
        for s in inputs {
            assert_valid(&parse(s));
        }
        let deep = "<b>".repeat(5000) + "x" + &"</b>".repeat(5000);
        assert_eq!(parse(&deep).text, "x");
    }
}
