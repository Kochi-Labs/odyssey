#!/usr/bin/env bash
# Check integrity handling without signing or publishing a package.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
version=$(cargo pkgid --locked -p odyssey | awk -F"[#@]" '{print $NF}')
kit="$work/kit"
mkdir "$kit"
files=(BUILD.txt DEPENDENCIES.tsv LICENSE PREVIEW.md "odyssey-$version.tar.gz" "odyssey-${version/-/\~}-1.fc44.x86_64.rpm")
for file in "${files[@]}"; do printf 'test %s\n' "$file" >"$kit/$file"; done
(cd "$kit" && sha256sum -- "${files[@]}" >SHA256SUMS)
verify() { scripts/preview-kit.sh verify "$kit"; }
reject() {
    if verify >/dev/null 2>&1; then
        echo "Accepted $1" >&2
        exit 1
    fi
}
verify
ln -s "$work/missing" "$work/dangling"
if scripts/preview-kit.sh build "$work/dangling" >"$work/refusal" 2>&1; then exit 1; fi
grep -q "symbolic link" "$work/refusal"
ln -s "$kit" "$work/link"
if scripts/preview-kit.sh verify "$work/link" >/dev/null 2>&1; then exit 1; fi
mv "$kit/BUILD.txt" "$work/"
reject 'missing build information'
ln -s "$work/BUILD.txt" "$kit/BUILD.txt"
reject 'symlink'
mv -Tf "$work/BUILD.txt" "$kit/BUILD.txt"
touch "$kit/.extra"
reject 'unexpected hidden file'
mv "$kit/.extra" "$work/"
verify
echo changed >>"$kit/LICENSE"
reject 'changed license'
sed -i '/LICENSE/d' "$kit/SHA256SUMS"
reject 'incomplete manifest'
echo 'Checked missing, redirected, additional, changed and unlisted files.'
