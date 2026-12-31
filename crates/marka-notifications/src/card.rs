use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Local};
use gpui::{
    AnyElement, App, Entity, FontStyle, FontWeight, HighlightStyle, Hsla, InteractiveText,
    IntoElement, RenderImage, SharedString, StyledText, UnderlineStyle, div, img, prelude::*, px,
    svg,
};
use image::{Frame, RgbaImage};
use marka_apps::icons;
use marka_notifd::model::{Icon, Markup, Notification, Thumb, Urgency, is_icon_name};
use marka_ui::scaled_img::scaled_img;
use marka_ui::theme::Theme;
use marka_ui::widgets::icon;

use crate::focus;
use crate::store::Store;

const ICON_SIZE: f32 = 24.;
const BELL: &str = "icons/bell.svg";
const BODY_LINES: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CardMode {
    Popup,
    Center,
}

#[derive(Clone)]
pub enum CardIcon {
    Image(Arc<RenderImage>),
    Path(PathBuf),
    Bell,
}

pub fn urgency_color(u: Urgency, t: &Theme) -> Hsla {
    match u {
        Urgency::Critical => t.palette.destructive,
        Urgency::Normal => t.palette.primary,
        Urgency::Low => t.palette.muted_foreground,
    }
}

pub fn format_time(unix: i64) -> SharedString {
    DateTime::from_timestamp(unix, 0)
        .map(|d| d.with_timezone(&Local).format("%H:%M").to_string())
        .unwrap_or_else(|| "--:--".into())
        .into()
}

pub type Highlights = Vec<(Range<usize>, HighlightStyle)>;
pub type Links = Vec<(Range<usize>, String)>;

pub fn styled_body(m: &Markup, t: &Theme) -> (SharedString, Highlights, Links) {
    let mut highlights = Vec::new();
    let mut links = Vec::new();
    for s in &m.spans {
        let link = s.href.is_some();
        highlights.push((
            s.range.clone(),
            HighlightStyle {
                font_weight: s.bold.then_some(FontWeight::BOLD),
                font_style: s.italic.then_some(FontStyle::Italic),
                color: link.then_some(t.palette.primary),
                underline: (s.underline || link).then(|| UnderlineStyle {
                    thickness: px(1.),
                    color: None,
                    wavy: false,
                }),
                ..Default::default()
            },
        ));
        if let Some(href) = &s.href {
            links.push((s.range.clone(), href.clone()));
        }
    }
    (m.text.clone().into(), highlights, links)
}

/// Hrefs come from untrusted markup: only web and mail schemes are opened.
fn is_openable_link(href: &str) -> bool {
    href.trim_start()
        .split_once(':')
        .is_some_and(|(scheme, _)| {
            ["http", "https", "mailto"]
                .iter()
                .any(|s| scheme.eq_ignore_ascii_case(s))
        })
}

fn thumb_image(t: &Thumb) -> Option<Arc<RenderImage>> {
    let buf = RgbaImage::from_raw(t.width, t.height, t.bgra.to_vec())?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buf)])))
}

/// Theme lookup for a client-supplied name; `icons::resolve` would also accept paths.
fn themed(name: &str) -> Option<CardIcon> {
    is_icon_name(name)
        .then(|| icons::resolve(name))
        .flatten()
        .map(CardIcon::Path)
}

/// Order: `image`, then `app_icon`, then the desktop entry's icon, then the bell.
fn resolve_icon(n: &Notification) -> CardIcon {
    let from = |i: &Icon| match i {
        Icon::None => None,
        Icon::Themed(name) => themed(name),
        Icon::Thumb(t) => thumb_image(t).map(CardIcon::Image),
    };
    from(&n.image)
        .or_else(|| from(&n.app_icon))
        .or_else(|| themed(n.desktop_entry.as_deref()?))
        .unwrap_or(CardIcon::Bell)
}

fn icon_element(i: CardIcon, color: Hsla) -> AnyElement {
    let bell = move || {
        svg()
            .path(BELL)
            .size(px(ICON_SIZE))
            .flex_none()
            .text_color(color)
            .into_any_element()
    };
    match i {
        CardIcon::Path(p) => scaled_img(p, px(ICON_SIZE))
            .size(px(ICON_SIZE))
            .flex_none()
            .with_fallback(bell)
            .into_any_element(),
        CardIcon::Image(i) => img(i).size(px(ICON_SIZE)).flex_none().into_any_element(),
        CardIcon::Bell => bell(),
    }
}

fn action_button(t: &Theme, index: usize, label: String) -> gpui::Stateful<gpui::Div> {
    div()
        .id(("action", index))
        .px(px(t.shape.padding))
        .py(px(t.shape.padding / 2.))
        .rounded(px(t.shape.inner_radius()))
        .border(px(t.shape.border_width))
        .border_color(t.palette.border)
        .text_xs()
        .text_color(t.palette.foreground)
        .cursor_pointer()
        .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
        .child(label)
}

pub fn card(
    n: &Notification,
    mode: CardMode,
    store: &Entity<Store>,
    t: &Theme,
    cx: &App,
) -> impl IntoElement {
    let id = n.id;
    let accent = urgency_color(n.urgency, t);
    let muted = t.palette.muted_foreground;
    let card_icon = store.read(cx).icon(id, || resolve_icon(n));
    let (text, highlights, links) = styled_body(&n.body, t);
    let (ranges, hrefs): (Vec<_>, Vec<_>) = links.into_iter().unzip();

    let close = div()
        .id("close")
        .flex()
        .items_center()
        .justify_center()
        .size(px(ICON_SIZE - 4.))
        .flex_none()
        .rounded(px(t.shape.inner_radius()))
        .cursor_pointer()
        .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
        .child(icon("icons/close.svg", muted).size(px(14.)))
        .on_click({
            let store = store.clone();
            move |_, _, cx| {
                cx.stop_propagation();
                store.update(cx, |s, cx| match mode {
                    CardMode::Popup => s.hide_popup(id, cx),
                    CardMode::Center => s.dismiss(id, cx),
                });
            }
        });

    let header = div()
        .flex()
        .items_center()
        .gap(px(t.shape.gap))
        .child(icon_element(card_icon, muted))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(accent)
                .truncate()
                .child(n.app_name.clone()),
        )
        .child(div().text_xs().text_color(muted).child(format_time(n.time)))
        .child(close);

    let body = (!text.is_empty()).then(|| {
        div()
            .text_xs()
            .text_color(muted)
            .line_clamp(BODY_LINES)
            .child(
                InteractiveText::new(
                    ("body", id),
                    StyledText::new(text).with_highlights(highlights),
                )
                .on_click(ranges, move |i, _, cx| {
                    cx.stop_propagation();
                    if is_openable_link(&hrefs[i]) {
                        cx.open_url(&hrefs[i]);
                    }
                }),
            )
    });

    let actions: Vec<_> = n
        .actions
        .iter()
        .filter(|(k, _)| k != "default")
        .enumerate()
        .map(|(i, (key, label))| {
            let (store, key) = (store.clone(), key.clone());
            action_button(t, i, label.clone()).on_click(move |_, _, cx| {
                cx.stop_propagation();
                store.update(cx, |s, cx| s.invoke(id, &key, cx));
            })
        })
        .collect();

    div()
        .id(("notification", id))
        .w_full()
        .flex()
        .flex_col()
        .gap(px(t.shape.gap))
        .p(px(t.shape.padding))
        .rounded(px(t.shape.radius))
        .border(px(t.shape.border_width))
        .border_color(t.palette.border)
        .bg(t.palette.surface)
        .cursor_pointer()
        .on_click({
            let store = store.clone();
            move |_, _, cx| focus::activate(id, &store, cx)
        })
        .when(mode == CardMode::Popup, |d| {
            let store = store.clone();
            d.on_hover(move |hovered, window, cx| {
                // A new layer surface hit-tests a stale pointer position; only a pointer inside counts.
                let hovered = *hovered && window.is_window_hovered();
                store.update(cx, |s, cx| s.hover(id, hovered, cx));
            })
        })
        .child(header)
        .child(div().h(px(1.)).w_full().bg(accent))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.palette.foreground)
                .truncate()
                .child(n.summary.clone()),
        )
        .children(body)
        .when(!actions.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(t.shape.gap))
                    .children(actions),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, TimeZone};
    use gpui::{Context, FontStyle, FontWeight, Render, TestAppContext, Window, px};
    use marka_notifd::markup::parse;
    use marka_notifd::model::{CloseReason, Notification, SoundReq};
    use marka_settings::Mode;
    use marka_ui::settings_store;
    use marka_ui::theme::ActiveTheme;
    use marka_ui::theme::{Theme, builtin};

    use crate::store::tests::{closed_log, feed, history_ids, notified, visible};

    fn theme() -> Theme {
        Theme::new(builtin(), Mode::Dark)
    }

    #[test]
    fn client_names_never_become_paths() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("x.png"), b"").unwrap();
        let traversal = format!("{}{}/x", "../".repeat(16), dir.path().display());
        let mut n = crate::store::tests::note(1, marka_notifd::model::Urgency::Normal);
        n.desktop_entry = Some("/dev/zero".into());
        assert!(matches!(resolve_icon(&n), CardIcon::Bell));
        n.desktop_entry = Some("../x".into());
        n.app_icon = Icon::Themed(traversal.clone());
        assert!(matches!(resolve_icon(&n), CardIcon::Bell));
        n.app_icon = Icon::None;
        n.image = Icon::Themed(traversal);
        assert!(matches!(resolve_icon(&n), CardIcon::Bell));
    }

    #[test]
    fn format_time_is_local_hh_mm() {
        let unix = Local
            .with_ymd_and_hms(2026, 11, 25, 14, 3, 9)
            .unwrap()
            .timestamp();
        assert_eq!(format_time(unix), "14:03");
        let unix = Local
            .with_ymd_and_hms(2026, 1, 2, 0, 5, 0)
            .unwrap()
            .timestamp();
        assert_eq!(format_time(unix), "00:05");
    }

    #[test]
    fn urgency_maps_palette() {
        let t = theme();
        assert_eq!(urgency_color(Urgency::Critical, &t), t.palette.destructive);
        assert_eq!(urgency_color(Urgency::Normal, &t), t.palette.primary);
        assert_eq!(urgency_color(Urgency::Low, &t), t.palette.muted_foreground);
    }

    #[test]
    fn nested_styles_become_highlights() {
        let m = parse("a <b>b <i>c</i></b> d");
        let (text, hl, links) = styled_body(&m, &theme());
        assert_eq!(text, "a b c d");
        assert!(links.is_empty());
        assert_eq!(hl.len(), 2);
        assert_eq!(hl[0].0, 2..4);
        assert_eq!(hl[0].1.font_weight, Some(FontWeight::BOLD));
        assert_eq!(hl[0].1.font_style, None);
        assert_eq!(hl[1].0, 4..5);
        assert_eq!(hl[1].1.font_weight, Some(FontWeight::BOLD));
        assert_eq!(hl[1].1.font_style, Some(FontStyle::Italic));
    }

    #[test]
    fn links_are_extracted_and_styled() {
        let t = theme();
        let m = parse("go <a href=\"https://x.y\">site</a> <u>now</u>");
        let (text, hl, links) = styled_body(&m, &t);
        assert_eq!(text, "go site now");
        assert_eq!(links, vec![(3..7, "https://x.y".to_string())]);
        assert_eq!(hl[0].0, 3..7);
        assert_eq!(hl[0].1.color, Some(t.palette.primary));
        assert!(hl[0].1.underline.is_some());
        assert_eq!(hl[1].0, 8..11);
        assert!(hl[1].1.underline.is_some());
        assert_eq!(hl[1].1.color, None);
    }

    fn note() -> Notification {
        Notification {
            id: 1,
            app_name: "App".into(),
            app_icon: Icon::Themed("no-such-icon-anywhere".into()),
            image: Icon::None,
            summary: "Summary".into(),
            body: parse("hi <b>there</b> <a href=\"https://x.y\">link</a>"),
            actions: vec![
                ("default".into(), "Open".into()),
                ("reply".into(), "Reply".into()),
            ],
            urgency: Urgency::Critical,
            time: 0,
            expire_timeout: -1,
            transient: false,
            resident: false,
            sound: SoundReq::Suppressed,
            desktop_entry: None,
            sender_unit: None,
        }
    }

    struct Probe {
        n: Notification,
        mode: CardMode,
        store: Entity<Store>,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(330.))
                .child(card(&self.n, self.mode, &self.store, cx.theme(), cx))
        }
    }

    fn mount(cx: &mut TestAppContext, n: Notification, mode: CardMode) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            settings_store::init(
                cx,
                dir.path().join("settings.toml"),
                dir.path().join("dock.json"),
            );
            marka_ui::theme::apply(cx, builtin(), Mode::Dark);
        });
        let store = cx.update(|cx| cx.new(|_| Store::for_test(dir.path().join("state"))));
        let (_, mut vcx) = cx.add_window_view(|_, _| Probe { n, mode, store });
        let vcx = &mut vcx;
        vcx.update(|window, cx| {
            window.draw(cx);
        });
    }

    #[gpui::test]
    fn renders_in_both_modes(cx: &mut TestAppContext) {
        mount(cx, note(), CardMode::Popup);
        mount(cx, note(), CardMode::Center);
    }

    /// Clicks card 1, whose offset from its top-left corner `at` picks, and returns its store.
    fn click(
        cx: &mut TestAppContext,
        n: Notification,
        mode: CardMode,
        at: impl Fn(&Theme) -> gpui::Point<gpui::Pixels>,
    ) -> Entity<Store> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        cx.update(|cx| {
            settings_store::init(cx, path.join("settings.toml"), path.join("dock.json"));
            marka_ui::theme::apply(cx, builtin(), Mode::Dark);
        });
        let store = cx.update(|cx| cx.new(|_| Store::for_test(path.join("state"))));
        feed(&store, cx, notified(n.clone()));
        let at = cx.update(|cx| at(cx.theme()));
        let probe = Probe {
            n,
            mode,
            store: store.clone(),
        };
        let (_, mut vcx) = cx.add_window_view(|_, _| probe);
        vcx.run_until_parked();
        vcx.simulate_click(at, Default::default());
        store
    }

    #[gpui::test]
    fn card_click_activates(cx: &mut TestAppContext) {
        let mut n = note();
        n.actions.clear();
        let store = click(cx, n, CardMode::Popup, |t| {
            let edge = t.shape.padding + t.shape.border_width;
            gpui::point(px(edge + 5.), px(edge + ICON_SIZE + 2. * t.shape.gap + 10.))
        });
        assert!(visible(&store, cx).is_empty());
        assert_eq!(history_ids(&store, cx), [1]);
    }

    #[gpui::test]
    fn close_click_does_not_activate(cx: &mut TestAppContext) {
        let store = click(cx, note(), CardMode::Center, |t| {
            let edge = t.shape.padding + t.shape.border_width;
            gpui::point(px(330. - edge - 10.), px(edge + ICON_SIZE / 2.))
        });
        assert_eq!(closed_log(&store, cx), [(1, CloseReason::Dismissed)]);
    }

    #[gpui::test]
    fn icon_falls_back_to_bell(cx: &mut TestAppContext) {
        assert!(matches!(resolve_icon(&note()), CardIcon::Bell));
        let mut n = note();
        n.image = Icon::Thumb(Thumb {
            width: 1,
            height: 1,
            bgra: vec![0, 0, 0, 255].into(),
        });
        assert!(matches!(resolve_icon(&n), CardIcon::Image(_)));
        let mut bad = note();
        bad.image = Icon::Thumb(Thumb {
            width: 4,
            height: 4,
            bgra: vec![0; 3].into(),
        });
        assert!(matches!(resolve_icon(&bad), CardIcon::Bell));
        let _ = cx;
    }

    #[test]
    fn only_web_and_mail_links_open() {
        for ok in [
            "http://x.y",
            "https://x.y/p?a=1",
            "mailto:a@b.c",
            "HTTPS://X.Y",
            "MailTo:a@b.c",
            "  https://x.y",
        ] {
            assert!(is_openable_link(ok), "{ok}");
        }
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "data:text/html,x",
            "ftp://x.y",
            "x-scheme://y",
            "httpx://x.y",
            "/relative/path",
            "example.com",
            "",
            ":",
        ] {
            assert!(!is_openable_link(bad), "{bad}");
        }
    }

    #[test]
    fn plain_body_has_no_highlights() {
        let (text, hl, links) = styled_body(&parse("plain"), &theme());
        assert_eq!(text, "plain");
        assert!(hl.is_empty() && links.is_empty());
    }
}
