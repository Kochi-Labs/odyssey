#!/usr/bin/env bash
set -euo pipefail

for tool in cargo python3 openssl ssh ssh-keygen rclone setpriv timeout dbus-run-session; do
    command -v "$tool" >/dev/null || { echo "Missing network test dependency: $tool" >&2; exit 1; }
done

# Build before replacing HOME. Each case gets its own bus and GVfs daemon.
binary=$(cargo test --locked --bin odyssey --no-run --message-format=json-render-diagnostics |
    python3 -c 'import json, sys
[test] = [record["executable"] for record in map(json.loads, sys.stdin) if record.get("executable")]
print(test)')
umask 077
root=$(mktemp -d)
cleanup() {
    chmod 700 "$root/sftp/share/denied" "$root/writable/share/denied" 2>/dev/null || true
    rm -rf "$root"
}
trap cleanup EXIT
if [[ -n ${WAYLAND_DISPLAY:-} && $WAYLAND_DISPLAY != /* ]]; then
    export WAYLAND_DISPLAY="$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
fi
export XAUTHORITY="${XAUTHORITY:-$HOME/.Xauthority}"
export GTK_A11Y=none GSETTINGS_BACKEND=memory GDK_DEBUG=no-portals LC_ALL=C.UTF-8
unset SSH_AUTH_SOCK GIO_USE_VFS
# OpenSSH consults the account database for ~/.ssh even with HOME overridden.
cat > "$root/ssh" <<'SSH'
#!/bin/sh
exec /usr/bin/ssh -F /dev/null -o NoHostAuthenticationForLocalhost=no -o GlobalKnownHostsFile=/dev/null -o UserKnownHostsFile="$HOME/known_hosts" \
    -o StrictHostKeyChecking=yes -o PubkeyAuthentication=no "$@"
SSH
chmod 700 "$root/ssh"
export PATH="$root:$PATH"
for scheme in davs sftp writable missing; do
    export HOME="$root/$scheme" ODYSSEY_NETWORK_TEST=$scheme
    export XDG_RUNTIME_DIR="$HOME/runtime" XDG_DATA_HOME="$HOME/data" XDG_CONFIG_HOME="$HOME/config"
    export XDG_CACHE_HOME="$HOME/cache" XDG_STATE_HOME="$HOME/state"
    mkdir -pm700 "$XDG_RUNTIME_DIR" "$HOME/share"
    touch "$HOME/odyssey-network-fixture"
    case "$scheme" in
        sftp|writable)
            ssh-keygen -q -t ed25519 -N '' -f "$HOME/key"
            mkdir -p "$HOME/share/denied/nested" "$HOME/share/large"
            touch "$HOME/share/large"/{1..2000}
            echo 'sample' > "$HOME/share/Quarter Notes.txt"
            chmod 000 "$HOME/share/denied" ;;
        davs) openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=127.0.0.1 \
            -addext subjectAltName=IP:127.0.0.1 -keyout "$HOME/key" -out "$HOME/cert" 2>/dev/null
            openssl x509 -in "$HOME/cert" -noout -fingerprint -sha1 | cut -d= -f2 > "$HOME/fingerprint" ;;
        missing) export GIO_USE_VFS=local ;;
    esac
    echo "Testing $scheme"
    timeout -k 5s 60s dbus-run-session -- "$binary" --ignored --exact places::location::network::authenticated_shares --nocapture
    test -f "$HOME/passed" || { echo "No $scheme test completed" >&2; exit 1; }
done
