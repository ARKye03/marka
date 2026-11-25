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
