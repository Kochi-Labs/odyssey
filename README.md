# Odyssey

Odyssey is a native Linux file explorer written in Rust with GTK4. Open a folder, browse its contents, and launch files with your desktop’s default applications.

## Odyssey vs. Dolphin

Median of four fresh launches per app and folder size on the same Linux machine. **Odyssey is in bold.** Listing time ends when the window reports the full file count.

| List a 1,000-file folder | List a 100,000-file folder | Resident RAM at 100,000 files | CPU time to list 100,000 files |
| :---: | :---: | :---: | :---: |
| **0.41 s**<br>Dolphin 0.50 s | **1.92 s**<br>Dolphin 2.03 s | **118.8 MiB**<br>Dolphin 201.6 MiB | **1.91 s**<br>Dolphin 5.93 s |

At 100,000 files, Odyssey used 41% less resident memory. The listing-time ranges overlapped. In the three-second sample after listing, Odyssey used 2.5% of one CPU core and Dolphin recorded zero ticks. [Full measurements and reproduction steps](#benchmark-details)

## Run locally

Install a current stable Rust toolchain, a C compiler, pkg-config and the GTK4 development headers. Fedora packages GTK4 as `gtk4-devel`. Ubuntu packages it as `libgtk-4-dev`.

```sh
cargo run --locked -- ~/Downloads
```

Without a path, Odyssey opens your home directory. The directory list loads asynchronously. GTK reuses list rows as you scroll. Activate a folder to enter it. Use Back (Alt+Left) and Forward (Alt+Right) to revisit folders, or Up to open the parent. Use Places to jump to Home, configured personal folders, or File System. The details list shows file sizes and modification dates. Toggle hidden entries to show dotfiles.

## Development checks

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

To include the GTK window test on a machine with Xvfb, run `dbus-run-session -- xvfb-run -a cargo test --locked -- --include-ignored`.

## Benchmark details

The table gives medians across four trials. Parentheses show the fastest and slowest listing times. Each app went first in two trials at every shared folder size.

| File manager | Visible files | Launch to count, ms (range) | CPU to count, ms | RSS, MiB | Peak RSS through sample, MiB | Post-count CPU, % of one core |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Odyssey | 1,000 | 411 (374–449) | 125 | 58.2 | 58.2 | 0.0% |
| Dolphin | 1,000 | 499 (484–504) | 240 | 101.5 | 102.0 | 0.0% |
| Odyssey | 10,000 | 398 (388–412) | 155 | 62.2 | 62.2 | 2.3% |
| Dolphin | 10,000 | 591 (571–622) | 690 | 111.0 | 111.0 | 0.0% |
| Odyssey | 100,000 | 1919 (1898–2019) | 1910 | 118.8 | 118.8 | 2.5% |
| Dolphin | 100,000 | 2028 (1981–2106) | 5930 | 201.6 | 201.6 | 0.0% |

With only a hidden file, Odyssey reached its folder status in 359 ms and used 49.5 MiB RSS. In the 100,000-file folder, its median time to reveal one dotfile was 265 ms. Navigating up to the parent took 350 ms. Both timings include activating the window control and observing the updated status.

Each run launched a fresh process with an empty user profile on a private KWin Wayland display and D-Bus session. The folder contained the stated number of empty files plus one hidden file on tmpfs. Filesystem caches stayed warm. The clock started at process launch and stopped when the accessibility API reported the expected visible count. The harness waits 25 ms between searches of each app’s widget tree. Search overhead is included and sorting or painting can continue after the count appears.

CPU time adds user and kernel time across the file manager’s threads. One second after observing the count, the harness starts a three-second CPU sample, then reads resident memory (RSS) and peak RSS. The sample can include work that continues after the count appears. At this host’s 10 ms CPU tick resolution, 0% means no tick was recorded. RSS includes shared pages. CPU and memory cover the main process only, excluding the compositor and separate workers such as Dolphin’s KIO processes.

Measured on Fedora 44, Linux 7.3.3, Intel Core Ultra 5 125H and KWin 6.8.2. Odyssey ran release build `205fa30` (Rust 1.97.1, GTK 4.22.5, Cairo renderer, local GIO backend). Dolphin ran Fedora’s 26.08.2 build with Qt 6.11.2. Both ran on Wayland with desktop portals disabled.

To reproduce, install KWin Wayland, Dolphin, D-Bus session tools, AT-SPI2 and `getconf`. Run from the repository root on Linux. Use a tmpfs temporary directory to match the storage used here.

```sh
cargo build --release --locked --bin odyssey --example smoke-linux
bench=target/release/examples/smoke-linux
dolphin_bin=$(command -v dolphin)
for trial in 1 2 3 4; do
    "$bench" --files 0 target/release/odyssey
    for files in 1000 10000 100000; do
        if [ "$((trial % 2))" -eq 1 ]; then
            "$bench" --files "$files" target/release/odyssey
            "$bench" --files "$files" --dolphin "$dolphin_bin"
        else
            "$bench" --files "$files" --dolphin "$dolphin_bin"
            "$bench" --files "$files" target/release/odyssey
        fi
    done
done
```
