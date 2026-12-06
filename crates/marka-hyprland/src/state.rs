use crate::WorkspaceInfo;

pub const WORKSPACE_COUNT: usize = 9;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HyprState {
    pub focused_ws: i32,
    pub occupied: [bool; WORKSPACE_COUNT],
    pub active_title: Option<String>,
    pub active_addr: Option<String>,
}

impl HyprState {
    pub fn set_occupancy(&mut self, ws: &[WorkspaceInfo]) -> bool {
        let mut occupied = [false; WORKSPACE_COUNT];
        for w in ws.iter().filter(|w| w.windows > 0) {
            if let Some(i) = index_of(w.id) {
                occupied[i] = true;
            }
        }
        let changed = self.occupied != occupied;
        self.occupied = occupied;
        changed
    }
}

fn index_of(id: i32) -> Option<usize> {
    (1..=WORKSPACE_COUNT as i32)
        .contains(&id)
        .then(|| (id - 1) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_workspaces;

    #[test]
    fn occupancy_from_workspaces() {
        let mut s = HyprState::default();
        let ws = parse_workspaces(r#"[{"id":3,"windows":1},{"id":2,"windows":0},{"id":12,"windows":4},{"id":-98,"windows":1}]"#).unwrap();
        assert!(s.set_occupancy(&ws));
        assert_eq!(
            s.occupied,
            [false, false, true, false, false, false, false, false, false]
        );
        assert!(!s.set_occupancy(&ws));
    }
}
