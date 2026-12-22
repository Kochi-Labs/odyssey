# Odyssey file manager implementation plan

**Goal** — Protect user data through crashes and conflicting operations while keeping the default Rust build fast. Treat 9.8 as a target for independent evaluation under the [quality gate](../../quality-gate.md).

**Architecture** — Keep work in the existing local job queue, use identity-checked publication, and create GTK4 controls only on demand. Keep the index and terminal optional. Use Rust for implementation and test tools. Use the [release checklist](../../release-checklist.md) to decide when a build is qualified.

## P0 — protect data first

- [ ] #220. In `src/local_recovery` and `src/jobs.rs`, capture a bounded list of upcoming paths alongside the current attempt. Test interrupted, settled, truncated, oversized and old records. Only restart a regular copy with its original proof. Keep incomplete records visible and never infer success from a missing source.
- [ ] #222. In `src/transfer_ui` and `src/network`, share collision details and choices. Test skip, cancel, alternate names, mixed types, and races between review and commit. Keep no-replace publication. Require recoverable staging before enabling replacement or folder merges.
- [ ] #221. In `src/undo` and `src/inspect`, record native permission changes and reject stale edits on both replay paths. Test failed retries, replaced names, unsupported backends and bounded history. Extend to verified extraction and restart history only where durable identity is available.
- [ ] #225. In `src/tabs`, compare two distinct local roots on demand. Verify equal-size files with `src/duplicates.rs` when requested. Test cancellation, non-UTF-8 names, links, changed sources and late collisions. Submit reviewed missing files through `src/jobs/reviewed.rs`. Treat changed entries as conflicts. Recompare after partial failure.
- [ ] #140, #179, #180, #208. Build locked default releases. Alternate 1,000 and 100,000 entries on battery with accessibility and the ready desktop. Keep raw results. Require launch and four-second CPU below 150 ms, RSS below 50 MiB, and loading below 200 ms. Reject regressions in navigation, rendering or idle work. Repeat after profiling each candidate.
- [ ] Stage the installed binary with `examples/desktop-install.rs`. Verify activation, rollback and launch failures on disposable data. Run the installed binary through 1,000 stress launches and repeat the million-entry and mixed workload checks before qualifying it.

## P1 — expand the desktop workflows

- [ ] #224. Add search modes and exclusions in `src/search`. Compare indexed and live results on changed, unreadable and binary files. Require cancellation and an idle indexer.
- [ ] Exercise isolated previews in `src/inspect` with damaged input, helper timeouts, changing selections and resource ceilings.
- [ ] Test action pack compatibility in `src/custom_actions`, including stale approvals, invalid manifests, rollback and literal filenames.
- [ ] Test VTE lifecycle in `src/terminal` with each pane, active processes and missing runtime. Check keyboard focus and confirm multiline pastes.
- [ ] Verify per-folder layout, sort, sidebar and shortcut persistence in `src/files` and `src/shortcuts`. Test reset and invalid configuration.
- [ ] Check keyboard access, AT-SPI roles, labels and focus order in dialogs and live status changes. Run screen-reader trials on each desktop.
- [ ] Expand gettext coverage under `po/`. Run `scripts/check-i18n.sh`, test long and RTL labels and request independent language review.
- [ ] Validate native and sandboxed packages in clean environments with optional features enabled and disabled. Verify desktop registration, upgrade, rollback and uninstall.

## P2 — establish independent evidence

- [ ] Run the 20-category scenarios in [the register](../../benchmarks/quality-register.json) with independent participants, counterbalanced application order and consent. Preserve anonymized outcomes including failures.
- [ ] Repeat long-running work on the [desktop matrix](../../release-matrix.md) with disposable fixtures and record observation time, failures and real recovery outcomes. Leave unobserved environments open.

For every change run focused regression tests, then formatting, strict Clippy, default and all-feature tests. Record exclusions explicitly. Update README from observed behavior, open a PR and merge only after CI passes on its final revision. Unchecked items remain open until their full acceptance criteria are demonstrated.
