use url::Url;

const MEETING_HOSTS: [&str; 5] = [
    "meet.google.com",
    "zoom.us",
    "teams.microsoft.com",
    "teams.live.com",
    "webex.com",
];

const SCHEME: &str = "https://";

/// The link that joins a meeting. `candidates` come from the provider's own fields, so any
/// `https` link counts; `texts` are free text, where only known meeting hosts do.
pub fn meeting_link(candidates: &[&str], texts: &[&str]) -> Option<String> {
    candidates
        .iter()
        .find_map(|c| https(c))
        .or_else(|| {
            texts
                .iter()
                .flat_map(|t| links(t))
                .filter_map(|l| https(&l))
                .find(is_meeting)
        })
        .map(String::from)
}

fn https(link: &str) -> Option<Url> {
    Url::parse(link).ok().filter(|u| u.scheme() == "https")
}

fn is_meeting(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        MEETING_HOSTS.iter().any(|known| {
            host.strip_suffix(known)
                .is_some_and(|sub| sub.is_empty() || sub.ends_with('.'))
        })
    })
}

/// The `https` links in plain text or HTML. A link inside another one isn't listed.
fn links(text: &str) -> impl Iterator<Item = String> {
    let lower = text.to_ascii_lowercase();
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at + lower[at..].find(SCHEME)?;
        let rest = &text[start..];
        let len = rest.find(ends_link).unwrap_or(rest.len());
        at = start + len.max(SCHEME.len());
        Some(clean(&rest[..len]))
    })
}

fn ends_link(c: char) -> bool {
    !c.is_ascii_graphic() || "<>\"'`()[]{}|^".contains(c)
}

fn clean(link: &str) -> String {
    let end = ["&lt;", "&gt;", "&quot;", "&#39;", "&nbsp;"]
        .iter()
        .filter_map(|entity| link.find(entity))
        .min()
        .unwrap_or(link.len());
    link[..end]
        .trim_end_matches(['.', ',', ';', ':', '!', '?', '*'])
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_text(text: &str) -> Option<String> {
        meeting_link(&[], &[text])
    }

    #[track_caller]
    fn finds(text: &str, link: &str) {
        assert_eq!(in_text(text).as_deref(), Some(link), "{text}");
    }

    #[test]
    fn candidates_win_over_texts_in_order() {
        let texts = ["https://zoom.us/j/1", "https://zoom.us/j/2"];
        assert_eq!(
            meeting_link(&["https://meet.example.org/a", "https://b.org/"], &texts).as_deref(),
            Some("https://meet.example.org/a")
        );
        assert_eq!(
            meeting_link(&[], &texts).as_deref(),
            Some("https://zoom.us/j/1")
        );
    }

    #[test]
    fn unsafe_candidates_are_skipped() {
        let bad = [
            "",
            "http://meet.google.com/a",
            "javascript:alert(1)",
            "file:///etc/passwd",
        ];
        assert_eq!(meeting_link(&bad, &[]), None);
        assert_eq!(
            meeting_link(&bad, &["https://zoom.us/j/1"]).as_deref(),
            Some("https://zoom.us/j/1")
        );
    }

    #[test]
    fn known_hosts_and_their_subdomains_count() {
        for link in [
            "https://meet.google.com/abc-defg-hij",
            "https://us02web.zoom.us/j/123?pwd=x_y-Z.1",
            "https://teams.microsoft.com/l/meetup-join/19%3ameeting%40thread.v2/0?context=%7b%7d",
            "https://teams.live.com/meet/9",
            "https://acme.webex.com/meet/ana",
        ] {
            finds(&format!("Join at {link} today"), link);
        }
    }

    #[test]
    fn other_links_in_texts_do_not_count() {
        for text in [
            "",
            "no link",
            "http://zoom.us/j/1",
            "https://zoom.us.evil.com/j/1",
            "https://notzoom.us/j/1",
            "https://zoom.us@evil.com/j/1",
            "https://evil.com\\@zoom.us/j/1",
            "https://evil.com/?u=https://zoom.us/j/1",
            "https://google.com/",
            "javascript:alert(1)",
            "https://",
        ] {
            assert_eq!(in_text(text), None, "{text}");
        }
    }

    #[test]
    fn a_foreign_link_does_not_hide_a_later_one() {
        finds(
            "Agenda https://docs.google.com/d/1, call https://zoom.us/j/1",
            "https://zoom.us/j/1",
        );
    }

    #[test]
    fn links_are_cut_at_markup_and_punctuation() {
        let link = "https://zoom.us/j/1?pwd=a";
        for text in [
            format!("<{link}>"),
            format!("Join {link}."),
            format!("({link}), or call"),
            format!("[{link}]({link})"),
            format!("<a href=\"{link}\">{link}</a>"),
            format!("<a href='{link}'>here</a>"),
            format!("{link}<br>Passcode 1"),
            format!("&lt;{link}&gt;"),
            format!("{link}&nbsp;now"),
            format!("{link}\nnext"),
            format!("会議{link}。"),
        ] {
            finds(&text, link);
        }
    }

    #[test]
    fn html_ampersands_are_decoded() {
        finds(
            r#"<a href="https://zoom.us/j/1?a=1&amp;b=2">x</a>"#,
            "https://zoom.us/j/1?a=1&b=2",
        );
    }

    #[test]
    fn the_scheme_may_be_in_capitals() {
        finds("HTTPS://Zoom.us/j/1", "https://zoom.us/j/1");
    }
}
