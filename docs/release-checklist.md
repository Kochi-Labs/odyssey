# Release decision

Follow the [stable 1.0 implementation plan](stable-1.0.md), record results in the [work tracker](stable-1.0.csv) and use the [private kit procedure](stable-build.md) before promotion.

**Hold general release.** The [earlier qualification report](qualification-2026-12-22.md) records development results. Check each item against a single release revision before publishing. Use disposable accounts and test files.

## Build and correctness

- [ ] Freeze a clean integration revision. Record the input tree, lockfile, compiler, enabled features, GTK version and package hashes.
- [ ] Run formatting, dependency graph, strict Clippy, default and all-feature tests, including private GTK sessions and required native fixtures. Check the test counts and each environment-gated workload.
- [ ] Test the two optional features independently. Confirm the CLI works without a desktop, reports the compiled features, and contains no user data.
- [ ] Run `scripts/check-i18n.sh` with gettext 0.26 or later. Review translated layouts, mnemonics, focus, accessibility and right-to-left navigation.

## Workflows

- [ ] Open a large folder in two windows. Confirm no content, index, annotation, terminal or extension work in idle Details. Search visible text, rebuild while browsing, pause and cancel. Delete the index, restart and compare the exact results with plain scanning.
- [ ] Test the same flow with missing or invalid backends, stale files, revoked permissions, low disk, interrupted publication and concurrent changes. Preserve prior data and show a recoverable error.
- [ ] Preview PDFs, play and seek video, switch selections rapidly and close during decoding. Check process cleanup, cancellation, helper limits and stale output.
- [ ] Verify the archive capability table with readable, encrypted, unsupported, corrupt and multi-volume samples. Check collision handling and rollback after cancellation.
- [ ] Edit tags on mixed selections, unstar and re-star, rename and undo. Verify recovery after conflicts and interruption. Include folder moves, cross-device moves, hard links, Trash and replacements.
- [ ] Import, enable, review, update, restore and remove an action pack. Verify literal path bytes and that changes require fresh approval. Check legacy actions separately.
- [ ] Exercise split panes, shell focus, paste confirmation and closing tabs with running children. Check suspension, repeated teardown and failure to start the shell.

## Performance and distribution

For the first 1.0 release, the project owner waived the launch RSS and startup CPU limits. Preserve the measured results as diagnostics. This exception covers memory and CPU consumption at startup only. The other reliability, responsiveness, recovery, accessibility and distribution checks remain in force.

- [ ] Compare ten alternating pairs per folder size with an unchanged power profile. Repeat on battery. Run the million-file probe. Retain raw counts, hashes, CPU, memory, paint and navigation timings.
- [ ] Run ten pairs of the complete mixed workload from P2. Include input events, indexing, video, terminal output, transfers and total process-tree resource use. Treat missing frames and failed launches as failures.
- [ ] Validate RPM and DEB on clean native targets and Flatpak in its declared runtime. Confirm dependencies and locale catalogs from installed files, absent optional tools, rollback and ownership-preserving removal.
- [ ] Run the two-login desktop checks on Plasma, GNOME, Xfce and Cinnamon. Verify the desktop reports together. Do not change defaults outside disposable accounts.
- [ ] Rehearse restoring the prior package with exported private data, including v2-only notes. Record any unresolved records. Require review of all failures and incomplete gates.
