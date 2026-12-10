# Odyssey

Odyssey is a native Linux file explorer written in Rust with GTK4. Open a folder, browse its contents, and launch files with your desktop’s default applications.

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

## Linux performance baseline

Three fresh release processes opened a newly created directory containing 1,000 visible empty files and one dotfile on tmpfs. Each run also revealed the dotfile and navigated to the parent through the actual window controls.

| Measurement | Median | Range |
| --- | ---: | ---: |
| Process launch to observing the 1,000-item count | 440.8 ms | 426.2–511.4 ms |
| Resident memory after the idle sample | 51.62 MiB | 51.54–51.89 MiB |
| Process CPU ticks in a three-second idle sample | 0 | 0–0 |

The harness polls the accessibility tree every 25 ms. The timing ends when the count appears and includes application startup. Sorting and drawing can continue afterward. CPU accounting on this host has a 10 ms tick. RSS includes shared pages and measures the Odyssey process only.

Measured at app revision `7a7a4c1` on Fedora 44, Linux 7.3.3 x86_64, Intel Core Ultra 5 125H, GTK 4.22.5 and Rust 1.97.1. The harness uses a private KWin Wayland display, the GTK Cairo renderer and the local GIO backend.

To reproduce, install KWin Wayland, D-Bus session tools, AT-SPI2 and `getconf`. Run each sample separately.

```sh
cargo build --release --locked
cargo run --release --locked --example smoke-linux -- target/release/odyssey --files 1000
```
