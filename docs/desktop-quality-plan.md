# Odyssey desktop quality plan

For RC.3 and later, follow the [20-category implementation and comparison plan](dolphin-comparison-plan.md).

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
- The default screen runs twenty pairs per size and 1,000 stress launches. Set `ODYSSEY_SCREEN_PAIRS` or `ODYSSEY_SCREEN_LAUNCHES` for a shorter development run. Use `ODYSSEY_BENCH_TOOLS` for a separate directory containing the two measurement programs. Exit 1 means a threshold was missed. Exit 2 signals incomplete evidence. Run the [controlled comparison](quality-evidence.md) before claiming an improvement.
- Collect independent, counterbalanced sessions for every supported peer. Register Finder and Windows File Explorer on their native systems. Verify the exact plan embedded in each report. Incomplete or missing evidence stays open. Preserve unsuccessful outcomes.

## Repeatable diagnostic checks

### Retained memory

Build `cargo build --locked --example memory-profile`. Run `target/debug/examples/memory-profile PID` against the disposable Odyssey process at a quiet checkpoint, outside timed runs. Record the workload, binary digest, platform, session, renderer, scale, cache and feature profile alongside each JSON line. Keep accessibility enabled. Check the empty view, populated Details, cold and warm previews, split panes and return after close. For the tab loop use five warm-ups followed by 50 open, scroll and close cycles in three fresh processes. Compare the first and last ten post-warm-up samples to the same-build control.

All sizes are KiB. The diagnostic groups resident mappings without printing filenames. PSS weights shared pages and the tree sum covers observed descendants only. D-Bus services outside that tree and short-lived helpers may be missed. The probe samples sequentially, rejects detectable process changes and may fail during rapid worker turnover. Retain failures. Mapping groups, anonymous memory, private dirty memory and PSS overlap. Do not add them together or subtract graphics or GTK pages from the RSS gate.

### Interrupted cleanup

Use only disposable writable filesystem roots. The test creates temporary subdirectories. It sends SIGKILL only to its own isolated child after an actual source removal. It compares original and published identities, file names, contents, hard links and unrelated sentinels. Removing the destination from view by renaming it exercises review behavior while missing. It does not test loss of power or an actual unplug.

```sh
mkdir -p target/tmp
TMPDIR="$PWD/target/tmp" ODYSSEY_TEST_MOVE_VOLUME=/dev/shm ODYSSEY_TEST_MOVE_TRIALS=20 ODYSSEY_TEST_MOVE_LARGE=1 \
cargo test --locked --bin odyssey transfer::tests::interruption::exdev_partial_cleanup_is_review_only -- --exact --ignored --test-threads=1
```

The two roots must be on distinct filesystems. Each seed tests staging, publication, 1 and 3 removals out of 4, and a replaced destination before removal. With 20 seeds and both directions this gives 200 stops. The large run adds two more halfway through 10,004 entries. Set the second root to a disposable ext4 volume for Btrfs/ext4 coverage. Run the separate nested-mount test with `ODYSSEY_TEST_BWRAP=1` where unprivileged Bubblewrap is available. Track VM power loss, spare hardware, network interruptions, restored backups and the 72-hour soak separately.

The Linux CI full profile runs all 202 interruption cases above. Both that profile and the extended candidate check run 1,000 replay cycles on a single operation queue under a private session bus. Each cycle duplicates a file with a non-UTF-8 name, changes its source, undoes and redoes the duplicate, moves the duplicate and undoes the move. It compares the expected bytes and an unrelated sentinel, checks retained descriptors against the history budget and requires every pin under the fixture roots to be released at shutdown. The log contains test-process RSS samples, separate from release-build resource measurements. This check complements the 72-hour installed workload.

For human review use the [desktop and Orca pilot](quality-gate.md#desktop-and-orca-pilot) before collecting signed results.

## Release decision

Hold when a safety check fails, a required measurement is unavailable, the comparison regresses or a declared setup lacks evidence. Track count under 200 ms, main-process CPU under 150 ms and resident memory under 50 MiB at 1,000 and 100,000 entries. Retain the existing million-file stability and responsiveness limits. A local development screen cannot qualify a release.
