# Odyssey engineering verification

**First verification pass. Hold general release.** See [follow-up changes and measurements](qualification-2026-12-22.md) for the later snapshots. The second full launch comparison passed, but folder counts at 100k were about 7% slower in both comparisons and the first missed its CPU budget. The [delivery plan](superpowers/plans/2026-12-22-odyssey.md) and [release checklist](release-checklist.md) define the remaining requirements. Use the default build to omit the optional SQLite and VTE features.

## Scope and rollback

| Area | Implemented | Remaining release work |
| --- | --- | --- |
| P0, P1, P1a, P2 | Saved the input tree, reproduced the release executable, tested idle counters and added mixed-load measurements. | Profile remaining differences before changing the directory hot path. Run the complete combined 60-second matrix, including total process-tree memory and battery runs. |
| L1, L2 | Gettext binding, extraction, catalogs and staged install. Search, command finder, terminal and parts of the new dialogs are translated. | Complete string coverage, native speaker review, right-to-left layouts, screen reader and keyboard testing. |
| A1, A2 | Centralized format flags. The worker rejects split 7z creation before staging. Existing readers cover ZIP, TAR variants, 7z and RAR with different capabilities. | Qualify each supported codec, cancellation and recovery case. Recheck archive p95 latency separately. |
| S1, S2, S3 | Optional immutable SQLite snapshots with bounded trigram hints. Results always come from a live scan. Pause between files, cancel, rebuild and delete. | Add exclusion controls, automatic throttling, global management of unavailable roots, further corruption and disk-pressure testing. |
| V1, V2, V3 | Local PDF pages, video poster, seeking and explicit muted playback via isolated tools. | Audio, wider codec and accessibility coverage, aggregate helper memory limits and extended playback tests. |
| M1, M2, M3 | Individual v2 records, legacy reads, independent stars, verified local relocation for supported moves, exact tag filters and batch edits. | Journal and replay interrupted operations, support descendant and cross-device moves, resolve conflicting records in the UI, add saved filters and search integration. |
| T1, T2 | Optional tab-local VTE shell, focus return, multiline paste confirmation, explicit close and restart. | Exercise unsupported shells, deliberately detached jobs, physical input, and more desktop environments. |
| E1, E2 | Local action packs with versioned manifests, explicit approval, revalidation and reversible updates. Legacy actions remain available. | Broader third-party compatibility testing. External commands run with user permissions. |
| D1, D2, R1 | Tested staged packages, private desktop activation and recovery of an earlier user installation. | Qualify installed packages in clean environments, test real desktop sessions, rehearse interruption recovery and run the complete release matrix. |

**Before downgrading**, close all Odyssey instances and back up the user data directory under `odyssey/starred` and the user configuration directory under `odyssey`. Do not edit the same data with old and new versions concurrently. New records use individual atomic writes. Older builds can miss new records. A crash during a move may leave both old and new records. Preserve both until the intended file is identified. Never remove source files to repair the library.

Delete text indexes from **Text index** in each indexed folder before removing the feature. The index is disposable. Tags and ratings are separate. Close terminal sessions explicitly. Disable imported actions in **Manage Action Packs…** and review any remaining legacy commands. Rebuild without the optional features to remove the VTE and SQLite dependencies. The installer tests leave the host's default file manager unchanged.

## Measurement protocol

Work started from `55ba9d6697cd9a01358b0e389758beb7d119895e` with outstanding changes. Separate, hashed source snapshots isolate measurements from concurrent work in this checkout. Other edits to icons, styling, previews, archives and packaging can contribute to overall differences. The source revision alone cannot reproduce this working tree.

- Environment was Fedora 44 on Btrfs, Linux 7.3.9-200.fc44.x86_64, Core Ultra 5 125H, rustc 1.97.1, GTK 4.22.5, KWin Wayland and Cairo. The test-only GTK4 VTE 0.84.1 runtime was extracted locally. No system package was installed.
- Release builds used the workspace profile and locked dependencies. Timed launches use the existing private display and AT-SPI harness. Each sample must return the expected folder count, a populated frame, the correct binary hash and zero idle CPU ticks. Medians are subject to the comparator's existing tolerances.
- The initial comparison stopped at launch 14 because battery status changed from charging to the charge limit. Those samples are excluded. A missing, incomplete or failed series cannot certify the release.
- The baseline executable was 7,258,304 bytes, SHA-256 `d82be5f287a0fcfa644cf93e7d284fe5c736027d0ffb65eeb88e6eade3f4a003`. Source manifest SHA-256 was `ffeec72e2ef1dc417d7d0c858de7ebbe37f873c96cf04e497e175a017c28e94c`.
- Early release archive probes used snapshot `9975f9b95e42e008cf61bd8913b265a5d3bde1c5a84505a77b375baa1d2e29e8`. A single 10,000-entry ZIP reached first row in 33.55 ms, completed in 78.42 ms and peaked at 67.04 MiB. The 100,000-entry ZIP reached first row in 40.26 ms, completed in 317.12 ms and peaked at 72.32 MiB. Both had zero CPU ticks over the three-second idle sample. Single runs do not establish p95 latency.

## Integration snapshot

The tested input manifest has SHA-256 `2f5c1234b557233da004a197651b9df1aff35385a39b4609143cf81a551c2301` and its Cargo.lock has SHA-256 `290bfb4c9ebd94ad56341e4abc6030eaf2ad286c946c44fa24b74dad5378d117`. Later grid and shortcut changes in the live checkout need a fresh qualification run.

| Check | Observed outcome |
| --- | --- |
| Formatting, strict workspace Clippy, index-only and terminal-only compilation | Passed. Clippy ran on default and all features, including all targets. |
| Private GTK workspace tests, including ignored tests, serialized | 500 passed with default features. 509 passed on the all-feature retry. Counts exclude repeated subprocess reports. Some probes require a separate opt-in. |
| Native Word conversion | One invalid-data error in the first all-feature run. Ten isolated repetitions and the full retry passed. Cause unresolved. Keep the failure open and capture converter exit state and intermediate validation on the next reproduction. |
| VTE present and absent | The real panel lifecycle passed with the local runtime. A separate process without the library exercised the unavailable path. |
| Desktop installation and activation | Private install, upgrade, modified-file preservation, uninstall and D-Bus activation scripts passed. These tests do not exercise a login or a physical desktop. |
| Catalogs | Gettext checks passed for 156 messages each in German, Spanish, French and Malayalam. This covers the extracted messages only. |
| Workflow collector, debug smoke | One pair of 200 jumps each, idle p95 20.86 ms, concurrent build p95 20.04 ms. Both passed the collector assertions. Use release builds for comparisons. |

### Later checkout checks

The working tree continued to change during measurement. A later all-feature run passed 516 tests, including the revised smoke harness. Formatting, strict all-feature Clippy, all-target compilation and whitespace checks passed. Three new menu labels raised coverage to 159 messages in each catalog. The first install check with those catalogs failed because the cached installer still referenced the earlier source directory. Its Cargo dep-info confirmed the path. After rebuilding the installer against the live checkout, staged install, catalog equality and rollback passed. Give each source snapshot a separate Cargo target directory when packaging. The timed binaries and packages use the earlier 156-message snapshot. The later changes require new release benchmarks.

The first complete paired comparison failed the memory budget. Loading VTE at launch increased median RSS from 62.60 to 64.62 MiB for 1,000 files and from 64.22 to 65.97 MiB for 100,000. The next build resolves VTE when opening the panel. Keep the original 2% memory and 10% time limits and the CPU floor of one tick or 10 ms.

### Native artifacts and recovery

The full native release used `content-index,terminal-panel`, thin LTO and one codegen unit. The executable was 7,800,016 bytes (+541,712 bytes from the reference), SHA-256 `a920c6ee35670acd99f549f7fcd9b2de27965529ed245317b8bc278c1378643b`. Its dynamic dependencies exclude VTE until the panel is opened. Both native packages declare the VTE runtime explicitly. Diagnostics with a cleared environment reported both features.

| Artifact | SHA-256 | Qualification |
| --- | --- | --- |
| Fedora 44 RPM, full | `a77083a0b4858fb0931df8c978880ffb045777ee6108995871803777875fcfc2` | Built and unpacked on Fedora. Validated metadata, catalogs and diagnostics. |
| amd64 DEB, full | `e89335b4596cd61c175ef9e41223a778f735e1bacc9456dc004cd5becbff1514` | Fedora cross-build preview. Same code sections as RPM. Needs a native Debian build and installation test. |
| x86_64 Flatpak, default | `07aca120d59866a62c6ca0330b4594ce32b9155b1eae4010a79d08e2a10a2f83` | Built against GNOME 50 and ran the staged application's version command in the runtime. GUI and installation unverified. |

The default executable was 7,613,760 bytes, SHA-256 `cdfe36250edf361b9060317b8820022a3c975d5c9f0dad6e842531a148a059b6`. Enabling the index and panel added 186,256 bytes. The default build can still invoke external preview tools if available.

The closed-profile rehearsal used the old installer and application, upgraded both, then removed the upgrade with the newer installer before restoring the old pair. All original installed files, manifest, handler and legacy data matched. The edited v2 record and the new unstarred note survived separately in the test export. The rehearsal uses synthetic records and copies whole directories, with no conversion of v2 data to v1. It covers the user installer only. Repeat with both source trees available for their respective desktop templates.

```sh
scripts/test-desktop-rollback.sh "$OLD_INSTALLER" "$OLD_BINARY" "$NEW_INSTALLER" "$NEW_BINARY"
```

### Large folders

The [130 individual launch records](benchmarks/2026-12-22-launch.csv) cover the earlier eager-load version, both on-demand comparisons and two separate five-launch million-entry series. Each paired comparison alternated ten baseline and candidate launches per size with generated files, one hidden item, a private ready desktop and three seconds idle. All 130 observations returned the requested count and zero idle ticks. The paired runs used AC at the charge limit with the balanced platform profile and balance_performance CPU preference. Filesystem cache warmth and other host processes were uncontrolled. In the table each cell shows baseline → full build medians. Times are milliseconds. Peak RSS medians equaled settled RSS medians for these rows.

| Run | Files | First paint | Count | Back to count | CPU to count | CPU settled | RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| On demand | 1,000 | 115.00 → 92.15 | 155.70 → 124.50 | 329.15 → 326.35 | 125 → 110 | 135 → 120 | 62.16 → 61.81 |
| On demand | 100,000 | 122.80 → 133.50 | 164.10 → 176.05 | 364.60 → 354.70 | 175 → 190 | **180 → 200** | 64.04 → 63.62 |
| Repeat | 1,000 | 99.60 → 100.70 | 130.65 → 137.95 | 338.50 → 326.95 | 115 → 115 | 125 → 125 | 62.17 → 62.20 |
| Repeat | 100,000 | 132.50 → 135.10 | 171.10 → 183.55 | 335.75 → 334.80 | 185 → 190 | 195 → 195 | 63.70 → 63.70 |

The first 100k comparison failed settled CPU at 200 ms against a 198 ms threshold. The repeat with unchanged binaries and harness passed all thresholds. Both show a 7.3% time increase to count at 100k. Worst candidate counts were 257.5 and 271.1 ms respectively. Profile launch and directory completion on an otherwise idle host before accepting the cost. The default profile had a separate smoke test only. Battery, long stress series and fresh competitor measurements are outstanding.

Reproduce each paired run from a new output path with the same harness for both executables. The original comparator SHA-256 was `3ffedc3753caaf4a1c22fa52f484b4ec5641c42d38cbb8f398c85907005af810` and the sibling smoke executable was `b817ac4992dc5186667a1cc37c53e7439c74b8183963b67803787846fbc54075`.

```sh
cargo build --release --locked --example compare-launch --example smoke-linux
export TMPDIR="$PWD/target"
target/release/examples/compare-launch "$BASE" "$FULL" --ready-desktop --pairs 10 --output "$NEW_JSONL"
target/release/examples/compare-launch --million "$FULL"
```

The full build passed the million-entry gate. The median of five launches reached a populated frame in 260.10 ms and the correct count in 358.80 ms. Worst count was 565.20 ms. Median CPU to count and through settling was 410 ms. Median settled and peak RSS were both 77.85 MiB. The highest recorded peak was 77.89 MiB. Every idle sample recorded zero ticks. The earlier five-launch reference had 342.10 ms to count and 78.35 MiB settled. Its battery was charging while the later run was at the charge limit. These are separate series.

### Sorting and navigation

The original sorting probe failed twice on a missing AT-SPI child. Retrying the missing child alone then timed out on both builds. Tracing a 1,000-item fixture showed an empty list before the 17 realized file rows. The corrected probe identifies the pane by a generated filename, checks the row position and waits for the expected filename and header. The 16 harness tests passed. The original paired launcher still measured the same count, CPU and memory fields before reaching that probe. Its missing post-scroll measurements are excluded.

One separate release smoke run per build on 100,000 sparse files used `smoke-linux --files 100000 --navigation --sorting --ready-desktop BINARY`. File sizes and timestamps vary independently of names. CPU readings in parentheses are milliseconds, at 100 ticks per second. Both launches had the correct count and zero idle ticks. These single samples establish functional coverage only.

| Profile | Size descending ms | Size ascending ms | Modified descending ms | Back to count ms | RSS after scroll MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default | 510.4 (310) | 417.3 (210) | 528.9 (330) | 393.2 | 68.68 |
| Full | 502.1 (290) | 417.3 (230) | 521.7 (310) | 379.2 | 69.09 |

### Aggregate process measurements

`scripts/measure-scope.sh COMMAND [ARG ...]` runs a disposable test command in a new systemd user scope on Linux cgroup v2. The script checks for remaining processes for approximately five seconds after the command exits. A fixture returning 17 propagated its exit code. A reparented 0.6-second child was observed until exit. A 5.9-second child correctly failed the check. Use only finite, self-cleaning workloads. The wrapper does not terminate surviving jobs.

Each row below is one debug integration run. The scope enclosed the entire private KWin and D-Bus session, observer, fixture creation, test and teardown. CPU and peak charges come from the kernel. File cache and aggregate proportional set size (PSS) are separate maxima sampled roughly every 100 ms. PSS excludes the collector. A missing process read makes the PSS peak incomplete. Shared pages can be charged outside the scope. Do not subtract these columns or compare them directly with application RSS.

| Fixture | CPU s | Peak charge MiB | Sampled file cache MiB | Sampled PSS MiB | Missed reads | Remaining processes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 200 page jumps, idle | 4.425 | 637.43 | 398.55 | 241.18 | 20 | 0 |
| 200 page jumps, index | 13.267 | 567.42 | 327.94 | 265.91 | 0 | 0 |
| PDF and video | 2.890 | 318.96 | 170.32 | 518.86 | 18 | 0 |
| 100 terminal cycles | 4.190 | 188.80 | 57.71 | 267.96 | 0 | 0 |

Both page-jump scopes exceeded 512 MiB including setup and the compositor. The provisional P2 target is for the isolated app and its helpers over 60 seconds. A smaller peak in the indexing run cannot demonstrate lower memory demand. Different cache charges, missing samples and the larger measurement boundary prevent that conclusion. The index increased CPU consumption. In these runs the page-jump p95 changed from 20.48 to 21.24 ms. Terminal descriptor counts stayed at 13.

## Focused release probes

Source manifest `bdc10f7510583dcc3a9126751f218ba9bab06b950ff65462a3600076b40d2481` produced release test executable `2f0f609bc2d92f1002d331580518413a3f6d9412aabdbd22a2585ec6d82d9470`. This snapshot precedes the last pause control and rollback fixes. Rerun the probes for a distribution build.

| Workload | Result | Interpretation |
| --- | --- | --- |
| 1,024 × 64 KiB repetitive text, single match at the end, ten alternating warm pairs | First hit 20.93 → 0.61 ms. Total wall 20.95 → 21.14 ms. Process CPU 20.88 → 21.07 ms. | Hints help this late rare hit. Full traversal still costs CPU. This is not a representative corpus for disk usage. |
| Initial index of the same 64 MiB | 940 ms wall, 936 ms CPU, 110,592 bytes on disk | One build. The combined benchmark process peaked at 35,724 KiB during timed searches. Separate-process RSS comparisons are still needed. |
| 200 full-page jumps in 100k entries | Without indexing, p95 18.65 ms and worst 19.48 ms. With a 256 MiB concurrent build, p95 18.26 ms and worst 21.61 ms. | One run each. The index took 4.01 s. Process CPU over the scroll window rose from 1,086 to 4,609 ms. This tests GTK adjustment to paint, excluding hardware input. |
| 10k annotated rows, 2,500 exact matches | First filter 3.38 ms. Across 100 warm filters, median 0.293 ms and p95 0.347 ms. | In-memory matching only. Excludes opening files and row painting. |
| 64 enabled action packs, one local text file | 100 warm catalog reads, median 0.467 ms and p95 0.495 ms | Excludes user approval, execution and external program costs. |
| Tab-local shell and foreground child | 100 lifecycle cycles in 2.59 s with 13 descriptors before and after | Private GTK session. Process cleanup verified for the fixture. |
| PDF pages, invalid input, video poster, seek, 30 video frames and cancellation | 3.04 s wall, 0.23 s CPU, maximum RSS 71,484 KiB | Includes test generation and two seconds of paced video. GNU time reports a maximum, not simultaneous summed RSS. |

### Reproduce the probes

Build the release tests with the dependencies from the [README](../README.md#run-locally). Use the executable printed by Cargo as `TEST_BINARY`. Run each GUI probe separately in a fresh private graphical and D-Bus session. The opt-in tests return early without their stated environment variables. Check the output for the expected sample counts.

```sh
cargo test --release --locked --all-features --bin odyssey --no-run
ODYSSEY_INDEX_BENCH=1 "$TEST_BINARY" benchmark_verified_results --ignored --nocapture
ODYSSEY_NOTES_BENCH=1 "$TEST_BINARY" filter_ten_thousand_notes --ignored --nocapture
ODYSSEY_PACK_BENCH=1 "$TEST_BINARY" pack_catalog_benchmark --ignored --nocapture
ODYSSEY_TEST_BWRAP=1 "$TEST_BINARY" isolated_pdf_and_video_are_bounded --ignored --nocapture
ODYSSEY_PANEL_STRESS=1 "$TEST_BINARY" tabs::split_tests::terminal_sessions --exact --ignored --nocapture
ODYSSEY_MIXED_BENCH=idle "$TEST_BINARY" browse_during_index_build --ignored --nocapture
ODYSSEY_MIXED_BENCH=index "$TEST_BINARY" browse_during_index_build --ignored --nocapture
ODYSSEY_ARCHIVE_BENCH=1 "$TEST_BINARY" archive::browse::benchmark::zip_pane --exact --ignored --nocapture
```

For a repeatable series, build `cargo build --release --locked --example bench-workflows` and use `target/release/examples/bench-workflows "$TEST_BINARY" new-results.jsonl 10` in a disposable GTK session. This alternates the 200-page idle and indexing tests. It preserves each event ID, offset and time to paint, checks for missing frames, and reports main-process CPU and peak RSS. The 50 ms p95, 20 ms p95 delta and 100 ms maximum checks are provisional. This shorter probe covers index contention only. It cannot certify the 60-second multi-process workload.
