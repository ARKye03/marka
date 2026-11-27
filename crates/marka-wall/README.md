# marka-wall

Wayland wallpaper daemon with a D-Bus API (`org.marka.Wallpaper`) and a CLI client.
State (playlist, index, mode, per-output pins) lives in `~/.local/state/marka/wallpaper.json` (`$XDG_STATE_HOME/marka/`).

## Install

```sh
cargo install --path crates/marka-wall
cp contrib/systemd/marka-wall.service ~/.config/systemd/user/
systemctl --user enable --now marka-wall
```

## Usage

```sh
marka-wall set IMAGE... [--mode fill|fit|center|tile] [--output NAME]
marka-wall next              # also: prev
marka-wall get [--output NAME]
marka-wall list
busctl --user introspect org.marka.Wallpaper /org/marka/Wallpaper
```

`marka-wall daemon [IMAGE...]` shows the given images instead of the saved playlist.

## Notes

- Each start shows the next playlist image.
- Replaces `wbg`: remove its `exec-once` from the Hyprland config.
- Layer namespace stays `wallpaper`.
- Exits 78 without `zwlr_layer_shell_v1`, and systemd does not retry.
