#!/usr/bin/env bash
# Run with GNU gettext 0.26+ and rustc. --update rewrites only the template.
set -euo pipefail
cd "$(dirname "$0")/.."
export LC_ALL=C.UTF-8
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
mapfile -t sources < <(find src -name '*.rs' ! -path '*/tests/*' ! -name tests.rs | sort)
extract=(xgettext --language=Rust --from-code=UTF-8 --no-wrap --no-location --package-name=odyssey)
keywords=(--keyword --keyword=tr --keyword=mark --keyword=context:1c,2 --keyword=plural:1,2)
"${extract[@]}" "${keywords[@]}" --add-comments=Translators: -o "$tmp/messages" "${sources[@]}"
grep -q '^msgid "_Containing text"$' "$tmp/messages"
"${extract[@]}" "${keywords[@]}" --force-po -o "$tmp/menu" src/files/view.rs
grep -q '^msgid "Show Status Bar"$' "$tmp/menu" || {
    echo 'Missing translated Show Status Bar menu item in src/files/view.rs' >&2
    exit 1
}

# Compare every production footer literal to the marked messages, including
# plural forms. Keep identifiers and programmer diagnostics out of catalogs.
for file in src/footer.rs src/footer/*.rs; do
    sed '/^mod tests {$/,$d' "$file" > "$tmp/${file##*/}"
done
"${extract[@]}" --extract-all -o "$tmp/all" "$tmp"/*.rs
"${extract[@]}" "${keywords[@]}" -o "$tmp/marked" "$tmp"/*.rs
ids() {
    sed -En 's/^msgid(_plural)? "(.+)"$/\2/p' "$1" | sort -u
}
comm -23 <(ids "$tmp/all") <(ids "$tmp/marked") > "$tmp/unmarked"
diff -u - "$tmp/unmarked" <<'EOF'
.
..
accessories-calculator-symbolic
devtmpfs
filesystem::free,filesystem::size,filesystem::used,filesystem::readonly,filesystem::type
filesystem::readonly
heading
id::filesystem
linux
odyssey-status
odyssey-storage
odyssey-summary
ramfs
selection measurement worker panicked
standard::name,standard::type,standard::size,standard::is-symlink,access::can-read,unix::is-mountpoint,id::filesystem
storage
tmpfs
unix::is-mountpoint
{bytes}
{count}
{files}
{items}
{selected}
{size}
{space}
—
EOF
# Keep the template stable across machines and extraction dates.
sed '/^"POT-Creation-Date:/d' "$tmp/messages" > "$tmp/template"
if [[ ${1:-} == --update ]]; then
    cp "$tmp/template" po/odyssey.pot
    exit
fi
diff -u po/odyssey.pot "$tmp/template"
# msgcmp keys plural pairs by their singular alone. Compare both source forms.
plural_keys() {
    msgcat --no-wrap --sort-output "$1" | sed -n '/^msgid /h; /^msgid_plural /{H;x;p;}'
}
plural_keys po/odyssey.pot > "$tmp/template.plurals"
while read -r lang; do
    msgfmt --check --check-accelerators=_ --statistics -o "$tmp/$lang.mo" "po/$lang.po"
    msgcmp --no-fuzzy-matching "po/$lang.po" po/odyssey.pot
    plural_keys "po/$lang.po" > "$tmp/$lang.plurals"
    diff -u "$tmp/template.plurals" "$tmp/$lang.plurals"
done < po/LINGUAS

# Runtime substitutions require exact named tokens, even if a translator
# dropped the rust-format flag or added a valid Rust format specifier.
rustc --edition=2024 scripts/check-i18n.rs -o "$tmp/check-i18n"
"$tmp/check-i18n" "$tmp"/*.mo
