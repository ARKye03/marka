# fht-compositor

Marka detects fht through `FHTC_SOCKET_PATH` (or `$XDG_RUNTIME_DIR/fhtc-*-$WAYLAND_DISPLAY.socket` when unset, e.g. under uwsm) and talks to its IPC socket. Settings → Keybinds only shows a note there: binds live in `~/.config/fht/compositor.toml`.

## Keybinds

Add under `[keybinds]`:

```toml
Super-Space = { action = "run-command", arg = "marka -t runner" }
Super-x = { action = "run-command", arg = "marka -t powermenu" }
Super-v = { action = "run-command", arg = "marka toggle clipboard" }
Super-period = { action = "run-command", arg = "marka -t emoji" }
XF86Fn = { action = "run-command", arg = "marka tap emoji" }
Super-p = { action = "run-command", arg = "marka -t colourpicker" }
Super-l = { action = "run-command", arg = "marka-lock" }
Print = { action = "run-command", arg = "marka capture" }
Super-Print = { action = "run-command", arg = "marka capture screen" }
Super-Shift-Print = { action = "run-command", arg = "marka capture region --record" }
Super-Ctrl-Print = { action = "run-command", arg = "marka capture stop" }
XF86AudioRaiseVolume = { action = "run-command", arg = "marka volume up", allow-while-locked = true, repeat = true }
XF86AudioLowerVolume = { action = "run-command", arg = "marka volume down", allow-while-locked = true, repeat = true }
XF86AudioMute = { action = "run-command", arg = "marka volume mute", allow-while-locked = true }
XF86AudioMicMute = { action = "run-command", arg = "marka mic mute", allow-while-locked = true }
XF86MonBrightnessUp = { action = "run-command", arg = "marka brightness up", allow-while-locked = true, repeat = true }
XF86MonBrightnessDown = { action = "run-command", arg = "marka brightness down", allow-while-locked = true, repeat = true }
```

- `XF86Fn`: pressing Fn twice within 400 ms opens the emoji picker; one press does nothing. Two Fn+F-key presses within 400 ms, letting go of Fn in between, also open it.
- `Super-period` opens the emoji picker on keyboards that don't report Fn.
- Overview: bind `marka -t overview` to a key of your choice (no swipe gesture, see gaps).
- Same commands and daemons as [hyprland.md](hyprland.md) (`just install`, systemd units, lock, idle).

## uwsm

- Under uwsm, export the socket to services: `uwsm finalize FHTC_SOCKET_PATH` in autostart.
- Details in [uwsm.md](uwsm.md).

## Layer rules

Blur or opacity for every Marka surface:

```toml
[[layer-rules]]
match-namespace = ["^marka\\."]
blur = true
opacity = 0.9
```

Keep blur off for the rounded corners under the bar, in a later rule. Their surface spans the screen and is mostly transparent, so it would show as a blurred strip:

```toml
[[layer-rules]]
match-namespace = ["^marka\\.bar\\.corners$"]
blur.disable = true
```

Namespaces are listed at the end of [hyprland.md](hyprland.md).

## Window rules

Clicking the screenshot thumbnail opens it in Satty if installed (see [hyprland.md](hyprland.md#binds-and-daemons)). To float it:

```toml
[[rules]]
match-app-id = ["^com\\.gabm\\.satty$"]
floating = true
centered = true
```

## Known gaps

- No keyboard layout or Caps Lock OSD (`marka osd capslock` returns an error).
- No screen-off on idle (`marka-idle` logs and continues).
- No overview swipe gesture; the keybind works.
- No per-layer open/close animations.
- Window capture uses the wlr screencopy crop path.
- Overview shows icons only; single monitor assumed; bar scroll skips empty workspaces.
