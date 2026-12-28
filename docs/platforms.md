# Odyssey desktop builds

These unsigned x86-64 builds are for testing with disposable copies of files. Keep your current file manager and backups. Choose the file for your system in the [download table](../README.md#download) and compare its SHA-256 with the [release checksums](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.4/SHA256SUMS). On Windows use `Get-FileHash -Algorithm SHA256`. On Linux use `sha256sum`.

## Windows

The [Windows workflow](https://github.com/Kochi-Labs/odyssey/actions/workflows/windows.yml) produces a portable executable. Open `odyssey-1.0.0-rc.4-windows-x86_64.exe` without administrator privileges. It starts in your profile folder. You can also supply a folder path as the first argument.

The [Windows guide](../crates/odyssey-windows/README.md) covers tabs, search, custom folder icons, keyboard commands, transfers and the differences from Linux. The optional `--shell` switch opens the older Windows Shell interface.

![Odyssey Files on Windows with custom folder colors and symbols](../.github/assets/windows/01-Grid.png)

[Details view](../.github/assets/windows/02-Details.png) · [Split view](../.github/assets/windows/03-Split.png) · [Command palette](../.github/assets/windows/04-Commands.png)

| Action | Shortcut |
| --- | --- |
| Switch between icons, details, columns and gallery | Ctrl+1 through Ctrl+4 |
| Edit the path or filter names | Ctrl+L or Ctrl+F |
| Open a tab | Ctrl+T |
| Toggle split view or switch panes | F3 or F6 |
| Show operations | Ctrl+J |
| Browse commands | Ctrl+Shift+P |

To build, install stable Rust for x64 MSVC, Visual Studio Build Tools with Desktop development with C++, and a Windows SDK. In PowerShell at the repository root, run the following command.

```powershell
./scripts/package-windows.ps1
```

The script checks the package version, runs tests, builds the executable and verifies both panes against a temporary folder with spaces and Unicode in its name. It copies the result to `target/windows` only after the checks succeed. Set `-OutputDirectory` to a new path to keep previous builds. Close the application and delete the portable executable to remove it.

## Linux packages

The packages below use [RC3 checksums](https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.3/SHA256SUMS). For RC4, [build from source](development.md#run-locally).

The [native Linux workflow](https://github.com/Kochi-Labs/odyssey/actions/workflows/native-packages.yml) builds the GTK application in separate Arch Linux, Debian 13, Ubuntu 24.04 and Linux Mint 22 containers. It installs each resulting package, opens three folders in a private graphical session and removes the package. These checks cover X11 startup. Real desktop, Wayland and upgrade testing remain separate.

On Arch Linux, run this command from the folder containing the downloaded package.

```sh
sudo pacman -U ./odyssey-1.0.0rc3-1-x86_64.pkg.tar.zst
```

For other Linux packages, use only the command for your system in the download directory.

| System | Install |
| --- | --- |
| Linux Mint 22 | `sudo apt install ./odyssey-1.0.0-rc.3-linuxmint22-amd64.deb` |
| Ubuntu 24.04 | `sudo apt install ./odyssey-1.0.0-rc.3-ubuntu2404-amd64.deb` |
| Debian 13 | `sudo apt install ./odyssey-1.0.0-rc.3-debian13-amd64.deb` |
| Fedora 44 | `sudo dnf install ./odyssey-1.0.0-rc.3-fedora44-x86_64.rpm` |
| Linux with GNOME Platform 50 | `flatpak install --user ./odyssey-1.0.0-rc.3-x86_64.flatpak` |

The Flatpak requires GNOME Platform 50 and uses the beta branch. Start it with `flatpak run io.github.kochi_labs.Odyssey//beta`.

Launch `odyssey` from the application menu or terminal. Run `odyssey --diagnostics` to inspect the installed build. Before removing Odyssey, finish transfers and restore the previous folder handler if you changed it. Close all windows. Use `sudo pacman -R odyssey` on Arch, `sudo apt remove odyssey` on Debian, Ubuntu or Mint, `sudo dnf remove odyssey` on Fedora, or `flatpak uninstall --user io.github.kochi_labs.Odyssey//beta` for the Flatpak.

For local builds, follow the [Linux build prerequisites](development.md#build-linux-packages). Run `scripts/package-linux.sh arch` on Arch with base-devel and libarchive, or `scripts/package-linux.sh deb` on Debian with dpkg-dev. The native tools write to `target/packages`. Use an unprivileged builder account. The [installed package test](../scripts/test-installed-linux.sh) requires a disposable Linux test environment with Xvfb, xauth, desktop-file-utils, GTK, GIO and D-Bus.
