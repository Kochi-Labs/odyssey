#!/usr/bin/env bash
# The bus must inherit both the test profile and the original test display.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked --example desktop-install
installer=$(realpath "${CARGO_TARGET_DIR:-target}/debug/examples/desktop-install")
export installer
profile=$(mktemp -d)
trap 'rm -rf -- "$profile"' EXIT
if [[ -n ${WAYLAND_DISPLAY:-} && $WAYLAND_DISPLAY != /* ]]; then
    export WAYLAND_DISPLAY="$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
fi
export XAUTHORITY="${XAUTHORITY:-$HOME/.Xauthority}"
export HOME="$profile/home with spaces" XDG_DATA_HOME="$profile/data" XDG_CONFIG_HOME="$profile/config"
export XDG_CACHE_HOME="$profile/cache" XDG_STATE_HOME="$profile/state" XDG_RUNTIME_DIR="$profile/runtime"
unset AT_SPI_BUS_ADDRESS NO_AT_BRIDGE
export ATSPI_DBUS_IMPLEMENTATION=dbus-daemon GSETTINGS_BACKEND=memory GDK_DEBUG=no-portals GSK_RENDERER=cairo
mkdir -pm700 "$XDG_RUNTIME_DIR" "$HOME/First #1" "$HOME/Second"
"$installer" install --binary "${1:-${CARGO_TARGET_DIR:-target}/debug/odyssey}"
# Opt in only in this profile, before starting the bus that will read it.
cat > "$XDG_DATA_HOME/dbus-1/services/org.freedesktop.FileManager1.service" <<SERVICE
# Managed by Odyssey desktop integration
[D-BUS Service]
Name=org.freedesktop.FileManager1
Exec="$HOME/.local/bin/odyssey" --file-manager1-service
SERVICE

timeout 45s dbus-run-session -- bash -eu -o pipefail <<'SESSION'
app=io.github.kochi_labs.Odyssey
path=/io/github/kochi_labs/Odyssey
launcher="$XDG_DATA_HOME/applications/$app.desktop"
binary="$HOME/.local/bin/odyssey"
owner() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetNameOwner "$1"
}
call() {
    local method=$1
    shift
    gdbus call --session --dest "$app" --object-path "$path" \
        --method "org.freedesktop.Application.$method" "$@"
}
windows() {
    local listing
    for attempt in {1..100}; do
        listing=$(gdbus introspect --session --dest "$app" --object-path "$path/window")
        if [[ $(grep -cE '^[[:space:]]+node [0-9]+ ' <<< "$listing") == "$1" ]]; then
            return 0
        fi
        sleep 0.05
    done
    echo "Expected $1 windows, got $listing" >&2
    return 1
}

# No Odyssey process exists before this call. Only the installed service
# can answer it. No extra home window should appear before the requested ones.
first=$("$installer" uri "$HOME/First #1")
second=$("$installer" uri "$HOME/Second")
call Open "['$first', '$second', '$first']" "{'activation-token': <'test-token'>}"
windows 2
primary=$(owner "$app")
call Activate "{'desktop-startup-id': <'test-id'>}"
windows 2
call ActivateAction new-window '[]' '{}'
windows 3
if call Open "['$second', 'file://remote/tmp']" '{}' 2>"$HOME/error"; then exit 1; fi
grep -q InvalidArgs "$HOME/error"
windows 3

# Exercise the installed launcher and the Exec fallback used by desktops
# without activation support. Both should forward folders to the same owner.
gio launch "$launcher" "$HOME/First #1"
windows 4
sed 's/^DBusActivatable=true$/DBusActivatable=false/' "$launcher" > "$HOME/fallback.desktop"
gio launch "$HOME/fallback.desktop" "$HOME/First #1" "$HOME/Second"
windows 6
(cd "$HOME" && timeout 5s "$binary" "First #1")
windows 7
test "$(owner "$app")" = "$primary"
if owner org.freedesktop.FileManager1 2>/dev/null; then exit 1; fi

call ActivateAction view-operations '[]' '{}'
windows 7

manager=org.freedesktop.FileManager1
show() {
    gdbus call --session --dest "$manager" --object-path /org/freedesktop/FileManager1 \
        --method "$manager.$1" "['$first']" ''
}
# Invalid requests must not leave a permanent background owner.
if gdbus call --session --dest "$manager" --object-path /org/freedesktop/FileManager1 \
    --method "$manager.ShowFolders" "['file://remote/tmp']" '' 2>"$HOME/error"; then exit 1; fi
grep -q InvalidArgs "$HOME/error"
owner "$manager" >/dev/null
for attempt in {1..100}; do
    if ! owner "$manager" >/dev/null 2>&1; then break; fi
    sleep 0.1
done
if owner "$manager" 2>/dev/null; then exit 1; fi
show ShowItems
original=$(owner "$manager")
process=$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.GetConnectionUnixProcessID "$manager")
[[ $process =~ uint32\ ([0-9]+) ]]
test "$(readlink "/proc/${BASH_REMATCH[1]}/exe")" = "$binary"
show ShowItemProperties
test "$(owner "$manager")" = "$original"
if timeout 5s "$binary" --file-manager1 2>"$HOME/error"; then exit 1; else test "$?" -eq 1; fi
grep -q 'already owned' "$HOME/error"
test "$(owner org.freedesktop.FileManager1)" = "$original"
test "$(owner "$app")" = "$primary"
SESSION
