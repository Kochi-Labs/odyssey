# Odyssey release qualification, second pass

**Hold general release.** See [the previous measurements](implementation-status.md), [acceptance plan](superpowers/plans/2026-12-22-odyssey.md) and [remaining checks](release-checklist.md). The reference is an earlier build of Odyssey. No result in this report ranks another file manager.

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

On an isolated Wayland desktop with a private user profile, an available user systemd manager with cgroup v2, working VTE, Bubblewrap, FFmpeg, Python 3 and a local supported filesystem, build and select the exact release test executable printed by Cargo. Use a new output file for each run.

```sh
cargo test --locked --release --all-features --bin odyssey --no-run
cargo build --locked --release --example bench-workflows
ODYSSEY_BENCH_SCOPE=1 target/release/examples/bench-workflows "$TEST_BINARY" mixed.jsonl 10 mixed 60
```

Use `index`, `archive`, `video` or `terminal` instead of `mixed` for attribution. Without a mode, the shorter unpaced index diagnostic remains available. The paced run drives a GTK scrollbar through 200 pages of a 100k-file list. This excludes physical input latency. Each active run repeatedly indexes 128 text files of 64 KiB each, creates and removes ZIPs of the same tree, plays a generated 720p 15 fps clip at preview resolution, and feeds 100 lines/s to a VTE session. A heartbeat measures main-loop stalls. Validation now rejects partial video, a stale final frame, short terminal output and more than 10 ms of extra application CPU in the last second of the five-second cooldown.

The scope includes fixture creation, application, descendants, sampling and teardown. The compositor stays outside. Peak charged memory includes file pages. Sampled PSS can miss short-lived processes. Timed application CPU and Linux process I/O are separate from whole-scope CPU. A zero byte counter on tmpfs does not mean the workload moved no data. Raw logs record each frame, job counts, cancellations, dropped video frames and sampling misses.
