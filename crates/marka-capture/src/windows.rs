use marka_compositor::{Output, Window};

use crate::geom::Rect;

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub client: Window,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToplevelMeta {
    pub identifier: String,
    pub app_id: String,
    pub title: String,
}

/// Topmost first: floating before tiled, then most recently focused.
pub fn candidates(clients: &[Window], mon: &Output) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = clients
        .iter()
        .filter(|c| !c.hidden && c.workspace == mon.active_workspace)
        .map(|c| Candidate {
            client: c.clone(),
            rect: Rect {
                x: (c.at.0 - mon.x) as f32,
                y: (c.at.1 - mon.y) as f32,
                w: c.size.0 as f32,
                h: c.size.1 as f32,
            },
        })
        .collect();
    out.sort_by_key(|c| (!c.client.floating, c.client.focus_history));
    out
}

pub fn hit(c: &[Candidate], p: (f32, f32)) -> Option<usize> {
    c.iter().position(|c| c.rect.contains(p))
}

pub fn match_toplevel(c: &Window, metas: &[ToplevelMeta]) -> Option<usize> {
    if let Some(id) = &c.identifier
        && let Some(i) = metas.iter().position(|m| &m.identifier == id)
    {
        return Some(i);
    }
    let mut same = metas
        .iter()
        .enumerate()
        .filter(|(_, m)| m.app_id == c.class && m.title == c.title);
    match (same.next(), same.next()) {
        (Some((i, _)), None) => Some(i),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(id: &str, at: (i32, i32), floating: bool, fh: i32) -> Window {
        Window {
            id: id.into(),
            order: 0x10,
            class: "app".into(),
            initial_class: "app".into(),
            title: "t".into(),
            workspace: 1,
            at,
            size: (100, 100),
            floating,
            fullscreen: false,
            hidden: false,
            focus_history: fh,
            identifier: Some("10".into()),
        }
    }

    fn mon(x: i32, y: i32) -> Output {
        Output {
            name: "DP-1".into(),
            x,
            y,
            width: 1920,
            height: 1080,
            scale: 1.0,
            focused: true,
            active_workspace: 1,
        }
    }

    #[test]
    fn candidates_filter_and_offset() {
        let mut hidden = client("h", (0, 0), false, 1);
        hidden.hidden = true;
        let mut other = client("o", (0, 0), false, 2);
        other.workspace = 2;
        let shown = client("s", (2000, 50), false, 0);
        let c = candidates(&[hidden, other, shown], &mon(1920, 0));
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].client.id, "s");
        assert_eq!((c[0].rect.x, c[0].rect.y), (80.0, 50.0));
    }

    #[test]
    fn stacking_order() {
        let c = candidates(
            &[
                client("tiled", (0, 0), false, 0),
                client("float3", (10, 10), true, 3),
                client("float1", (20, 20), true, 1),
            ],
            &mon(0, 0),
        );
        let i = hit(&c, (50.0, 50.0)).unwrap();
        assert_eq!(c[i].client.id, "float1");
        assert_eq!(hit(&c, (500.0, 500.0)), None);
    }

    fn meta(id: &str, app: &str, title: &str) -> ToplevelMeta {
        ToplevelMeta {
            identifier: id.into(),
            app_id: app.into(),
            title: title.into(),
        }
    }

    #[test]
    fn match_by_identifier_then_app_title() {
        let c = client("a", (0, 0), false, 0);
        let metas = [meta("zz", "app", "t"), meta("10", "other", "x")];
        assert_eq!(match_toplevel(&c, &metas), Some(1));
        let metas = [meta("zz", "other", "t"), meta("yy", "app", "t")];
        assert_eq!(match_toplevel(&c, &metas), Some(1));
        let metas = [meta("zz", "app", "t"), meta("yy", "app", "t")];
        assert_eq!(match_toplevel(&c, &metas), None);
    }
}
