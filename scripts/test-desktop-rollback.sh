#!/usr/bin/env bash
# Rehearse a closed-profile downgrade with two builds. Never read user data.
set -euo pipefail
umask 077
if [[ $# != 4 ]]; then
    echo "usage: $0 OLD_INSTALLER OLD_BINARY NEW_INSTALLER NEW_BINARY" >&2
    exit 2
fi
for artifact in "$@"; do
    test -f "$artifact" && test -x "$artifact" || exit 2
done
if cmp -s "$2" "$4"; then
    echo "Provide distinct original and upgraded builds" >&2
    exit 2
fi
profile=$(mktemp -d)
trap 'rm -rf -- "$profile"' EXIT
export HOME="$profile/home" XDG_DATA_HOME="$profile/data" XDG_CONFIG_HOME="$profile/config"
export XDG_CACHE_HOME="$profile/cache" XDG_STATE_HOME="$profile/state"
unset DBUS_SESSION_BUS_ADDRESS DISPLAY WAYLAND_DISPLAY
records="$XDG_DATA_HOME/odyssey/starred"
mkdir -p "$HOME" "$records" "$XDG_CONFIG_HOME"
printf '[Default Applications]\ninode/directory=other.desktop;\n' > "$XDG_CONFIG_HOME/mimeapps.list"
cp "$XDG_CONFIG_HOME/mimeapps.list" "$profile/handler"

# The installer owns integration files, never the annotation store. These
# fixtures simulate a closed app before and after a successful v2 edit.
key() { printf '%s' "$1" | sha256sum | cut -d' ' -f1; }
first=file:///fixture-a
second=file:///fixture-b
printf 'odyssey-star-v1\n3\nTravel\n%s' "$first" > "$records/$(key "$first")"
"$1" install --binary "$2"
cmp "$2" "$HOME/.local/bin/odyssey"
cp -a "$records" "$profile/pre-upgrade"
cp -a "$HOME/.local" "$profile/old-install"
cp -a "$XDG_DATA_HOME" "$profile/old-data"

"$3" install --binary "$4"
cmp "$4" "$HOME/.local/bin/odyssey"
diff -r "$profile/pre-upgrade" "$records"
test -s "$HOME/.local/share/locale/de/LC_MESSAGES/odyssey.mo"
printf 'odyssey-annotation-v2\n1\n1:2:3\n4\nEdited\n%s' "$first" > "$records/$(key "$first")"
printf 'odyssey-annotation-v2\n0\n1:2:4\n5\nNew\n%s' "$second" > "$records/$(key "$second")"
cp -a "$records" "$profile/export"
diff -r "$records" "$profile/export"

# Use the installer that knows the upgraded manifest before restoring the
# original version. Keep new edits outside the old application's data root.
"$3" uninstall
diff -r "$records" "$profile/export"
mv "$records" "$profile/post-upgrade"
cp -a "$profile/pre-upgrade" "$records"
"$1" install --binary "$2"
cmp "$2" "$HOME/.local/bin/odyssey"
cmp "$profile/handler" "$XDG_CONFIG_HOME/mimeapps.list"
diff -r "$profile/old-data" "$XDG_DATA_HOME"
# Empty locale directories can remain. Compare every installed file by path
# and content, including the original manifest.
inventory() {
    (cd "$1" && find . -type f -print0 | LC_ALL=C sort -z | xargs -0 -r sha256sum)
}
inventory "$profile/old-install" > "$profile/before"
inventory "$HOME/.local" > "$profile/after"
cmp "$profile/before" "$profile/after"
diff -r "$profile/export" "$profile/post-upgrade"
echo "Rollback restored original files and handler and preserved both v2 edits"
