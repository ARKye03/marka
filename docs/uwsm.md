# uwsm

Marka detects a uwsm session and follows its conventions. Outside uwsm nothing changes.

## What changes under uwsm

- Launched apps get `app-<desktop>-<id>-<hex>.scope` units in `app-graphical.slice`.
- `[uwsm] unit = "service"` in `settings.toml` launches apps as `app-<desktop>-<id>@<hex>.service` through `uwsm app -t service`; without `uwsm` in `PATH` it falls back to scopes.
- Log out runs `uwsm stop`.

## Services

- Enable from Settings → Session, or `systemctl --user enable --now marka.service`.
- `marka-clip`, `marka-wall`, `marka-idle`, `marka-cal` and `marka-caffeine` are units too; `marka.service` joins them. Don't enable `marka-caffeine`: it is started on demand. To set up `marka-cal`, see [calendar.md](calendar.md).
- Remove `~/.config/autostart/marka.desktop` and any compositor `exec` of `marka` when using the service.
- A second `marka` exits with 75 (already running); the unit does not restart on it.

## Compositor autostart

- Units tied to `graphical-session.target` start only after `uwsm finalize`.
- `uwsm finalize` exports only `WAYLAND_DISPLAY`, `DISPLAY` and the variables you name (or list in `UWSM_FINALIZE_VARNAMES`).
- Marka detects its compositor from an environment variable, so name it, or services see no compositor:
  - fht: `FHTC_SOCKET_PATH`
  - Hyprland: `HYPRLAND_INSTANCE_SIGNATURE` (with `XDG_RUNTIME_DIR`, which uwsm already exports)
- Add to the compositor's autostart (a no-op outside uwsm):

```sh
# fht
if uwsm check is-active; then uwsm finalize FHTC_SOCKET_PATH; fi
# Hyprland
if uwsm check is-active; then uwsm finalize HYPRLAND_INSTANCE_SIGNATURE; fi
```
