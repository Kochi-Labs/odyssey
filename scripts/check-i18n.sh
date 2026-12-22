#!/usr/bin/env bash
# Run with GNU gettext 0.26+ and Python 3. --update rewrites only the template.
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
filesystem::free,filesystem::readonly
filesystem::readonly
id::filesystem
linux
odyssey-status
odyssey-summary
selection measurement worker panicked
standard::name,standard::type,standard::size,standard::is-symlink,access::can-read,unix::is-mountpoint,id::filesystem
unix::is-mountpoint
{bytes}
{count}
{files}
{items}
{selected}
{size}
{space}
EOF
# Keep the template stable across machines and extraction dates.
sed '/^"POT-Creation-Date:/d' "$tmp/messages" > "$tmp/template"
if [[ ${1:-} == --update ]]; then
    cp "$tmp/template" po/odyssey.pot
    exit
fi
diff -u po/odyssey.pot "$tmp/template"
while read -r lang; do
    msgfmt --check --check-accelerators=_ --statistics -o "$tmp/$lang.mo" "po/$lang.po"
    msgcmp --no-fuzzy-matching "po/$lang.po" po/odyssey.pot
done < po/LINGUAS

# Runtime substitutions require exact named tokens, even if a translator
# dropped the rust-format flag or added a valid Rust format specifier.
python3 - "$tmp"/*.mo <<'PY'
import gettext, re, sys

def placeholders(text):
    return sorted(re.findall(r'\{[a-z_]+\}|[{}]', text))

for path in sys.argv[1:]:
    with open(path, 'rb') as stream:
        for key, translated in gettext.GNUTranslations(stream)._catalog.items():
            source = key[0] if isinstance(key, tuple) else key
            if source and placeholders(source) != placeholders(translated):
                sys.exit(f'{path}: placeholder mismatch for {key!r}: {translated!r}')
PY
