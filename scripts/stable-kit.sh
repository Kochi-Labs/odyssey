#!/usr/bin/env bash
# Assemble privately, then check a detached signature with a reviewer-supplied
# public keyring. No signing key, tag, upload or network access is needed here.
set -euo pipefail
export LC_ALL=C CARGO_NET_OFFLINE=true
umask 077
die() { echo "$*" >&2; exit 1; }
usage() {
    echo "Usage: $0 prepare INPUT NEW_DIRECTORY" >&2
    echo "       $0 verify KIT DETACHED_SIGNATURE TRUSTED_KEYRING PRIMARY_FINGERPRINT" >&2
    exit 2
}
[[ $# -ge 1 ]] || usage
case $1 in
    prepare) [[ $# == 3 ]] || usage ;;
    verify) [[ $# == 5 ]] || usage ;;
    *) usage ;;
esac
[[ -d $2 && ! -L $2 ]] || die "Expected a regular directory"
input=$(realpath -- "$2")
if [[ $1 == prepare ]]; then
    [[ ! -e $3 && ! -L $3 ]] || die "Use a new destination"
    dest=$(realpath -m -- "$3")
else
    signature=$(realpath -e -- "$3")
    keyring=$(realpath -e -- "$4")
    key=${5^^}
    [[ $key =~ ^[A-F0-9]{40}$|^[A-F0-9]{64}$ ]] || die "Expected full primary key fingerprint"
fi
cd "$(dirname "$0")/.."
version=$(cargo pkgid --locked -p odyssey | awk -F"[#@]" '{print $NF}')
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "Stable kit requires a final version"
revision=$(git rev-parse HEAD)
check_source() {
    [[ $(git rev-parse HEAD) == "$revision" && -z $(git status --porcelain) ]] ||
        die "Run in a clean, frozen release checkout. Keep output outside it."
}
check_source
grep -F "<release version=\"$version\"" data/io.github.kochi_labs.Odyssey.metainfo.xml | grep -Fq 'type="stable"' ||
    die "AppStream must describe the stable version"
if [[ $1 == prepare ]]; then
    mkdir -p -- "$(dirname "$dest")"
    work=$(mktemp -d "$(dirname "$dest")/.odyssey.XXXXXXXX")
else
    work=$(mktemp -d)
fi
trap 'rm -rf -- "$work"' EXIT
git ls-files -z | sort -z | xargs -0 sha256sum > "$work/SOURCE.sha256"
source_hash=$(sha256sum < "$work/SOURCE.sha256" | cut -d' ' -f1)
lock_hash=$(sha256sum <Cargo.lock | cut -d' ' -f1)
archive="odyssey-$version.tar.gz"
git archive --prefix="odyssey-$version/" "$revision" | gzip -n > "$work/$archive"
printf '%s\n' "$revision" >"$work/REVISION"
cargo metadata --locked --all-features --format-version 1 --filter-platform x86_64-unknown-linux-gnu |
    jq -er '.packages | sort_by(.name,.version) | .[] |
      [.name,.version,(.license // error("missing license")), (.source // "workspace")] | @tsv' >"$work/DEPENDENCIES.tsv"
cp LICENSE "$work/LICENSE"
inputs=(release.json RELEASE.md NOTICES.txt)
derived=(SOURCE.sha256 REVISION DEPENDENCIES.tsv LICENSE "$archive")
if [[ $1 == prepare ]]; then
    kit=$work/kit
    mkdir "$kit"
    for file in "${inputs[@]}"; do
        [[ -f $input/$file && ! -L $input/$file ]] || die "Missing input $file"
        cp -- "$input/$file" "$kit/$file"
    done
    [[ -d $input/packages && ! -L $input/packages ]] || die "Missing packages"
    cp -a -- "$input/packages" "$kit/packages"
    for file in "${derived[@]}"; do cp "$work/$file" "$kit/"; done
else
    kit=$input
    # The configured keyring and fingerprint must come from an independent source.
    [[ -f $kit/SHA256SUMS && ! -L $kit/SHA256SUMS ]] || die "Missing checksum list"
    cp "$kit/SHA256SUMS" "$work/signed-list"
    gpgv --status-fd 1 --keyring "$keyring" "$signature" "$work/signed-list" > "$work/signature"
    awk -v key="$key" '$2=="VALIDSIG" && $NF==key {ok=1} END {exit !ok}' "$work/signature" ||
        die "Signature does not match approved primary key"
fi
shopt -s nullglob dotglob
entries=("$kit"/*)
count=$((${#inputs[@]} + ${#derived[@]} + 1))
if [[ $1 == verify ]]; then count=$((count + 1)); fi
(( ${#entries[@]} == count )) || die "Unexpected kit contents"
for file in "${inputs[@]}" "${derived[@]}"; do
    [[ -s $kit/$file && -f $kit/$file && ! -L $kit/$file ]] || die "Invalid $file"
done
for file in "${derived[@]}"; do cmp "$work/$file" "$kit/$file"; done
jq -e --arg source "$source_hash" --arg lock "$lock_hash" \
    '.source == $source and .lock == $lock' "$kit/release.json" >/dev/null
cargo run --quiet --locked --example desktop-release -- verify-packages "$kit/packages" "$kit/release.json"
(cd "$kit" && sha256sum -- "${inputs[@]}" "${derived[@]}" packages/*) >"$work/expected"
check_source
if [[ $1 == prepare ]]; then
    cp "$work/expected" "$kit/SHA256SUMS"
    mv -Tn -- "$kit" "$dest"
    [[ ! -e $kit ]] || die "Destination appeared during preparation"
    echo "Unsigned private kit prepared. Review and sign SHA256SUMS separately."
else
    cmp "$work/expected" "$work/signed-list"
    cmp "$work/signed-list" "$kit/SHA256SUMS"
    echo "Verified signed inventory. Package signatures, desktop reports and release approvals remain separate."
fi
