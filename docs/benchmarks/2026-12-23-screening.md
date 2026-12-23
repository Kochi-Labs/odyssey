# Battery screening, 23 December 2026

Both screens missed the CPU and RSS targets. The 1,000-file CPU regressions require a controlled repeat before release. These are development measurements. Do not use them as a comparison with other file managers.

## Conditions

Fedora 44, Intel Core Ultra 5 125H, GTK 4.22.5, rustc 1.97.1, locked default release profile. The Rust harness used a private ready Wayland desktop with Cairo and accessibility enabled. Generated folders on the host's temporary filesystem (tmpfs) contained 1,000 or 100,000 visible empty files and one hidden entry. The battery was discharging with mains offline, balanced platform profile and `balance_power` CPU preference at both ends of every sample.

Each screen alternated two pairs per folder size against `eaf0313`. File count and first populated frame are elapsed milliseconds from process launch. CPU is accumulated main-process time through the count and again four seconds later, with 10 ms resolution. RSS is main-process resident memory in MiB, including shared pages. Idle covers the next three seconds. The JSON lines include binary hashes, frame times, peak and navigation samples, power readings and sample order.

- [Window shadow experiment](2026-12-23-shadow.jsonl) used an intermediate working tree with the transfer changes. The 1,000-file median count time went from 171.10 to 208.80 ms. At 100,000 files the median went from 230.15 to 198.20 ms, with 250 ms launch CPU, 260 ms settled CPU and 62.59 MiB RSS. The shadow change was discarded. The binary digest identifies this experimental build, which has no separate source commit.
- [First-page icon scheduling and workflow changes](2026-12-23-icons.jsonl) used the staged default release built from the application sources at `71a0860`. At 1,000 files the launch CPU median went from 170 to 210 ms. At 100,000 files the median went from 245 to 230 ms. These comparisons include several changes and cannot isolate a causal effect. The [README](../../README.md#battery-screening) lists the principal results.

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

Both comparisons returned status 1. For release evaluation use the longer controlled protocol in [quality evidence](../quality-evidence.md). The subsequent integrated battery comparison stopped before collecting samples because the power source switched to AC.
