#!/usr/bin/env bash
# Exercise the system package itself in a disposable graphical session.
set -euo pipefail
binary=/usr/bin/odyssey
app=io.github.kochi_labs.Odyssey
launcher=/usr/share/applications/$app.desktop
test -x "$binary"
desktop-file-validate "$launcher"
"$binary" --diagnostics
profile=$(mktemp -d)
trap 'rm -rf -- "$profile"' EXIT
export HOME=$profile XDG_RUNTIME_DIR=$profile/run XDG_CONFIG_HOME=$profile/config
export XDG_DATA_HOME=$profile/data XDG_CACHE_HOME=$profile/cache XDG_STATE_HOME=$profile/state
export GDK_BACKEND=x11 GSK_RENDERER=cairo GSETTINGS_BACKEND=memory GDK_DEBUG=no-portals
unset DBUS_SESSION_BUS_ADDRESS AT_SPI_BUS_ADDRESS WAYLAND_DISPLAY
mkdir -m700 "$XDG_RUNTIME_DIR" "$HOME/Cold" "$HOME/First #1" "$HOME/Second Ω"
export binary app launcher
timeout 45s xvfb-run -a dbus-run-session -- bash -eu -o pipefail <<'SESSION'
windows() {
    for attempt in {1..100}; do
        result=$(gdbus introspect --session --dest "$app" \
            --object-path /io/github/kochi_labs/Odyssey/window 2>/dev/null || true)
        if [[ $(grep -cE '^[[:space:]]+node [0-9]+ ' <<< "$result") == "$1" ]]; then return; fi
        sleep 0.1
    done
    echo "Expected $1 windows, got $result" >&2
    exit 1
}
# Keep the caller connected through cold activation. On dbus-daemon,
# a short-lived "gio launch" can exit while Open is still queued and
# leave the newly started service with no request to handle.
gdbus call --session --dest "$app" --object-path /io/github/kochi_labs/Odyssey \
    --method org.freedesktop.Application.Open "['file://$HOME/Cold']" '{}'
windows 1
owner=$(gdbus call --session --dest org.freedesktop.DBus \
    --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.GetConnectionUnixProcessID "$app")
[[ $owner =~ uint32\ ([0-9]+) ]]
pid=${BASH_REMATCH[1]}
test "$(readlink "/proc/$pid/exe")" = "$binary"
gio launch "$launcher" "$HOME/First #1"
windows 2
"$binary" "$HOME/Second Ω"
windows 3
test "$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.GetConnectionUnixProcessID "$app")" = "$owner"
kill -TERM "$pid"
echo "Verified D-Bus, launcher and command-line folders on $binary"
SESSION
