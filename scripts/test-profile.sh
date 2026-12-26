#!/usr/bin/env bash
# Exercise each feature combination in a separate desktop and session bus.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
    default) opts=() ;;
    content-index|terminal-panel) opts=(--no-default-features --features "$1") ;;
    full) opts=(--all-features) ;;
    *) echo "Expected default, content-index, terminal-panel or full" >&2; exit 2 ;;
esac
[[ $# == 1 ]] || exit 2
unset AT_SPI_BUS_ADDRESS NO_AT_BRIDGE WAYLAND_DISPLAY
export GDK_BACKEND=x11 GSK_RENDERER=cairo GDK_DEBUG=no-portals
export GSETTINGS_BACKEND=memory ATSPI_DBUS_IMPLEMENTATION=dbus-daemon
runtime=$(mktemp -d)
trap 'rm -rf -- "$runtime"' EXIT
export XDG_RUNTIME_DIR=$runtime

# --all-targets includes the examples already opted into cargo test. A
# separate --examples pass used to run those harnesses a second time.
echo "[$1] workspace and examples"
# Keep the private server alive between short-lived GTK processes.
xvfb-run -n "$((100 + $$ % 500))" -a -s '-noreset -screen 0 1600x1000x24' \
    dbus-run-session -- cargo test --locked --workspace --all-targets "${opts[@]}" \
    -- --include-ignored --test-threads=1

# Cargo excludes doctests from --all-targets.
echo "[$1] doctests"
cargo test --locked --workspace --doc "${opts[@]}" -- --include-ignored --test-threads=1
echo "[$1] clippy"
cargo clippy --locked --workspace --all-targets "${opts[@]}" -- -D warnings
