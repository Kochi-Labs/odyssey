<p align="center"><img src="data/io.github.kochi_labs.Odyssey.svg" width="112" alt="Odyssey’s burgundy folder with a lightning bolt"></p>

<h1 align="center">Odyssey</h1>

<p align="center"><b>Lightweight. Lightning fast.</b><br>
A native file manager for Linux, with a Windows preview.</p>

<p align="center">
  <a href="https://github.com/Kochi-Labs/odyssey/releases/tag/v1.0.0-rc.4"><img src="https://img.shields.io/badge/release-1.0.0--rc.4-ad1847" alt="Release candidate 1.0.0-rc.4"></a>
  <a href="https://github.com/Kochi-Labs/odyssey/stargazers"><img src="https://img.shields.io/github/stars/Kochi-Labs/odyssey?style=flat&amp;label=stars&amp;color=ad1847" alt="GitHub stars"></a>
  <a href="#download"><img src="https://img.shields.io/badge/Linux-x86__64-ad1847" alt="Linux x86-64"></a>
  <a href="docs/platforms.md#windows"><img src="https://img.shields.io/badge/Windows-preview-ad1847" alt="Windows preview"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-ad1847" alt="GPL-3.0-only"></a>
</p>

<p align="center">
  <a href="#download">Download</a> · <a href="#features">Features</a> · <a href="#benchmarks">Benchmarks</a> · <a href="docs/guide.md">User guide</a> · <a href="CONTRIBUTING.md">Contribute</a>
</p>

<p align="center">
  <a href=".github/assets/odyssey-lightning.mp4?raw=true">
    <img src=".github/assets/odyssey-demo.webp" width="100%" alt="Odyssey opens Albums beside Studio and filters for moon in the right pane. Play the narrated launch film.">
  </a>
</p>

<p align="center">
  <b><a href=".github/assets/odyssey-lightning.mp4?raw=true">▶ Watch the 48-second film</a></b> · MP4, 10 MB · <a href=".github/assets/odyssey-lightning.srt">Captions</a> · <a href="docs/benchmarks/launch-film.md">Film benchmarks</a><br>
  <sub>The loop shows Burgundy Lightning in the Linux source build. Choose <b>View → Appearance → Color scheme</b> to try it.</sub>
</p>

<div align="center">

## Download

**[Odyssey 1.0.0-rc.4](https://github.com/Kochi-Labs/odyssey/releases/tag/v1.0.0-rc.4)** · [Installation](docs/platforms.md) · [SHA-256 checksums](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.4/SHA256SUMS) · [All releases](https://github.com/Kochi-Labs/odyssey/releases)

| Platform | RC4 download |
| :--- | :--- |
| Windows x64 | [Portable EXE](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.4/odyssey-1.0.0-rc.4-windows-x86_64.exe) |
| Linux and Windows | [Complete source archive](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.4/odyssey-1.0.0-rc.4.tar.gz) |

</div>

> [!IMPORTANT]
> RC4 is an unsigned preview. Keep your existing file manager and test with copies. Compare the download with the checksums. They detect changes but cannot authenticate the publisher.

On [Windows](crates/odyssey-windows/README.md), open a new tab with **Ctrl+T**, compare folders with **F3** and switch views with **Ctrl+1** through **Ctrl+4**. The previous Shell interface is available with `--shell`. The feature guide below covers Linux. The two platforms still differ.

On Linux, [build RC4 from source](#run-locally) for the new application icons. The following packages are still **RC3**. Use the [RC3 checksums](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.3/SHA256SUMS) for these files.

| Linux distribution | RC3 download | Size |
| :--- | :--- | ---: |
| Arch Linux | [pacman package](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.3/odyssey-1.0.0rc3-1-x86_64.pkg.tar.zst) | 4.27 MiB |
| Linux Mint 22 | [DEB](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.3/odyssey-1.0.0-rc.3-linuxmint22-amd64.deb) | 3.23 MiB |
| Ubuntu 24.04 | [DEB](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.3/odyssey-1.0.0-rc.3-ubuntu2404-amd64.deb) | 3.48 MiB |
| Debian 13 | [DEB](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.3/odyssey-1.0.0-rc.3-debian13-amd64.deb) | 3.25 MiB |
| Fedora 44 | [RPM](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.3/odyssey-1.0.0-rc.3-fedora44-x86_64.rpm) | 3.53 MiB |
| Linux with GNOME Platform 50 | [Flatpak beta](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.3/odyssey-1.0.0-rc.3-x86_64.flatpak) | 3.26 MiB |

[RC4 build details](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.4/BUILD.txt) · [Windows dependencies](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.4/DEPENDENCIES.tsv) · [Windows notices](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.4/THIRD-PARTY-NOTICES.txt)

## Features

<details>
<summary>See the default appearance in light or dark mode</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/hero-dark.png">
  <img src=".github/assets/hero-light.png" width="100%" alt="Odyssey on Linux showing the Studio folder with colored project icons, tags in the sidebar and a storage meter">
</picture>

</details>

<table>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset=".github/assets/split-dark.png">
        <img src=".github/assets/split-light.png" alt="Studio and its Photos folder open side by side">
      </picture><br>
      <b>Keep both folders in view</b><br>
      Select a folder and press <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Enter</kbd> to open it in the other pane. Switch sides with <kbd>F6</kbd>.
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset=".github/assets/preview-dark.png">
        <img src=".github/assets/preview-light.png" alt="A text file selected above a preview of the shoot notes">
      </picture><br>
      <b>Read files as you browse</b><br>
      Press <kbd>Alt</kbd>+<kbd>P</kbd> and move through the folder. The preview follows your selection.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset=".github/assets/customize-dark.png">
        <img src=".github/assets/customize-light.png" alt="Customize Folder with green and the Photos symbol selected">
      </picture><br>
      <b>Recognize projects at a glance</b><br>
      Right-click a folder and choose <b>Customize Folder…</b> to pick a color, symbol and background.
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset=".github/assets/commands-dark.png">
        <img src=".github/assets/commands-light.png" alt="Command search showing folder actions with their keyboard shortcuts">
      </picture><br>
      <b>Find a command by name</b><br>
      Press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> and type <code>folder</code> to find actions such as Compare Folders and Synchronize Folders.
    </td>
  </tr>
</table>

[Bulk rename](docs/guide.md#bulk-rename) · [Find duplicates](docs/guide.md#find-identical-files) · [Browse archives](docs/guide.md#archive-management) · [Review interrupted transfers](docs/guide.md#review-an-interrupted-local-job)

## Benchmarks

<p align="center"><b>Opening a folder with 100,000 files</b> · Fedora 44 · Odyssey 1.0.0-rc.1</p>

<table align="center">
  <tr>
    <td align="center" width="25%"><h3>126.7 ms</h3><sub>First populated frame</sub></td>
    <td align="center" width="25%"><h3>145.9 ms</h3><sub>Full sorted count</sub></td>
    <td align="center" width="25%"><h3>180 ms</h3><sub>CPU time to count</sub></td>
    <td align="center" width="25%"><h3>63.3 MiB</h3><sub>Resident memory</sub></td>
  </tr>
</table>

| Files | First populated frame | Full sorted count | Back to populated frame | Settled RSS |
| ---: | ---: | ---: | ---: | ---: |
| 1,000 | 110.7 ms | 148.2 ms | 294.1 ms | 61.9 MiB |
| 100,000 | 126.7 ms | 145.9 ms | 331.8 ms | 63.3 MiB |

Medians of five fresh launches per size on a Core Ultra 5 125H, using empty files on a RAM-backed filesystem and a running Wayland desktop. RSS includes shared pages four seconds after the count. Folders on disk, media thumbnails and network shares can give different results.

[Method and ranges](docs/benchmarks/2026-12-26-rc1.md) · [Raw samples](docs/benchmarks/2026-12-26-rc1.jsonl) · [Earlier tests with Dolphin, Nautilus, Thunar and Nemo](docs/performance.md#odyssey-vs-dolphin-nautilus-thunar-and-nemo)

## Run locally

On Linux, install Git, stable Rust with Cargo, a C compiler, `pkg-config`, `glib-compile-resources` and GTK 4 development headers (`gtk4-devel` on Fedora or `libgtk-4-dev` on Debian and Ubuntu). Install `gvfs` for Trash and restore.

```sh
git clone --depth 1 https://github.com/Kochi-Labs/odyssey.git
cd odyssey
demo=$(mktemp -d) &&
  mkdir "$demo/Archive" &&
  cp README.md LICENSE "$demo/" &&
  cargo run --release --locked -- "$demo"
```

This opens a temporary folder with two files and an empty `Archive` folder. Your default file manager stays unchanged.

<details>
<summary><b>How do I install or remove Odyssey?</b></summary>

For the RPM or Flatpak, follow the [release instructions](https://github.com/Kochi-Labs/odyssey/releases/tag/v1.0.0-rc.3#linux). For other builds, see the [per-user Linux installation guide](docs/development.md#install-odyssey-for-your-user) or the [Windows and Linux instructions](docs/platforms.md). Finish transfers and restore your previous folder handler before removing Odyssey.

</details>

<details>
<summary><b>Why do some files show an icon instead of a preview?</b></summary>

Some formats need local helpers. The [preview guide](docs/guide.md#properties-and-preview) lists the tools for PDFs, videos and documents, along with file size limits.

</details>

## Contributing

[Report a bug](https://github.com/Kochi-Labs/odyssey/issues/new/choose), improve a [translation](po/README.md) or submit a change. The [contribution guide](CONTRIBUTING.md) covers setup, testing and pull requests. [Report security issues privately](SECURITY.md).

Odyssey is licensed under [GPL-3.0-only](LICENSE).
