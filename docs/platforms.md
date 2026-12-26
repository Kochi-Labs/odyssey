# Odyssey desktop builds

These unsigned x86-64 builds are for testing with disposable copies of files. Keep your current file manager and backups. Download artifacts from a successful run on the intended branch, extract the ZIP and check its contents before installing. Each workflow keeps its test builds for seven days. The workflows do not update GitHub Releases.

## Windows

The [Windows workflow](https://github.com/Kochi-Labs/odyssey/actions/workflows/windows.yml) produces a portable executable. Extract it and open `odyssey-1.0.0-rc.2-windows-x86_64.exe` without administrator privileges. It starts in your profile folder. You can also supply a folder path as the first argument.

This edition embeds Windows Shell views in a native Rust window. System settings and installed Shell extensions provide thumbnails, drag and drop, context menus and file operations. Windows handles transfers and deletion. The Linux app's custom folder styles, tags, archive browser, transfer recovery, index and embedded terminal are unavailable in this edition.

| Action | Shortcut |
| --- | --- |
| Edit the folder path | Ctrl+L |
| Open a typed path or restore the current path | Enter or Escape |
| Back, forward or up one level | Alt+Left, Alt+Right or Alt+Up |
| Return to your profile | Alt+Home |
| Refresh the active pane | F5 |
| Open or close a second view of the current folder | Ctrl+Alt+Enter |
| Switch panes | F6 |

To build, install stable Rust for x64 MSVC, Visual Studio Build Tools with Desktop development with C++, and a Windows SDK. In PowerShell at the repository root, run the following command.

```powershell
./scripts/package-windows.ps1
```

The script checks the package version, runs tests, builds the executable and verifies both panes against a temporary folder with spaces and Unicode in its name. It copies the result to `target/windows` only after the checks succeed. Set `-OutputDirectory` to a new path to keep previous builds. Close the application and delete the portable executable to remove it.

## Arch Linux and Debian packages

The [native Linux workflow](https://github.com/Kochi-Labs/odyssey/actions/workflows/native-packages.yml) builds the GTK application in separate Arch Linux, Debian 13, Ubuntu 24.04 and Linux Mint 22 containers. It installs each resulting package, opens three folders in a private graphical session and removes the package. These checks cover X11 startup. Real desktop, Wayland and upgrade testing remain separate.

On Arch Linux, run this command from the folder containing the extracted package.

```sh
sudo pacman -U ./odyssey-1.0.0rc2-1-x86_64.pkg.tar.zst
```

On Debian 13, Ubuntu 24.04 or Linux Mint 22 amd64, run this command from the folder containing the extracted package.

```sh
sudo apt install ./odyssey_1.0.0~rc.2-1_amd64.deb
```

Launch `odyssey` from the application menu or terminal. Run `odyssey --diagnostics` to inspect the installed build. Before removing Odyssey, finish transfers and restore the previous folder handler if you changed it. Close all windows, then run `sudo pacman -R odyssey` on Arch or `sudo apt remove odyssey` on Debian.

For local builds, follow the [Linux build prerequisites](development.md#build-linux-packages). Run `scripts/package-linux.sh arch` on Arch with base-devel and libarchive, or `scripts/package-linux.sh deb` on Debian with dpkg-dev. The native tools write to `target/packages`. Use an unprivileged builder account. The [installed package test](../scripts/test-installed-linux.sh) requires a disposable Linux test environment with Xvfb, xauth, desktop-file-utils, GTK, GIO and D-Bus.
