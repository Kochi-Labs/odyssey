# Build and test Odyssey

[Overview](../README.md) · [User guide](guide.md) · [Installation](#install-odyssey-for-your-user) · [Packaging](#build-linux-packages) · [Tests](#development-checks)

Run commands from the repository root. Use a disposable account for desktop integration and network tests.

## Run locally

Install a stable Rust toolchain, a C compiler, pkg-config, `glib-compile-resources` and the GTK4 development headers (`gtk4-devel` on Fedora or `libgtk-4-dev` on Ubuntu).

Optional builds add local text indexing and a terminal panel. Use `cargo build --release --locked --features content-index,terminal-panel` for both. These require SQLite with FTS5 trigram support and GTK4 VTE development libraries respectively. The terminal library loads only when the panel opens. If unavailable, use **Open in Terminal**. Restart Odyssey after installing the VTE runtime. The default build omits both dependencies.

For the desktop Trash view and restore, install the GVfs GIO module and Trash service (`gvfs` on Fedora and Ubuntu) and run Odyssey in a desktop D-Bus session.

```sh
cargo run --release --locked -- "$(mktemp -d)"
```

For support, choose **View → Odyssey → About Odyssey** to copy the application version, GTK version, platform and build details. The dialog includes links to the guide and issue tracker. The same information is available without a graphical session through `odyssey --diagnostics`. Use `odyssey --version` for the version alone.

## Install Odyssey for your user

Build and install the launcher, application service, icon, Xfce helper and catalog entry from the repository root. Install gettext to compile the translations and `desktop-file-utils` to refresh the desktop database. The installer uses an absolute executable path and also works for upgrades.

```sh
cargo build --release --locked
cargo run --locked --example desktop-install -- install
```

Run `cargo run --locked --example desktop-install -- verify` to check a user installation without launching it or changing files. This compares the executable, launchers, service, icon, metadata and translations against the local installation record. Run it with the same HOME and XDG_DATA_HOME as the install. It checks consistency only. A modified record cannot establish authenticity.

The installer records checksums in `~/.local/share/odyssey/desktop-install.json`. It stops before replacing unrelated files or removing customized files. Keep the same `XDG_DATA_HOME` for upgrades and removal. If you installed Odyssey by hand, back up and move those old files before using the installer.

Choose **Odyssey** in the application menu. Under **View → Odyssey → Desktop Integration**, choose **Use Odyssey for Folders** to change the folder association. Xfce also offers **Use Odyssey in Xfce** for its preferred file manager helper. A desktop-specific override can take precedence. Check the reported current handler after changing it. **Restore Previous Default** restores the saved folder association if Odyssey is still selected. Other file types retain their existing handlers.

**Notify me about background file operations** controls completion and error summaries. Your desktop controls notification delivery. Summaries omit filenames and network addresses. **View Operations** opens the running primary application's transfer panel. Independent windows launched by the FileManager1 service or by a direct remote command have their own queues and send summaries without an action. **Ctrl+J** opens the panel in the current window.

To remove this user-local installation, first let transfers finish and close Odyssey. The uninstaller restores preferences set through Odyssey and removes its managed activation file. It preserves later choices made in other applications.

```sh
cargo run --locked --example desktop-install -- uninstall
```

For a system package, run `odyssey --restore-desktop` as each user who enabled integration before removing the package. Each account owns its settings. A running provider releases its name when it exits or you sign out.

## Build Linux packages

See [Arch and AppImage packaging](packaging.md) and [private stable release verification](stable-build.md). Keep artifacts private until the [release decision](release-checklist.md).

Native package builds use the default feature set unless you set `ODYSSEY_PACKAGE_PROFILE=full`. For example, `ODYSSEY_PACKAGE_PROFILE=full scripts/package-linux.sh rpm` enables SQLite and the GTK4 VTE terminal. Install the matching runtime libraries on the target. Check `odyssey --diagnostics` to see what was compiled. The Flatpak script supports the default profile only. See the [qualification report](qualification-2026-12-22.md) for measured workloads and remaining release gates.

Native prerelease versions use a tilde before the preview identifier. Preview Flatpaks use the beta branch. Both packaging entry points refuse to replace existing artifacts. Give each profile a fresh output directory. See the [Fedora preview rehearsal](preview-process.md) for preparing and checking a local review kit.

For default-profile packages, run `cargo run --locked --example package-linux -- rpm` (or replace `rpm` with `deb` or `flatpak`).

Use `scripts/package-linux.sh rpm`, `scripts/package-linux.sh deb` or `scripts/package-linux.sh flatpak` to create local artifacts under `target/packages`. Build native packages on the target distribution using its GTK development libraries and RPM or Debian packaging tools. The Flatpak bundle uses the installed GNOME 50 runtime and a host-built executable. Verify runtime compatibility before distribution. It requests access to home files and GVfs. Configure host defaults through desktop settings when using Flatpak.

## Verify desktop integration

Run `cargo test --locked --test desktop_install --test desktop_activation -- --include-ignored` on a private display with `dbus-run-session`, `gio`, `desktop-file-utils`, `gettext` and `appstreamcli` installed. The Rust tests use disposable profiles and start a separate session bus for activation.

Run `scripts/test-desktop-install.sh` and `scripts/test-desktop-activation.sh` after a debug build. The activation check needs a test display. Both scripts use temporary profiles. The activation check also starts a private session bus.

On a private KWin Wayland display with Dolphin and `wl-paste`, run `ODYSSEY_TEST_DOLPHIN=1 cargo test --locked --bin odyssey local_cut_lifetime_and_desktop_formats -- --ignored` to check a real cut offer. This test replaces the display’s clipboard, so keep it off your normal session.

For release testing use a disposable login on each of Plasma, GNOME, Xfce and Cinnamon, with the same native build installed. Start with the original file manager selected. Run the first command, follow its instructions, then sign out and back in before the second command. Use the same persistent results directory across the two logins. Use the installed binary path for the package under test.

```sh
cargo run --locked --example desktop-release -- start ~/desktop-results ~/.local/bin/odyssey
cargo run --locked --example desktop-release -- check ~/desktop-results ~/.local/bin/odyssey
```

The check validates the effective folder handler and the executables handling D-Bus requests. It also requires a tester to confirm real browser downloads, transfers with the desktop’s file manager, notifications, removable storage, accessibility and restoration. Use test files only. Collect the four completed JSON reports together and run `cargo run --locked --example desktop-release -- verify ~/desktop-results ~/.local/bin/odyssey`. Missing checks or a different executable fail verification.

## Development checks

Run `scripts/test-profile.sh` once per profile with `default`, `content-index`, `terminal-panel` and `full`. Each invocation tests all workspace targets, including examples, once. It then runs doctests and strict Clippy. CI reuses the build directory across profiles and stops on the first failure. The GUI tests need Xvfb, xauth and dbus-run-session. On a provisioned test host, set `ODYSSEY_TEST_SQUASHFS=1` for the SquashFS round trip and use the native preview settings below. Environment-dependent tests can return early. Check the fixtures separately before qualifying a build.

For a private candidate, run `scripts/test-candidate.sh OLD_INSTALLER OLD_BINARY` with frozen copies from the previous build on a provisioned host. It checks headless diagnostics, installer rollback and eight named mount and preview fixtures. Keep native namespaces enabled. A skipped or missing fixture fails this step. Run the network, desktop, performance and package checks separately. Do not rebuild a profile while its GTK tests are running. They launch private child processes from the same test executable.

Run the directory tests without a graphical desktop or GTK development packages.

```sh
cargo test --locked -p odyssey-core
```

Shared versions and features live in `[workspace.dependencies]` in the root Cargo manifest. The core uses `rustix` at runtime and `tempfile` only in tests. For a dependency update, run `cargo update -p <crate>`, review the lockfile diff and inspect `cargo tree --locked -p odyssey-core -e normal,build` and `cargo tree --locked -p odyssey -e features`. With GTK installed and dependencies fetched, run `cargo test --locked --offline --test dependency_graph`. The workspace test checks for desktop libraries in the core and its build and test dependencies, changes to direct production dependencies and additional GTK, rustix or ZIP features. Review the size and launch impact before changing the [approved dependencies](../tests/dependency_graph.rs).

Run the workspace checks with GTK installed. These include the launch comparison tests.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked
```

To include the GTK and desktop Trash tests, install Xvfb, D-Bus and GVfs. Give the test bus its own runtime directory before launching it. Sharing your desktop's runtime can replace its AT-SPI socket and leave screen readers unable to connect when the test exits.

```sh
(
  runtime=$(mktemp -d) || exit 1
  trap 'rm -rf -- "$runtime"' EXIT
  env -u AT_SPI_BUS_ADDRESS -u NO_AT_BRIDGE XDG_RUNTIME_DIR="$runtime" GDK_BACKEND=x11 \
    GDK_DEBUG=no-portals GSETTINGS_BACKEND=memory \
    ATSPI_DBUS_IMPLEMENTATION=dbus-daemon xvfb-run -a -s "-screen 0 1600x1000x24" \
    dbus-run-session -- cargo test --locked --workspace -- --include-ignored --test-threads=1
)
```

To exercise native thumbnail rendering, install the [preview tools](guide.md#properties-and-preview) and set `ODYSSEY_TEST_BWRAP=1`, `ODYSSEY_TEST_WORD=1` and `ODYSSEY_TEST_OFFICE=1` before running the private desktop checks. These enable real PDF, video, DOCX, PPTX and XLSX fixtures. The Office test creates disposable slides and a spreadsheet using a temporary LibreOffice profile. For timing the 10,000-note Starred filter, run the following separately.

```sh
ODYSSEY_NOTES_BENCH=1 cargo test --release --locked --bin odyssey filter_ten_thousand_notes -- --ignored --nocapture
```

## Check WebDAV and offline recovery

With the GVfs WebDAV backend and rclone installed, run a read-only server on the loopback interface.

```sh
share=$(mktemp -d)
printf 'sample\n' > "$share/Quarter Notes.txt"
rclone serve webdav "$share" --addr 127.0.0.1:18765 --read-only --config /dev/null
```

1. Open a local folder. Press **Ctrl+L** and enter `dav://127.0.0.1:18765/`. Check that **Places** shows the mount and the listing includes `Quarter Notes.txt`.
2. Press **Alt+Left**, **Alt+Right**, then **Alt+Left**. The same address should appear on the forward visit and the last step should return to the local folder.
3. Stop rclone with **Ctrl+C** and enter the address again. Check that the connection error leaves the local files visible. Press **Escape** to return focus to the local folder.
4. Restart the server with the same command and retry the address. While the share is open, run `gio mount -u dav://127.0.0.1:18765/` in another terminal. The row should disappear from **Places** and Odyssey should return to **Home**. Stop rclone when finished.

With the loopback server running and a GTK display available, the integration test opens the share twice, checks a missing folder and tries an unreachable address. The previous local folder stays visible on failure.

```sh
ODYSSEY_TEST_WEBDAV_PORT=18765 cargo test --locked --bin odyssey places::location::tests::loopback_webdav_location -- --ignored --exact
```

## Run authenticated network checks

Run `scripts/network-tests.sh` from the repository root on a GTK display, or use `xvfb-run -a scripts/network-tests.sh` on a headless machine. The Linux checks workflow lists the Ubuntu packages for this job. Ordinary tests need neither rclone nor a network connection.

The checks use temporary homes, private D-Bus sessions and loopback servers. They cover sign-in cancellation, a missing backend and failed navigation. A credential-free WebDAV fixture verifies that the HTTP range request starts at the saved byte and checks the finished file. The writable SFTP test interrupts a 16 MiB download by stopping the server, reloads the checkpoint and reconnects. It checks validation traffic, the offset where writing resumes and every byte of the finished file. The upload test reopens a checkpoint and compares the completed file with the original. It checks suffix-only writes on servers that preserve the partial file and a safe stop followed by an explicit restart on servers that truncate it. The suite also tests repeated pauses, a same-size source rewrite with the original timestamp, a new destination file and corrupted saved data. Run `scripts/samba-tests.sh` separately with Samba and the GVfs SMB backend. CI runs both scripts twice.

For delayed WebDAV measurements, run the [Rust fixture](../examples/network-fixture.rs) on a GTK display with the GVfs WebDAV backend. The fixture launches the release test executable for each folder size in a private D-Bus session.

```sh
cargo run --locked --example network-fixture -- measure
cargo run --locked --example network-fixture -- measure --search
```

The search command measures the recursive walker with zero, sparse and full matches. It consumes each batch immediately and reports process RSS without retaining the result model.

## How listing works

[Directory listing](../src/directory/listing.rs) runs in three stages. The GTK thread captures a request with the current sort order, snapshot and pending changes. A worker builds the next snapshot without touching widgets. GTK publishes it only if the request still belongs to the open folder. If a sort cancels a scan, Odyssey combines the captured edits with any newer changes before trying again.

Odyssey starts monitoring and scanning the initial folder during application startup. A background worker reads and sorts the entries. GTK receives the sorted list. Each row requests its size, modification time, and icon when GTK maps it for display. If GTK unmaps or reuses a row, Odyssey cancels its pending request. Navigating away cancels the previous scan.

On Linux the scanner reads directory entries into a reusable buffer. Ordinary UTF-8 names up to 14 bytes fit inside the entry itself. Longer names share chunks of up to 256 entries and 65,535 bytes. Both representations use the same bytes for display and opening the file. Entries with a different display name retain their original filename bytes. [Native traversal](../crates/odyssey-core/src/native.rs) and [row indexing](../crates/odyssey-core/src/rows.rs) live in `odyssey-core`, which builds without GTK or GIO. The application maps native types and errors to GIO and manages file monitoring, cancellation and selection.

When filtering a large folder, Odyssey stores a few long stretches of matching filenames as ranges. A million entries with four such stretches need **96 bytes** for the row index on x86-64, down from at least **3.81 MiB** for 999,996 individual indices. These numbers cover the index alone. They exclude filenames, GTK widgets and display buffers. For more than 32 stretches, Odyssey keeps direct lookups in a flat table. Run `cargo test -p odyssey-core rows::tests` to check filtering, selection and the storage limits.

For an ungrouped list or one ordered group, one or two contiguous runs need no index arrays. Fragmented filters store sorted indices and use binary search for reverse lookup. Reordered groups use a second array for direct reverse lookup. At 100,000 rows, the two arrays use 800,000 bytes combined, down from 1,600,000 on a 64-bit machine. These figures exclude the snapshot, group definitions, headings and allocator overhead. Wide indices remain available for larger snapshots. [Directory scanner](../src/scan.rs) · [GTK list model](../src/directory.rs) · [Arke’s directory service](https://github.com/Koimsurai/Arke/blob/5b5261e9eb49b39b8fbd8acf46c46f1031a909b2/crates/core/src/service.rs)

Selection uses a compressed set of row positions. When a filter changes, Odyssey uses each entry’s position in the same directory snapshot to retain the matching selection. For a local selection, the size worker opens the containing folder once and reads metadata using packed filenames, avoiding a full path allocation per file. During live updates, Odyssey remaps selected rows by their original filename bytes and follows renames reported by the directory monitor.

For a network filesystem mounted as a local path, Odyssey starts folder monitoring off the GTK thread. If setup takes longer than 100 ms, listing can proceed and Odyssey checks again when the monitor becomes available. Reopening the same stalled path waits for its existing scan without taking another worker. Four different blocked paths can still occupy all four scan workers until a filesystem call returns. Use **F5** to check for changes if the mount does not deliver notifications.

When a folder starts with names in order and the rest are in reverse order, Odyssey checks that the two parts fit together. If they do, it reverses the second part in place without allocating another list.

The sidebar reserves folder positions in Rust while checks run independently. A missing shortcut needs no temporary GTK widget. The selection total and folder calculator appear on first selection. Offscreen list rows keep accessible filenames, and only rows promoted to show icons need handlers to cancel metadata reads.

Folder scans use up to four Rust workers. They start on demand and retire after 15 seconds without work. If a scan cannot start or a worker fails, press **F5** to reopen the folder and restart monitoring. A remote folder keeps its previous rows with a warning that the listing may be stale.

After a local folder opens, Odyssey batches creates, deletes, and renames. It looks up the affected names, sorts the replacements, and merges them with the existing list in memory. A large batch, an ambiguous event, or a change to the folder’s hidden-file rules triggers a fresh scan.

Size and Modified collect the active sort field on a background worker. On Linux the worker opens the directory once and requests size or modification time with `statx`. Virtual folders such as Trash request that field during GIO enumeration. The worker keeps numeric keys alongside the sorted entries so a direction change can reuse them. Local name order needs no numeric key storage. Remote rows retain available sizes and timestamps in shared chunks for later sorts. Common modification times use eight bytes per entry with full nanosecond precision. If a timestamp exceeds the packed range, the worker widens the column and preserves the original values. Dolphin also requests data for its active sort field, and GTK documents incremental sorting for large lists. Odyssey uses its existing worker so filesystem queries stay off the GTK thread. [Dolphin file-item model](https://github.com/KDE/dolphin/blob/master/src/kitemviews/kfileitemmodel.cpp) · [GTK sorting model](https://docs.gtk.org/gtk4/class.SortListModel.html) · [GIO attribute queries](https://docs.gtk.org/gio/method.File.query_info.html)
