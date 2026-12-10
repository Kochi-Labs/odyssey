# Odyssey

Odyssey is a native Linux file explorer written in Rust with GTK4. It lists folders first, sorts entries by name, and opens files with your desktop’s default application.

## Odyssey vs. Dolphin and Nautilus

| List a 1,000-file folder | List a 100,000-file folder | Resident RAM at 100,000 files | CPU time to list 100,000 files |
| :---: | :---: | :---: | :---: |
| **0.67 s**<br>Dolphin 0.79 s<br>Nautilus 1.52 s | **0.66 s**<br>Dolphin 2.48 s<br>Nautilus 4.17 s | **59.43 MiB**<br>Dolphin 213.16 MiB<br>Nautilus 252.88 MiB | **0.26 s**<br>Dolphin 7.74 s<br>Nautilus 4.95 s |

**Odyssey** is shown in bold, followed by Dolphin 26.08.2 and GNOME Files (Nautilus) 50.4. Each value is the median of three fresh launches per app and folder size on the same Btrfs/NVMe volume. [Benchmark details](#benchmark-details)

## Run locally

Install a stable Rust toolchain, a C compiler, pkg-config and the GTK4 development headers (`gtk4-devel` on Fedora or `libgtk-4-dev` on Ubuntu).

```sh
cargo run --release --locked -- ~/Downloads
```

Omit the path to open your home directory. Use **Back** (Alt+Left), **Forward** (Alt+Right), or **Up** to navigate. **Places** opens Home, configured personal folders, or File System. **Show hidden** reveals dotfiles and entries named in a local folder’s `.hidden` file.

### How listing works

Odyssey starts monitoring and scanning the initial folder during application startup. A background worker reads and sorts the entries. GTK receives the sorted list and fetches file sizes, modification times and icons as rows come into view. Navigating away cancels the previous scan.

Ordinary UTF-8 filenames share one allocation for display and filesystem access. When the display name differs, Odyssey keeps the original filename bytes for opening the file. A contiguous run of visible entries uses a range. Interleaved hidden entries use an index. [Directory scanner](src/scan.rs) · [GTK list model](src/directory.rs) · [Arke’s directory service](https://github.com/Koimsurai/Arke/blob/5b5261e9eb49b39b8fbd8acf46c46f1031a909b2/crates/core/src/service.rs)

## Benchmark details

Each process opened a newly generated folder of empty files plus one hidden file. The timer started at process launch and stopped when the accessibility tree reported the full visible count. For Odyssey and Dolphin the harness reads the item-count label. For Nautilus it reads the `setsize` attribute on the first visible file in the default grid view. Odyssey publishes its count when the complete sorted list is available. Painting and row detail queries can continue afterward.

Odyssey’s three 100,000-file launches took 681.1, 620.8, 657.3 ms in run order. All three finished under 700 ms. In the final run, returning to the folder with **Back** took 374.4 ms to the observed count. The first populated frame for that navigation finished in 413.7 ms. RSS after scrolling to the bottom was 63.34 MiB.

Odyssey release executable SHA-256 `bebce27398fdaca3bcf6f837b8f9bd914c81f429fa6a07ec2487367c372634ea`.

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

The fixture lives on the filesystem containing `TMPDIR`. Repeat with `--files 1000` for the smaller workload. Add `--navigation` to the 100,000-file Odyssey command to measure the first populated frame, returning to the folder with **Back**, and memory after scrolling. The 700 ms check applies to launch through the observed count.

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
