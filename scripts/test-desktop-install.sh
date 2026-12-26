#!/usr/bin/env bash
# Work entirely in an isolated user profile, including the MIME registry.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked --example desktop-install --example desktop-release
installer=$(realpath "${CARGO_TARGET_DIR:-target}/debug/examples/desktop-install")
verifier=$(realpath "${CARGO_TARGET_DIR:-target}/debug/examples/desktop-release")
binary=$(realpath "${1:-${CARGO_TARGET_DIR:-target}/debug/odyssey}")
profile=$(mktemp -d)
trap 'rm -rf -- "$profile"' EXIT
export HOME="$profile/home with spaces" XDG_DATA_HOME="$profile/user data" XDG_CONFIG_HOME="$profile/config"
export XDG_CACHE_HOME="$profile/cache" XDG_STATE_HOME="$profile/state"
unset DBUS_SESSION_BUS_ADDRESS DISPLAY WAYLAND_DISPLAY
id=io.github.kochi_labs.Odyssey
mkdir -p "$XDG_CONFIG_HOME" "$XDG_DATA_HOME/applications"
printf '[Default Applications]\ninode/directory=other.desktop;\n' > "$XDG_CONFIG_HOME/mimeapps.list"
cp "$XDG_CONFIG_HOME/mimeapps.list" "$profile/original"
printf '[Desktop Entry]\nType=Application\nName=Other\nExec=true\n' > "$XDG_DATA_HOME/applications/other.desktop"
mkdir -p "$HOME/.local/bin"
printf '#!/bin/sh\ntouch "$HOME/unrelated-command-ran"\n' > "$HOME/.local/bin/odyssey"
chmod +x "$HOME/.local/bin/odyssey"
if "$installer" install --binary "$binary" 2>"$profile/error"; then exit 1; fi
grep -q 'unmanaged' "$profile/error"
"$installer" uninstall
test ! -e "$HOME/unrelated-command-ran"
mv "$HOME/.local/bin/odyssey" "$profile/unrelated"
touch "$XDG_DATA_HOME/icons"
if "$installer" install --binary "$binary" 2>"$profile/error"; then exit 1; fi
test ! -e "$XDG_DATA_HOME/applications/$id.desktop"
test ! -e "$HOME/.local/bin/odyssey"
mv "$XDG_DATA_HOME/icons" "$profile/blocked"
# A late database failure must leave the prior installation usable, even
# when the helper already wrote a cache before returning an error.
mkdir "$profile/tools"
cat > "$profile/tools/update-desktop-database" <<'HELPER'
#!/bin/sh
if [ ! -e "$HOME/refresh-failed" ]; then
    touch "$HOME/refresh-failed"
    exit 1
fi
touch "$HOME/refresh-retried"
HELPER
chmod +x "$profile/tools/update-desktop-database"
failed_refresh() {
    rm -f "$HOME/refresh-failed" "$HOME/refresh-retried"
    if PATH="$profile/tools:$PATH" "$installer" "$@" 2>"$profile/error"; then exit 1; fi
    grep -q 'desktop database refresh failed' "$profile/error"
    test -f "$HOME/refresh-retried"
}
failed_refresh install --binary "$binary"
test ! -e "$HOME/.local/bin/odyssey"
test ! -e "$XDG_DATA_HOME/applications/$id.desktop"
test ! -e "$HOME/.local/share/odyssey/desktop-install.json"
for pass in install upgrade; do
    "$installer" install --binary "$binary"
    desktop-file-validate "$XDG_DATA_HOME/applications/$id.desktop"
    appstreamcli validate --no-net "$XDG_DATA_HOME/metainfo/$id.metainfo.xml"
    cmp "$binary" "$HOME/.local/bin/odyssey"
    while read -r lang; do
        catalog="$HOME/.local/share/locale/$lang/LC_MESSAGES/odyssey.mo"
        msgfmt --check -o "$profile/reference.mo" "po/$lang.po"
        cmp "$profile/reference.mo" "$catalog"
    done < po/LINGUAS
    grep -Fq "$HOME/.local/bin/odyssey" "$XDG_DATA_HOME/dbus-1/services/$id.service"
    grep -Fq 'X-XFCE-Category=FileManager' "$XDG_DATA_HOME/xfce4/helpers/odyssey.desktop"
    test -s "$XDG_DATA_HOME/icons/hicolor/scalable/apps/$id.svg"
    cmp "$XDG_CONFIG_HOME/mimeapps.list" "$profile/original"
done
failed_refresh install --binary "$profile/unrelated"
cmp "$binary" "$HOME/.local/bin/odyssey"
"$installer" verify
# A locally edited translation must abort the whole upgrade before publication.
catalog="$HOME/.local/share/locale/de/LC_MESSAGES/odyssey.mo"
cp "$catalog" "$profile/original.mo"
printf 'local change' >> "$catalog"
if "$installer" install --binary "$binary" 2>"$profile/error"; then exit 1; fi
grep -q 'modified' "$profile/error"
cmp "$binary" "$HOME/.local/bin/odyssey"
mv "$profile/original.mo" "$catalog"
launcher="$XDG_DATA_HOME/applications/$id.desktop"
cp "$launcher" "$profile/saved"
echo '# Local modification' >> "$launcher"
if "$installer" uninstall 2>"$profile/error"; then exit 1; fi
grep -q 'modified' "$profile/error"
test -x "$HOME/.local/bin/odyssey"
mv "$profile/saved" "$launcher"
mkdir -p "$XDG_CONFIG_HOME/odyssey"
printf 'other.desktop;' > "$XDG_CONFIG_HOME/odyssey/previous-folder-default"
printf '[Default Applications]\ninode/directory=%s.desktop;\n' "$id" > "$XDG_CONFIG_HOME/mimeapps.list"
provider="$XDG_DATA_HOME/dbus-1/services/org.freedesktop.FileManager1.service"
cat > "$provider" <<SERVICE
# Managed by Odyssey desktop integration
[D-BUS Service]
Name=org.freedesktop.FileManager1
Exec="$HOME/.local/bin/odyssey" --file-manager1-service
SERVICE
cp "$provider" "$profile/provider"
cp "$XDG_CONFIG_HOME/mimeapps.list" "$profile/managed"
failed_refresh uninstall
"$installer" verify
cmp "$binary" "$HOME/.local/bin/odyssey"
cmp "$profile/provider" "$provider"
cmp "$profile/managed" "$XDG_CONFIG_HOME/mimeapps.list"
test -f "$XDG_CONFIG_HOME/odyssey/previous-folder-default"
"$installer" uninstall
"$installer" uninstall
test ! -e "$provider"
while read -r lang; do
    test ! -e "$HOME/.local/share/locale/$lang/LC_MESSAGES/odyssey.mo"
done < po/LINGUAS
test ! -e "$HOME/.local/bin/odyssey"
test ! -e "$XDG_DATA_HOME/applications/$id.desktop"
test ! -e "$XDG_DATA_HOME/dbus-1/services/$id.service"
test ! -e "$XDG_DATA_HOME/xfce4/helpers/odyssey.desktop"
test -f "$XDG_DATA_HOME/applications/other.desktop"
cmp "$XDG_CONFIG_HOME/mimeapps.list" "$profile/original"
"$installer" stage --binary "$binary" --destdir "$profile/system"
grep -Fq 'Exec="/usr/bin/odyssey" --desktop %U' "$profile/system/usr/share/applications/$id.desktop"
test ! -e "$profile/system/usr/share/dbus-1/services/org.freedesktop.FileManager1.service"
"$installer" stage --flatpak --binary "$binary" --destdir "$profile/app"
"$verifier" verify-payload fedora-rpm "$profile/system/usr/bin/odyssey"
"$verifier" verify-payload flatpak "$profile/app/bin/odyssey"
grep -Fxq 'Exec=odyssey --gapplication-service' "$profile/app/share/dbus-1/services/$id.service"
grep -Fxq 'Exec=odyssey --desktop %U' "$profile/app/share/applications/$id.desktop"
test ! -e "$profile/app/share/xfce4"
while read -r lang; do
    cmp "$profile/system/usr/share/locale/$lang/LC_MESSAGES/odyssey.mo" "$profile/app/share/locale/$lang/LC_MESSAGES/odyssey.mo"
done < po/LINGUAS
