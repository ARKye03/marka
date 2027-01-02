# Marka

Marka is a desktop shell for [Hyprland](docs/hyprland.md) and [fht-compositor](docs/fht-compositor.md), written in Rust on [GPUI](https://github.com/zed-industries/gpui). One `marka` process draws the bar, dock, launcher, overview, notifications, quick settings and the settings window. The clipboard history, wallpaper, idle handling and lock screen run as separate binaries, so a crash in the shell never takes your lock screen or clipboard down with it.

![Quick settings](.github/assets/quickmenu.webp)

| | |
|---|---|
| ![Runner](.github/assets/runner.webp) | ![Clipboard history](.github/assets/clipboard.webp) |
| ![Notifications and calendar](.github/assets/notifications.webp) | ![Settings with a light theme](.github/assets/settings-light.webp) |

## Install

You need a Rust toolchain, [just](https://github.com/casey/just) and a Wayland session on Hyprland or fht-compositor.

```sh
just install                 # binaries to ~/.local/bin, user units to ~/.config/systemd/user
sudo just install-pam        # PAM service for marka-lock; the lock screen can't check passwords without it
systemctl --user enable --now marka-clip.service marka-wall.service marka-idle.service marka-cal.service
```

Set `PREFIX` to install somewhere other than `~/.local`. Start the shell itself with `marka`, usually from your compositor's autostart. Under uwsm, run it as `marka.service` instead ([docs/uwsm.md](docs/uwsm.md)). To see your Google Calendar events, follow [docs/calendar.md](docs/calendar.md). Spanish is built in ([docs/i18n.md](docs/i18n.md)).

## Binaries

| Binary | What it does |
|---|---|
| `marka` | The shell. Run with a subcommand, it controls the running instance. |
| `marka-clip` | Clipboard history daemon and CLI ([README](crates/marka-clip/README.md)) |
| `marka-wall` | Wallpaper daemon |
| `marka-idle` | Dims, locks and sleeps on idle |
| `marka-cal` | Calendar daemon and CLI ([setup](docs/calendar.md)) |
| `marka-caffeine` | Keeps the session awake while caffeine is on. Not enabled by hand; `marka` controls it. |
| `marka-lock` | Lock screen on `ext-session-lock` |
| `marka-sysmonitor` | Window with CPU, memory and network graphs of the last minute |
| `marka-net` | Network CLI |
| `marka-bt` | Bluetooth CLI ([README](crates/marka-bluez/README.md)) |

## Usage

```sh
marka -t runner              # toggle a window; same as `marka toggle runner`
marka -t windows             # runner listing open windows; or type `:win` in the runner
marka -t emoji               # runner searching emoji, Enter copies; or type `:emo` in the runner
marka tap emoji              # toggle on the second call within 400 ms; for binding Fn twice
marka volume up 5            # also: down, mute; mic mute; brightness up|down
marka capture region         # screen, window, region; --record, --delay N; `stop` ends a recording
marka reload                 # reread settings and theme
marka restart                # also: quit
```

The runner also does math and converts units and money: `10 km to mi`, `72 f in c`, `50 usd to uyu`. Exchange rates update daily: [Rates By Exchange Rate API](https://www.exchangerate-api.com).

Settings live in `~/.config/marka/settings.toml` and are easiest to edit from the settings window (`marka -t settings`). Its Keybinds page writes `~/.config/hypr/marka.lua` on Hyprland and overwrites any hand edits to that file. On fht-compositor, binds stay in `~/.config/fht/compositor.toml`.

The bar shows an icon while an app uses the microphone, the camera or the screen; click it to see which app. It can miss apps of another user, apps that block access to their `/proc` entry, apps that record through ALSA directly and apps that capture the screen without the portal.

## Development

```sh
just run                     # debug build with RUST_LOG=info
just check                   # fmt, clippy -D warnings, tests
just reload                  # reinstall, then restart the shell and running daemons
```

`just run` and `just check` build with [Forge](https://github.com/0xtlt/forge) when `rforge` is on `PATH`, and with cargo otherwise. Set `DEV_CARGO=cargo` to force cargo. Installed and packaged binaries are always built with cargo.

## License

MIT. See [LICENSE](LICENSE).
