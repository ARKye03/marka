# marka-clip

Wayland clipboard history daemon with a D-Bus API (`org.marka.Clipboard`) and a CLI client.
History lives in `~/.local/share/marka/clipboard.db` (`$XDG_DATA_HOME/marka/`).

## Install

```sh
cargo install --path crates/marka-clip
cp contrib/systemd/marka-clip.service ~/.config/systemd/user/
systemctl --user enable --now marka-clip
```

## Usage

```sh
marka-clip list [--search Q] [--kind text|image|rich|files] [--limit N] [--json]
marka-clip copy ID           # put an entry back on the clipboard
marka-clip pin ID            # also: unpin, delete
marka-clip clear [--keep-pinned]
marka-clip pause             # also: resume, status [--json]
busctl --user introspect org.marka.Clipboard /org/marka/Clipboard
```

Daemon flags: `marka-clip daemon [--max-entries N] [--max-total-mib N]` (defaults 200 and 256).

## Notes

- Needs a compositor with `ext-data-control-v1` (or `wlr-data-control`; the wlr path is untested on Hyprland, which offers ext). Without it the daemon exits 78 and systemd does not retry.
- History is a snapshot of allowlisted MIME types, up to 10 MiB per entry; formats that would exceed it are dropped one by one, best image format kept first. Secrets (password-manager hint) are never stored.
- If the session bus dies, the daemon keeps running but is unreachable: `systemctl --user restart marka-clip`.
- Search matches whole words only, no prefix search (Turso FTS limitation in pinned 0.9.0-pre.6).
- Replaces CopyQ and wl-clip-persist. Stop them first: only one clipboard manager should run.
