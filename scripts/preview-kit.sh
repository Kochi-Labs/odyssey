#!/usr/bin/env bash
# A local Fedora dry run. This script has no credentials or publication path.
set -euo pipefail
export LC_ALL=C
die() { printf '%s\n' "$*" >&2; exit 1; }
[[ $# == 2 ]] || die "Usage: $0 build|verify DIRECTORY"
[[ ! -L $2 ]] || die "Choose a directory without a symbolic link"
out=$(realpath -m -- "$2")
cd "$(dirname "$0")/.."
version=$(cargo pkgid --locked -p odyssey | awk -F"[#@]" '{print $NF}')
base=odyssey-$version
rpm=odyssey-${version/-/\~}-1.fc44.x86_64.rpm
files=(BUILD.txt DEPENDENCIES.tsv LICENSE PREVIEW.md "$base.tar.gz" "$rpm")

# Recompute the complete expected list. Never read paths supplied by a manifest.
verify() (
    cd "$1"
    shopt -s nullglob dotglob
    entries=(*)
    (( ${#entries[@]} == ${#files[@]} + 1 )) || die "Unexpected file count"
    for entry in "${files[@]}" SHA256SUMS; do
        [[ -s $entry && -f $entry && ! -L $entry ]] || die "Missing or unsafe file: $entry"
    done
    sha256sum -- "${files[@]}" | cmp - SHA256SUMS || die "Manifest mismatch"
    printf 'Checked %d file hashes. Signer identity requires separate verification.\n' "${#files[@]}"
)
case "$1" in
    verify) verify "$out"; exit ;;
    build) ;;
    *) die "Expected build or verify" ;;
esac

[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+-alpha\.[0-9]+$ ]] || die "Expected a numbered alpha build"
[[ ! -e $out && ! -L $out ]] || die "Choose a new output directory"
[[ $(rpm -E '%{fedora}-%{_arch}') == 44-x86_64 ]] || die "Requires Fedora 44 x86_64"
revision=$(git rev-parse HEAD)
clean() {
    [[ $(git rev-parse HEAD) == "$revision" ]] || die "Revision changed"
    [[ -z $(git status --porcelain) ]] || die "Requires a clean checkout"
}
clean
mkdir -p "$(dirname "$out")"
work=$(mktemp -d "$(dirname "$out")/.odyssey.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
kit="$work/kit"
mkdir "$kit" "$work/root"
export SOURCE_DATE_EPOCH=$(git log -1 --format=%ct "$revision")
export ODYSSEY_PACKAGE_PROFILE=default
scripts/package-linux.sh rpm "$work/packages"
cp "$work/packages/x86_64/$rpm" "$kit/"
rpmkeys --checksig --nosignature "$kit/$rpm"
[[ $(rpm -qp --qf '%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}.rpm' "$kit/$rpm") == "$rpm" ]]
rpm2cpio "$kit/$rpm" | (cd "$work/root" && cpio --quiet -idm --no-absolute-filenames)
binary="$work/root/usr/bin/odyssey"
[[ $(rpm -qp --qf '%{BUILDHOST}' "$kit/$rpm") == odyssey-builder ]] || die "Unexpected build host"
if grep -aFq -- "$HOME/" "$binary"; then die "Private builder path in binary"; fi
cargo run --locked --example desktop-release -- verify-payload fedora-rpm "$binary"
[[ $("$binary" --version) == "Odyssey $version" ]]
grep -Fq "<release version=\"$version\"" "$work/root/usr/share/metainfo/io.github.kochi_labs.Odyssey.metainfo.xml"
grep -Fq "# Odyssey $version" docs/preview.md
cp LICENSE "$kit/"
cp docs/preview.md "$kit/PREVIEW.md"
git archive --prefix="$base/" "$revision" | gzip -n >"$kit/$base.tar.gz"
cargo metadata --locked --format-version 1 --filter-platform x86_64-unknown-linux-gnu |
    jq -er '.packages | sort_by(.name,.version) | .[] |
      [.name,.version,(.license // error("missing license")), (.source // "workspace")] | @tsv' >"$kit/DEPENDENCIES.tsv"
{
    echo "Local review only. Unsigned preview. Default features."
    echo "Revision $revision"
    echo "Tree $(git rev-parse "$revision^{tree}")"
    sha256sum Cargo.lock
    echo "Installed executable SHA256 $(sha256sum "$binary" | cut -d" " -f1)"
    rustc -Vv
    cargo -V
    rpm -q fedora-release-common gtk4 glib2 glibc
    echo "RPM dependencies"
    rpm -qpR "$kit/$rpm" | sort
} >"$kit/BUILD.txt"
(cd "$kit" && sha256sum -- "${files[@]}" >SHA256SUMS)
verify "$kit"
clean
mv -Tn "$kit" "$out"
[[ ! -e $kit ]] || die "Output appeared while building"
echo "Local review kit saved in $out"
