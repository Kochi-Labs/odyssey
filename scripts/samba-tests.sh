#!/usr/bin/env bash
set -euo pipefail

# A private Samba account database and loopback-only port. Nothing is installed
# into the user's keyring or the system Samba configuration.
for tool in cargo python3 smbd pdbedit openssl setsid timeout dbus-run-session; do
    command -v "$tool" >/dev/null || { echo "Missing Samba test dependency: $tool" >&2; exit 1; }
done
(( EUID != 0 )) || { echo "Run the fixture as an unprivileged user." >&2; exit 1; }
binary=$(cargo test --locked --bin odyssey --no-run --message-format=json-render-diagnostics |
    python3 -c 'import json, sys
[test] = [record["executable"] for record in map(json.loads, sys.stdin) if record.get("executable")]
print(test)')
umask 077
root=$(mktemp -d)
pid=
cleanup() {
    if [[ -n $pid ]]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    fi
    rm -rf "$root"
}
trap cleanup EXIT
if [[ -n ${WAYLAND_DISPLAY:-} && $WAYLAND_DISPLAY != /* ]]; then
    export WAYLAND_DISPLAY="$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
fi
export XAUTHORITY="${XAUTHORITY:-$HOME/.Xauthority}"
export GTK_A11Y=none GSETTINGS_BACKEND=memory GDK_DEBUG=no-portals LC_ALL=C.UTF-8
unset GIO_USE_VFS
export HOME="$root" XDG_RUNTIME_DIR="$root/runtime" XDG_DATA_HOME="$root/data"
export XDG_CONFIG_HOME="$root/config" XDG_CACHE_HOME="$root/cache" XDG_STATE_HOME="$root/state"
mkdir -p "$XDG_RUNTIME_DIR" "$root/samba" "$root/share/Quarter Notes/旧"
printf 'sample\n' > "$root/share/Quarter Notes/旧/Report #1.txt"
user=$(id -un)
port=$(python3 -c 'import socket
with socket.socket() as s:
    s.bind(("127.0.0.1", 0))
    print(s.getsockname()[1])')
cat > "$root/smb.conf" <<EOF
[global]
    interfaces = 127.0.0.1
    bind interfaces only = yes
    smb ports = $port
    disable netbios = yes
    security = user
    guest account = $user
    map to guest = Bad User
    workgroup = WORKGROUP
    lock directory = $root/samba
    state directory = $root/samba
    cache directory = $root/samba
    pid directory = $root/samba
    private dir = $root/samba
    ncalrpc dir = $root/samba
    load printers = no
    printcap name = /dev/null
    disable spoolss = yes
    log file = $root/samba/log
    read only = yes
    follow symlinks = no
[public]
    guest ok = yes
    guest only = yes
    path = $root/share
[private]
    valid users = $user
    path = $root/share
[denied]
    invalid users = $user
    path = $root/share
EOF
secret=$(openssl rand -hex 24)
printf '%s\n%s\n' "$secret" "$secret" | pdbedit -s "$root/smb.conf" -t -a "$user" > /dev/null
printf '%s' "$secret" > "$root/odyssey-smb-fixture"
setsid smbd -F --no-process-group -s "$root/smb.conf" --debug-stdout >"$root/server.log" 2>&1 &
pid=$!
python3 - "$port" <<'PY'
import socket, sys, time
for _ in range(100):
    try:
        with socket.create_connection(("127.0.0.1", int(sys.argv[1])), timeout=.1):
            break
    except OSError:
        time.sleep(.05)
else:
    sys.exit("Samba failed to start")
PY
kill -0 "$pid"
export ODYSSEY_SMB_PORT=$port ODYSSEY_SMB_USER=$user
timeout -k 5s 60s dbus-run-session -- "$binary" --ignored --exact places::location::smb::loopback_samba --nocapture
test -f "$root/passed" || { echo "No Samba test completed" >&2; exit 1; }
