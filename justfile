set shell := ["bash", "-euo", "pipefail", "-c"]

prefix := env("PREFIX", env("HOME") / ".local")
bindir := prefix / "bin"
bin := bindir / "marka"
appdir := env("XDG_DATA_HOME", env("HOME") / ".local/share") / "applications"
unitdir := env("XDG_CONFIG_HOME", env("HOME") / ".config") / "systemd/user"
packages := "marka marka-clip marka-wall marka-net marka-bluez marka-lock marka-idle marka-caffeined marka-sysmonitor marka-cal"
bins := "marka marka-clip marka-wall marka-net marka-bt marka-lock marka-idle marka-caffeine marka-sysmonitor marka-cal"
daemons := "marka marka-clip marka-wall marka-idle marka-caffeine marka-cal"
# Forge for dev builds when installed; release builds stay on cargo
dev_cargo := env("DEV_CARGO", `command -v rforge || echo cargo`)

default:
    @just --list

# Release build of every binary
build:
    cargo build --release --locked {{ prepend("-p ", packages) }}

# Debug run with logs
run *args:
    RUST_LOG=${RUST_LOG:-info} {{dev_cargo}} run -p marka -- {{args}}

# Tests, clippy and format check
check:
    cargo fmt --all --check
    {{dev_cargo}} clippy --workspace --all-targets --locked -- -D warnings
    {{dev_cargo}} test --workspace --locked

fmt:
    cargo fmt --all

# Install binaries to $PREFIX/bin (default ~/.local/bin) and daemon units
install: build
    for b in {{bins}}; do install -Dm755 target/release/$b {{bindir}}/$b; done
    for d in {{daemons}}; do sed 's|%h/.local/bin|{{bindir}}|' contrib/systemd/$d.service | install -Dm644 /dev/stdin {{unitdir}}/$d.service; done
    install -Dm644 contrib/marka-settings.desktop {{appdir}}/marka-settings.desktop
    install -Dm644 contrib/marka-sysmonitor.desktop {{appdir}}/marka-sysmonitor.desktop
    systemctl --user daemon-reload
    @echo "installed {{bins}} to {{bindir}}"
    @echo "first time: systemctl --user enable --now marka-clip.service marka-wall.service marka-idle.service marka-cal.service"
    @echo "under uwsm only, also: systemctl --user enable --now marka.service"
    @case ":$PATH:" in *":{{bindir}}:"*) ;; *) echo "note: {{bindir}} is not in PATH" ;; esac

# Install the marka-lock PAM service; run with sudo
install-pam:
    install -Dm644 contrib/pam/marka-lock /etc/pam.d/marka-lock

uninstall:
    for b in {{bins}}; do rm -f {{bindir}}/$b; done
    for d in {{daemons}}; do rm -f {{unitdir}}/$d.service; done
    rm -f {{appdir}}/marka-settings.desktop
    rm -f {{appdir}}/marka-sysmonitor.desktop

# Rebuild, install, and restart the shell and running daemons
reload: install
    systemctl --user try-restart {{ append(".service", daemons) }}
    if ! systemctl --user is-active --quiet marka.service; then \
        pkill -x marka && while pgrep -x marka >/dev/null; do sleep 0.1; done || true; \
        setsid -f {{bin}} >/dev/null 2>&1; \
    fi

clean:
    cargo clean
