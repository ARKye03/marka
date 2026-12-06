# uwsm

Marka detects a uwsm session and follows its conventions. Outside uwsm nothing changes.

## What changes under uwsm

- Launched apps get `app-<desktop>-<id>-<hex>.scope` units in `app-graphical.slice`.
- `[uwsm] unit = "service"` in `settings.toml` launches apps as `app-<desktop>-<id>@<hex>.service` through `uwsm app -t service`; without `uwsm` in `PATH` it falls back to scopes.
- Log out runs `uwsm stop`.

## Services

- Enable from Settings → Session, or `systemctl --user enable --now marka.service`.
- `marka-clip`, `marka-wall` and `marka-idle` are units too; `marka.service` joins them.
- Remove `~/.config/autostart/marka.desktop` and any compositor `exec` of `marka` when using the service.
- A second `marka` exits with 75 (already running); the unit does not restart on it.

## Compositor autostart

- Units tied to `graphical-session.target` start only after `uwsm finalize`.
- Add this command to the compositor's autostart (a no-op outside uwsm):

```sh
if uwsm check is-active; then uwsm finalize; fi
```
