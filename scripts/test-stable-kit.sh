#!/usr/bin/env bash
# Offline wiring tests only. No real packages, signing material or signatures.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
src=$work/repo
kit=$work/candidate
inputs=$work/inputs
mkdir -p "$src"/{data,scripts} "$inputs/packages" "$work/bin"
cp scripts/stable-kit.sh "$src/scripts"
printf 'license\n' >"$src/LICENSE"
printf 'fixture\n' >"$src/Cargo.lock"
printf '<release version="1.0.0" date="2026-01-01" type="stable"/>\n' >"$src/data/io.github.kochi_labs.Odyssey.metainfo.xml"
# The Rust verifier has independent tests covering all seven package targets.
cat >"$work/bin/cargo" <<'STUB'
#!/usr/bin/env bash
case $1 in
    pkgid) echo "odyssey@${FIXTURE_VERSION:-1.0.0}" ;;
    metadata) echo '{"packages":[{"name":"fixture","version":"1","license":"MIT"}]}' ;;
    run) [[ $* == *'verify-packages '* && -f ${8}/fixture ]] ;;
    *) exit 2 ;;
esac
STUB
chmod +x "$work/bin/cargo"
export PATH="$work/bin:$PATH"
cd "$src"
git init -q
git add Cargo.lock LICENSE data scripts
git -c user.name=Fixture -c user.email=test@example.invalid -c commit.gpgsign=false commit -qm fixture
printf 'release notes\n' >"$inputs/RELEASE.md"
printf 'licenses\n' >"$inputs/NOTICES.txt"
printf 'sample\n' >"$inputs/packages/fixture"
hash=$(git ls-files -z | LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum | cut -d' ' -f1)
lock=$(sha256sum <Cargo.lock | cut -d' ' -f1)
printf '{"source":"%s","lock":"%s"}\n' "$hash" "$lock" >"$inputs/release.json"
reject() {
    if scripts/stable-kit.sh "$@" >"$work/log" 2>&1; then
        echo "Unexpectedly accepted $1" >&2
        exit 1
    fi
}
FIXTURE_VERSION=1.0.0-rc.1 reject prepare "$inputs" "$kit"
printf 'change' >>Cargo.lock
reject prepare "$inputs" "$kit"
printf 'fixture\n' >Cargo.lock
mv "$inputs/RELEASE.md" "$work/notes"
ln -s "$work/notes" "$inputs/RELEASE.md"
reject prepare "$inputs" "$kit"
mv -Tf "$work/notes" "$inputs/RELEASE.md"
scripts/stable-kit.sh prepare "$inputs" "$kit"
(cd "$kit" && sha256sum --check --quiet SHA256SUMS)
reject prepare "$inputs" "$kit"
touch "$work/invalid.sig" "$work/empty.gpg"
reject verify "$kit" "$work/invalid.sig" "$work/empty.gpg" '0000000000000000000000000000000000000000'
echo 'Verified prerelease, dirty checkout, symlink, inventory, existing output and invalid signature checks.'
