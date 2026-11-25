# Hyprland

Add these to `~/.config/hypr/morghulis.lua`:

```lua
hl.bind("SUPER + D", hl.dsp.exec_cmd("marka -t runner"), { release = true })
hl.layer_rule({ name = "marka-runner", match = { namespace = "marka.runner" }, animation = "popin" })
hl.bind("SUPER + X", hl.dsp.exec_cmd("marka -t powermenu"), { release = true })
hl.layer_rule({ name = "marka-quickmenu", match = { namespace = "marka.quickmenu" }, animation = "slide right" })
hl.layer_rule({ name = "marka-powermenu", match = { namespace = "marka.powermenu" }, animation = "slide" })
```

- The `SUPER + D` bind replaces the Morghulis one.
- `SUPER + X` is a new bind for the power menu. The quick menu opens from the bar power button or `marka -t quickmenu`.

## Window dispatch (Hyprland 0.57.2)

The dock writes `dispatch <lua>` to the Hyprland request socket; each replies `ok` and acts. Addresses keep the `0x` prefix.

- Focus: `hl.dsp.focus({window="address:0xADDR"})`
- Close: `hl.dsp.window.close({window="address:0xADDR"})`
- Unknown address: focus prints a `window not found` warning; close still prints `ok` and does nothing (the active window is untouched).

## Dock settings

`dock` keys in `$XDG_STATE_HOME/marka/settings.json` (default `~/.local/state/marka/settings.json`):

- `position`: `left` | `bottom` | `right` (default `bottom`). Read at startup only.
- `visibility`: `always` | `autohide` (default `always`). Read at startup only.
- `animate`: `true` | `false` (default `true`). `false` turns off the autohide slide, icon hover zoom and launch pulse. Read at startup only.
- `pinned`: desktop IDs in order, e.g. `["firefox.desktop"]`. Absent seeds the defaults once; `[]` means no pins.
- Edit the file while marka is stopped: the running process overwrites it on its next pin or quick menu write.
- An unknown or wrongly typed value resets only that key. An unparsable file is copied to `settings.json.bak` and defaults are used.
