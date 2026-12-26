# Odyssey release qualification, second pass

**Hold general release.** The [packaged commit](#packaged-commit-and-release-decision) passed the relative launch checks and failed mixed responsiveness. See [the previous measurements](implementation-status.md), [acceptance plan](superpowers/plans/2026-12-22-odyssey.md) and [remaining checks](release-checklist.md). The reference is an earlier build of Odyssey. No result in this report ranks another file manager.

## Reproducibility

- Fedora 44, Btrfs, Linux 7.3.9-200.fc44.x86_64 on an Intel Core Ultra 5 125H. GTK 4.22.5, Cairo rendering, private KWin Wayland displays and disposable data directories. Rust 1.97.1, locked dependencies, thin LTO and one codegen unit. AC power at the charge limit. The desktop also had other userspace activity. Cache warmth and thermal state were uncontrolled.
- Integration base `55ba9d6697cd9a01358b0e389758beb7d119895e` plus uncommitted changes. R2 source file manifest SHA-256 `67a4eb129b218b1a76f0090eb9132e8d88f9fda9b5391c941e6c99d7213828de`. Lockfile SHA-256 `290bfb4c9ebd94ad56341e4abc6030eaf2ad286c946c44fa24b74dad5378d117`.
- Reference executable SHA-256 `d82be5f287a0fcfa644cf93e7d284fe5c736027d0ffb65eeb88e6eade3f4a003`. R2 full executable SHA-256 `6270eb94d5168a2462fea8d7ff3a3041dd09726b03b809f9c36a2ed8200f62c0` (8,035,328 bytes). Full features are `content-index,terminal-panel`. Neither starts a persistent service. The default build omits both.
- The first fixed-directory diagnostic alternated 14 launches each of the original and both previous profiles, measuring the first populated paint. With the first round excluded, the original median was 145.33 ms, the previous full build 157.56 ms and default build 154.26 ms. This was a diagnostic with accessibility disabled. It measures a different signal from the paired launch gate.
- A startup syscall trace on the same 100k folder showed 64 directory reads and 369 newfstatat calls for each full and reference process tree. Profiling showed substantial GTK and font costs. An experimental stylesheet sharing font sizes reduced median RSS by about 1 MiB over 15 warm probes. Deferring presentation to the next idle callback did not reliably improve first paint. Only the typography change was retained. The scanner and sorting algorithm are unchanged.

## Workflow checks

| Capability | Change and observed evidence |
| --- | --- |
| Text search | Explicit exclusions, overlap detection, stale snapshot removal, pressure-sensitive yielding and reserve checks. Live traversal verifies results. Changed exclusions revoke the old snapshot, including when the new build is cancelled. |
| Tags and ratings | Named filters persist only an explicit name, tag, minimum rating and star scope. Recursive tag and rating filters intersect filename and content criteria on a worker. The regression fixture showed a legacy path matching a replacement file before the identity check. It now passes and legacy items remain visible in Starred. |
| Move recovery | Journal for verified local moves, descendant relocation, undo, redo and alternate Trash restores. Tested interrupted publication, offline destination recovery, corrupt records, batch cancellation and replacement of a restore directory while waiting for the store lock. No automatic cross-device reassignment. |
| Preview | Manual volume control starts a separate bounded audio stream. Private capture delivered 48,000 bytes per 15 video ticks at 24 kHz mono. Tested a blocked sink and teardown. The Word fixture failed 1/20 times before limiting Writer allocator arenas. It passed 20/20 after the change and 10/10 traced runs. Large optional reservations can still fail. No physical audio or long-run sync check. |
| Network | Both private loopback scripts passed. Covered authenticated WebDAV and SFTP, writable and missing backends, credential leak sentinel, guest and private SMB, denials, bad passwords and Unicode paths. Temporary dependencies matched signed Fedora RPMs. Interrupted DAV and private bus teardown produced warnings. |
| Localization | Gettext checks cover 179 extracted strings per language in de, es, fr and ml. No native-language or screen-reader certification. |

## Attribution and workload method

The initial 15-second R2 mixed pilot used 45.81 CPU-seconds in its entire scope, with 24.13 ms p95 input to paint and 207.39 MiB peak charge. The archive and index ran continuously, completing 2,014 ZIPs and 61 rebuilds. A short pilot is not a 60-second gate. Separate nine-second runs of 200 page jumps used 12.42 s of application CPU during ZIP creation, 13.45 s during indexing, 5.31 s during playback and 3.64 s during terminal output. Respective idle controls used 5.26, 3.05, 4.00 and 3.77 s. These include GTK work and exclude helper CPU.

The revised writer measures the process CPU consumed over each 25 ms slice, including other Odyssey threads. A single writer cannot consume more than one core. Above 1⅓ cores it yields for 175 ms, checking cancellation every 10 ms. Normal slices retain their previous policy. This deliberately trades index throughput for foreground responsiveness while competing jobs run. The same checks now cover directories and skipped files. No job is started to sample pressure during ordinary folder browsing.

The R3 diagnostic used the same fixed directory and a changed toolbar implementation. Accessible button names now use GTK directly, and the zoom controls create their icons once. After one warmup pair, 20 alternating pairs measured median first populated paint at 95.41 ms for the reference and 85.97 ms for R3. CPU through a short post-paint pause was 146.68 vs 134.79 ms and RSS 62.92 vs 63.19 MiB. These runs lacked AT-SPI, and the code changed elsewhere too. They cannot establish a causal improvement in the accessible-count metric.

### Reproduce the mixed workload

On an isolated Wayland desktop with a private user profile, an available user systemd manager with cgroup v2, working VTE, Bubblewrap, FFmpeg, rustc and a local supported filesystem, build and select the exact release test executable printed by Cargo. Use a new output file for each run.

```sh
cargo test --locked --release --all-features --bin odyssey --no-run
cargo build --locked --release --example bench-workflows
ODYSSEY_BENCH_SCOPE=1 target/release/examples/bench-workflows "$TEST_BINARY" mixed.jsonl 10 mixed 60
```

Use `index`, `archive`, `video` or `terminal` instead of `mixed` for attribution. Without a mode, the shorter unpaced index diagnostic remains available. The paced run drives a GTK scrollbar through 200 pages of a 100k-file list. This excludes physical input latency. Each active run repeatedly indexes 128 text files of 64 KiB each, creates and removes ZIPs of the same tree, plays a generated 720p 15 fps clip at preview resolution, and feeds 100 lines/s to a VTE session. A heartbeat measures main-loop stalls. Validation now rejects partial video, a stale final frame, short terminal output and more than 10 ms of extra application CPU in the last second of the five-second cooldown.

The scope includes fixture creation, application, descendants, sampling and teardown. The compositor stays outside. Peak charged memory includes file pages. Sampled PSS can miss short-lived processes. Timed application CPU and Linux process I/O are separate from whole-scope CPU. A zero byte counter on tmpfs does not mean the workload moved no data. Raw logs record each frame, job counts, cancellations, dropped video frames and sampling misses.

## December 23 follow-up

### Source and release build

Other work changed the checkout during testing. Each measurement used a separate saved source snapshot. R6 integrated changes on `fa6d1e8a0402111bd757f94dced714e4801c2d6e`, with input inventory SHA-256 `08e480f97f9247c632fc2babd96acc23ee2ed3de8fa6a54526f4777899995689` and executable SHA-256 `683e5481cd20badacb5a3f4911e824df45e3e933fec40030b4c78809994f427b`.

R7 is reproducible from commit `2f77d66778e70b33833188826858b3ebeb65b296` with `src/files.rs` from its parent `56187863933355f0573035c8a3a442d54e21af3a`. Its tracked input inventory was checked by reconstructing the snapshot. Later changes to MIME icons, previews and other files are outside these results.

```sh
snapshot=$(mktemp -d)
git archive 2f77d66 Cargo.toml Cargo.lock LICENSE build.rs README.md src crates data po docs .github examples scripts packaging tests | tar -x -C "$snapshot"
git show 5618786:src/files.rs > "$snapshot/src/files.rs"
(cd "$snapshot" && find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum)
```

- R7 tracked inventory SHA-256 `d8b1fafde57fa1368357703c1b7a8760fbf7dbbc566a9cb0e779f6a779451584`. Same lockfile and full feature flags as R2.
- Full release executable 8,225,952 bytes, SHA-256 `b60fe4143b4a877fbe3c8a0905eeda86b71c6e8540dea8a16b89dab91d6c9aeb`. Instrumented release test executable SHA-256 `971a8d418835dd86f4cf931f4ce8aae6629f35ab24be4fe4618fb64b3537cf71`.
- The all-feature private GTK suite reported 624 passing tests across workspace targets. The count includes tests with optional environment guards. Separately requested workloads are reported below. Formatting, strict all-feature Clippy and gettext checks passed with 206 extracted messages per language.
- R6's 60-second pilot recorded 99.70 CPU-seconds, 279.22 MiB peak scope charge, 13.34 ms p95 vs 13.38 ms idle, 23.95 ms longest heartbeat gap, 9.82 ms cancellation and 0.075 ms CPU in the last second of cooldown. It completed 49 index builds, 12,957 ZIPs, 6,001 terminal lines and 899 of 900 video frames, leaving no child processes. Both pilot arms missed 20 PSS reads. Kernel memory counters remained available.

### Paired launch gate

[Individual samples](benchmarks/2026-12-23-qualification.csv) include the unsuccessful series. Ten alternating pairs for each size, unchanged 10% latency and CPU limits, one-tick CPU floor and 2% RSS limits. Time is in milliseconds, memory in MiB. Median peak and settled RSS matched at the recorded precision. Each group had zero idle ticks.

| Run | Files | Count | First paint | Back | CPU through count | Settled CPU | RSS | Result |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| R6 reference | 1k | 190.90 | 145.75 | 375.55 | 170 | 180 | 62.22 | Control |
| R6 full | 1k | 234.35 | 163.20 | 393.55 | 195 | 200 | 61.41 | Failed count, paint and both CPU limits |
| R6 reference | 100k | 183.65 | 137.60 | 346.60 | 185 | 195 | 63.91 | Control |
| R6 full | 100k | 192.95 | 129.70 | 380.45 | 210 | 215 | 63.02 | Failed both CPU limits |
| R7 reference | 1k | 133.85 | 98.35 | 322.90 | 120 | 130 | 62.46 | Control |
| R7 full | 1k | 124.90 | 88.50 | 326.10 | 110 | 120 | 61.43 | Pass |
| R7 reference | 100k | 128.05 | 109.65 | 334.70 | 150 | 150 | 63.80 | Control |
| R7 full | 100k | 126.65 | 92.00 | 332.85 | 130 | 140 | 62.89 | Pass |

R7 uses one set of window controls per page, exposes only the active pane's controls, and puts the count directly in the footer. The prior 7.3% slowdown did not recur in this series. The 100k median count improved by 1.1% over the paired control, and launch CPU decreased 13.3%. Back took 3.2 ms longer on 1k. Both sizes still exceed the separate 50 MiB aspiration. The observed wall clock jumped during this series. All 40 launches recorded the same start and end power settings and the harness uses monotonic intervals. Reference times varied substantially between series, so avoid attributing absolute differences between runs to a specific code change. Confirm on a stable release host. Battery results follow below.

The host rebooted after the launch gate, interrupting the next mixed test after only one completed idle control. The incomplete attempt does not count. After reboot the R7 hashes matched, and five million-entry launches passed. Median time to count was 320.10 ms, worst 344.40 ms, median first paint 255.30 ms, maximum RSS 77.09 MiB and median CPU 350 ms.

### Mixed workload and reliability

The first post-reboot R7 mixed attempt failed. No mapped picture was available at the end of the video run. Its cgroup exited with 101 and no processes remaining. All 15 isolated media tests and a separate nine-second playback check then passed. No change to the candidate or acceptance limits was made between this failure and the repeat. The same symptom recurred during standalone playback. See the decoder investigation below.

The [complete repeat](benchmarks/2026-12-23-mixed.csv) passed all ten pairs of 60-second runs. Each arm contributed 2,000 page jumps. Values below summarize per-run statistics. The largest paired p95 increase was 14.98 ms, under the 20 ms limit.

| Measurement | Idle median | Mixed median | Mixed maximum |
| --- | ---: | ---: | ---: |
| Input to paint p95, ms | 15.93 | 19.98 | 28.08 |
| Input to paint p99, ms | 17.28 | 28.17 | 70.59 |
| Slowest input to paint, ms | 18.50 | 33.92 | 94.63 |
| Longest heartbeat gap, ms | 25.68 | 35.75 | 94.92 |
| Cancellation to completion, ms | 0.01 | 10.46 | 22.00 |
| CPU in final cooldown second, ms | 0.08 | 0.09 | 0.36 |
| Scope CPU, seconds | 9.08 | 106.60 | 111.25 |
| Scope peak memory, MiB | 152.99 | 206.47 | 282.16 |
| Main process peak RSS, MiB | 67.20 | 79.56 | 80.21 |

Each mixed run completed 34–41 index rebuilds, 8,960–10,957 ZIPs and 6,000–6,002 terminal lines. Across ten runs 24 of 9,000 expected video frames were missed. Sampled PSS peaked at 124.46 MiB and sampled file cache at 100.34 MiB. Up to 20 PSS reads per scope failed. All 20 scopes recorded zero remaining processes. The separate collector self-test detected the intended orphan and propagated an intentional child exit code of 17.

The launch stress test completed 1,000 clean exits for each of 1k and 100k files. Median, p95 and worst count latency were 146.47, 227.30 and 590.66 ms for 1k and 128.87, 180.42 and 646.86 ms for 100k. First populated paint p95 was 167.46 and 135.50 ms respectively.

### Focused checks and packaging

- R7 default workspace tests reported 605 passes. The index-only and terminal-only application suites passed 546 and 533 respectively, including ignored fixtures in isolated sessions. Direct sandboxed runs initially failed with denied image-loader D-Bus or socket calls and one missing recovery record. The private desktop reruns also used a single test thread. They do not rule out a parallel-test issue. Both default and full strict Clippy passed.
- Ten searches per arm on the generated 64 MiB tree produced median first results in 0.93 ms with verified hints and 32.58 ms scanning. Median completion was 31.42 and 32.60 ms. Initial build took 2.00 s wall, 1.91 CPU-seconds and 172,032 bytes on disk. The benchmark process peaked at 31,544 KiB.
- Filtering 10,000 notes took 8.24 ms initially, 0.70 ms warm median and 0.76 ms p95. Across 100 reads of 64 enabled action packs, median time was 0.86 ms and p95 was 1.35 ms. The real terminal completed 100 lifecycle cycles with 13 file descriptors both before and after.
- The 100k ZIP pane first displayed a row after 39.15 ms and completed after 312.86 ms in the initial run. Listing CPU was 444.68 ms. Search took 27.68 ms and selected extraction 120.49 ms. Peak RSS through extraction was 91.77 MiB.
- The full RPM and DEB contained matching executable code sections and all four verified catalogs. The DEB executable matched the measured R7 binary byte for byte. Both declared VTE and SQLite. VTE was absent from the startup dynamic dependencies. Cleared-environment diagnostics, desktop entry and AppStream validation passed. The package staging script passed. An outer checksum command also received a directory and failed, so digests were recomputed over regular files only.
- The default Flatpak executed its version check inside the GNOME 50 runtime. Private installation, activation and rollback passed. Rollback restored the original files and folder handler and preserved both newer annotation edits. Private bus teardown emitted warnings. These checks did not install packages system-wide or change the user's file associations.

| Development artifact | SHA-256 |
| --- | --- |
| Full Fedora RPM | `90b656e80437d801fce6d6d52ad3ab6043b2b4adcce1c2f27622097a428b8d11` |
| Full DEB cross-build preview | `ecf8af72090faafd2193c980bb70c3502e513be1e92643f3c319693462b142c0` |
| Default Flatpak bundle | `9d824dd54583fa129e57a209a7248d9ea1fd62569fd8042154f1c539208d0184` |

### Battery and interaction measurements

The laptop later switched to battery power. The same R7 and reference binaries completed an additional 40 launches on discharge with a balanced platform profile and `balance_power`. The [sample file](benchmarks/2026-12-23-qualification.csv) includes all ten pairs per size. All start and end power readings matched, idle ticks were zero and every comparison passed. Back took longer for both folder sizes.

| Files | Metric | Reference | R7 full |
| --- | --- | ---: | ---: |
| 1k | Count / first paint / Back, ms | 243.55 / 174.85 / 385.25 | 213.85 / 155.20 / 408.05 |
| 1k | Launch / settled CPU, ms | 225 / 225 | 195 / 205 |
| 1k | Peak and settled RSS, MiB | 62.41 | 61.39 |
| 100k | Count / first paint / Back, ms | 227.55 / 171.10 / 388.75 | 197.20 / 145.35 / 404.30 |
| 100k | Launch / settled CPU, ms | 240 / 240 | 200 / 215 |
| 100k | Peak and settled RSS, MiB | 64.02 | 62.93 |

A separate 50-page run took 809.12 ms with 292.12 ms of CPU and 18.04 ms p95. A 100k sort and navigation run passed with size descending at 497.1 ms, size ascending at 418.9 ms and modified descending at 2,401.6 ms. The host's wall clock advanced discontinuously during this period. Treat these single-run values as diagnostics.

Across [ten ZIP trials per size](benchmarks/2026-12-23-archive.csv), the 100k median and nearest-rank p95 times in ms were 29.42 / 39.15 to first row, 177.28 / 312.86 to completion, 17.50 / 27.68 for search and 117.96 / 126.10 for selected extraction. The maximum peak through extraction was 93.41 MiB. The 10k first-row median and p95 were 25.92 and 55.87 ms. All 20 idle samples showed zero CPU ticks.

### Decoder investigation and retest

A second no-picture failure occurred in an R7 standalone 60-second video run. To isolate the decoder, a diagnostic generated a 60 s MPEG-4 AVI at 1280 × 720 and 15 fps, started FFmpeg repeatedly with the same namespace, resource limits and raw RGB output, and stopped each decoder after reading its first 691,200 bytes. Seven of 40 starts returned zero bytes. FFmpeg reported thread creation or packet buffer allocation failures. With `MALLOC_ARENA_MAX=1` inside the isolated helper, 80 of 80 starts delivered a complete frame. This is evidence of an allocation issue. The failed UI runs did not retain decoder stderr, so the original cause cannot be proven from those logs alone.

The implementation now applies the allocator setting to video helpers as well as Writer. It does not enlarge the address-space, data or CPU limits. The updated optimized test executable had SHA-256 `e5814f0a916e8b4b733a35378fb290723295e97c186a6132916a9079e28bfa69`. This was a later development checkout based on `639c93969d98b5b1a6607bd20c53ff8dce19054c`, with concurrent changes. All 19 focused media tests passed, including 40 fresh application playback sessions to first frame.

- [First paint measurements](benchmarks/2026-12-23-previews.csv) use one initial request and 30 new paths per format in an isolated profile. Each 2 MiB PDF contains ten pages drawing a shared RGB image. The video fixture is a two-second 720p MPEG-4 test pattern. The clock stops on the first GTK paint with an allocated, mapped picture. The earlier optimized build recorded p95 of 46.12 ms for the PDF thumbnail and 110.54 ms for the poster. On battery after the fix, p95 was 62.82 ms and 176.66 ms. These are different power and load conditions. They do not measure full-document browsing or an assortment of real-world codecs.
- [Two one-minute retests with controls](benchmarks/2026-12-23-decoder-retest.csv) both passed. Standalone video presented 898 of 900 frames with p95 scrolling at 19.34 ms. The combined run presented 898 of 900 frames and completed 33 index rebuilds, 9,924 ZIPs and 6,003 terminal lines. Mixed p95 was 19.41 ms and the longest heartbeat gap was 62.06 ms. The scope consumed 111.49 CPU-seconds, reached 338.63 MiB and left zero processes behind.
- Reproduce the media check in an isolated GTK session using the release all-feature test executable and `ODYSSEY_TEST_BWRAP=1 ODYSSEY_TEST_WORD=1 ODYSSEY_PREVIEW_BENCH=1 "$TEST_BINARY" inspect::rich:: --include-ignored --test-threads=1 --nocapture`. The latest terminal fixture uses the local Rust compiler. R7 used Python.

## Packaged commit and release decision

On December 23, an isolated archive of `b9b2311af8aaca7f681e531ebc8f964607ecd165` (tree `95a39786652514f4ca2d33e6a482ba67aa461d5e`) fixed the inputs while work continued in the shared checkout. The compiler, lockfile digest, host and original reference executable are listed under [Reproducibility](#reproducibility). The results below apply only to that archive.

Formatting and strict workspace Clippy passed for the candidate, with Clippy run on both default and full profiles. Gettext validated 220 messages each in German, Spanish, French and Malayalam. The private KWin and D-Bus sessions ran `cargo test --offline --locked --workspace -- --include-ignored --test-threads=1` and the same command with `--all-features` before the separator. The harness reported 644 default and 663 full passes with the Bubblewrap, Word, terminal stress and preview benchmark switches enabled. Some tests guard other fixtures at runtime, so these counts alone cannot establish coverage on an installed desktop.

The full profile includes the content index and terminal panel. Fedora 44 produced the following development artifacts. Staging checks covered diagnostics, desktop and AppStream validation, catalogs, matching executable code sections and declared VTE and SQLite dependencies. VTE remained unloaded at startup. The DEB executable matched the unstripped binary byte for byte. The DEB is a cross-build preview awaiting native validation.

| Artifact | SHA-256 |
| --- | --- |
| Full executable, 8,683,776 bytes | `5ef4c2c786c0bd37d56d3e6f46f0283b651c45789986dc7ba2db88005dc1c171` |
| `odyssey-0.1.0-1.fc44.x86_64.rpm` | `04903cf46914f6fc47f20d6b3382108c62a07b0cfd9c78a987c860609c04ae89` |
| `odyssey_0.1.0-1_amd64.deb` | `537eaf375d0325f6f68b78cc663d2f16efbdf513df05e626dc7a5ed78d308373` |

### Launch and navigation

The [launch samples](benchmarks/2026-12-23-integrated-launch.csv) retain 35 incomplete observations from a series interrupted by a power-state change. Only the 40 rows marked `complete` enter these medians. Each size had ten alternating pairs on AC at the charge limit with the balanced profile and `balance_performance`. Both arms returned the expected file counts and recorded zero idle CPU ticks.

| Files | Build | First populated paint, ms | Count, ms | Back, ms | CPU to count, ms | Settled CPU, ms | Peak and settled RSS, MiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | Reference | 159.95 | 222.60 | 378.70 | 195 | 195 | 62.345 |
| 1,000 | Full | 135.50 | 183.65 | 356.10 | 160 | 170 | 61.555 |
| 100,000 | Reference | 103.40 | 136.20 | 347.15 | 155 | 160 | 63.70 |
| 100,000 | Full | 96.80 | 134.95 | 327.65 | 145 | 155 | 63.41 |

The original relative launch gates passed. The earlier 7.3% slowdown did not recur in this sample. Median time to count at 100k fell 0.92% and CPU to count fell 6.45%. These small differences on a shared machine do not establish a universal speedup. The separate 50 MiB RSS and 150 ms settled CPU goals remain unmet. The [shorter screens](benchmarks/2026-12-23-screening.md) used different builds and a different reference.

### Mixed workloads failed the responsiveness gate

The optimized test executable had SHA-256 `e821b2f7583b0825c7ce0cc9e0e825c7a2f5aaad595a230125761320e60c4f86`. Each 60-second run paced 200 page jumps across 100,000 entries. Mixed runs also rebuilt the index, decoded 720p video, produced terminal output and processed archives. Resource accounting includes fixture setup and descendants in the test scope.

The [combined series](benchmarks/2026-12-23-integrated-mixed.csv) retains the first three pairs of an attempt that stopped on an incomplete workload in pair four. The collector lost that partial row, so the cause remains unknown. After a reporting change to retain incomplete workloads, the identical test executable completed ten pairs. The collector exited with status 1. Nine pairs passed. **Pair nine failed three limits.**

| Pair nine measurement | Observed | Limit |
| --- | ---: | ---: |
| Mixed p95 input to paint | 60.525 ms | 50 ms |
| Increase over idle p95 of 15.213 ms | 45.312 ms | 20 ms |
| Longest GTK heartbeat gap | 104.464 ms | 100 ms |

The [400 events from pair nine](benchmarks/2026-12-23-stall-events.csv) show 14 mixed latencies over 40 ms between 29.72 and 33.91 seconds. Event 107 took 101.306 ms. Median per-run p95 was 17.91 ms mixed and 18.15 ms idle. Those medians conceal the failed pair. The earlier R7 pass cannot clear this failure.

Across completed mixed runs, peak charged memory reached 355.17 MiB against 512 MiB and CPU reached 112.95 CPU-seconds against 120. Peak main-process RSS was 83,508 KiB. Up to 20 proportional-memory reads per mixed run were missed. Cancellation took at most 10.687 ms and the last cooldown sample used at most 0.115 ms of CPU. The video workload missed 22 of 9,000 frames. No processes remained in the scopes.

After this run, the test harness added per-event GTK thread CPU timing and preserved the original event number of the slowest paint. Eight collector tests and a short private desktop check of 400 events passed on a later checkout. This instrumentation leaves the production path and thresholds unchanged. The original events lack thread CPU samples, so the source of the stalls remains unresolved.

### Outstanding qualification

Reproduce the incomplete workload and the stall with the new timing data, isolate the contributing jobs and repeat all ten pairs after any fix. Repeat battery, stress, million-file, independent feature and Flatpak checks on the same final revision. R7 results give earlier coverage only. Complete the [desktop matrix](release-matrix.md), clean native installation, upgrade and rollback checks, accessibility and translation review, physical audio and sync tests, broader codec coverage and cross-device annotation conflict recovery. The [release checklist](release-checklist.md) remains open.
