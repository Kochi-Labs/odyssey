# Battery screening, 23 December 2026

Both screens missed the CPU and RSS targets. The 1,000-file CPU regressions require a controlled repeat before release. These are development measurements. Do not use them as a comparison with other file managers.

## Conditions

Fedora 44, Intel Core Ultra 5 125H, GTK 4.22.5, rustc 1.97.1, locked default release profile. The Rust harness used a private ready Wayland desktop with Cairo and accessibility enabled. Generated folders on the host's temporary filesystem (tmpfs) contained 1,000 or 100,000 visible empty files and one hidden entry. The battery was discharging with mains offline, balanced platform profile and `balance_power` CPU preference at both ends of every sample.

Each screen alternated two pairs per folder size against `eaf0313`. File count and first populated frame are elapsed milliseconds from process launch. CPU is accumulated main-process time through the count and again four seconds later, with 10 ms resolution. RSS is main-process resident memory in MiB, including shared pages. Idle covers the next three seconds. The JSON lines include binary hashes, frame times, peak and navigation samples, power readings and sample order.

- [Window shadow experiment](2026-12-23-shadow.jsonl) used an intermediate working tree with the transfer changes. The 1,000-file median count time went from 171.10 to 208.80 ms. At 100,000 files the median went from 230.15 to 198.20 ms, with 250 ms launch CPU, 260 ms settled CPU and 62.59 MiB RSS. The shadow change was discarded. The binary digest identifies this experimental build, which has no separate source commit.
- [First-page icon scheduling and workflow changes](2026-12-23-icons.jsonl) used the staged default release built from the application sources at `71a0860`. At 1,000 files the launch CPU median went from 170 to 210 ms. At 100,000 files the median went from 245 to 230 ms. These comparisons include several changes and cannot isolate a causal effect. The [README](../../README.md#battery-screening) lists the principal results.

## Reproduction

Build the application at both revisions using `cargo build --release --locked`. Keep each executable separately. Build the probes together with `cargo build --release --locked --example smoke-linux --example compare-launch`. Supply paths to the two executables. The short screening command used the following options.

```sh
target/release/examples/compare-launch "$baseline" "$candidate" --ready-desktop --battery --pairs 2 --output screen.jsonl --max-cpu-ms 150 --max-settled-cpu-ms 150 --max-rss-mib 50 --max-load-ms 200
```

Both comparisons returned status 1. For release evaluation use the longer controlled protocol in [quality evidence](../quality-evidence.md). The subsequent integrated battery comparison stopped before collecting samples because the power source switched to AC.
