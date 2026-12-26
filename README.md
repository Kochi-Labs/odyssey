# Odyssey

A Rust file manager with a GTK 4 desktop on Linux and a native Windows preview. Compare folders side by side and preview files as you browse. On Linux, give each project its own folder color and symbol.

**1.0.0-rc.1 · Source preview** · [User guide](docs/guide.md) · [Build and install](docs/development.md) · [Release notes](docs/1.0.0.md)

![Odyssey in dark mode showing the Studio folder with custom folder colors and symbols, tags, and drive usage](docs/odyssey.png)

[Windows, Arch Linux and Debian builds](docs/platforms.md)

## Run locally

Keep your current file manager while testing Odyssey. Use disposable copies of your files.

On Linux, you’ll need Git, the latest stable Rust toolchain with Cargo, a C compiler, `pkg-config`, and GTK 4 development headers (`gtk4-devel` on Fedora or `libgtk-4-dev` on Ubuntu). Install `gvfs` for Trash and restore.

```sh
git clone --depth 1 https://github.com/Kochi-Labs/odyssey.git
cd odyssey
demo=$(mktemp -d) &&
  mkdir "$demo/Archive" &&
  cp README.md LICENSE "$demo/" &&
  cargo run --release --locked -- "$demo"
```

This opens a temporary folder with two sample files and an empty Archive folder. It leaves your default file manager unchanged.

## Try it

- **Browse side by side.** Select `Archive` and press `Ctrl+Alt+Enter` to open it in the other pane. Switch panes with `F6`.
- **Preview a file.** Select `README.md` and press `Alt+P`. Move through the list to update the preview.
- **Personalize a folder.** Right-click `Archive` and choose **Customize Folder…** to set its color, symbol, or background.

Press `Ctrl+Shift+P` to find a command by name.

## Help and development

[Report a bug](https://github.com/Kochi-Labs/odyssey/issues) · [Report a security issue privately](SECURITY.md) · [Development checks](docs/development.md#development-checks) · [Benchmarks](docs/performance.md) · [GPL-3.0-only](LICENSE)
