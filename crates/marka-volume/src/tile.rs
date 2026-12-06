use gpui::App;
use marka_audio::{Origin, Target};
use marka_i18n::{Msg, tr};
use marka_ui::tile::{Tile, tile as ui_tile};

use crate::format::{degraded, level_icon, tile_active, tile_status};
use crate::store::{store, toggle_mute};

pub fn tile(cx: &App) -> Tile {
    let snap = store(cx).read(cx).snapshot.clone();
    ui_tile(
        "audio",
        level_icon(&snap),
        tr(Msg::QuickmenuAudio).into(),
        tile_status(&snap).into(),
        tile_active(&snap),
    )
    .dimmed(degraded(&snap))
    .on_toggle(|_, _, cx| toggle_mute(cx, Target::Speaker, Origin::Ui))
}
