use marka_compositor::{WORKSPACE_COUNT, Window};

pub(crate) const MAX_CARDS: usize = 4;

#[derive(Debug, Default, Clone)]
pub(crate) struct Column {
    pub windows: Vec<Window>,
    pub more: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sel {
    Header(usize),
    Card(usize, usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dir {
    Left,
    Right,
    Up,
    Down,
}

pub(crate) fn columns(clients: &[Window]) -> [Column; WORKSPACE_COUNT] {
    let mut cols: [Column; WORKSPACE_COUNT] = Default::default();
    for c in clients {
        if let Some(i) = usize::try_from(c.workspace - 1)
            .ok()
            .filter(|i| *i < WORKSPACE_COUNT)
        {
            cols[i].windows.push(c.clone());
        }
    }
    for col in &mut cols {
        col.windows.sort_by_key(|w| w.focus_history);
        col.more = col.windows.len().saturating_sub(MAX_CARDS);
        col.windows.truncate(MAX_CARDS);
    }
    cols
}

pub(crate) fn initial(
    cols: &[Column; WORKSPACE_COUNT],
    focused_ws: i32,
    active_id: Option<&str>,
) -> Sel {
    let card = active_id.and_then(|a| {
        cols.iter().enumerate().find_map(|(c, col)| {
            col.windows
                .iter()
                .position(|w| w.id == a)
                .map(|i| Sel::Card(c, i))
        })
    });
    card.unwrap_or_else(|| {
        let header = usize::try_from(focused_ws - 1)
            .ok()
            .filter(|i| *i < WORKSPACE_COUNT);
        Sel::Header(header.unwrap_or(0))
    })
}

pub(crate) fn step(cols: &[Column; WORKSPACE_COUNT], sel: Sel, dir: Dir) -> Sel {
    let sideways = |c: usize, card: Option<usize>| -> Sel {
        let n = match dir {
            Dir::Left => c.saturating_sub(1),
            _ => (c + 1).min(WORKSPACE_COUNT - 1),
        };
        if n == c {
            return sel;
        }
        match card {
            Some(i) if !cols[n].windows.is_empty() => {
                Sel::Card(n, i.min(cols[n].windows.len() - 1))
            }
            _ => Sel::Header(n),
        }
    };
    match (sel, dir) {
        (Sel::Header(c), Dir::Left | Dir::Right) => sideways(c, None),
        (Sel::Header(c), Dir::Down) if !cols[c].windows.is_empty() => Sel::Card(c, 0),
        (Sel::Card(c, 0), Dir::Up) => Sel::Header(c),
        (Sel::Card(c, i), Dir::Up) => Sel::Card(c, i - 1),
        (Sel::Card(c, i), Dir::Down) if i + 1 < cols[c].windows.len() => Sel::Card(c, i + 1),
        (Sel::Card(c, i), Dir::Left | Dir::Right) => sideways(c, Some(i)),
        _ => sel,
    }
}

pub(crate) fn clamp(cols: &[Column; WORKSPACE_COUNT], sel: Sel) -> Sel {
    match sel {
        Sel::Card(c, i) if i >= cols[c].windows.len() => match cols[c].windows.len() {
            0 => Sel::Header(c),
            n => Sel::Card(c, n - 1),
        },
        _ => sel,
    }
}

// Used by the drag handlers (Task 5).
#[allow(dead_code)]
pub(crate) fn drop_target(addr_ws: i32, target_col: usize) -> Option<i32> {
    let target = i32::try_from(target_col).ok()? + 1;
    (target != addr_ws).then_some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(id: &str, ws: i32, focus_history: i32) -> Window {
        Window {
            id: id.into(),
            order: 0,
            class: "app".into(),
            initial_class: "app".into(),
            title: "t".into(),
            workspace: ws,
            at: (0, 0),
            size: (100, 100),
            floating: false,
            fullscreen: false,
            hidden: false,
            focus_history,
            identifier: None,
        }
    }

    fn cols_of(clients: &[Window]) -> [Column; WORKSPACE_COUNT] {
        columns(clients)
    }

    #[test]
    fn groups_by_workspace() {
        let c = cols_of(&[rect("a", 1, 0), rect("b", 1, 1), rect("c", 3, 2)]);
        assert_eq!(c[0].windows.len(), 2);
        assert_eq!(c[2].windows.len(), 1);
        assert!(
            c.iter()
                .enumerate()
                .all(|(i, col)| i == 0 || i == 2 || col.windows.is_empty())
        );
    }

    #[test]
    fn ignores_other_workspaces() {
        let c = cols_of(&[rect("a", -98, 0), rect("b", 0, 1), rect("c", 10, 2)]);
        assert!(c.iter().all(|col| col.windows.is_empty() && col.more == 0));
    }

    #[test]
    fn caps_and_orders() {
        let hist = [5, 0, 3, 1, 4, 2];
        let clients: Vec<_> = hist
            .iter()
            .enumerate()
            .map(|(i, h)| rect(&format!("w{i}"), 2, *h))
            .collect();
        let c = cols_of(&clients);
        let got: Vec<i32> = c[1].windows.iter().map(|w| w.focus_history).collect();
        assert_eq!(got, [0, 1, 2, 3]);
        assert_eq!(c[1].more, 2);
    }

    #[test]
    fn initial_prefers_active_card() {
        let c = cols_of(&[rect("a", 2, 1), rect("b", 2, 0), rect("c", 3, 2)]);
        // col 1 is ordered b (0), a (1): "a" is card index 1.
        assert_eq!(initial(&c, 3, Some("a")), Sel::Card(1, 1));
        assert_eq!(initial(&c, 3, Some("zzz")), Sel::Header(2));
        assert_eq!(initial(&c, 3, None), Sel::Header(2));
        assert_eq!(initial(&c, -98, None), Sel::Header(0));
        assert_eq!(initial(&c, 12, None), Sel::Header(0));
    }

    #[test]
    fn step_moves() {
        let c = cols_of(&[rect("a", 1, 0), rect("b", 1, 1), rect("c", 3, 2)]);
        assert_eq!(step(&c, Sel::Header(0), Dir::Left), Sel::Header(0));
        assert_eq!(step(&c, Sel::Header(8), Dir::Right), Sel::Header(8));
        assert_eq!(step(&c, Sel::Header(0), Dir::Right), Sel::Header(1));
        assert_eq!(step(&c, Sel::Header(0), Dir::Down), Sel::Card(0, 0));
        assert_eq!(step(&c, Sel::Header(1), Dir::Down), Sel::Header(1));
        assert_eq!(step(&c, Sel::Header(0), Dir::Up), Sel::Header(0));
        assert_eq!(step(&c, Sel::Card(0, 0), Dir::Up), Sel::Header(0));
        assert_eq!(step(&c, Sel::Card(0, 0), Dir::Down), Sel::Card(0, 1));
        assert_eq!(step(&c, Sel::Card(0, 1), Dir::Down), Sel::Card(0, 1));
        assert_eq!(step(&c, Sel::Card(0, 1), Dir::Up), Sel::Card(0, 0));
        // neighbor empty -> its header; neighbor non-empty -> clamped card
        assert_eq!(step(&c, Sel::Card(0, 1), Dir::Right), Sel::Header(1));
        assert_eq!(step(&c, Sel::Card(2, 0), Dir::Left), Sel::Header(1));
        assert_eq!(step(&c, Sel::Card(1 + 1, 0), Dir::Right), Sel::Header(3));
        let d = cols_of(&[rect("a", 1, 0), rect("b", 1, 1), rect("c", 2, 2)]);
        assert_eq!(step(&d, Sel::Card(0, 1), Dir::Right), Sel::Card(1, 0));
        assert_eq!(step(&d, Sel::Card(0, 0), Dir::Left), Sel::Card(0, 0));
    }

    #[test]
    fn clamp_follows_refetch() {
        let c = cols_of(&[rect("a", 1, 0), rect("b", 1, 1)]);
        assert_eq!(clamp(&c, Sel::Card(0, 1)), Sel::Card(0, 1));
        assert_eq!(clamp(&c, Sel::Card(0, 5)), Sel::Card(0, 1));
        assert_eq!(clamp(&c, Sel::Card(4, 0)), Sel::Header(4));
        assert_eq!(clamp(&c, Sel::Header(2)), Sel::Header(2));
    }

    #[test]
    fn drop_rules() {
        assert_eq!(drop_target(3, 2), None);
        assert_eq!(drop_target(3, 4), Some(5));
    }
}
