use std::io;

use marka_hyprland::{
    ClientRect, Hypr, parse_active_window, parse_active_workspace, parse_client_rects,
};

#[derive(Debug, Clone, Default)]
pub(crate) struct Snapshot {
    pub clients: Vec<ClientRect>,
    pub focused_ws: i32,
    pub active_addr: Option<String>,
}

pub(crate) async fn fetch(hypr: &Hypr) -> io::Result<Snapshot> {
    let clients =
        parse_client_rects(&hypr.request("j/clients").await?).map_err(io::Error::other)?;
    let focused_ws = parse_active_workspace(&hypr.request("j/activeworkspace").await?)
        .map_err(io::Error::other)?;
    let active_addr = parse_active_window(&hypr.request("j/activewindow").await?)
        .map_err(io::Error::other)?
        .map(|(addr, _)| addr);
    Ok(Snapshot {
        clients,
        focused_ws,
        active_addr,
    })
}
