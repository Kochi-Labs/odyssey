# Odyssey performance measurements

[Overview](../README.md) · [Reproduce the measurements](#reproduce-the-measurements) · [Qualification criteria](quality-evidence.md) · [Release status](release-checklist.md)

These results describe specific builds and workloads. Check the revision, power source and measurement method before comparing results.

## Odyssey vs. Dolphin, Nautilus, Thunar and Nemo

Each time measures launch until the app reports the full file count on a running desktop. **The count signals differ.** They can appear at different stages of sorting and painting, so these timings do not establish a speed ranking.

| File manager | Count signal | 1,000 files | 100,000 files | RAM at 100,000 | CPU at 100,000 |
| :--- | :--- | ---: | ---: | ---: | ---: |
| **Odyssey** | Sorted count label | **97.90 ms** | **94.97 ms** | **57.41 MiB** | **110 ms** |
| Dolphin | File count label | 292.11 ms | 977.61 ms | 216.08 MiB | 2,280 ms |
| Nautilus | Model size | 527.98 ms | 2,248.63 ms | 252.04 MiB | 3,125 ms |
| Thunar | Status bar | 257.36 ms | 6,793.58 ms | 359.89 MiB | 7,590 ms |
| Nemo | Icon count | 486.41 ms | 6,775.18 ms | 474.13 MiB | 8,270 ms |

This historical comparison used ten warm launches per app and folder size **on AC power**. Each value is a median. CPU covers the main process through the count. RAM is its resident memory four seconds later. See the [test conditions and limitations](#five-manager-measurements), [raw results](https://github.com/Kochi-Labs/odyssey/pull/246) and [latest battery measurements](#battery-screening).

[Earlier AC and battery results](#launch-on-ac-and-battery) · [Earlier battery results](#battery-performance) · [Browsing 100,000 files](#browsing-100000-files-on-battery) · [Reproduce the measurements](#reproduce-the-measurements)

The [implementation plan](superpowers/plans/2026-12-23-file-manager.md) tracks recovery, performance, desktop workflows and independent testing. See [release evidence](quality-evidence.md) for qualification limits and the [independent test worksheets](quality-gate.md#prepare-independent-sessions) for study preparation.

## Benchmark details

### Workflow release checks

We compared `b579afc` with `3010142` (release SHA-256 prefix `34e3e3663bca`) on AC with Fedora 44, Core Ultra 5 125H, GTK 4.22.5 and a private desktop. For each folder size, 20 pairs of fresh processes alternated launch order with warm caches. CPU covers startup through the full count. This short check sampled RSS **200 ms after the first frame check**. The five-manager comparison above samples at four seconds.

- **1,000 files** reached the count in a median 95.40 ms, previously 97.94 ms. Median CPU was 90 ms, previously 85 ms. RSS was 56.34 MiB, previously 55.91 MiB.
- **100,000 files** reached the count in a median 95.39 ms, previously 94.62 ms. Median CPU stayed at 110 ms. RSS was 58.01 MiB, previously 57.59 MiB.
- **1,000,000 files** passed all five launches of the million-file check. Median full count was 322.1 ms, the slowest was 335.6 ms, and median first populated frame was 273.1 ms. Median launch CPU was 380 ms, median settled RSS was 72.02 MiB and peak RSS reached 86.10 MiB. Each three-second idle sample recorded zero CPU ticks.

The same binary completed **10,000 consecutive launches with zero failures** on a private desktop with 1,000 visible files and one hidden file. Each new process had to report the expected count, paint the folder and exit cleanly. The observed count took 93.72 ms by median, 107.08 ms at p95 and 193.25 ms at worst. First populated frame took 70.41 ms by median and 79.24 ms at p95. Reproduce this run with `target/release/examples/smoke-linux --stress 10000 --files 1000 target/release/odyssey`.

Both smaller folders missed the 50 MiB RSS goal. The 10 ms CPU counter resolution and run-to-run timing variation limit conclusions about small differences. These AC results apply to that build only.

### Battery screening

After [PR #275](https://github.com/Kochi-Labs/odyssey/pull/275), the GTK startup changes reduced resident RAM in both workloads. **Total CPU and RAM still exceed 150 ms and 50 MiB.** The results below compare `116045d` with `9a2ef37` on battery. Each number is the median of ten fresh launches per build and folder size across two runs.

- **1,000 files** reached the sorted count in 207.25 ms, up from 195.40 ms. CPU through the count rose from 170 to 185 ms and cumulative CPU four seconds later rose from 180 to 190 ms. RSS fell from 62.49 to 62.07 MiB.
- **100,000 files** reached the count in 185.80 ms, down from 204.15 ms. CPU through the count fell from 235 to 220 ms and cumulative CPU fell from 235 to 230 ms. RSS fell from 63.95 to 63.26 MiB.

The small-folder slowdown crossed the regression threshold in the first run. It did not repeat in the second run or in a separate 120-launch speed check. The results do not establish that launch speed is preserved. See [individual runs, GTK memory measurements and raw data](benchmarks/2026-12-23-gtk.md).

#### Previous comparison after PR #274

On battery, Odyssey used **245 ms of total CPU and 64.62 MiB of RAM** at 100,000 files. Both exceed the goals of under 150 ms and under 50 MiB. The results below are medians from six alternating pairs of fresh launches per folder size, comparing the [merge of #274](https://github.com/Kochi-Labs/odyssey/pull/274) with `71a9bb8` on the same discharging laptop.

- **1,000 files** reached the full sorted count in 203.10 ms, up from 194.60 ms. CPU through the count fell from 180 to 175 ms. Cumulative CPU four seconds later rose from 180 to 185 ms. Resident RAM fell from 63.66 to 62.72 MiB.
- **100,000 files** reached the count in 191.05 ms, down from 203.05 ms. CPU through the count fell from 260 to 235 ms. Cumulative CPU fell from 265 to 245 ms. Resident RAM was essentially unchanged at 64.62 MiB, previously 64.63 MiB.

A separate 80-launch speed check found nearly identical small-folder times and a slower large-folder median for the new build. The results do not establish a consistent speed improvement. See the [test conditions, repeats and raw data](benchmarks/2026-12-23-screening.md#launch-after-pr-274).

#### Earlier screens

The first 23 December screening compared the default Rust release at `eaf0313` with a staged build at `71a0860`. Each folder size had two alternating pairs. The laptop was discharging under the balanced profile. Times below are medians from a fresh process to the full sorted count. These short runs cannot qualify a release.

- **1,000 files** took 221.30 ms, up from 207.55 ms. CPU through the count rose from 170 to 210 ms. Four-second CPU rose from 180 to 215 ms, crossing the relative CPU regression limit. Settled RSS fell from 60.84 to 60.60 MiB.
- **100,000 files** took 182.60 ms, down from 200.25 ms. Both CPU measurements fell from 245 to 230 ms. Settled and peak RSS went from 62.32 to 62.40 MiB.

Both workloads missed the 150 ms CPU and 50 MiB RSS targets. All eight launches had zero idle CPU ticks. A separate smaller-shadow experiment also missed both targets and was removed. These tests preceded the network safeguards and new desktop workflows. See the [screening notes and raw samples](benchmarks/2026-12-23-screening.md).

A later [installed-build screen on AC](benchmarks/2026-12-23-screening.md#installed-executable-on-ac) at `962cc6b` also missed the memory target at both sizes. The 100,000-file median count rose from 113.05 to 136.65 ms and CPU through count rose from 150 to 185 ms over four alternating pairs.

After upgrading to `7143e29`, a [four-pair AC repeat](benchmarks/2026-12-23-upgrade-ac.jsonl) measured 121.95 ms to count 1,000 files and 118.05 ms to count 100,000 files. Launch CPU measured 100 and 155 ms, cumulative CPU at four seconds measured 110 and 160 ms, and RSS measured 61.42 and 63.13 MiB respectively. The larger slowdown did not repeat. The baseline counted the same folders in 119.20 and 115.55 ms. These short runs do not establish a speed improvement.

### Launch on AC and battery

In the [million-file AC navigation test](benchmarks/2026-12-23-million.md#extended-validation), the highest RSS across 20 extra returns fell from **94.11 MiB to 78.86 MiB**. The candidate stayed below 90 MiB at every settled, navigation, scroll and return check. Median full-count time was 555.0 ms against 560.8 ms on the control. Both used 720 ms median CPU through the count. These five-launch runs measure a separate workload from the 1,000-file and 100,000-file tests.

The [23 December AC control](benchmarks/2026-12-23-p0-control-ac.jsonl) alternated two pairs per size between the default release at `6c564b2` and a disposable user installation with identical executable bytes. On the same Fedora 44 laptop with a balanced profile and tmpfs fixtures, the installed copy reached the full count in 134.2 ms for 1,000 files and 181.4 ms for 100,000 files (medians). CPU through four seconds after the count was 130 ms and 220 ms respectively. Resident memory was 61.92 MiB and 62.80 MiB. Both sizes missed the memory target and the larger one missed the CPU target. This short control measures variation on AC. Battery qualification remains open.

We compared `7961e5f` with `ccdc0b2` (release binary SHA-256 prefix `0a15ec61bd98`) on a Core Ultra 5 125H with Fedora 44, Btrfs on NVMe, GTK 4.22.5, Cairo, Adwaita and AT-SPI. Each pair started two fresh processes in alternating order on a running desktop. Load time ends at the full sorted count. RSS and settled CPU were sampled four seconds later. CPU counters advance in 10 ms steps. [Paired measurements](https://github.com/Kochi-Labs/odyssey/pull/203)

On AC at the 80% charge limit, ten alternating pairs per size used `balance_performance`. All 40 launches recorded zero idle CPU ticks. Every candidate launch finished in under 200 ms and median launch CPU stayed below 150 ms. Both sizes exceeded the 50 MiB RSS target.

- **1,000 files** took 111.55 ms by median, down from 117.30 ms. The slowest candidate took 119.1 ms. The median first populated frame went from 79.0 to 75.6 ms. Median CPU was 90 ms at both samples for both builds. Median RSS went from 55.48 to 55.50 MiB and **Back** navigation from 306.70 to 305.45 ms.
- **100,000 files** took 117.85 ms by median, down from 129.45 ms. The slowest candidate took 136.4 ms. The median first populated frame went from 90.40 to 82.95 ms, launch CPU from 115 to 110 ms and four-second CPU from 120 to 115 ms. Median RSS was essentially unchanged at 57.170 and 57.175 MiB. **Back** navigation went from 313.65 to 313.50 ms.

On **battery**, we compared `8549637` with `cf0b9d7` (release SHA-256 prefix `b4fe8e358381`) on the same setup. All 40 fresh launches used warm filesystem caches, recorded `Discharging` and `balance_power` before and after the run, and spent zero CPU ticks in the three-second idle window. The executable grew by 544 bytes to 3,712,368 bytes.

- **1,000 files** loaded in **189.25 ms** by median, down from 194.00 ms. First paint went from 130.75 to 125.20 ms and Back from 339.10 to 342.00 ms. Launch CPU stayed at 140 ms and cumulative CPU at four seconds went from 145 to 150 ms. Median RSS rose from 55.58 to 55.69 MiB and peak RSS reached 56.00 MiB.
- **100,000 files** loaded in **184.00 ms** by median, up from 179.60 ms. First paint went from 120.05 to 122.85 ms and Back from 361.15 to 342.70 ms. Launch CPU stayed at 165 ms and cumulative CPU at four seconds went from 170 to 175 ms. Median RSS rose from 57.21 to 57.48 MiB and peak RSS reached 57.96 MiB.

In ten alternating pairs per size, four small and two large candidate launches missed the 200 ms target. The respective slowest times were 212.4 and 219.8 ms. Both sizes exceeded 50 MiB and the larger folder missed the [150 ms CPU target](https://github.com/Kochi-Labs/odyssey/issues/140). The smaller amount of work per file row did not reduce median launch CPU.

### Compact directory entries on AC power

Each directory entry now occupies 16 bytes on x86-64, down from 24. Short names still fit inline. Longer names share storage within a batch. Unusual file types retain the full provider value.

We compared `daefaa1` with `b129185` plus the compact entry change (release binary SHA-256 prefix `706961b23499`). The run predates the download recovery merge. Ten alternating pairs per size used a Core Ultra 5 125H on AC at its charge limit, Fedora 44, Btrfs on NVMe, GTK 4.22.5, Cairo, Adwaita and AT-SPI. CPU counters advance in 10 ms increments.

- **1,000 files** took 124.8 ms by median, previously 128.5 ms. The first populated frame took 85.5 ms. Median CPU was 90 ms at both the count and the four-second sample. Median RSS was 55.43 MiB. Eight launches were under 200 ms. The other two took 203.0 and 299.9 ms.
- **100,000 files** took 143.2 ms by median, previously 144.9 ms. The slowest launch took 185.3 ms. The first populated frame took 97.4 ms. Median launch CPU fell from 130 to 125 ms and settled CPU fell from 135 to 130 ms. Median settled and peak RSS fell from 57.73 to 56.89 MiB. Median **Back** time rose from 324.0 to 334.8 ms.
- **1,000,000 files** took 222.5 ms by median across five launches (153.4–606.6 ms). Median first frame was 183.1 ms, CPU was 270 ms, settled RSS was 71.39 MiB and peak RSS reached 71.82 MiB. The earlier series had a different background load.

All 40 paired launches and five million-file launches recorded zero idle ticks. The two smaller workloads met the median CPU target on AC. Both missed the 50 MiB memory target. The 1,000-file case missed the per-launch time limit. That comparison did not include a battery run.

### Battery performance

We compared `e61c3a3` with `82f3e97` on a Core Ultra 5 125H with Btrfs on NVMe, Fedora 44, Linux 7.3.9, Rust 1.97.1, GTK 4.22.5, Cairo and Adwaita. We alternated launch order in ten pairs per size and repeated the 100,000-file test for another ten pairs. The table includes both sets. Each launch used a fresh process and warm filesystem caches. The laptop was discharging with `balance_power` before and after each launch. [Raw measurements and profiles](https://github.com/Kochi-Labs/odyssey/pull/176) · [Previous battery comparisons](https://github.com/Kochi-Labs/odyssey/blob/e61c3a3/README.md#battery-performance)

Odyssey now creates the address field, connection controls and folder tree scroller when you first use them. Release builds use Rust’s thin link-time optimization, one code generation unit and stripped symbols. The executable shrank from 6,086,280 to 3,484,752 bytes.

**1,000 files.** Median load time went from 224.4 to 221.7 ms, the slowest load from 250.9 to 252.8 ms, the first populated frame from 142.7 to 143.0 ms and **Back** navigation from 348.6 to 361.4 ms. Median CPU through the count went from 160 to 170 ms and cumulative CPU four seconds later from 170 to 175 ms. Median resident memory went from 56.09 to 55.62 MiB and the highest peak from 56.29 to 55.86 MiB.

**100,000 files.** Median load time went from 212.3 to 212.0 ms, the slowest load from 248.2 to 251.7 ms, the first populated frame from 138.4 to 142.9 ms and **Back** navigation from 353.4 to 350.8 ms. Median CPU through the count went from 210 to 200 ms. Four seconds later both builds had used 210 ms. Median resident memory went from 58.43 to 58.07 MiB. The highest peak rose from 58.71 to 58.82 MiB.

Resident memory fell in 28 of 30 pairs. The new build loaded 100,000 files faster in 9 of 20 pairs. The first set was 2.4 ms slower by median load time and the second was 4.4 ms faster. We saw no consistent change in total load time.

**Targets.** All 30 candidate loads finished in under 450 ms. All 60 three-second idle samples recorded zero CPU ticks. Neither folder size met the [under 150 ms launch CPU goal](https://github.com/Kochi-Labs/odyssey/issues/140). CPU counters advance in 10 ms steps. The median paired CPU difference was zero at both sizes.

### Browsing 100,000 files on battery

In ten alternating pairs of instrumented release builds, scrolling 50 pages took 813.8 ms before and 812.1 ms after. CPU fell from 483.6 to 469.0 ms and resident memory after scrolling fell from 70.84 to 69.96 MiB. Both builds bound 205 rows and submitted 12 metadata requests by the first visible file size.

- **View changes.** Switching to Icons went from 55.3 to 54.4 ms. Returning to Details went from 22.9 to 23.4 ms.
- **Filtering and sorting.** Filtering went from 29.4 to 28.8 ms, reversing name order from 204.5 to 206.5 ms and grouping from 28.0 to 27.2 ms. Showing a newly created file went from 92.6 to 91.9 ms.
- **Selection.** Selecting all took 7.8 ms in both builds. Calculating the total went from 231.5 to 230.7 ms.
- **Recursive search.** Across 40 pairs, elapsed time for zero, 100 and 100,000 matches went from 21.1 to 21.0 ms, 36.0 to 38.0 ms and 75.4 to 75.8 ms respectively. CPU went from 26.3 to 25.8 ms, 46.9 to 49.2 ms and 78.0 to 79.8 ms. The 100-match search remained slower after repeating the test.

**File operations.** Across ten pairs, copying 1,000 files of 4 KiB each went from 51.0 to 51.9 ms and copying a 64 MiB file from 1.67 to 1.57 ms. These Btrfs timings exclude disk flushes. Cancelling a copy went from 0.16 to 0.14 ms, resuming it from 1.09 to 1.00 ms and retrying 100 resolved conflicts from 10.4 to 5.7 ms.

**WebDAV.** In three pairs per size against a loopback server with a 10 ms delay per request, the full count took 168.3 to 172.5 ms for 1,000 files and 4.20 to 4.40 s for 100,000 files. Each sequence made one OPTIONS and four folder PROPFIND requests, with no per-file requests. At 100,000 files the median longest GTK timer gap fell from 23.0 to 20.6 ms.

### Delayed WebDAV listing

The original probe opened each folder from an existing window in a private GVfs session on the same machine. The loopback server added 10 ms per OPTIONS and PROPFIND. These are single observations on `d88a83e`. Both runs used one OPTIONS, three PROPFINDs and zero GETs.

| Entries | First populated paint | Full count | Process CPU | Final RSS |
| ---: | ---: | ---: | ---: | ---: |
| 1,000 | 127.6 ms | 115.2 ms | 81.9 ms | 60.16 MiB |
| 100,000 | 3,344.0 ms | 3,344.2 ms | 1,748.5 ms | 69.12 MiB |

The model publishes sorted rows together. A 2 ms poll observes the count, so the paint callback can run first. CPU and RSS include sorting by Size in both directions, sorting by Modified and scrolling to the end and back. They exclude the server, GVfs and compositor.

The [current probe](development.md#run-authenticated-network-checks) also enables Type, groups by month and tracks the largest gap between 10 ms GTK timer callbacks. The fixture uses a common file size and modification time. Odyssey stores each repeated value once per batch of up to 255 rows. Distinct values use packed columns. Files with a display label different from their original filename retain both names and their listing metadata.

We repeated the current probe on battery in ten alternating pairs per size (`384861e` and `adfa78e`). Every listing used one OPTIONS and three PROPFIND requests, with no GET or HEAD requests. Resident memory fell in every pair. At 100,000 entries, median RSS fell from 72.11 to 71.28 MiB. Median count time rose from 4.111 to 4.169 s, although the new build finished sooner in six pairs. Median CPU time through scrolling rose from 2.903 to 2.957 s. The median largest gap between GTK callbacks rose from 21.3 to 23.9 ms.

### Remote browsing and regular file transfers

[PR #145](https://github.com/Kochi-Labs/odyssey/pull/145) compares main (`643520b`) and `269d9e6` on Fedora 44, Core Ultra 5 125H, Btrfs/NVMe, Rust 1.97.1 and GTK 4.22.5. The release builds ran in alternating order. The 1,000-entry WebDAV case and local copy jobs each completed ten pairs. The 100,000-entry WebDAV case is preliminary, with two complete pairs. Values are medians with the slowest elapsed time in parentheses. The WebDAV and copy probes used logical CPUs 0–7.

The read-only loopback WebDAV fixture used GVfs, a 10 ms delay per request and a private KWin Wayland session with Cairo. Each run opened the folder, scrolled to the end and back, enabled Type, sorted by Size, reversed it, sorted by Modified and grouped by month. CPU covers the Odyssey process through grouping. RSS was sampled 220 ms after the first visible size. A 10 ms GLib timer recorded the largest interval between callbacks in each run. These figures exclude the server and GVfs processes.

| Entries | Build | Sorted count ms (slowest) | First paint ms | First visible size ms | Sequence CPU ms | Loaded RSS MiB | Largest GTK timer gap ms |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | Main | 80.2 (84.3) | 99.1 | 153.2 | 152.2 | 58.95 | 18.4 |
| 1,000 | Branch | 78.8 (94.9) | 96.9 | 151.0 | 134.6 | 59.13 | 18.8 |
| 100,000 | Main | 2239.0 (2409.2) | 2256.9 | 2269.8 | 3019.6 | 62.92 | 18.0 |
| 100,000 | Branch | 1906.7 (1988.5) | 1925.2 | 1938.5 | 2850.2 | 62.94 | 18.7 |

Both sizes used one OPTIONS and four folder PROPFIND requests per run. Per-file PROPFIND requests fell from 52 to 27, reducing total requests from 57 to 32. Neither build issued GET or HEAD. At 1,000 entries, median CPU fell 11.6%, loaded RSS rose 0.18 MiB and the slowest count took 10.6 ms longer. The 100,000-entry sample is too small to establish a speedup. This pass did not repeat the local launch benchmark or measure live SFTP latency. The executable grew by 8,800 bytes (0.18%).

| Same-volume Btrfs job | Main ms (slowest) | Branch ms (slowest) | Main CPU ms | Branch CPU ms |
| --- | ---: | ---: | ---: | ---: |
| 1,000 × 4 KiB | 27.789 (38.123) | 27.171 (32.181) | 27.608 | 26.542 |
| 1 × 64 MiB | 0.430 (0.468) | 0.430 (0.459) | 0.122 | 0.095 |
| Retry 100 × 4 KiB after conflicts | 2.665 (3.029) | 2.365 (2.825) | 2.408 | 2.240 |
| Cancel after 1 MiB | 0.078 (1.245) | 0.066 (0.143) | — | — |
| Retry interrupted and conflicted items | 0.305 (0.509) | 0.287 (0.699) | — | — |

Copies used warm sources and fresh destinations on the same Btrfs volume. Timing covered queue submission through idle. The probe checked every output byte and modification time after timing. Cancellation started at the first 1 MiB progress callback of a 4 MiB file. Retry copied the interrupted file from the beginning and retried a conflict after the destination was cleared. Btrfs can share extents, so logical throughput can exceed physical disk bandwidth.

For 1,000 small files, median CPU fell 3.9% and logical throughput rose from 140.6 to 143.8 MiB/s. The 64 MiB job was effectively unchanged at 0.430 ms in both builds. Median cancellation time fell 16%. The slowest retry of the interrupted and conflicted pair rose from 0.509 to 0.699 ms. The last two rows measure elapsed time only.

### Large selections and recursive search

[PR #144](https://github.com/Kochi-Labs/odyssey/pull/144) compares main (`5f7d03e`) with `b67e067` on Fedora 44, Core Ultra 5 125H, Btrfs/NVMe, GTK 4.22.5 and Rust 1.97.1. Each comparison used ten alternating pairs of warm release builds under private KWin Wayland sessions with Cairo. The selection probes ran before the last recursive search changes. The PR includes repeat measurements on the final code. Values are medians. Parentheses give the slowest elapsed time.

| Workload | Main ms (slowest) | Branch ms (slowest) | Main CPU ms | Branch CPU ms |
| --- | ---: | ---: | ---: | ---: |
| Select All to size total | 206.01 (319.47) | 174.49 (179.98) | 144.04 | 107.71 |
| Filter 100,000 selected to 300 | 26.08 (31.64) | 19.38 (25.39) | 25.99 | 19.20 |
| Search, 0 hits | 10.64 (13.73) | 10.19 (11.37) | 12.03 | 11.79 |
| Search, 100 hits | 10.82 (26.78) | 9.46 (16.05) | 16.08 | 13.51 |
| Search, 100,000 hits | 41.20 (52.43) | 41.86 (55.00) | 38.69 | 37.15 |

The selection test waited for the exact total of 100,000 zero-byte files, including the 100 ms delay for rapid selection changes. The filter test timed the synchronous model update with 300 scattered matches still selected. Recursive search covered 100 folders of 1,000 files each, from editing the toolbar query until the model and status agreed, before the next paint. CPU covers the whole process.

Median CPU fell 25% for the size total, 26% for filtering the selection and 16% for 100 search hits. At 100,000 hits, median GTK insert notifications fell from 238.5 to 137.5. CPU fell 4%, while elapsed time rose 0.66 ms. In ten more alternating pairs on logical CPUs 0–7, this same search took 39.79 ms on main and 38.94 ms on the branch. CPU fell from 36.85 to 34.20 ms. The CPU savings repeated. The small elapsed-time difference changed direction.

| Files | Build | Count ms (slowest) | CPU ms at count / 4 s later | RSS MiB at 4 s / max peak | Over 700 ms |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1,000 | 5f7d03e | 475.6 (494.8) | 100 / 100 | 58.24 / 58.96 | 0 |
| 1,000 | b67e067 | 483.8 (545.6) | 100 / 105 | 58.30 / 58.68 | 0 |
| 100,000 | 5f7d03e | 489.5 (631.8) | 140 / 145 | 60.74 / 61.29 | 0 |
| 100,000 | b67e067 | 480.6 (556.8) | 140 / 140 | 60.47 / 61.55 | 0 |

The launch check used fresh generated folders with one extra hidden file. The large case included `--navigation`. Launch CPU has 10 ms resolution. At 100,000 files the median first populated frame improved from 449.4 to 441.4 ms. Back reached the count in 313.0 ms, down from 323.4 ms. The smaller folder took about 8 ms longer to launch. All 40 three-second idle checks recorded zero CPU ticks. The release binary grew by 46,624 bytes (0.94%).

### Metadata for visible rows

GTK prepares extra rows above and below the visible list. Odyssey reserves space for the selected columns immediately and creates their labels when a row first enters view. The filename keeps the same width as the details appear. Recycled rows reuse their labels. A separate 100,000-file run counted 265 GTK labels in the window after startup, down from 651. Detail reads run asynchronously for visible rows. A failed read waits for a new binding or refresh before retrying.

We compared the release code of `261c288` and `e9b930c` in ten alternating release pairs per folder size on Fedora 44, Core Ultra 5 125H, Btrfs/NVMe, GTK 4.22.5 and Rust 1.97.1. Each launch used a fresh warm fixture and private KWin Wayland session with Cairo. Both builds already limited metadata reads to visible rows. The 100,000-file runs included `--navigation`. Values are medians except for the slowest count and maximum peak RSS. CPU covers the Odyssey process and has 10 ms resolution. The second sample includes all CPU through four seconds after the observed count.

| Files | Detail labels | Count | Slowest count | CPU at count | CPU after 4 s | RSS after 4 s | Maximum peak RSS |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | All mapped rows | 506.5 ms | 681.6 ms | 120 ms | 120 ms | 60.46 MiB | 60.69 MiB |
| 1,000 | On first view | 481.7 ms | 701.4 ms | 95 ms | 100 ms | 58.39 MiB | 58.77 MiB |
| 100,000 | All mapped rows | 509.4 ms | 615.3 ms | 165 ms | 165 ms | 63.34 MiB | 63.56 MiB |
| 100,000 | On first view | 481.5 ms | 551.7 ms | 130 ms | 135 ms | 60.78 MiB | 61.47 MiB |

| 100,000 files | Previous | On first view |
| --- | ---: | ---: |
| First populated frame, ms | 467.7 | 439.9 |
| Back to observed count, ms | 320.0 | 317.5 |
| Back to populated frame, ms | 339.8 | 322.6 |
| Back CPU to count, ms | 150 | 150 |
| Back RSS, MiB | 64.30 | 61.64 |
| Show hidden, ms | 257.3 | 257.1 |
| Up to parent, ms | 293.1 | 291.0 |

At 100,000 files, median startup CPU fell 21% and median RSS fell about 2.6 MiB. All ten new launches finished within 700 ms. The 1,000-file median also improved, though its slowest run took 701.4 ms. All 40 three-second idle samples recorded zero CPU ticks. The release executable grew by 5,616 bytes. The [PR measurements](https://github.com/Kochi-Labs/odyssey/pull/143) include raw runs and separate browsing checks.

<details>
<summary>Earlier comparison of metadata reads on main and the first viewport build</summary>

We compared `c3c1152` with `698fb2c` in ten alternating release pairs per folder size on Fedora 44, Core Ultra 5 125H, Btrfs/NVMe, GTK 4.22.5 and Rust 1.97.1. Each launch used a fresh warm fixture and private KWin Wayland session with Cairo. The 100,000-file runs included `--navigation`. Values are medians except for the slowest count and maximum RSS. CPU covers the Odyssey process. The harness samples cumulative CPU again four seconds after the observed count, alongside RSS.

| Files | Build | Count | Slowest count | CPU at count | CPU after 4 s | RSS after 4 s | Maximum peak RSS |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | Main | 492.3 ms | 629.7 ms | 120 ms | 120 ms | 60.21 MiB | 60.41 MiB |
| 1,000 | Visible rows | 495.8 ms | 533.4 ms | 120 ms | 120 ms | 60.26 MiB | 60.97 MiB |
| 100,000 | Main | 528.8 ms | 625.4 ms | 160 ms | 165 ms | 62.95 MiB | 63.35 MiB |
| 100,000 | Visible rows | 516.4 ms | 621.6 ms | 165 ms | 170 ms | 63.05 MiB | 63.18 MiB |

All ten large-folder launches on each build finished under 700 ms. Every idle window recorded zero CPU ticks over three seconds. The first populated frame moved from 493.7 to 480.5 ms. Returning with Back took 316.9 and 341.2 ms to the count, respectively. Median CPU at launch missed the 150 ms target by 15 ms on the new build. A separate trace counted 205 and 12 asynchronous row metadata requests through 1.5 seconds after the first populated frame. The reduction in requests did not translate into lower median launch CPU or RSS in this series.

Five separate alternating pairs of instrumented GTK runs scrolled a 100,000-file list to the bottom. Median time through the next paint fell from 15.51 to 8.33 ms. CPU through 200 ms after paint fell from 21.87 to 13.18 ms. Median RSS after scrolling was 62.32 and 62.41 MiB, respectively. On a separate warm tree, recursive search for 100 matches took 10.57 and 12.76 ms. Searching for 100,000 matches took 43.79 and 40.72 ms.

</details>

### Large-folder search, grouping and live updates

Release builds from `6c5dca2` and `259de0b` ran on the same Fedora 44 system (Core Ultra 5 125H, Rust 1.97.1, GTK 4.22.5). Each workload used 100,000 entries. The worker measurements below exclude directory enumeration and GTK painting.

| Workload | Before | After |
| --- | ---: | ---: |
| Build a recursive result model with 100,000 hits in 100 folders | 8.85 ms | 1.53 ms |
| RSS of that standalone result-model process | 20.93 MiB | 7.24 MiB |
| Group by month with modification times shared by 100 consecutive files | 130.1 ms | 2.6 ms |
| Group by extension with four lowercase suffixes | 4.58 ms | 4.19 ms |
| Merge one deletion into the sorted snapshot | 2.73 ms | 1.15 ms |
| Merge 32 deletions into the sorted snapshot | 2.97 ms | 2.24 ms |

The result-model figures are medians of eleven alternating pairs. The worker packs sibling filenames into batches and GTK constructs full paths as it displays rows. Sparse batches have more bookkeeping per hit. Grouping figures are medians of three passes over the same entries. Date grouping reuses the last converted timestamp and extension grouping borrows lowercase suffixes. The live-update figures are medians of five alternating pairs, each averaging sixteen merges over cached filenames.

Seven alternating pairs of GTK searches on warm Btrfs measured the time from changing the toolbar entry to the model reporting completion. The 100,000-hit median fell from 52.2 to 43.0 ms and process CPU from 57.9 to 40.2 ms. The 100-hit query took 12.3 and 14.8 ms respectively, and the zero-hit query took 10.7 and 10.0 ms. These timings exclude the next frame paint.

In three paired warm launches, the updated build reached the 100,000-item count in a median 601.0 ms (slowest 686.7 ms), compared with 610.2 ms (slowest 734.2 ms) on its parent. Median RSS was 62.72 versus 62.69 MiB and process CPU to the count was 190 versus 170 ms. The fresh-mount fixture could not run in this session because the host denied the FUSE mount.

### First visit to 100,000 files

We compared the remote-listing and copy-retry changes with their parent on Fedora 44 (Core Ultra 5 125H, GTK 4.22.5, private KWin Wayland session, Cairo renderer, NVMe). Each build had three fresh launches on generated Btrfs folders and six on fresh read-only ext4 mounts through fuse2fs 1.47.3. The table reports medians and the slowest observed count. CPU and RSS cover the Odyssey process. All launches recorded zero idle CPU ticks over three seconds.

| Fixture | Revision | First populated frame | Observed count | Slowest count | CPU to count | RSS after 4 s | Under 700 ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Warm Btrfs | `5e9f820` | 443.5 ms | 475.9 ms | 497.3 ms | 150 ms | 62.69 MiB | 3/3 |
| Warm Btrfs | `130e4a4` | 455.9 ms | 488.2 ms | 599.2 ms | 150 ms | 62.64 MiB | 3/3 |
| Fresh ext4/FUSE mount | `5e9f820` | 435.7 ms | 466.8 ms | 502.9 ms | 135 ms | 62.62 MiB | 6/6 |
| Fresh ext4/FUSE mount | `130e4a4` | 437.1 ms | 470.1 ms | 713.8 ms | 130 ms | 62.69 MiB | 5/6 |

For the ext4 runs we unmounted between launches, evicted the 384 MiB backing image from the Linux page cache with `POSIX_FADV_DONTNEED`, and verified zero resident pages with `mincore` before each mount. Desktop libraries and the NVMe controller retained their normal cache state. These runs include FUSE overhead. The warm benchmark creates its fixture immediately before launch.

### Filename search

Seven alternating pairs of release-mode GTK runs searched a warm Btrfs/NVMe tree of 100 folders containing 1,000 files each. Each query followed a 250 ms pause. The clock ran from changing the toolbar or popup text to the result model containing the expected count and the completion status being set. These medians include input handling, traversal and model updates. They exclude the next frame paint.

| Recursive filename query | Matches | Previous popup (`b04c1f7`) | Inline search | Previous / inline process CPU |
| --- | ---: | ---: | ---: | ---: |
| `unfindable.abc` | 0 | 184.2 ms | 10.0 ms | 24.6 / 11.7 ms |
| `FiLe-0999` | 100 | 186.1 ms | 12.4 ms | 34.0 / 18.9 ms |
| `FILE-` | 100,000 | 3,363.5 ms | 47.3 ms | 271.7 / 52.5 ms |

For the 100-match query the first result entered the model after a median 1.0 ms, previously 168.6 ms. In twelve separate alternating pairs, traversal and matching alone took 8.0 ms for 100 hits, down from 17.0 ms. The previous popup also waited 150 ms before starting and delivered at most 512 results per 16 ms interval. Inline search dispatches a settled query immediately and wakes GTK when hits arrive. Closely spaced edits cancel obsolete work and debounce the replacement query for 75 ms.

Each pane creates its search box and scope controls on first use. Reopening a filtered tab restores the controls even when only a file type was selected. Current-folder search reuses the directory snapshot and can narrow an ungrouped query by searching its previous hits. Both scopes compile the case-insensitive matcher once per query and preserve Unicode case folding. Recursive search sends the first match immediately. On Linux the worker then packs up to 512 matches at a time and flushes partial batches before reading more directory entries. Up to 1,024 matches can wait in the queue. GTK creates result rows on demand. No background index is required.

### Startup with the full feature set

Twelve fresh launches per build opened a 100,000-file folder on warm Btrfs/NVMe. Each block ran all three releases with the same `smoke-linux --navigation` harness. We cycled through all six orders twice. Each launch used a fresh fixture and private KWin Wayland and D-Bus session on Fedora 44 (Core Ultra 5 125H, GTK 4.22.5, Cairo). Times and memory below are medians unless marked otherwise.

| 100,000-file workload | Before the feature batch (`b0a143e`) | After the feature batch (`e144020`) | On-demand menus and group rows (`3e70b70`) |
| --- | ---: | ---: | ---: |
| Launch to observed sorted count | 423.2 ms | 450.4 ms | **417.5 ms** |
| Slowest launch to count | 484.3 ms | 571.7 ms | 654.0 ms |
| Launches under 700 ms | 12/12 | 12/12 | **12/12** |
| Launch to first populated frame | 390.4 ms | 416.8 ms | **386.8 ms** |
| Process CPU through observed count | 155 ms | 155 ms | **150 ms** |
| Resident RAM four seconds later | 63.51 MiB | 64.21 MiB | **62.95 MiB** |
| Back to folder, observed count | 355.2 ms | 313.8 ms | 339.9 ms |
| Back to folder, first populated frame | 341.7 ms | 342.0 ms | 341.0 ms |
| Resident RAM after scrolling to the bottom | 64.38 MiB | 65.09 MiB | 63.82 MiB |

The 1,000-file folder opened in a median 410.5 ms over nine fresh launches of `3e70b70`. In all 36 of the 100,000-file launches the process used zero CPU ticks during the three-second idle check. CPU samples have 10 ms resolution. The two endpoints can arrive in either order when navigating Back. GTK records the first populated frame, while a separate accessibility client polls for the count. The release executable measured above has SHA-256 `15f0d42a18a62e0915fcfebc178b58cc1d08e866e9530ae70139e55f8a9b319a`.

Three separate `/proc/self/smaps` profiles per build, sampled 2.5 seconds after window presentation, found a mean 645 KiB RSS increase between `b0a143e` and `e144020`. About 385 KiB came from resident pages of the executable, 104 KiB from the heap, and 51 KiB from other anonymous mappings. The directory scanner and default sort were unchanged. Constructing View, Select and Tabs popovers on first use removed 189 widgets from startup. Ordinary Details rows now attach directly to their list item, adding a container only when they first display a group heading. This removed 205 more widgets in the fixture, bringing the initial widget count from 1,798 to 1,404. Shortcuts and menu actions remain available as soon as the window opens.

Six additional instrumented launches per build measured process CPU inside GTK startup. From activation to calling `gtk_window_present`, the median went from 7.7 ms on `e144020` to 4.9 ms. From activation through the first populated frame it went from 76.3 ms to 71.0 ms. Part of the menu work moves to first use. The first View popup call took a median 4.6 ms, up from 2.9 ms, and reopening it took about 1 ms on both builds. These popup timings end when GTK returns from the call.

### Earlier scanner and memory comparison

We compared the baseline (`695e98b`) with the optimized release (`10c2017`). Across 10 launches of the 100,000-file fixture, the optimized build used 2.49 MiB less resident RAM and 10 ms less process CPU at the median. Median launch to the observed count rose by 8.7 ms, and the slowest optimized launch took 604.5 ms.

### Native scanner and executable size

At the time of this measurement, an x86-64 directory entry occupied 24 bytes, down from 40 on `695e98b`. A release-mode driver timed reading and name-sorting 100,000 local files, with nine alternating warm-cache runs per build. These measurements exclude GTK startup and painting.

| Filename workload | Baseline scan and sort | Optimized scan and sort |
| --- | ---: | ---: |
| 12-byte names, created in order | 19.64 ms | 11.75 ms |
| 12-byte names, shuffled creation order | 47.69 ms | 31.38 ms |
| 70-byte names, created in order | 26.33 ms | 19.32 ms |
| 70-byte names, shuffled creation order | 55.52 ms | 40.67 ms |

In a separate instrumented run, short names took 21 Rust allocations or reallocations during the scan, down from 200,804. For long names the count fell to 3,933. The release executable went from 1,591,944 to 1,547,008 bytes with the same build profile and the same direct shared-library dependencies. This measures the executable on disk, excluding system libraries.

### Sorting 100,000 files

Five alternating pairs of private Wayland runs used sparse files with varied sizes and modification times. Each timing starts with an AT-SPI header activation and stops when the expected filename appears at row one. This includes GTK activation, metadata collection when needed, list publication and the accessibility probe. CPU and RSS cover the Odyssey process. RSS is sampled as soon as the new first row is observed.

| Action | Baseline elapsed | Optimized elapsed | Baseline CPU | Optimized CPU | Baseline RSS | Optimized RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Size, largest first | 516.8 ms | 496.6 ms | 0.28 s | 0.26 s | 64.73 MiB | 60.77 MiB |
| Reverse Size, smallest first | 416.5 ms | 414.4 ms | 0.17 s | 0.18 s | 64.12 MiB | 60.88 MiB |
| Modified, newest first | 539.6 ms | 510.8 ms | 0.31 s | 0.28 s | 70.36 MiB | 64.63 MiB |

Changing direction walks the already ordered groups and keeps ties in filename order. In a separate release microbenchmark on 100,000 cached distinct sizes, median snapshot construction and reversal took 1.59 ms, down from 30.06 ms when re-sorting indices. The linear pass also removed an 800,000-byte temporary index on x86-64. These timings exclude GTK.

### Desktop Trash

Five release runs each moved 256 small files to a private desktop Trash on Btrfs/NVMe, restored them, and checked their names and contents. The times below cover the backend calls with GVfs already running. Enumeration, verification and GTK rendering were outside the timed loops. Process CPU excludes the separate GVfs daemon.

| Operation on 256 files | Median elapsed time | Median process CPU |
| --- | ---: | ---: |
| Move to Trash | 81.75 ms | 52.73 ms |
| Restore to original paths | 114.45 ms | 37.37 ms |

In one private Wayland session, opening the populated Trash from an existing window took 371.1 ms to show all 256 entries. Odyssey used 57.52 MiB RSS four seconds later and accumulated 0 CPU ticks over the following 60 seconds (10 ms per tick). An item trashed by another process appeared in the count after 115.8 ms.

### Background copies

A release-mode driver submitted real jobs to the Rust queue and waited for it to drain. Nine alternating runs per build used warm source files and a fresh destination on the same Btrfs/NVMe volume. Output file counts and SHA-256 contents were checked after timing.

| Copy workload | Baseline (`695e98b`) elapsed / CPU | Optimized elapsed / CPU |
| --- | ---: | ---: |
| 1,000 files, 4 KiB each | 27.13 / 26.90 ms | 26.28 / 25.91 ms |
| One 64 MiB file | 1.15 / 1.00 ms | 1.07 / 0.76 ms |

These timings cover the queue and filesystem work. The picker, GTK rendering and disk flush are outside the measurement. Same-volume Btrfs can share file extents, so a copy to another drive can take substantially longer.

### Folder listing

Each process opened a newly generated folder of empty files plus one hidden file. The timer started at process launch and stopped when the accessibility tree reported the full visible count. For Odyssey and Dolphin the harness reads the item-count label. For Nautilus it reads the `setsize` attribute on the first visible file in the default grid view. Odyssey publishes its count when the complete sorted list is available. Painting and row detail queries can continue afterward.

We compared the optimized build with `695e98b` in 10 alternating pairs on the 100,000-file fixture. The first populated frame records when GTK paints the sorted filenames. The launch-to-count timing records when the external accessibility probe observes the count.

| 100,000-file workload | Baseline (`695e98b`) | Optimized |
| --- | ---: | ---: |
| Launch to sorted count, median | 406.6 ms | 415.3 ms |
| Launch to sorted count, slowest | 577.8 ms | 604.5 ms |
| First populated frame, median | 376.0 ms | 374.4 ms |
| Process CPU through observed count, median | 155 ms | 145 ms |
| Resident RAM after four seconds, median | 59.91 MiB | 57.42 MiB |
| Back to the folder, median time to observed count | 325.4 ms | 309.5 ms |
| Resident RAM after scrolling to the bottom, median | 63.95 MiB | 60.38 MiB |

The optimized build met the 700 ms target in 10/10 launches, compared with 10/10 on the baseline. Both builds recorded zero idle CPU ticks in every three-second sample. Across nine 1,000-file launches per build, median launch to observed count was 406.2 ms on the baseline and 418.0 ms on the optimized build. Median process CPU was 110 ms for both. The launch measurements include a 25 ms polling interval.

We also tested deferring row details until after layout. Although this reduced fixture metadata lookups from 205 to 13, it kept a second 2.27 MiB Wayland drawing buffer resident in a 1,000-file folder. The optimized build keeps the existing row-loading behavior.

In an earlier comparison, the sortable-header build and its parent (`df13619`) each opened 100,000 files in the default name order five times, alternating the starting build.

| Build | Median launch to count | Slowest launch | Under 700 ms | Median resident RAM | Median CPU to count |
| --- | ---: | ---: | ---: | ---: | ---: |
| Parent | 413.6 ms | 472.5 ms | 5/5 | 59.05 MiB | 0.16 s |
| Sortable headers | 432.5 ms | 491.3 ms | 5/5 | 59.85 MiB | 0.17 s |

A separate `strace` run counted the distinct fixture filenames appearing in `statx` and `newfstatat` calls across launch, showing hidden files and navigating up. There were 205 out of 100,000 on the sortable build and 205 on the parent. The scanner test also checks for zero sort-key lookups when opening 100,000 files in name order.

In an earlier comparison, the Trash build and its parent (`47b2342`) each opened the 100,000-file folder five times, alternating which build ran first. Odyssey recorded zero CPU ticks during the three-second idle window in 5/5 parent runs and 5/5 Trash-build runs.

| Build | Median launch to count | Slowest launch | Under 700 ms | Median resident RAM | Median CPU to count |
| --- | ---: | ---: | ---: | ---: | ---: |
| Parent | 411.4 ms | 491.6 ms | 5/5 | 59.02 MiB | 0.16 s |
| Trash and restore | 407.4 ms | 568.3 ms | 5/5 | 59.17 MiB | 0.16 s |

The three 1,000-file launches ranged from 398.7 to 812.6 ms, with a median of 399.0 ms.

In an earlier comparison, the background-job build and its parent (`5655283`) each opened the 100,000-file folder five times, alternating which build ran first in each pair. The Operations panel stayed closed. The parent recorded zero CPU ticks in 5/5 three-second idle samples. The background-job build recorded zero in 5/5.

| Build | Median launch to count | Slowest launch | Under 700 ms | Median resident RAM | Median CPU to count |
| --- | ---: | ---: | ---: | ---: | ---: |
| Parent | 413.4 ms | 497.0 ms | 5/5 | 58.88 MiB | 0.16 s |
| Background jobs | 404.0 ms | 579.2 ms | 5/5 | 59.15 MiB | 0.15 s |

In an earlier comparison we alternated the single-selection build (`d2c2f24`) with the multi-selection build for five launches each at 100,000 files. The first populated frame is measured after GTK paints the list.

| Odyssey build | Median launch to count | Slowest launch to count | Launches under 700 ms | Median first populated frame | Median resident RAM | Median CPU time |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Single selection | 390.3 ms | 492.7 ms | 5/5 | 362.3 ms | 58.57 MiB | 0.15 s |
| Multi-selection | 395.8 ms | 486.9 ms | 5/5 | 368.2 ms | 58.90 MiB | 0.14 s |

On the multi-selection build, returning to the folder with **Back** took a median of 320.4 ms to the observed count and 347.2 ms to the first populated frame. Median RSS after scrolling to the bottom was 62.21 MiB.

In a separate Xwayland input test on the same volume, pressing **Ctrl+A** in a 100,000-file folder took 25 ms for accessibility to report “100000 selected”. Process RSS increased by 2.42 MiB in that single run. The model regression test also checks that selecting all 100,000 rows creates zero file-info objects.

An earlier local monitor test, recorded for `d2c2f24`, started with 100,000 visible files. Each burst renamed 32 files, deleted 32 and created 33. Across four bursts per build, the median time from starting the edits to observing the new count and filenames in the model fell from 116.1 ms to 79.2 ms. Both timings include the 60 ms wait used to batch monitor events.

Historical `10c2017` release executable SHA-256 `e0947eae7e6705c3c30cf706cf9a217497c54726d0ecece198ae2484b0685c94`. Sortable-header release executable SHA-256 `cd6e7e5537cf4cde3d4ca302ef9e3eb8d285d574fb89c7559909d0c9d868a41b`. Trash release executable SHA-256 `f8e79fee5c6449e4ad7ff9b19b80fd02a13978eba67e14973f25d522e5d215ce`. Background-job release executable SHA-256 `2abdef5d14920bf0e39cdb0c436eeff01495693f5a6b28e18adf5cf38ebe3e65`.

CPU time sums user and kernel time across the file manager’s threads through the observed count. RSS is resident memory four seconds later. Both cover the main application process, excluding the compositor and helper processes such as Dolphin’s KIO workers.

The tests used warm filesystem caches on Fedora 44, Linux 7.3.3 x86_64, Intel Core Ultra 5 125H, GTK 4.22.5 and Rust 1.97.1. Each run used a private KWin Wayland display and D-Bus session. Odyssey and Nautilus used the Cairo renderer and local GIO. The Nautilus trials ran separately on the same machine using Fedora’s 50.4-2.fc44 package in a temporary read-only overlay. The harness waits 25 ms between accessibility probes. [Earlier tmpfs comparison and 10,000-file results](https://github.com/Kochi-Labs/odyssey/blob/9eba8a56e958ed86f34956e64a9172d4daecacd2/README.md#benchmark-details)

### Reproduce the measurements

The Linux test harness needs KWin Wayland, `wayland-info` from wayland-utils, D-Bus session tools, AT-SPI2 and `getconf`. Run these commands from the repository root. The fixture lives on the filesystem containing `TMPDIR`.

```sh
cargo build --release --locked --bin odyssey --example smoke-linux --example compare-launch
export TMPDIR="$PWD/target"
bench=target/release/examples/smoke-linux
"$bench" --ready-desktop --files 1000 --navigation --max-load-ms 450 target/release/odyssey
"$bench" --ready-desktop --files 100000 --navigation --max-load-ms 450 target/release/odyssey
```

The timer starts when the harness launches the file manager on a running desktop. It stops when the complete sorted count is accessible. The `--navigation` flag also records the first populated frame and the time to return with **Back**. Omit `--max-load-ms 450` to record timings regardless of duration.

The Rust probe also reports `settled_memory` at four seconds and `return_memory` after scrolling and two more trips up and back. Linux reports private and shared pages in `smaps_rollup`. Proportional set size (PSS) counts each shared page in proportion to the processes using it. Anonymous, file-backed and shared-memory pages from `status` describe the same process by backing type. These groups overlap. Shared memory can include Wayland buffers, and the probe excludes separate compositor and GPU allocations. Missing counters produce `null`. The RSS target still applies to the full resident set. Peak measurements use the greater of the kernel high-water mark and every RSS sample observed through that stage. The probe also preserves the raw kernel readings.

To check startup stability, run `"$bench" --stress 1000 --files 1000 target/release/odyssey`. Each fresh process must show the exact visible count, paint the requested folder and exit successfully after closing the only tab. The run stops at the first failure and reports its launch number. The desktop and folder are reused. The JSON keeps count and first-frame samples in launch order and reports the median, nearest-rank p95 and extremes in milliseconds.

On AC, the staged default release at `962cc6b` (SHA-256 prefix `1960d02c1a4f`) passed [1,000 consecutive launches](benchmarks/2026-12-23-stress.json) with 1,000 visible files on the Fedora 44 host. The full count took 154.32 ms by median, 260.65 ms at p95 and 604.29 ms at worst. The first populated frame took 115.72 ms by median and 189.55 ms at p95. Other builds ran during part of the test. This checks reliability on a private Wayland desktop and leaves battery performance and system integration open.

On battery, release `c6b320a` (SHA-256 prefix `b4fe8e358381`) ran on a Core Ultra 5 125H with Fedora 44, GTK 4.22.5, Cairo, Adwaita and AT-SPI. Each fixture also contained one hidden file.

- **1,000 visible files** passed 1,000 consecutive launches with zero failures. The full count took 157.98 ms by median, 183.74 ms at p95 and 277.13 ms at worst. First paint took 127.71 ms by median and 145.86 ms at p95.
- **100,000 visible files** passed a separate 500 consecutive launches with zero failures. The full count took 157.63 ms by median, 184.06 ms at p95 and 250.69 ms at worst. First paint took 128.50 ms by median and 146.62 ms at p95.

One launch in each series exceeded 200 ms. These stress runs reuse a warm desktop and close each process promptly. The [paired launch comparisons](#launch-on-ac-and-battery) also check four-second CPU, memory and navigation.

To test a million visible files, run `target/release/examples/compare-launch --million target/release/odyssey`. For a battery run, use `target/release/examples/compare-launch --battery --million target/release/odyssey`. Odyssey checks for discharge before creating the fixture and compares power settings before and after each launch. A missing or changed sample stops the run and marks that row as excluded. Keep excluded rows with the results.

The test creates 1,000,000 empty files and one hidden file under `TMPDIR`, runs five fresh processes against that folder and removes the temporary directory. Allow space for the directory entries and inodes. Creation and cleanup are outside the timer. Each line of standard output is a numbered JSON measurement. Each launch checks scrolling and two parent-folder round trips. After those measurements, launch five makes 20 more trips. The test waits for the full count, then samples resident memory one second after each return. Every settled, navigation, post-scroll and return sample must stay below 90 MiB. Peak resident memory including navigation must stay below 110 MiB. See the [million-file experiments](benchmarks/2026-12-23-million.md) for tested builds and limitations. Keep the JSON lines and the summary from standard error together.

The budget requires a median full count below 1,000 ms, every count below 1,500 ms, settled RSS below 90 MiB, peak RSS below 110 MiB and zero idle ticks in each three-second window. On Fedora 44, Core Ultra 5 125H, Btrfs/NVMe and GTK 4.22.5, build `daefaa1` passed while charging. The median count took **308.7 ms** (281.1–1,169.4 ms), the median first populated frame took 302.9 ms, and median launch CPU was 410 ms. Median settled RSS was **78.69 MiB** and maximum peak RSS was 78.84 MiB. These figures cover short names in a freshly created local folder. Other work ran during part of the series.

For repeatable performance checks, follow the [controlled launch procedure](quality-evidence.md). Use the [Odyssey-only study](quality-gate.md#odyssey-only-study) to check all 400 observations per environment against a frozen plan. A failed check blocks 10/10. Missing or mismatched evidence is incomplete. A [Dolphin comparison](quality-gate.md#prepare-the-comparative-study) requires its own paired observations.

To compare two releases, save the first executable as `target/odyssey-before` before rebuilding. On battery, run

```sh
target/release/examples/compare-launch target/odyssey-before target/release/odyssey \
  --ready-desktop --battery --pairs 20 --max-p95-ms 200 --max-load-ms 200 --max-cpu-ms 150 --max-settled-cpu-ms 150 --max-rss-mib 50 \
  --output target/launch-pairs.jsonl
```

The Rust tool alternates launch order. The command above uses 20 pairs per folder size. Use a new output path for each run. It verifies the binaries, counts, idle CPU ticks and power settings. The p95 limit applies separately to each size using nearest rank. With fewer than 20 pairs, p95 is the slowest launch. The example also sets `--max-load-ms 200` for a strict limit on every candidate launch and a list of missed pairs. The two CPU limits apply separately to the median at count and to cumulative CPU four seconds later. A battery run requires discharge and rejects a connected mains adapter. Omit `--battery` on AC. The tool still rejects changes to the observed power settings. It also checks the first frame, full count, **Back**, launch and settled CPU, and resident and peak memory against the baseline. The paired check also rejects a consistently positive cost increase inside those limits. The default screening limits are 10% for time and CPU, with at least one clock tick or 10 ms for CPU, and 2% for memory.

The JSON lines include executable size, SHA-256, pair number, power settings and each observation. The harness checks both first frames and measures RAM after navigation, after scrolling to the end and after two more trips up and back. Each RAM median gets its own relative check. From 20 pairs onward the screen also compares nearest-rank p95 in each arm for all twelve time, CPU and memory costs using the same relative limits. The controlled assessment checks these tails too. The absolute RSS limit uses the original four-second sample. An incomplete sample or power change exits with code 2. A missed target or regression exits with code 1. Save the complete log with the two Git revisions and machine details. CI exercises the checks with synthetic successes and failures. Hardware targets require a controlled run.

To measure whole-laptop energy, unplug the laptop, keep display brightness and background work steady and run `"$bench" --energy --stress 500 --files 100000 target/release/odyssey`. The Rust tool samples a single system battery’s Linux `energy_now` counter during each launch cycle and during 60 seconds of idle time on either side. The desktop and fixture are ready before measurement. A cycle includes the fresh process, count and frame checks, normal shutdown, compositor and test harness.

Gross joules per launch equal the discharge in µWh times 0.0036 divided by the number of launches. The incremental estimate subtracts the average idle power times seconds per launch. The JSON includes raw discharge, duration, observed step size and the half-range between idle estimates. That range reflects idle drift only. Background activity, counter quantization and sensor lag can still affect the estimate. Repeat the run and compare the spread. The tool rejects observed power transitions, increasing energy, long sampling gaps and short or coarse measurements. Increase the launch count if the active window is under 60 seconds.

On the Core Ultra 5 125H laptop, the [raw stress measurements](https://github.com/Kochi-Labs/odyssey/pull/244#issuecomment-7938265829) for release `c6b320a` used a discharging battery and 60 seconds of idle sampling on each side of each workload. The observed counter step was 10,000 µWh (36 J). The report divides that step by the launch count in `work_step_j_per_launch`.

- **1,000 files, 1,000 launches** took 179.28 s and consumed 1.85 Wh. Each cycle used **6.66 J** gross. Subtracting an estimated 5.59 J at idle leaves **1.07 J** incremental, with an idle half-range of 0.215 J and a counter step equivalent to 0.036 J per cycle.
- **100,000 files, 500 launches** took 89.79 s and consumed 0.95 Wh. Each cycle used **6.84 J** gross. Subtracting 6.03 J at idle leaves **0.81 J** incremental, with an idle half-range of 0.108 J and a counter step equivalent to 0.072 J per cycle.

Idle power averaged 31.17 W and 33.57 W respectively. These single series describe the whole laptop under different background loads. They cannot establish which folder size costs more energy or isolate Odyssey's own consumption.

#### Five-manager measurements

With `dolphin`, `nautilus`, `thunar` and `nemo` on your PATH, run the release benchmark on a steady power source.

```sh
bench=target/release/examples/smoke-linux
"$bench" --compare-managers --files 1000 target/release/odyssey > managers-1000.jsonl
"$bench" --compare-managers --files 100000 target/release/odyssey > managers-100000.jsonl
```

Each command creates one private Wayland desktop and one folder of visible, empty files with zero-padded names. Round zero warms the applications. Rounds 1–10 start fresh processes and rotate the order so each application runs twice in each position. The harness verifies that the accessible count belongs to the new process. It records failed launches and changes in power settings and exits unsuccessfully if either occurs. Keep AC, battery and cold-cache results separate.

**The count signals differ.** Odyssey and Dolphin expose labels, Nautilus reports a model size, Thunar exposes a status bar and Nemo reports icon children. These signals cannot establish that final sorting and painting finished at equivalent points. Only Odyssey reports a first populated paint. Each folder size used a fresh private profile. Sort, view and thumbnail behavior followed application defaults. Treat the following as diagnostic timings.

On AC while charging (`balance_performance`), all 100 measured launches succeeded on Fedora 44 with a Core Ultra 5 125H, Btrfs/NVMe and AT-SPI. We tested Odyssey `09e2c57`, Dolphin 26.12.0, Nautilus 50.4, Thunar 4.20.9 and Nemo 6.6.3. Odyssey’s median first populated paint took 76.34 ms at 1,000 files and 78.46 ms at 100,000 files. Its slowest counts took 123.52 and 115.28 ms respectively.

The last three applications ran from extracted Fedora packages. Nautilus lacked its tag database resources, Thunar lacked its thumbnail service and Nemo could not save custom view metadata. The main process reports CPU at count and four seconds later, peak RSS and settled RSS. The session fields separately account for other readable processes still connected to the private bus, including the compositor. Proportional set size (PSS) divides shared pages among processes. A helper that exited early or never connected is absent. A missing baseline can leave helper CPU unknown.

For individual runs of Dolphin or Nautilus, repeat these commands with each folder size.

```sh
"$bench" --ready-desktop --files 100000 --dolphin "$(command -v dolphin)"
"$bench" --ready-desktop --files 100000 --nautilus "$(command -v nautilus)"
```

To measure 50 full-page jumps in Details, use a private display with default preferences. Point `ODYSSEY_BROWSE_FIXTURE` at a directory containing 100,000 visible empty files named `entry-000000` through `entry-099999`. Run the benchmark alone.

```sh
ODYSSEY_BROWSE_FIXTURE=/absolute/path/to/listing GIO_USE_VFS=local GSK_RENDERER=cairo \
  GTK_THEME=Adwaita GSETTINGS_BACKEND=memory GTK_A11Y=none GDK_DEBUG=no-portals \
  cargo test --release --locked --bin odyssey -- --ignored --exact tests::scroll::fifty_pages --test-threads=1 --nocapture
```

On AC power, ten alternating release pairs on Fedora 44 with GTK 4.22.5 and a Core Ultra 5 125H compared `daefaa1` with deferred local metadata reads during consecutive large jumps. Median process CPU fell **38.6%**, from 386.5 to 237.3 ms. Median elapsed time for 50 painted pages went from 820.3 to 821.5 ms. The median slowest frame went from 20.8 to 21.1 ms. CPU includes 250 ms of settling after the last page. All 20 runs checked the last page’s file sizes. The scrolling microbenchmark disables accessibility. The launch measurements use AT-SPI.

To verify live updates against a fresh scan after a burst of edits, run `cargo test --locked monitor_burst_matches_a_fresh_scan`.

For a first visit to a prepared directory, pass its known visible count. The benchmark opens the directory as supplied and records the first populated frame, observed count, CPU and RSS. It leaves the folder contents alone. The cache state depends on how you prepared the filesystem.

```sh
"$bench" --existing-folder /mnt/fixture/listing --files 100000 target/release/odyssey
```

For the sort measurements, add `--sorting` to the 100,000-file Odyssey command. The harness creates varied sparse files and checks the spoken header direction and the first reordered filename after each activation.

To reproduce the 256-file Trash timings, install GVfs and run this from the repository root. The test creates its own home, data directory and D-Bus session.

```sh
mkdir -p target
TMPDIR="$PWD/target" cargo test --release --locked trash::tests::measure_256_trash_and_restore -- --ignored --exact --nocapture
```

## Archive measurements

Ten warm-cache runs per size on Fedora 44, Core Ultra 5 125H, Btrfs on NVMe, balanced power, Rust 1.97.1 and GTK 4.22.5. The release test build used the local workspace based on `55ba9d6`. Each run opened a shuffled ZIP of stored eight-byte files in an existing window on a private KWin Wayland desktop using Cairo. Values are **median / slowest** or **median / highest**. Fixture creation and application startup are excluded.

| ZIP entries | First painted row | Complete listing | One-match search to paint | Peak extra browsing RAM | Extract one file |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 30.2 / 34.2 ms | 66.0 / 91.6 ms | 17.2 / 20.7 ms | 8.89 / 9.07 MiB | 16.1 / 20.0 ms |
| 100,000 | 33.0 / 36.6 ms | 186.8 / 289.2 ms | 21.6 / 33.5 ms | 13.73 / 14.13 MiB | 125.8 / 232.3 ms |

The 100,000-entry listing used 239 ms median process CPU. Idle CPU measured zero ticks over three seconds in all runs. Browsing RAM is peak RSS through search minus the same process’s resting folder RSS. Median total RSS after listing was 70.22 MiB. Extraction uses a separate ZIP validation index. Total process peak through extraction reached 92.93 MiB. Extraction excludes the chooser. A separate sparse 5 GiB ZIP64 regression test checks that selecting one PDF only publishes that PDF.

The 30 ms search-to-paint goal is still open. With 100,000 entries, no matches took 16.6 / 29.6 ms. Matching every entry took 29.9 / 49.5 ms. Five all-match runs and one single-match run exceeded 30 ms. In a separate index-only test, 100,000 longer ZIP names triggered disk spill and took 157 ms with 13.45 MiB of additional peak RSS.

**Batch extraction comparison.** Ten alternating runs extracted the same 1,000 empty files from a stored ZIP into fresh local destinations. The Odyssey release test process took 32.7 / 46.6 ms, including output checks and cleanup. Ark 26.12.0 in batch mode took 162.4 / 539.0 ms from launch to exit, with output checks and cleanup outside that interval. Odyssey’s extraction engine alone took 6.9 / 10.1 ms. These timings include different process startup costs and cannot establish a ranking of interactive file managers or compression performance.

## Ordinary folder launch check

Ten alternating pairs per size compared the local pre-archive snapshot at `55ba9d6` with the archive changes applied in isolation on the same hardware. The harness used a ready private desktop and included navigation. These are warm development results, separate from the main file manager comparison. They do not measure other simultaneous workspace changes.

| Ordinary files | Median launch, reference → archive build | Slowest archive build launch | Median launch CPU, reference → archive build | Median RSS, reference → archive build |
| ---: | ---: | ---: | ---: | ---: |
| 1,000 | 168.70 → 162.75 ms | 337.60 ms | 135 → 120 ms | 57.34 → 57.81 MiB |
| 100,000 | 139.65 → 145.35 ms | 204.60 ms | 155 → 150 ms | 58.95 → 59.58 MiB |

The first build exceeded the existing RAM tolerance. Grouping archive functions in the release executable reduced the paired 100,000-file RSS difference from 1.38 to 0.63 MiB. Both sizes then passed the existing launch, navigation, CPU and RSS checks, including the 700 ms ceiling for every launch. The extra codecs and UI increased the stripped executable from 4.13 to 6.85 MiB. On x86-64 GNU/Linux, the Rust [build script](../build.rs) groups archive code and other optional tools onto separate pages in release builds. The system can load these pages on demand. Set `ODYSSEY_DEFAULT_LAYOUT=1` at build time for linkers without GNU linker script support.

## Reproducing archive measurements

Build the release test binary and use the executable path printed by Cargo. Run the GTK probe on a private Linux desktop with a session bus. The fixture generator requires a new output directory and records file sizes and CRC32 values for 18 flat and mixed ZIP, TAR and gzip fixtures. Its optional second binary must implement the same index probe.

```sh
cargo test --locked --release -p odyssey --bin odyssey --no-run
# Set TEST_BINARY to the executable printed above.
ODYSSEY_ARCHIVE_BENCH=1 "$TEST_BINARY" archive::browse::benchmark::zip_pane --exact --ignored --nocapture
ODYSSEY_ARCHIVE_BENCH=1 "$TEST_BINARY" archive::browse::tests::zip_index_benchmark --exact --ignored --nocapture
cargo run --locked --release --example compare-archive -- target/archive-fixtures --run "$TEST_BINARY"
ODYSSEY_ARCHIVE_BENCH=1 ODYSSEY_FLAT_ZIP=target/archive-fixtures/flat-1000.zip "$TEST_BINARY" archive::browse::benchmark::extract_flat_zip --exact --ignored --nocapture
```
