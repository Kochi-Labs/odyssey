# Odyssey

Odyssey is a native Linux file explorer written in Rust with GTK4. It lists folders first, sorts entries by name, and opens files with your desktop’s default application.

## Odyssey vs. Dolphin and Nautilus

| List a 1,000-file folder | List a 100,000-file folder | Resident RAM at 100,000 files | CPU time to list 100,000 files |
| :---: | :---: | :---: | :---: |
| **0.40 s**<br>Dolphin 0.79 s<br>Nautilus 1.52 s | **0.40 s**<br>Dolphin 2.48 s<br>Nautilus 4.17 s | **58.90 MiB**<br>Dolphin 213.16 MiB<br>Nautilus 252.88 MiB | **0.14 s**<br>Dolphin 7.74 s<br>Nautilus 4.95 s |

**Odyssey** is shown in bold, followed by Dolphin 26.08.2 and GNOME Files (Nautilus) 50.4. All values are medians from fresh launches on the same Btrfs/NVMe volume. Odyssey had five launches at 100,000 files and three at 1,000. The Dolphin and Nautilus figures come from three earlier launches per folder size. [Benchmark details](#benchmark-details)

## Run locally

Install a stable Rust toolchain, a C compiler, pkg-config and the GTK4 development headers (`gtk4-devel` on Fedora or `libgtk-4-dev` on Ubuntu).

```sh
cargo run --release --locked -- ~/Downloads
```

Omit the path to open your home directory. Use **Back** (Alt+Left), **Forward** (Alt+Right), or **Up** to navigate. **Places** opens Home, configured personal folders, or File System. **Show hidden** reveals dotfiles and entries named in a local folder’s `.hidden` file.

Use **Ctrl-click** to toggle individual rows, **Shift-click** to select a range, **Ctrl+A** to select all visible entries, and **Escape** to clear the selection. The footer shows how many items are selected. Right-click a row or press **Shift+F10** or the **Menu** key on the focused row to see its actions. Right-clicking a selected row keeps the group. **Copy Location(s)** copies one file URI per line. Right-click empty space for folder actions. Escape closes an open menu and keeps the selection.

### How listing works

Odyssey starts monitoring and scanning the initial folder during application startup. A background worker reads and sorts the entries. GTK receives the sorted list. Each row requests its size, modification time, and icon when GTK maps it for display. If GTK unmaps or reuses a row, Odyssey cancels its pending request. Navigating away cancels the previous scan.

The scanner packs ordinary UTF-8 filenames into shared chunks of up to 256 entries. Each row uses the same bytes for display and filesystem access. When the display name differs, Odyssey keeps the original filename bytes for opening the file. A contiguous run of visible entries uses a range. Interleaved hidden entries use an index. [Directory scanner](src/scan.rs) · [GTK list model](src/directory.rs) · [Arke’s directory service](https://github.com/Koimsurai/Arke/blob/5b5261e9eb49b39b8fbd8acf46c46f1031a909b2/crates/core/src/service.rs)

Selection uses a compressed set of row positions. Selecting all entries does not create a GTK file object for every file. During live updates, Odyssey remaps selected rows by their original filename bytes and follows renames reported by the directory monitor.

After a local folder opens, Odyssey batches creates, deletes, and renames. It looks up the affected names, sorts the replacements, and merges them with the existing list in memory. A large batch, an ambiguous event, or a change to the folder’s hidden-file rules triggers a fresh scan.

## Benchmark details

Each process opened a newly generated folder of empty files plus one hidden file. The timer started at process launch and stopped when the accessibility tree reported the full visible count. For Odyssey and Dolphin the harness reads the item-count label. For Nautilus it reads the `setsize` attribute on the first visible file in the default grid view. Odyssey publishes its count when the complete sorted list is available. Painting and row detail queries can continue afterward.

We alternated the single-selection build (`d2c2f24`) with the multi-selection build for five launches each at 100,000 files. The first populated frame is measured after GTK paints the list.

| Odyssey build | Median launch to count | Slowest launch to count | Launches under 700 ms | Median first populated frame | Median resident RAM | Median CPU time |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Single selection | 390.3 ms | 492.7 ms | 5/5 | 362.3 ms | 58.57 MiB | 0.15 s |
| Multi-selection | 395.8 ms | 486.9 ms | 5/5 | 368.2 ms | 58.90 MiB | 0.14 s |

On the multi-selection build, returning to the folder with **Back** took a median of 320.4 ms to the observed count and 347.2 ms to the first populated frame. Median RSS after scrolling to the bottom was 62.21 MiB.

In a separate Xwayland input test on the same volume, pressing **Ctrl+A** in a 100,000-file folder took 25 ms for accessibility to report “100000 selected”. Process RSS increased by 2.42 MiB in that single run. The model regression test also checks that selecting all 100,000 rows creates zero file-info objects.

An earlier local monitor test, recorded for `d2c2f24`, started with 100,000 visible files. Each burst renamed 32 files, deleted 32 and created 33. Across four bursts per build, the median time from starting the edits to observing the new count and filenames in the model fell from 116.1 ms to 79.2 ms. Both timings include the 60 ms wait used to batch monitor events.

Odyssey release executable SHA-256 `7d0dd7489f040fb08ed38a87900d76c5b242537bb05b58f96ee218fd2184c08c`.

CPU time sums user and kernel time across the file manager’s threads through the observed count. RSS is resident memory four seconds later. Both cover the main application process, excluding the compositor and helper processes such as Dolphin’s KIO workers.

The tests used warm filesystem caches on Fedora 44, Linux 7.3.3 x86_64, Intel Core Ultra 5 125H, GTK 4.22.5 and Rust 1.97.1. Each run used a private KWin Wayland display and D-Bus session. Odyssey and Nautilus used the Cairo renderer and local GIO. The Nautilus trials ran separately on the same machine using Fedora’s 50.4-2.fc44 package in a temporary read-only overlay. The harness waits 25 ms between accessibility probes. [Earlier tmpfs comparison and 10,000-file results](https://github.com/Kochi-Labs/odyssey/blob/9eba8a56e958ed86f34956e64a9172d4daecacd2/README.md#benchmark-details)

### Reproduce the measurements

Install KWin Wayland, D-Bus session tools, AT-SPI2 and `getconf`. Install Dolphin and Nautilus to run their comparisons. From the repository root, run:

```sh
cargo build --release --locked --bin odyssey --example smoke-linux
export TMPDIR="$PWD/target"
bench=target/release/examples/smoke-linux
"$bench" --files 100000 --max-load-ms 700 target/release/odyssey
"$bench" --files 100000 --dolphin "$(command -v dolphin)"
"$bench" --files 100000 --nautilus "$(command -v nautilus)"
```

The fixture lives on the filesystem containing `TMPDIR`. Repeat with `--files 1000` for the smaller workload. Add `--navigation` to the 100,000-file Odyssey command to measure the first populated frame, returning to the folder with **Back**, and memory after scrolling. The 700 ms check applies to launch through the observed count. To verify live updates against a fresh scan after a burst of edits, run `cargo test --locked monitor_burst_matches_a_fresh_scan`.

## Development checks

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

To include the GTK window test on a machine with Xvfb, run:

```sh
dbus-run-session -- xvfb-run -a cargo test --locked -- --include-ignored
```
