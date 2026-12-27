# RC.3 engineering screen · 27 December 2026

**Decision · Hold.** This is a development diagnostic. Both builds missed the 50 MiB median settled RSS budget at 1,000 files. The probe stopped on the RC.3 side of pair 5 at 100,000 files after observing one idle CPU tick in three seconds. Exit 2 excludes the series from qualification. Do not drop the failed attempt or fill it with another sample. There is no battery result or performance clearance.

## Setup

Fedora 44, Linux 7.3.10-200.fc44.x86_64, Intel Core Ultra 5 125H, Rust 1.97.1 and GTK 4.22.5. Optimized default builds, private KWin Wayland desktop, Cairo and AT-SPI. Mains connected, balanced platform profile, balance_performance CPU preference. Generated empty files and one hidden file on tmpfs. Cache warmth and thermal conditions were uncontrolled. Times measure the main process using the Odyssey probe. CPU resolution was 10 ms.

Reference built from RC.3 (`028416e`). Early candidate based on `123fe60` with the search stack, Duplicate recovery and Operations changes. This run predates the additional warning before confirming a limited Duplicate and the single-row progress updates in an open panel. The default test length was subsequently increased to 20 pairs per size. This 10-pair screen does not assess relative p95. A full study requires new runs on the exact final files.

| Median | 1k RC.3 | 1k early candidate | 100k RC.3 | 100k early candidate |
|---|---:|---:|---:|---:|
| Count (ms) | 130.70 | 123.50 | 131.95 | 133.80 |
| Populated frame (ms) | 96.40 | 90.55 | 105.45 | 109.60 |
| CPU at count (ms) | 115.00 | 110.00 | 155.00 | 160.00 |
| Settled CPU (ms) | 120.00 | 120.00 | 160.00 | 165.00 |
| Settled RSS (MiB) | 62.46 | 62.22 | 64.05 | 63.45 |
| Peak RSS (MiB) | 62.46 | 62.22 | 64.05 | 63.45 |
| Private memory (MiB) | 33.68 | 33.43 | 35.14 | 34.76 |
| Proportional set size (MiB) | 40.94 | 40.71 | 42.44 | 41.98 |
| Return count (ms) | 322.80 | 317.40 | 336.10 | 306.30 |
| Return frame (ms) | 288.30 | 287.75 | 321.40 | 316.85 |
| Navigation peak RSS (MiB) | 63.81 | 63.68 | 65.54 | 65.08 |
| Navigation RSS (MiB) | 62.90 | 62.76 | 64.63 | 64.16 |
| Scrolled RSS (MiB) | 63.35 | 63.22 | 65.03 | 64.62 |
| Final return RSS (MiB) | 63.81 | 63.68 | 65.54 | 65.08 |

At 100,000 files, the four completed pairs also show both CPU medians above 150 ms for both builds. The early candidate took 1.85 ms longer to reach the count and 4.15 ms longer to show a populated frame at the median. Investigate on a fresh series before accepting the change.

Only complete pairs appear in these descriptive medians, ten small and four large. No confidence or superiority claim follows from them. Profile resident mappings and retained allocations separately before the next change. Keep accessibility, initial rendering and the full settled measurement enabled. Private memory and PSS help locate costs but do not replace the RSS limit.

## Independent search queue check

The synthetic test `wide_queue_stores_one_parent_and_one_delimiter_per_child` compares the capacities of the old path stack and new packed stack for 100,000 sibling names of nine bytes under a 128-byte parent. On this host it used 28,745,728 and 1,048,768 bytes respectively, a 96.35% decrease in queue storage. It then checked every returned path in order. The counts exclude allocator overhead and other search state. They do not measure whole-application memory or search speed.

## Reproduction

```sh
target/release/examples/compare-launch "$RC3" "$CANDIDATE" --ready-desktop \
  --pairs 10 --max-load-ms 200 --max-cpu-ms 150 --max-settled-cpu-ms 150 \
  --max-rss-mib 50 --output new-screen.jsonl
cargo test --locked --bin odyssey wide_queue_stores_one_parent_and_one_delimiter_per_child -- --nocapture
```

[Original 29 records](2026-12-27-quality-screen.jsonl) including the excluded attempt. SHA-256 digests follow.

| File | SHA-256 |
|---|---|
| RC.3 | `15aad4dd9fd842b0dd0237f074873c5efd6a4f9080052cc069bac8ee78a3052c` |
| Early candidate | `abf18631fe697287bcc01bc08d246aa9c8a85c587f71cf085bda57c786684337` |
| compare-launch | `881e5f9507a008b97db370d9dfd247e70a402781121bee71daaca2160cf23317` |
| smoke-linux | `13e8c8e774b287039efd9af505b71c211f1da0b599b8ba1b7e5ca25cf25292b9` |
| Original records | `6c33402e0cc13d16740e3f92f4cccfef31dde8b5345a8c92641451d99a2e2441` |

## Follow-up on the final code

Commit `4fba91d` includes the two later changes. For each size, three rounds rotated RC.3, the optimized candidate and the installed Dolphin 26.12.0 (Fedora 44) so each ran first, second and last once. Same machine, generated tmpfs fixtures, private desktop and AC connected before each launch. The main process was sampled four seconds after its accessible count label appeared. Only Odyssey received show-hidden and parent navigation checks, both after sampling. There was no initial-frame tracing in this run. Values below are medians, except idle ticks which are totals across the three idle windows.

| Files | Build | Count signal (ms) | CPU at count (ms) | Settled CPU (ms) | RSS (MiB) | Private (MiB) | Idle ticks |
|---:|---|---:|---:|---:|---:|---:|---:|
| 1,000 | RC.3 | 125.6 | 110 | 120 | 64.11 | 37.16 | 0 |
| 1,000 | Candidate | 117.8 | 110 | 120 | 62.57 | 35.62 | 0 |
| 1,000 | Dolphin | 286.5 | 220 | 340 | 102.22 | 34.28 | 0 |
| 100,000 | RC.3 | 136.9 | 160 | 170 | 65.43 | 38.71 | 0 |
| 100,000 | Candidate | 114.0 | 150 | 160 | 63.93 | 36.78 | 0 |
| 100,000 | Dolphin | 1567.4 | 2790 | 2820 | 217.43 | 149.68 | 0 |

The candidate's median RSS and time to the count signal were lower than RC.3 in both sizes. At 1,000 files Dolphin used 1.34 MiB less private memory than the candidate despite its higher RSS. Every observed idle window registered zero ticks. The candidate missed the 50 MiB RSS target at both sizes. Its 100,000-file CPU medians also missed the strict under-150 ms target at count and after settling.

This short follow-up cannot qualify a release. The two programs expose counts at different stages of their work. No independent check established the first usable sorted frame across both programs. Helper processes, the cost of independent tasks, battery life and thermal traces are outside this comparison. The two runs use different probe options and must stay separate.

Reproduce with `smoke-linux --ready-desktop --files N BINARY`, adding `--dolphin` for Dolphin. [18 observations in launch order](2026-12-27-launch-rotation.jsonl) include binary digests and power readings.

| File | SHA-256 |
|---|---|
| RC.3 | `15aad4dd9fd842b0dd0237f074873c5efd6a4f9080052cc069bac8ee78a3052c` |
| Candidate | `b99a5017b0646653df4b551732656f76801818952bd8e6ac3838ed61d029c788` |
| Dolphin | `70f7a007e9b4643a514ad0eca7ef3051c5fd9aec47dfabcad402b7f1e5ba0f99` |
| smoke-linux | `13e8c8e774b287039efd9af505b71c211f1da0b599b8ba1b7e5ca25cf25292b9` |
| Follow-up records | `72a009d9c77414f700dbaf205639a3d89b18a7fa39cca9a1bd8270e796a757d7` |
