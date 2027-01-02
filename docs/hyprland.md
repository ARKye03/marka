# Hyprland

Using fht-compositor? See [fht-compositor.md](fht-compositor.md).

## Keybinds page

Settings → Keybinds manages `~/.config/hypr/marka.lua` (keep `require("marka")` in `hyprland.lua`).

- Binds live in `settings.toml` under `[[hyprland.binds]]` (`keys`, `command`, `release`, `locked`, `repeating`); `hyprland.overview_gesture` adds the swipe snippet below.
- First open imports the binds from the existing `marka.lua` (one-line `hl.bind(.., hl.dsp.exec_cmd(..))` calls only).
- Apply rewrites `marka.lua` (through a symlink) with every Marka layer rule, then runs `hyprctl reload`. A hand-written file is first copied to `~/.local/state/marka/backup/marka.lua`.
- After an update, Marka brings the layer rules in a generated `marka.lua` up to date when it starts, and leaves the binds alone.
- Own Lua goes in `~/.config/hypr/marka-extra.lua`; the generated file loads it if present.
- Editing `settings.toml` by hand takes effect on the next Apply.

The snippets below are what the page generates, for configs that don't use it.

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
- Move without following: `hl.dsp.window.move({workspace=N, follow=false, window="address:0xADDR"})` moves that window, not the active one
- Close: `hl.dsp.window.close({window="address:0xADDR"})`
- Unknown address: focus prints a `window not found` warning; close still prints `ok` and does nothing (the active window is untouched).

## Overview

`marka -t overview` toggles the overview. Swipe up opens it and swipe down closes it; both gestures check whether the overview is showing, because a bare toggle on swipe down would open it when it is closed. Add to your Hyprland config:

```lua
local function overview(open)
  local shown = #hl.get_layers({ namespace = "marka.overview" }) > 0
  if shown ~= open then hl.exec_cmd("marka -t overview") end
end
hl.gesture({ fingers = 3, direction = "up", action = function() overview(true) end })
hl.gesture({ fingers = 3, direction = "down", action = function() overview(false) end })
hl.layer_rule({ name = "marka-overview", match = { namespace = "marka.overview" }, animation = "fade" })
```

- Checked on Hyprland 0.57.2: `direction` takes `up|down|left|right` and `action` takes a Lua function (a string action only names a built-in such as `workspace`); `hl.get_layers({ namespace = ... })` sees the open overview.

## Dock settings

`dock` keys in `$XDG_CONFIG_HOME/marka/settings.toml` (default `~/.config/marka/settings.toml`; an old `~/.local/state/marka/settings.json` is migrated once and left in place).

Pins are state, not config: `$XDG_STATE_HOME/marka/dock.json`.

- `position`: `left` | `bottom` | `right` (default `bottom`). Applies live.
- `visibility`: `always` | `autohide` (default `always`). Applies live.
- `animate`: `true` | `false` (default `true`). `false` turns off the autohide slide, icon hover zoom and launch pulse. Applies live.
- After editing the file, run `marka reload`. Changing position, visibility or animate reopens the dock window.
- An unknown or wrongly typed value resets only that key. An unparsable file is copied to `settings.toml.bak` and defaults are used.

## Binds and daemons

```lua
hl.bind("Caps_Lock", hl.dsp.exec_cmd("marka osd capslock"), { release = true, locked = true })
hl.bind("XF86AudioRaiseVolume", hl.dsp.exec_cmd("marka volume up"), { locked = true, repeating = true })
hl.bind("XF86AudioLowerVolume", hl.dsp.exec_cmd("marka volume down"), { locked = true, repeating = true })
hl.bind("XF86AudioMute", hl.dsp.exec_cmd("marka volume mute"), { locked = true })
hl.bind("XF86AudioMicMute", hl.dsp.exec_cmd("marka mic mute"), { locked = true })
hl.bind("XF86MonBrightnessUp", hl.dsp.exec_cmd("marka brightness up"), { locked = true, repeating = true })
hl.bind("XF86MonBrightnessDown", hl.dsp.exec_cmd("marka brightness down"), { locked = true, repeating = true })
hl.bind("SUPER + V", hl.dsp.exec_cmd("marka toggle clipboard"), { release = true })
hl.bind("SUPER + period", hl.dsp.exec_cmd("marka -t emoji"), { release = true })
hl.bind("XF86Fn", hl.dsp.exec_cmd("marka tap emoji"), { release = true }) -- not tried on Hyprland yet
hl.bind("Print", hl.dsp.exec_cmd("marka capture"))
hl.bind("SUPER + Print", hl.dsp.exec_cmd("marka capture screen"))
hl.bind("SUPER + SHIFT + Print", hl.dsp.exec_cmd("marka capture region --record"))
hl.bind("SUPER + CTRL + Print", hl.dsp.exec_cmd("marka capture stop"))
```

- `XF86Fn`: pressing Fn twice within 400 ms opens the emoji picker; one press does nothing. `SUPER + period` is for keyboards that don't report Fn.
- `volume up|down` and `brightness up|down` take an optional percent (default 5).
- `marka capture [screen|window|region|stop] [--record] [--delay N]`; bare `capture` opens the toolbar.
- Clicking the screenshot thumbnail opens it in [Satty](https://github.com/gabm/Satty) if installed, otherwise in the image viewer. Enter copies and saves `…_annotated.png` beside the original; Esc discards. To float it:

```lua
hl.window_rule({ match = { class = "com.gabm.satty" }, float = true, center = true })
```

- Hovering the thumbnail shows **Copy text**, which reads the shot with Tesseract in every installed language (`tesseract`, `tesseract-data-*`).
- Drag the screenshot thumbnail into any app that accepts files. File managers may move the PNG instead of copying it. Alacritty ignores drops on Wayland: paste with Ctrl+V there.
- `just install` puts `marka`, `marka-clip`, `marka-wall`, `marka-net`, `marka-bt`, `marka-lock`, `marka-idle`, `marka-caffeine` and `marka-cal` in `$PREFIX/bin` (default `~/.local/bin`) and the `marka-clip`/`marka-wall`/`marka-idle`/`marka-caffeine`/`marka-cal` units in `~/.config/systemd/user/`.
- First time: `systemctl --user enable --now marka-clip.service marka-wall.service marka-idle.service marka-cal.service`. `marka-cal` also needs a Google account: see [calendar.md](calendar.md).
- `just reload` reinstalls, restarts running daemons and restarts the shell.

## Lock screen

```lua
hl.config({
    misc = {
        allow_session_lock_restore = true,
    },
})
hl.bind("SUPER + L", hl.dsp.exec_cmd("marka-lock"), { release = true })
```

- `allow_session_lock_restore` lets a relaunched `marka-lock` take over if the locker crashes; without it the session stays stuck locked.
- PAM uses the `login` service until `sudo just install-pam` adds `/etc/pam.d/marka-lock`.
- Look and message come from `[lock]` in `settings.toml` (`blur`, `dim`, `message`, `clock`).
- Exit codes: `0` unlocked, `1` error, `2` session already locked by another locker.

## Idle

```sh
systemctl --user enable --now marka-idle.service
```

- `marka-idle` dims, turns screens off, locks (`marka-lock`) and suspends after the times in `[idle]` (Settings → Idle). Don't run another idle daemon next to it.
- Idle inhibitors (Caffeine, video players) hold steps back; they fire within 30 s once the inhibitor goes.
- `loginctl lock-session` starts `marka-lock`. With `lock_before_sleep`, the screen locks before suspend.
- Saving `settings.toml` applies the new `[idle]` values live.

Layer namespaces: `marka.osd`, `marka.capture`, `marka.capture.thumbnail`, `marka.colourpicker`, `marka.tray`, `marka.bar`, `marka.bar.corners`, `marka.bar.menu`, `marka.dock`, `marka.dock.menu`, `marka.media`, `marka.overview`, `marka.privacy`, `marka.notifications`, `marka.notification-center`.
