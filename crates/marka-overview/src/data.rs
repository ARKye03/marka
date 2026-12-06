use std::io;

use marka_compositor::{Compositor, Window};

#[derive(Debug, Clone, Default)]
pub(crate) struct Snapshot {
    pub windows: Vec<Window>,
    pub focused_ws: i32,
    pub active_id: Option<String>,
}

pub(crate) async fn fetch(comp: &Compositor) -> io::Result<Snapshot> {
    let windows = comp.windows().await?;
    let bar = comp.bar_state().await?;
    Ok(Snapshot {
        windows,
        focused_ws: bar.focused_ws,
        active_id: bar.active_id,
    })
}
