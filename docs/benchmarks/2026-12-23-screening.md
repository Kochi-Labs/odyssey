# Battery screening, 23 December 2026

The [measurements after PR #274](#launch-after-pr-274) follow the initial screens below. See the [GTK startup tests after PR #275](2026-12-23-gtk.md) for the next comparison.

Both initial screens missed the CPU and RSS targets. The 1,000-file CPU regressions require a controlled repeat before release. These are development measurements. Do not use them as a comparison with other file managers.

## Conditions

Fedora 44, Intel Core Ultra 5 125H, GTK 4.22.5, rustc 1.97.1, locked default release profile. The Rust harness used a private ready Wayland desktop with Cairo and accessibility enabled. Generated folders on the host's temporary filesystem (tmpfs) contained 1,000 or 100,000 visible empty files and one hidden entry. The battery was discharging with mains offline, balanced platform profile and `balance_power` CPU preference at both ends of every sample.

Each initial screen alternated two pairs per folder size against `eaf0313`. File count and first populated frame are elapsed milliseconds from process launch. CPU is accumulated main-process time through the count and again four seconds later, with 10 ms resolution. RSS is main-process resident memory in MiB, including shared pages. Idle covers the next three seconds. The JSON lines include binary hashes, frame times, peak and navigation samples, power readings and sample order.

- [Window shadow experiment](2026-12-23-shadow.jsonl) used an intermediate working tree with the transfer changes. The 1,000-file median count time went from 171.10 to 208.80 ms. At 100,000 files the median went from 230.15 to 198.20 ms, with 250 ms launch CPU, 260 ms settled CPU and 62.59 MiB RSS. The shadow change was discarded. The binary digest identifies this experimental build, which has no separate source commit.
- [First-page icon scheduling and workflow changes](2026-12-23-icons.jsonl) used the staged default release built from the application sources at `71a0860`. At 1,000 files the launch CPU median went from 170 to 210 ms. At 100,000 files the median went from 245 to 230 ms. These comparisons include several changes and cannot isolate a causal effect. The [battery report](../performance.md#battery-screening) lists the principal results.

## Installed executable on AC

A [separate four-pair run per size](2026-12-23-install-ac.jsonl) compared `eaf0313` with the default release from `962cc6b` in a disposable user installation. All ten managed files passed the installer verification. The executable matched the [staged stress test](2026-12-23-stress.json) byte for byte. The laptop was charging with the balanced platform profile and `balance_performance` CPU preference. The same probes and fixtures ran with `--pairs 4` and without `--battery`.

- At 1,000 files median count went from 128.65 to 127.50 ms. CPU through count was 115 ms in both builds. Cumulative CPU went from 125 to 120 ms and settled RSS from 60.84 to 61.39 MiB.
- At 100,000 files median count went from 113.05 to 136.65 ms. CPU through count went from 150 to 185 ms, cumulative CPU from 155 to 190 ms and settled RSS from 62.32 to 63.09 MiB. The slowest candidate count took 233 ms.

The screen returned status 1. It flagged count, first populated frame and both CPU measurements for the larger workload. Four pairs are insufficient for the paired confidence test. These samples predate the ICO decoder lint adjustment.

## Reproduction

Build the application at both revisions using `cargo build --release --locked`. Keep each executable separately. Build the probes together with `cargo build --release --locked --example smoke-linux --example compare-launch`. Supply paths to the two executables. The short screening command used the following options.

```sh
target/release/examples/compare-launch "$baseline" "$candidate" --ready-desktop --battery --pairs 2 --output screen.jsonl --max-cpu-ms 150 --max-settled-cpu-ms 150 --max-rss-mib 50 --max-load-ms 200
```

Both initial comparisons returned status 1. For release evaluation use the longer controlled protocol in [quality evidence](../quality-evidence.md). The subsequent integrated battery comparison stopped before collecting samples because the power source switched to AC.

## Launch after PR #274

The [paired samples](2026-12-23-launch.jsonl) compare the merge at `80c657e` with `71a9bb8`. The second build creates search controls when opening or restoring a search. It also reverses an out-of-order suffix in place when that produces the requested name order. A separate [two-pair experiment](2026-12-23-size.jsonl) used `cargo rustc --release --locked --bin odyssey -- -Copt-level=s` with the same application changes. The smaller executable reduced median RSS at 100,000 files by 1.10 MiB, but median time to the full count rose from 198.10 to 206.95 ms. The release profile remains unchanged.

Both experiments used the hardware, generated folders, desktop and battery settings described above. For the normal release builds, run the reproduction command with `--pairs 6` to alternate launch order across six pairs per folder size. The harness checks the complete sorted count via accessibility and records the first populated frame separately. The four-second CPU reading includes CPU through the count. The two CPU readings should never be added together.

The normal release comparison returned status 1. All 24 observations were valid and idle CPU was zero ticks throughout each three-second idle window. At 1,000 files the median first populated frame went from 133.00 to 142.85 ms. At 100,000 it went from 161.80 to 159.40 ms. Four of six small-folder launches and two of six large-folder launches missed 200 ms. The slowest candidate counts were 224.30 and 228.50 ms respectively. The relative thresholds triggered no regression flags, but six pairs cannot establish equivalence. See the [battery report](../performance.md#battery-screening) for count, CPU and RSS medians.

At 100,000 files the candidate's median file-backed residency alone was 43.46 MiB. Shared memory accounted for another 5.90 MiB and anonymous memory for 15.19 MiB. Each component has its own median. The 50 MiB goal applies to the complete RSS, including shared pages. Trimming the file list alone cannot close this gap on this setup.

### Speed repeat

The [80 stress launches](2026-12-23-launch-repeat.jsonl) used the same default release binaries. Each size used four blocks of five launches per binary. Each block started a fresh private desktop and closed each process after verifying its count and first populated frame. The laptop reported discharging with mains offline before and after every block.

Run `target/release/examples/smoke-linux --ready-desktop --stress 5 --files "$files" "$binary"` for the baseline, candidate, candidate and baseline, then repeat that sequence. Use 1,000 files first and 100,000 second. Pool the 20 observations per binary and size before taking each median.

All processes exited cleanly. Median time to count went from 181.10 to 181.52 ms for 1,000 files and from 185.53 to 192.78 ms for 100,000 files. Median first frame went from 135.27 to 132.96 ms and from 142.37 to 147.44 ms respectively. This check reuses a warm desktop within each block and does not measure four-second CPU or RAM.
