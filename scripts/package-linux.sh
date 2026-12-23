#!/usr/bin/env bash
# Build on the distribution and architecture you intend to ship.
set -euo pipefail
case "${1:-}" in
    deb|rpm|flatpak) format=$1 ;;
    *) echo "Usage: $0 deb|rpm|flatpak [output-directory]" >&2; exit 2 ;;
esac
mkdir -p "${2:-target/packages}"
output=$(realpath "${2:-target/packages}")
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct)}
version=$(cargo pkgid -p odyssey | awk -F"[#@]" '{print $NF}')
id=io.github.kochi_labs.Odyssey
features=()
full=0
case "${ODYSSEY_PACKAGE_PROFILE:-default}" in
    default) ;;
    full)
        if [[ "$format" == flatpak ]]; then
            echo "The full native profile needs a separately qualified Flatpak runtime." >&2
            exit 2
        fi
        full=1
        features=(--features content-index,terminal-panel)
        ;;
    *) echo "ODYSSEY_PACKAGE_PROFILE must be default or full" >&2; exit 2 ;;
esac
cargo build --release --locked --bin odyssey "${features[@]}"
if [[ "$format" == flatpak ]]; then
    # A file manager needs access to home files and GVfs. Do not grant
    # unrestricted host filesystem or session bus access.
    arch=$(flatpak --default-arch)
    runtime=org.gnome.Platform/$arch/50
    flatpak info "$runtime" >/dev/null
    mkdir -p "$work/app/files"
    cargo run --locked --example desktop-install -- stage --binary "${CARGO_TARGET_DIR:-target}/release/odyssey" --flatpak --destdir "$work/app/files"
    cargo run --locked --example desktop-release -- verify-payload flatpak "$work/app/files/bin/odyssey"
    cat > "$work/app/metadata" <<EOF
[Application]
name=$id
runtime=$runtime
sdk=org.gnome.Sdk/$arch/50
EOF
    flatpak build --runtime --unshare=network "$work/app" /app/bin/odyssey --version
    flatpak build-finish --command=odyssey --share=ipc --socket=wayland --socket=fallback-x11 \
        --device=dri --filesystem=home --filesystem=xdg-run/gvfsd --talk-name='org.gtk.vfs.*' "$work/app"
    flatpak build-export --timestamp="$(date -u -d "@$SOURCE_DATE_EPOCH" +%FT%TZ)" "$work/repo" "$work/app" stable
    flatpak build-bundle "$work/repo" "$output/odyssey-$version-$arch.flatpak" "$id" stable
    exit
fi
cargo run --locked --example desktop-install -- stage --binary "${CARGO_TARGET_DIR:-target}/release/odyssey" --destdir "$work/root"
target=debian-deb
if [[ "$format" == rpm ]]; then target=fedora-rpm; fi
cargo run --locked --example desktop-release -- verify-payload "$target" "$work/root/usr/bin/odyssey"
install -Dm644 LICENSE "$work/root/usr/share/doc/odyssey/copyright"
if [[ "$format" == rpm ]]; then
    rpmbuild -bb --define "odyssey_full $full" --define "_tmppath $work" --define "_topdir $work/rpm" --define "_rpmdir $output" \
        --define "odyssey_stage $work/root" --define "odyssey_version $version" packaging/odyssey.spec
else
    arch=$(dpkg --print-architecture)
    # Ask the target distro for symbol-level dependencies when possible.
    # For cross-distro previews, at least enforce the actual glibc floor.
    if [[ -s /var/lib/dpkg/status ]]; then
        mkdir "$work/debian"
        printf 'Source: odyssey\nSection: utils\n' > "$work/debian/control"
        depends=$(cd "$work" && dpkg-shlibdeps -O root/usr/bin/odyssey)
        depends=${depends#shlibs:Depends=}
    else
        minimum=$(readelf --version-info "$work/root/usr/bin/odyssey" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1)
        depends="libgtk-4-1, libglib2.0-0t64 | libglib2.0-0, libc6 (>= ${minimum#GLIBC_}), libgcc-s1"
    fi
    if ((full)); then
        # VTE is first loaded on demand, so dpkg-shlibdeps cannot infer it.
        depends+=", libvte-2.91-gtk4-0"
        if [[ ! -s /var/lib/dpkg/status ]]; then depends+=", libsqlite3-0"; fi
    fi
    mkdir "$work/root/DEBIAN"
    cat > "$work/root/DEBIAN/control" <<EOF
Package: odyssey
Version: $version-1
Architecture: $arch
Section: utils
Priority: optional
Maintainer: ${DEB_MAINTAINER:-Kochi Labs}
Depends: $depends
Recommends: gvfs, gvfs-backends
Description: Native GTK file manager for local folders and network shares
EOF
    dpkg-deb --root-owner-group --build "$work/root" "$output/odyssey_${version}-1_${arch}.deb"
fi
