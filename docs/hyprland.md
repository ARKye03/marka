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

Used by the dock via `hyprctl dispatch '<lua>'`; each prints `ok` and acts. Addresses keep the `0x` prefix.

- Focus: `hl.dsp.focus({window="address:0xADDR"})`
- Close: `hl.dsp.window.close({window="address:0xADDR"})`
- Unknown address: focus prints a `window not found` warning; close still prints `ok` and does nothing (the active window is untouched).
