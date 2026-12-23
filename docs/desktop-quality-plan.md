# Odyssey desktop quality plan

Review base `80c657e`. The integration checkout includes the concurrent drive meter, sidebar, command and frame measurement changes. Run the acceptance checks against the final executable and retain its SHA-256. The [20 categories](benchmarks/quality-register.json) and the [study protocol](quality-gate.md) define how to evaluate a perfect score.

## 1. Consistent controls and safe recovery

- Exercise command and tab pickers with Page Up, Page Down, arrows, modifiers, empty results and Escape. Check selection announcements with an actual screen reader. Test long translations, RTL, dark, light, high contrast and 200% text. Ensure desktop settings scroll while the response row stays reachable.
- Use the shared space query for the sidebar meter and status bar. Verify that disabling both prevents queries. Exercise Folder Tree, Plugins, sidebar visibility and ordering with persisted settings. Check visible controls on a full desktop and responsive hiding in a narrow window separately.
- Validate safe and mirror synchronization with disposable pairs. Simulate a failed replacement, a skipped change after interruption, swapped panes, cancellation during verification and unavailable Trash. Preserve a backup location on failure. Treat the last 40 changes as an aid to manual review. A transactional whole-batch restore would require durable per-operation identity, conflict handling, backups and restart tests before exposing Undo.
- Verify clean installation, activation, modified-file preservation, upgrade, rollback and removal. Complete the [desktop matrix](release-matrix.md) on each declared session. A private display cannot stand in for a fresh login.

## 2. Previews, remote destinations and extensions

- Load phone-sized photos, rotated images, truncated files and over-budget images. Check scaled labels, cancellation, cache misses, remote limits and first paints for PDFs, video and office files. Measure scrolling while indexing, extracting archives, playing video and using the terminal.
- Test explicit encrypted WebDAV endpoints including escaped characters, invalid protocols, embedded credentials and queries. Use the private SFTP, WebDAV and SMB scenarios for authenticated reads and writes. Provider-specific offline synchronization and cloud placeholder states require separate integration tests.
- Import an action pack, inspect the exact command, replace the source during review, update, restore and confirm that installing never enables execution. Keep the local reviewed pack format. A public catalog needs a distribution and trust model before it can offer automatic updates.

## 3. Repeatable evaluation

- Run the locked default and all-feature workspace suites, explicitly test the installer, packaging and quality examples, run both strict Clippy profiles, format, gettext, desktop metadata and the network fixtures. Use the private test setup in the [README](../README.md). In-process native chooser tests need GTK's fallback. Keep the normal desktop application configuration for review.
- Build one frozen baseline and candidate in separate build directories. Build `smoke-linux` and `compare-launch` with `cargo build --release --locked --example smoke-linux --example compare-launch`. Run `scripts/screen-performance.sh BASELINE CANDIDATE NEW_DIRECTORY` on AC or append `--battery` while discharging. Keep at least a million free inodes on the output volume. The runner refuses identical executables, retains raw failures and checks both folder sizes, sorts, million-file navigation and repeated startup.
- The default screen runs ten pairs per size and 1,000 stress launches. Set `ODYSSEY_SCREEN_PAIRS` or `ODYSSEY_SCREEN_LAUNCHES` for a shorter development run. Use `ODYSSEY_BENCH_TOOLS` for a separate directory containing the two measurement programs. Exit 1 means a threshold was missed. Exit 2 signals incomplete evidence. Run the [controlled comparison](quality-evidence.md) before claiming an improvement.
- Collect independent, counterbalanced sessions for every supported peer. Register Finder and Windows File Explorer on their native systems. Verify the exact plan embedded in each report. Incomplete or missing evidence stays open. Preserve unsuccessful outcomes.

## Release decision

Hold when a safety check fails, a required measurement is unavailable, the comparison regresses or a declared setup lacks evidence. Track count under 200 ms, main-process CPU under 150 ms and resident memory under 50 MiB at 1,000 and 100,000 entries. Retain the existing million-file stability and responsiveness limits. A local development screen cannot qualify a release.
