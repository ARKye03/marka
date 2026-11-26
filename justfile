set shell := ["bash", "-euo", "pipefail", "-c"]

prefix := env("PREFIX", env("HOME") / ".local")
bindir := prefix / "bin"
bin := bindir / "marka"

default:
    @just --list

# Release build
build:
    cargo build --release --locked -p marka

# Debug run with logs
run *args:
    RUST_LOG=${RUST_LOG:-info} cargo run -p marka -- {{args}}

# Tests, clippy and format check
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked

fmt:
    cargo fmt --all

# Install to $PREFIX/bin (default ~/.local/bin)
install: build
    install -Dm755 target/release/marka {{bin}}
    @echo "installed {{bin}}"
    @case ":$PATH:" in *":{{bindir}}:"*) ;; *) echo "note: {{bindir}} is not in PATH" ;; esac

uninstall:
    rm -f {{bin}}

# Rebuild, install, and restart the running shell
reload: install
    pkill -x marka && while pgrep -x marka >/dev/null; do sleep 0.1; done || true
    setsid -f {{bin}} >/dev/null 2>&1

clean:
    cargo clean
