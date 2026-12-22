# Translating Odyssey

English is the source and fallback language. German, Spanish, French and Malayalam
have partial interface coverage. The catalogs include search, command labels and
the storage status bar. The storage messages still need native-speaker and
in-window review. The catalog counts cover only messages marked in the source.

1. Import `tr`, `plural`, `context` or `mark` from `crate::i18n`. GNU gettext
   0.26 can miss calls written with a module prefix. Mark whole messages and
   add a `// Translators:` comment immediately above an ambiguous string.
   Keep action IDs, filenames and command arguments unchanged.
2. From the project root, run `scripts/check-i18n.sh --update` with GNU gettext
   0.26 or later. Inspect the template diff. The footer check compares unique
   source literals against marked messages and a list of internal strings.
   Check the remaining interface manually for missing calls.
3. Merge the template into each affected catalog, for example with
   `msgmerge --update --backup=none --no-wrap po/ml.po po/odyssey.pot`.
   Review fuzzy matches before clearing the flag. Preserve each placeholder
   exactly once per occurrence in the source. Reorder placeholders as needed.
   In the selection message, choose the form using `{selected}`.
4. Run `scripts/check-i18n.sh` with Python 3 and gettext installed. Run
   `cargo test --locked --bin odyssey translated_` with a non-C UTF-8 locale
   available. Inspect the installed application for clipped text and accessible
   labels. Check zero, one and multiple items, unknown and full drives,
   read-only mounts and the menu toggle.
