# marka-bluez

BlueZ client library for Marka, plus `marka-bt`, a small CLI on top of it.

## Usage

```sh
marka-bt status                  # adapter state and connected devices
marka-bt devices [--json]        # paired first, then discovered
marka-bt power on|off
marka-bt scan [--secs 10]        # discover, then list
marka-bt pair|connect|disconnect|trust|untrust|forget ADDR
```

## Notes

- `pair` prompts on the terminal (passkey confirm, PIN, passkey entry).
- Addresses are matched case-insensitively; run `scan` first for new devices.
