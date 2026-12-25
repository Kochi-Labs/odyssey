# Odyssey

Odyssey is a native Linux file explorer written in Rust with GTK4. It lists folders first, lets you sort by name, size or modification time, and opens files with your desktop’s default application.

**Preview development** · [Try a safe workflow](docs/preview.md) · [Report a vulnerability privately](SECURITY.md) · [Release status](docs/release-checklist.md)

Keep your current file manager and use disposable copies. Odyssey has no stable release yet. Build instructions below are intended for development and evaluation.

## Odyssey vs. Dolphin, Nautilus, Thunar and Nemo

Each time measures launch until the app reports the full file count on a running desktop. **The count signals differ.** They can appear at different stages of sorting and painting, so these timings do not establish a speed ranking.

| File manager | Count signal | 1,000 files | 100,000 files | RAM at 100,000 | CPU at 100,000 |
| :--- | :--- | ---: | ---: | ---: | ---: |
| **Odyssey** | Sorted count label | **97.90 ms** | **94.97 ms** | **57.41 MiB** | **110 ms** |
| Dolphin | File count label | 292.11 ms | 977.61 ms | 216.08 MiB | 2,280 ms |
| Nautilus | Model size | 527.98 ms | 2,248.63 ms | 252.04 MiB | 3,125 ms |
| Thunar | Status bar | 257.36 ms | 6,793.58 ms | 359.89 MiB | 7,590 ms |
| Nemo | Icon count | 486.41 ms | 6,775.18 ms | 474.13 MiB | 8,270 ms |

This historical comparison used ten warm launches per app and folder size **on AC power**. Each value is a median. CPU covers the main process through the count. RAM is its resident memory four seconds later. See the [test conditions and limitations](#five-manager-measurements), [raw results](https://github.com/Kochi-Labs/odyssey/pull/246) and [latest battery measurements](#battery-screening).

[Earlier AC and battery results](#launch-on-ac-and-battery) · [Earlier battery results](#battery-performance) · [Browsing 100,000 files](#browsing-100000-files-on-battery) · [Reproduce the measurements](#reproduce-the-measurements)

The [implementation plan](docs/superpowers/plans/2026-12-23-file-manager.md) tracks recovery, performance, desktop workflows and independent testing. See [release evidence](docs/quality-evidence.md) for qualification limits and the [independent test worksheets](docs/quality-gate.md#prepare-independent-sessions) for study preparation.

## Run locally

Install a stable Rust toolchain, a C compiler, pkg-config and the GTK4 development headers (`gtk4-devel` on Fedora or `libgtk-4-dev` on Ubuntu).

Optional builds add local text indexing and a terminal panel. Use `cargo build --release --locked --features content-index,terminal-panel` for both. These require SQLite with FTS5 trigram support and GTK4 VTE development libraries respectively. The terminal library loads only when the panel opens. If unavailable, use **Open in Terminal**. Restart Odyssey after installing the VTE runtime. The default build omits both dependencies.

For the desktop Trash view and restore, install the GVfs GIO module and Trash service (`gvfs` on Fedora and Ubuntu) and run Odyssey in a desktop D-Bus session.

```sh
cargo run --release --locked -- ~/Downloads
```

For support, choose **View → Odyssey → About Odyssey** to copy the application version, GTK version, platform and build details. The dialog includes links to the guide and issue tracker. The same information is available without a graphical session through `odyssey --diagnostics`. Use `odyssey --version` for the version alone.

### Install Odyssey for your user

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

### Build Linux packages

Native package builds use the default feature set unless you set `ODYSSEY_PACKAGE_PROFILE=full`. For example, `ODYSSEY_PACKAGE_PROFILE=full scripts/package-linux.sh rpm` enables SQLite and the GTK4 VTE terminal. Install the matching runtime libraries on the target. Check `odyssey --diagnostics` to see what was compiled. The Flatpak script supports the default profile only. See the [qualification report](docs/qualification-2026-12-22.md) for measured workloads and remaining release gates.

Native prerelease versions use a tilde before the preview identifier. Preview Flatpaks use the beta branch. Both packaging entry points refuse to replace existing artifacts. Give each profile a fresh output directory. See the [Fedora preview rehearsal](docs/preview-process.md) for preparing and checking a local review kit.

For default-profile packages, run `cargo run --locked --example package-linux -- rpm` (or replace `rpm` with `deb` or `flatpak`).

Use `scripts/package-linux.sh rpm`, `scripts/package-linux.sh deb` or `scripts/package-linux.sh flatpak` to create local artifacts under `target/packages`. Build native packages on the target distribution using its GTK development libraries and RPM or Debian packaging tools. The Flatpak bundle uses the installed GNOME 50 runtime and a host-built executable. Verify runtime compatibility before distribution. It requests access to home files and GVfs. Configure host defaults through desktop settings when using Flatpak.

### Verify desktop integration

Run `cargo test --locked --test desktop_install --test desktop_activation -- --include-ignored` on a private display with `dbus-run-session`, `gio`, `desktop-file-utils`, `gettext` and `appstreamcli` installed. The Rust tests use disposable profiles and start a separate session bus for activation.

Run `scripts/test-desktop-install.sh` and `scripts/test-desktop-activation.sh` after a debug build. The activation check needs a test display. Both scripts use temporary profiles. The activation check also starts a private session bus.

On a private KWin Wayland display with Dolphin and `wl-paste`, run `ODYSSEY_TEST_DOLPHIN=1 cargo test --locked --bin odyssey local_cut_lifetime_and_desktop_formats -- --ignored` to check a real cut offer. This test replaces the display’s clipboard, so keep it off your normal session.

For release testing use a disposable login on each of Plasma, GNOME, Xfce and Cinnamon, with the same native build installed. Start with the original file manager selected. Run the first command, follow its instructions, then sign out and back in before the second command. Use the same persistent results directory across the two logins. Use the installed binary path for the package under test.

```sh
cargo run --locked --example desktop-release -- start ~/desktop-results ~/.local/bin/odyssey
cargo run --locked --example desktop-release -- check ~/desktop-results ~/.local/bin/odyssey
```

The check validates the effective folder handler and the executables handling D-Bus requests. It also requires a tester to confirm real browser downloads, transfers with the desktop’s file manager, notifications, removable storage, accessibility and restoration. Use test files only. Collect the four completed JSON reports together and run `cargo run --locked --example desktop-release -- verify ~/desktop-results ~/.local/bin/odyssey`. Missing checks or a different executable fail verification.

### Browse a folder

Omit the path to open your home directory. Use **Back** (Alt+Left) or **Forward** (Alt+Right) to return to your previous position. Each tab remembers the focused item and scroll position for up to 128 visits. **Up** (Alt+Up) highlights the folder you just left. If an item disappeared or is hidden, Odyssey scrolls nearby without selecting a different file. **Places** lists Home and your personal folders. **Library** groups Recent, Starred and Trash. **Locations** lists File System, servers and mounted volumes. **Show hidden** (Ctrl+H) reveals dotfiles and entries named in a local folder’s `.hidden` file.

Press **F5** or **Ctrl+R**, or choose **View → Refresh Folder**, to reread the active folder. Refresh keeps the current filter and surviving selections. It also retries a folder that failed to open. Press **F1** or choose **View → Odyssey → Keyboard Shortcuts** to search commands by name or key.

Press **Ctrl+Shift+P** or choose **View → Odyssey → Find a Command…**. Type words such as `view gallery` or a shortcut such as `Ctrl+R`. Use the arrow keys and **Enter** to run a matching command in the active pane. **Escape** cancels. The list omits disabled actions and destructive commands. **F9** toggles the sidebar. A narrow window hides it automatically and restores it when space returns if you left it open. The **Details** and **Icons** buttons switch views directly in wider windows. The history button to the right of **View** opens **File Operations** (**Ctrl+J**). **Ctrl+Shift+O** opens a terminal in the current local folder.

#### Starred, Recent and tags

Choose **Library → Recent** for GTK’s shared recent files or **Library → Starred** for Odyssey’s saved files and folders. Both open in the active pane and support Back, Forward, **Open**, **Show in Folder** and **Copy Location (URI)**. Right-click a file or folder to star it. In Starred, switch between **List** and **Icons**, toggle **Thumbnails**, or sort by location, name or rating. The parent folder helps distinguish items with the same name.

Right-click a Starred item for **Open With…**, **Properties**, **Tags & Rating…** and **Unstar**. Right-click inside a selection to edit tags or unstar several items together. Right-click outside the selection to act on that item alone. Unstarring keeps the files, tags and ratings. Select **Include unstarred items** to see notes on items without a star.

Select files or folders and use the **Tags** toolbar button to add a tag in place. Sidebar tags browse matching items. **All Tags…** shows items with at least one tag. **Manage Tags…** lets you customize the seven default tags and create your own names and colors. Renaming updates items and saved filters. Renaming to an existing name asks for confirmation before merging and keeps the destination color.

Open **Tags and Rating…** to add or remove tags and set a rating. A mixed checkbox means only part of the selection has that tag. You can enter up to 16 comma-separated tags of 64 characters each. Clear the tags and choose **Unrated** to remove the note. Folder edits affect only the selected folder by default. **Apply to Contents** adds its tags to existing files and subfolders while keeping their other tags and ratings. It skips symlinks and other filesystems, limits descent to 64 levels and reports failures. Stopping keeps completed edits.

Odyssey checks file identity before applying new notes. External drives need a creation timestamp. Network shares also need stable file and filesystem identifiers. A share that lacks these details can still have a location bookmark in Starred. Opening Starred does not fetch previews from remote URIs.

Use **Saved filters** to name a combination of an exact tag, minimum rating and inclusion of unstarred notes. Apply or remove a saved filter from the same menu. Only an explicit **Save** writes the criteria. Current filename and content terms stay out of the saved record. In the Starred search field, put filename terms before a multiword tag, for example `budget #New York`.

Odyssey stores these details privately under `$XDG_DATA_HOME/odyssey/starred`. New local notes use the device, inode and creation time to detect replacements. Older location-only records remain readable. Close older versions of Odyssey before editing. They cannot display the new record format. Back up this directory before downgrading. For verified local moves and folder renames, Odyssey records pending changes before moving the files. Reopening Starred retries recovery after an interruption. An unavailable destination can keep the library read-only until it returns. When restoring from Trash, Odyssey checks the original note against the restored file. A move that Odyssey cannot verify, including a copy to a different filesystem, may leave a note at the original location. Keep the original and any pending move record for manual recovery.

Odyssey honors the desktop GTK recent-history setting and private entries. For remote addresses with login details, query parameters or fragments, Recent shows the public location. **Open** uses the original link for that request. Odyssey skips saving these addresses in Recent and Starred. **Clear Recent History…** asks before clearing the shared GTK list for all applications. Starred references are stored in the user data directory and persist across launches.

#### Sort and filter the current folder

Open **Sort & Filter** in the toolbar or choose **View → Sort & Filter**. Pick either direction for name, size or modification time in any folder layout. Trash also offers deletion time. Clicking a Details heading reverses its current order. Choosing the same menu option twice keeps the order.

Select **Files**, **Folders** or **Symbolic links** to narrow the listing. Combine the type with **Filter by Name…** or **Filter by Extension…**. For example, select **Files**, then **Filter by Extension…** and enter `jpg, png`. **All items** removes the type restriction. **Clear Filters** or **Escape** restores the listing while keeping the sort order.

Click the search button or press **Ctrl+F**, then type part of a filename to filter the current folder. The default **Contains** mode ignores case and treats punctuation literally. The filter uses the loaded list and respects **Show hidden**. **Ctrl+Shift+F** searches subfolders with the same options. Press **Escape** to clear the search, close the search bar and return to the files. Opening another folder also clears the filter.

Choose **Search options** beside the entry or press **Alt+Down** in the search field. Use **Match case** to distinguish uppercase and lowercase. Choose **Files**, **Folders** or **Symbolic links** to narrow results, even with a blank search field. A link to a folder counts as a link. **Reset options** keeps your text.

| Name mode | Example | Matches |
| --- | --- | --- |
| Contains | `[12]` | `invoice[12].pdf` |
| Starts with | `report` | `Report 2026.csv` |
| Ends with | `-final.pdf` | `draft-final.pdf` |
| Exact name | `notes.txt` | `Notes.txt` |
| Wildcard pattern | `photo-??.p*` | `photo-01.png` |
| Extension | `jpg, .png, tar.gz` | `photo.JPG`, `map.png`, `backup.tar.gz` |
| Fuzzy | `rpt` | `report.pdf` |
| Regular expression | `^log-[0-9]+[.]txt$` | `log-42.txt` |

**Fuzzy** matches letters in order with gaps. **Regular expression** uses Rust regex syntax on filenames. Patterns are limited to 1 KiB, 32 nesting levels and a bounded compiled size. Invalid expressions show an error. File contents always use literal matching.

Use **Save name filter** in Search options to reuse up to 12 filters in this pane. A filter remembers its name query, mode, item type and case setting. It excludes the folder, content phrase, tags and ratings. Closing the pane clears the filters.

Wildcard patterns match the full name. Use `*` for any number of characters and `?` for one character. Extension lists accept optional leading dots and ignore spaces around commas.

Choose **Select → Select by Pattern** (**Ctrl+S**) to match visible files and folders by their displayed names. Use `*` for any number of characters and `?` for one character. Spaces and punctuation are literal. For example, `*.png` matches both `holiday photo.png` and `map.PNG` unless you enable **Match case**. Check the live match count, then choose **Replace**, **Add**, or **Subtract**. Cancel and zero matches leave the selection unchanged. **Select → Invert Selection** (**Ctrl+I**) switches selected and unselected rows. Both commands respect the filename filter and **Show hidden**.

Drag from empty space between icons or beside a filename to draw a selection rectangle around files and folders. Release to select the group. Drag a selected icon or filename to transfer the group.

Use **Ctrl-click** to toggle individual rows, **Shift-click** to select a range, **Ctrl+A** to select all visible entries, and **Escape** to clear the selection when the filter is empty. The footer shows how many items are selected. Right-click a row or press **Shift+F10** or the **Menu** key on the focused row to see its actions. Right-clicking a selected row keeps the group. Hover over **Open In** or **Quick Actions** to see its commands beside the menu. You can also click or press **Right** to open a submenu and press **Left** to return. Right-click empty space for folder actions. Left-click empty space once to close the file menu and clear the selection. Press **Escape** to close the menu and keep the selection.

For local files and folders, choose **Copy Path** or **Copy Paths** to copy absolute paths as plain text, one per line in list order. Spaces, `#`, `%` and Unicode stay literal. A line break or invalid UTF-8 byte anywhere in the selection leaves the clipboard unchanged. Use **Copy Location (URI)** or **Copy Locations (URIs)** for percent-encoded URIs, including virtual locations such as Trash.

### Create documents

In a local folder, right-click empty space and choose **New Document…**, or press **Ctrl+Alt+N**. Choose **Empty File** or a desktop template, enter a filename and press **Enter**. Odyssey keeps existing files intact and selects the new file when it appears.

To save copied text or a PNG screenshot, right-click the background of a writable local folder and choose **Paste as New File…**. Confirm the file format and name, then choose **Save**. Existing files are kept, and cancelling discards the staged data.

Only opening the New Document dialog reads the XDG Templates folder (by default `~/Templates`). It lists regular files in visible subfolders and skips hidden entries and links. **Empty File** is available even if templates are disabled or unavailable.

### Free space and selection size

The bottom of the sidebar shows **Total**, **Used** and **Free** space on the drive containing the current folder. The bar shows the fraction used. Reserved space can make Used plus Free less than Total. A dash means the figure is unavailable. The panel stays visible when you hide the status bar. It disappears in Recent, Starred, Trash and subfolder search results.

The status bar below each folder shows the item count and available space on that drive, for example **24 items, 82 GB available**. Selecting files changes the count to **3 of 24 selected**. Recent, Starred, Trash and subfolder searches show only the item count. **View → Show Status Bar** starts enabled and remembers your choice across windows and restarts.

Both displays share one background check when you navigate, return to a window, finish a file operation or change the folder’s contents. Press **F5** to update the figure after another app uses space elsewhere on the drive. An unknown reading is distinct from zero.

The path bar shows the size of selected regular files. Hover over the total for the exact byte count. A partial total excludes folders, links, special files or items Odyssey could not read. Use **Include folder contents** to count files inside selected folders, including hidden ones. Odyssey skips symbolic links. Toggle the button off or change the selection to cancel.

### Custom file actions

When importing or updating a pack, check its ID, selection limits, program and arguments in **Review action pack**. Updates also show the installed command. Odyssey installs the exact file contents you reviewed and leaves the pack disabled until you enable it.

Search installed action packs by label or ID. Before restoring a previous version, compare its saved command with the current command. If the backup changes during review, reopen the manager and review it again.

Open **View → Plugins…** to manage action packs or review custom actions. To review a command, select 1–64 local files or folders. You can also right-click the selection and choose **Quick Actions → Custom Actions…**. Define tools in `$XDG_CONFIG_HOME/odyssey/actions.conf` (normally `~/.config/odyssey/actions.conf`). For example, if Kate is installed at `/usr/bin/kate`, you can use the following entry.

```ini
[Open in Kate]
Program=/usr/bin/kate
Arg=--new
```

Each `Arg=` line supplies one literal argument. Odyssey passes the selected absolute paths separately, without shell expansion. The program runs from `/` with your permissions. Review the executable, arguments and paths before confirming. External changes are outside Odyssey's Undo history.

The UTF-8 configuration file is limited to 64 KiB and 64 actions. Each action accepts up to 64 fixed arguments. The configuration root, Odyssey directory and file must belong to you and must not allow group or other writes. Use a regular file with one hard link and no symbolic links at those locations.

### Open in Terminal

In a build with `terminal-panel`, press **Ctrl+Shift+P** and choose **Terminal Panel** in a local folder. Each tab can run its own shell. Hiding it keeps the session alive. **Restart Here** starts a fresh shell in the active folder. **Ctrl+Shift+F6** returns focus to files.

Use **Ctrl++**, **Ctrl+-** and **Ctrl+0** or the panel controls to zoom the current terminal from 60% to 240% or reset its size. Paste review displays control and directional characters so you can inspect them before sending the original text to the shell. Terminal pastes above 64 KiB are rejected in full.

Right-click empty space in a local folder or a single folder row and choose **Open in Terminal**. Odyssey sets the working directory directly. Set `TERMINAL` to an executable name or path to override the desktop choice. Otherwise Odyssey tries `xdg-terminal-exec`. Without that helper it checks the desktop-specific and general `xdg-terminals.list` files in your user configuration for a simple terminal executable, then tries `x-terminal-emulator`. If the override is unavailable or Odyssey cannot find a default, choose a trusted executable for this launch or cancel. **Ctrl+Shift+O** uses the same settings. Odyssey never chooses a terminal solely because it is installed.

### Show in Folder from another app

**View → Odyssey → Desktop Integration → Enable Activation** lets other applications start Odyssey on demand to open folders, reveal items and display properties. This is separate from the folder association. If another file manager owns the service, close it before enabling. Odyssey refuses to replace an active owner or overwrite a conflicting user service. **Disable Activation** removes the managed service file. Reopen the dialog to check the current settings.

For a temporary session, run `odyssey --file-manager1` and stop it with **Ctrl+C** after any background jobs finish. The service handles `ShowFolders`, `ShowItems` and `ShowItemProperties`. Requests for remote locations require confirmation before connecting.

For example, create a test file and request it from a second terminal in the same session.

```sh
folder=$(mktemp -d /tmp/odyssey-demo-XXXXXX)
touch "$folder/Example file.txt"
gdbus call --session --dest org.freedesktop.FileManager1 \
  --object-path /org/freedesktop/FileManager1 \
  --method org.freedesktop.FileManager1.ShowItems \
  "['file://$folder/Example%20file.txt']" ""
```

`ShowFolders` opens each distinct folder in its own window. `ShowItems` opens a fresh window per parent folder. Once the listing loads, Odyssey selects the requested items, reveals hidden entries if needed, and scrolls to the first match. The footer reports missing items. Odyssey accepts local file URIs and supported network URIs. It asks before connecting to a remote folder and never opens or executes the requested files.

### Create folders and rename items

Press **Ctrl+Shift+N** to create a folder or **F2** to rename one selected local item. Both commands are also available from the context menu. **Escape** cancels the edit. An occupied name leaves both items untouched. After success, Odyssey reveals and selects the resulting item.

For a regular file, choose **Change only the extension** to preview the full name. **Rename original** replaces the name, while **Save a copy** keeps both files. Both preserve the bytes. The extension can change which app opens a file. Use **Convert Image** ([#53](https://github.com/Kochi-Labs/odyssey/issues/53)) for image format conversion.

#### Bulk Rename

Select several local items and press **F2** or choose **Bulk Rename…**. The preview updates as you type. Compare **Current name** with **New name** and check **Status**. Choose **Conflicts only** to see blocked rows or **Preview** to recheck immediately.

1. **Find and case** controls whether literal, case-sensitive replacement and case conversion affect the full name, the name without its final extension, or just the extension. Leave **Find** empty to skip replacement. Case conversion runs next.
2. **Number** adds a sequence before or after the name, or replaces the name. The sequence follows the selected rows in list order. Set the starting number, step, minimum digits and separator.
3. **Prefix** and **Suffix** surround the numbered name before its final extension. Dotted folder names stay together. Changing an extension leaves file contents intact.

For example, to turn `IMG_42.JPG` into `Trip-001-img_42.JPG`, choose **Name only**, **lowercase**, the prefix `Trip-`, **Before name**, and **3** digits. Keep the default start, step and separator.

The preview warns when more than 100 names will change. Undo keeps up to the last 100 successful renames in one folder. The count excludes names that stay the same.

**Rename** is available once all proposed names are valid and free. Swaps and chains that reuse a selected name require separate batches. Odyssey checks again before queuing. In **Operations**, cancel remaining items or open **View Errors** to see individual failures. Completed renames survive cancellation.

On filesystems without creation times, rename hard links to the same file in separate batches. If Odyssey cannot confirm the folder distinguishes uppercase and lowercase names, preview blocks targets that differ only by case. If a conflict appears during the operation, Odyssey reports it in **View Errors** and leaves the existing file intact.

### Open a path and pin folders

Click a folder in the path above the files to jump to it, or use **Tab** and **Enter** to follow a link. The **Parent Folders** arrow beside the path lists all ancestors, nearest first, including folders hidden by a narrow window. Use the arrow keys and **Enter** to choose one. **Alt+Left** returns to the original folder in one step.

Click the pencil beside the path or press **Ctrl+L**, enter an absolute local path or one starting with `~/`, then press **Enter**. Spaces are literal. **Escape** returns to the file list. A missing or unreadable folder leaves the current location and history intact. **Back** returns to the previous folder after a successful visit.

Open a folder and choose **Pin Folder** in the sidebar. Use the pencil beside a bookmark to rename or remove it. A missing target stays pinned so you can retry after reconnecting a drive. Odyssey saves local paths and remote bookmark addresses in `$XDG_CONFIG_HOME/odyssey/bookmarks.ini` (normally `~/.config/odyssey/bookmarks.ini`).

### Browse mounted volumes and network folders

**Locations** lists volumes mounted in your desktop session. Select a volume to browse it. If the active volume is removed, Odyssey returns to **Home**. Reconnect the drive and select it in **Places** to resume.

Run Odyssey in a desktop D-Bus session with GVfs installed. Ubuntu packages the network backends in `gvfs-backends`. On Fedora install the matching backend, such as `gvfs-smb` for Windows shares. If a protocol is unavailable, check that its backend is installed and restart the desktop session.

Open **Locations → Connect to Server** to enter a host, account, port and folder or paste an address. For a WebDAV service that provides an HTTPS endpoint, select **WebDAV (HTTPS)** and paste the full endpoint in **Host or URI**. The preview shows the corresponding encrypted `davs://` address. Leave passwords, query strings and fragments out of the address. Choose **Discover Servers** to query the desktop network browser on demand. If a server does not advertise itself, enter its address directly. **Ctrl+L**, the desktop launcher and the command line also accept these addresses. When another application uses the desktop launcher or FileManager1, review the address and choose **Connect** before Odyssey contacts the server. An address you type at the command line connects directly.

| Backend | Example | Tested on isolated servers |
| --- | --- | --- |
| SFTP | `odyssey 'sftp://sam@host/reports'` | Authentication, denied access, navigation, upload, download, conflicts and interrupted upload and download recovery |
| SMB | `smb://server/share/Quarter%20Notes` | Guest and authenticated access, rejected login, read-only and denied shares, reconnect and disconnect across panes |
| WebDAV | `davs://host/share` or `dav://host:8080/share` | HTTPS authentication, denial, interrupted listing, reconnect, delayed HTTP listings and HTTP range recovery |

Use **davs** for HTTPS. Omit passwords, queries and fragments. Enter credentials and review trust requests in the desktop prompts. **Manage Saved Passwords** opens the desktop password manager where available. **Pin Folder** saves the address, including the account and path. Use the pencil to rename, reorder or remove a pin. Removing a pin leaves credentials in the keyring.

Odyssey reads the new folder before switching. **Cancel connection** or **Escape** from the address field keeps the previous listing. After a failure, reconnect and choose **Retry**. If you used **Show in Folder**, Retry remembers which file to select. A completed visit keeps keyboard focus in the pane you are using. A failed refresh marks the old listing as stale and blocks writes until the share is readable again. To disconnect, use the eject button beside the mount in **Places**. Finish active jobs or cancel them in **Operations** first. Affected panes return to Home when the mount disappears.

The listing supplies names and available sizes, types and modification times for sorting and display. Each view keeps up to 128 recent detail results and requests at most 16 missing details at once. Identical requests for the same row share one read. A refresh creates fresh row identities. Unknown values stay unknown. Odyssey uses change notifications when available and refreshes remote folders on refocus after five seconds. Use **F5** for an immediate refresh. A footer warning indicates when the server has no change notifications. Panes waiting for the same update share a listing, and a newer change requires a fresh read. **Subfolders** searches names without reading file contents. It does not descend into links, known mount points or unreadable folders. It limits traversal to 64 levels and 4,096 pending folders. A new query cancels the previous walk.

#### Work on a share

On a writable share, use **Ctrl+Shift+N** for a folder, **Ctrl+Alt+N** for an empty file and **F2** for a single rename. Odyssey checks the selection again before renaming, then reveals the server-confirmed name. If the server stops responding, check the refreshed folder before repeating the edit. **Properties** shows reported permissions. The permission editor appears only when the backend supports UNIX mode changes and supplies sufficient identity and access information. Remote modes with special bits are read-only. Odyssey rechecks the item before applying changes, then reads back the result. **Include folder contents** requests a recursive size calculation up to 512 folders, 100,000 entries and 32 levels. Access, capacity and change notifications depend on the server.

Use **Remove from Share…** to review removal. Server Trash and permanent deletion require explicit confirmation and sufficient identity and access information from the backend. Restore through the same account’s server Trash interface. Odyssey offers only actions supported by the entire selection. A failed Trash request never switches to deletion. After an uncertain reply, inspect the reported path before retrying. **Delete Permanently** requires its own confirmation and cannot be undone.

Use **Copy To**, drag between panes, or press **Ctrl+C** and **Ctrl+V**. **Operations** shows processed items, bytes streamed across the job and progress for the current file. Retries count bytes sent again. One transfer runs at a time. Its shared buffer grows from 4 KiB to at most 128 KiB as needed. Copies preserve names and file contents, with timestamps, ownership and permissions set by the destination. Folder copies include hidden files and empty folders. Links, special files and nesting beyond 64 levels stop the copy. Publication requires a rename without overwrite. At a conflict, compare the source and destination details. Choose **Skip**, **Keep Both** under a new name, or **Cancel** the remaining work. Completed items stay in place. Odyssey does not merge existing folders or replace files on a backend without a conditional commit.

Use **Cut** and **Paste**, or choose **Move Here**. Odyssey clears its cut clipboard only if every network item moved and the clipboard is still unchanged. A move can rename directly on the same mount when the backend supplies a stable identity and version. If it must copy across filesystems, Odyssey keeps the original and reports that in **Operations**. Verify the copy before deciding whether to remove the source.

**Pause** interrupts the current item. Reconnect and choose **Resume** or **Retry** in **Operations**. For a single file download with a known size and revision, Odyssey checks the source revision and verifies the saved bytes locally using SHA-256. It writes only the remaining bytes. Folders restart the current item. Completed items stay in place.

For a regular file uploaded from this computer to SFTP or SMB, Odyssey can resume when the server lets it read, seek and append to the partial file. It checks the local source and compares the bytes actually present on the server before sending the remainder. Odyssey reads back the completed upload if the server cannot identify the append stream or reports conflicting file versions when closing the upload. These checks use the same bounded transfer buffer and add network traffic. Some servers truncate a partial file when asked to append. If Odyssey detects this, it stops before writing the remainder. Choose **Restart Upload** to begin a new copy after verification or append fails. Odyssey leaves any previous partial file on the server. Other upload types restart the current item.

On seekable WebDAV streams with a strong HTTP entity tag, Odyssey seeks directly to the saved offset. For SFTP, SMB and other streams without that guarantee, Odyssey reads the saved portion from the server again and compares its SHA-256 checksum before continuing. These checks count toward bytes streamed while the file position stays fixed. A mismatch stops recovery even when the server reports the original size and timestamp.

After restarting Odyssey, open **Operations** to review interrupted items. Recovery requires your action and retries as a copy. A private `.odyssey-transfer-…` folder beside the destination holds the unfinished download. Checkpoints in `$XDG_STATE_HOME/odyssey/network` (default `~/.local/state/odyssey/network`) store the active item's addresses and metadata, plus the staging identity, byte offset and checksum for a resumable download. For resumable uploads, the checkpoint identifies the temporary file on the server. The displayed byte count is how much Odyssey sent, which can differ from how much the server saved. For downloads, Odyssey records progress every 8 MiB and on pause or connection loss. After a sudden exit, it downloads any bytes beyond the last checkpoint again.

For folder downloads to a local drive, Odyssey keeps a list of the items it creates in private staging. It checks this list before publishing the folder. After a cancellation or failure, cleanup removes only matching entries. A replacement, an unexpected file or a detected edit can leave a hidden `.odyssey-transfer-…` folder beside the destination. Inspect it before removing anything. The list uses a temporary file beyond 256 KiB and does not provide folder resume after a crash.

If the destination appeared during the interruption, Odyssey blocks replay. Compare the two locations and choose **Skip** for a completed item or **Discard** to forget the checkpoint and remaining queue. A changed source or damaged partial download may require a fresh selection. Server timestamps alone cannot identify every change made while a transfer is running.

Cancelled downloads release their local staging directory. An interrupted upload may leave a hidden `.odyssey-…` sibling. Inspect the path reported in **Operations** before removing it. Odyssey cannot safely delete a remote partial that another client may have replaced.

Applications with URI support can open a remote file directly. For a local-only application, choose a download folder or use **Working Copy** when the address includes an account and the server reports a size and revision. The private copy stays under `$XDG_DATA_HOME/odyssey/working-copies` (normally `~/.local/share/odyssey/working-copies`). Reopen the same address through **Open With** to recover edits, upload them under a separate name or remove the local copy. A changed original blocks upload.

#### Check WebDAV and offline recovery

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

#### Run authenticated network checks

Run `scripts/network-tests.sh` from the repository root on a GTK display, or use `xvfb-run -a scripts/network-tests.sh` on a headless machine. The Linux checks workflow lists the Ubuntu packages for this job. Ordinary tests need neither rclone nor a network connection.

The checks use temporary homes, private D-Bus sessions and loopback servers. They cover sign-in cancellation, a missing backend and failed navigation. A credential-free WebDAV fixture verifies that the HTTP range request starts at the saved byte and checks the finished file. The writable SFTP test interrupts a 16 MiB download by stopping the server, reloads the checkpoint and reconnects. It checks validation traffic, the offset where writing resumes and every byte of the finished file. The upload test reopens a checkpoint and compares the completed file with the original. It checks suffix-only writes on servers that preserve the partial file and a safe stop followed by an explicit restart on servers that truncate it. The suite also tests repeated pauses, a same-size source rewrite with the original timestamp, a new destination file and corrupted saved data. Run `scripts/samba-tests.sh` separately with Samba and the GVfs SMB backend. CI runs both scripts twice.

For delayed WebDAV measurements, run the [Rust fixture](examples/network-fixture.rs) on a GTK display with the GVfs WebDAV backend. The fixture launches the release test executable for each folder size in a private D-Bus session.

```sh
cargo run --locked --example network-fixture -- measure
cargo run --locked --example network-fixture -- measure --search
```

The search command measures the recursive walker with zero, sparse and full matches. It consumes each batch immediately and reports process RSS without retaining the result model.

### Browse in tabs

Press **Ctrl+T** to open the current location in a new tab. Use **Ctrl+Enter** on a selected folder to open it in a new tab, or middle-click the folder to open it in the background without changing your selection. Both commands are also in the folder's context menu.

Each tab keeps its own history, selection, filter and scroll position. **Ctrl+H** toggles hidden files only in the active pane.

- **Find a tab or pane** with **Ctrl+Shift+A** or **Tabs → Search Open Tabs**. Type a folder name, part of its path or a tab number. Both sides of a split appear separately. Use the arrow keys and **Enter** to switch, or **Escape** to cancel.
- **Jump directly** with **Alt+1** through **Alt+8**. **Alt+9** selects the last tab. Cycle with **Ctrl+Tab** and **Ctrl+Shift+Tab**, or **Ctrl+Page Down** and **Ctrl+Page Up**.
- **Reorder tabs** by dragging a tab or pressing **Ctrl+Shift+Page Up** or **Ctrl+Shift+Page Down**. Numbered shortcuts follow the visible order.
- **Close a tab** with a middle-click on its label, or close the active tab with **Ctrl+W**. Closing the last tab closes the window.

**Ctrl+Shift+T** or **Tabs → Reopen Closed Tab** restores the tab near its original position. A split tab returns with both locations and the previously focused pane. Each restored pane gets a fresh listing, its own Back and Forward history, filter and hidden-file setting. Column View reopens at the focused folder. Each window remembers up to ten closed tabs in memory. If a folder has disappeared, use **Up** or **Places** from the error view.

### Properties and preview

Select one item and press **Alt+Enter** for **Properties**, or open its menu with a right-click, **Shift+F10** or the **Menu** key. The dialog shows its type, size in bytes when available, location, modification time and any symbolic link target. A folder’s size describes the directory entry itself.

For a regular file, choose **Calculate** under **SHA-256** to read it on a background worker. Use **Copy Digest**, or paste a published checksum into **Expected digest** and choose **Compare**. You can cancel a calculation or close Properties. Remote locations must provide a verifiable file version.

For local files and directories, **Show File Attributes** opens a read-only report with the device, inode, allocated space, hard links, numeric owner and group, POSIX access and default ACLs where available, and extended attribute names. Use **Refresh** to reread the same item. The report omits private attribute values.

**Properties** shows the owner, group and Unix permission bits for local files and folders. To run your own script, select **Execute** in the **Owner** row and choose **Apply Permissions**. For a folder, **Read** lists names and **Execute** allows entering the folder and accessing items by name. Changes affect the selected item, including any hard links to it. Its children keep their existing permissions.

Use the checkboxes or enter three octal digits, such as `750` for full owner access, group read and execute, and no access for others. Compare **Current** and **Pending** before applying. **Reset** or closing the dialog discards unapplied edits. The editor preserves existing special bits on local items and warns about changes such as granting write access to everyone.

Only the owner or an administrator can edit local permissions. Odyssey checks identity, ownership and the current mode before saving and verifies the result afterward. If the item changed or the result is uncertain, reopen **Properties** to review the latest permissions. Symbolic links show their target without offering permission edits.

Press **Alt+P** in the file list or choose **Preview** to follow the selection. Changing the selection or closing the pane cancels the previous request. Preview skips symbolic links and special files, rejects incomplete reads and checks for changes during a read. Remote files need a known size.

- **ICO files** can display a single static PNG or uncompressed 32-bit bitmap frame in Preview, Gallery and thumbnails. Odyssey reads up to 64 frame entries and accepts images up to 256 × 256 pixels. Older indexed bitmap encodings are unsupported.
- **Images** support PNG, JPEG, BMP, the first frame of a GIF and static WebP when the corresponding system decoder is installed. Original-size previews accept up to 8 MiB and 8 million pixels. A local JPEG or non-interlaced static PNG up to 32 MiB and 32 million pixels can also open as a **Scaled preview** with a longest edge of at most 1,280 pixels. Here 100% refers to the scaled image. Odyssey applies embedded orientation when available. Use **Fit**, **100%**, **−** and **+** below the image to inspect details without rereading the file.
- **Local PDFs and videos** use desktop thumbnails when available. For isolated previews, install Bubblewrap, Poppler utilities and FFmpeg. Use **Preview PDF** to navigate pages, **Show video poster** for stills, or **Play muted** for a silent preview. Raise **Volume** to opt into sound. Audio requires `/usr/bin/pacat` and a local PulseAudio or PipeWire Pulse socket. It uses a second isolated decoder and a bounded 24 kHz mono stream. An unavailable audio backend leaves the preview muted. Playback runs at up to 640 × 360 and 15 fps for up to a minute per request. Large or slow files can stop earlier. Use **Open With…** for full playback.
- **Text** supports UTF-8 up to 64 KiB. For larger local files with a recognized text type, the pane labels the first 64 KiB as a partial preview and stops at a complete character. Larger remote text files show no preview.

### Adjust the view

Open **View → Appearance…** or press **Ctrl+,** to preview Classic, Lagoon, Grove, Plum, Dusk or **Glass**. Glass adds static gradients, translucent highlights and a tinted sidebar without requiring desktop blur or animation. Strong contrast takes precedence. Adjust the accent, default folder color and file pane background independently. Presets keep your System, Light or Dark choice and your accessibility settings. You can also tint the sidebar, hide alternating stripes, enlarge file text, increase row spacing, add dividers or strengthen selection outlines and contrast. High contrast takes precedence over decorative backgrounds. **Apply** updates windows in the same process and saves the settings for future launches. **Reset** followed by **Apply** restores app defaults and keeps individual folder settings.

Right-click a local folder and choose **Customize Folder…** to change its color, pick a symbol or choose the background shown inside it. From inside a folder, use **View → Customize This Folder…**. **Use Appearance** follows the app background, while **Plain** keeps that folder plain even when the app uses a gradient. The return arrow in the color row follows the app's default folder color. **Reset** followed by **Apply** clears all three overrides.

Select up to 1,024 local folders and right-click **Customize Folders…** to edit them together. Changes to one property preserve the other properties, even when the selected folders have different symbols or colors. The selection must contain only readable folders, without symbolic links. Preferences use local path hashes under `$XDG_CONFIG_HOME/odyssey/views` and leave folder contents unchanged. If you move or rename a folder, the original path keeps its settings.

Open **View** with the keyboard or mouse. **Details** shows metadata beside each name. **Compact** gives each name the full row with a smaller icon and closer spacing. **Ctrl++** and **Ctrl+−** change icon size, and **Ctrl+0** restores the default size for the chosen layout. Switching layouts keeps the current folder, sort order and selection.

Drag the icon size slider at the bottom right or click its small and large icons to zoom the current pane. Hover over the slider to see the pixel size. Turn on **View → Show Status Bar** if the slider is hidden. Use **Ctrl+0** to return to normal size.

Right-click the toolbar or open **View → Customize Toolbar…** to show or hide navigation and search, add Up, Refresh or Quick Look, and reorder the file controls. The first enabled row appears farthest left. Smaller windows make room for the folder title by showing fewer controls. **View** and **More Actions** stay available.

In **Customize Toolbar**, focus an item and press **Alt+↑** or **Alt+↓** to move it. Focus stays with the item. Choose **Apply** to keep the layout or **Cancel** to discard the changes.

Right-click the sidebar or open **View → Customize Sidebar…** to choose Narrow, Standard or Wide and show or hide individual places, Tags and Drive Storage. These choices leave your bookmarks and files intact. **Apply** saves changes across windows and launches. **Reset** followed by **Apply** restores the defaults for the current dialog.

Choose **View → Icon Layout…** or press **Ctrl+Shift+J** to set the base icon size (48–112 px), grid spacing and number of filename lines (1–3). **Apply** updates all open icon views and saves your choices. Each pane keeps its zoom offset. **Reset** followed by **Apply** restores 72 px icons, Standard spacing and two lines. Hover over a shortened name to read it in full.

Set the mode and zoom, then choose **View → View Defaults → Use as Default View** for new windows and folder visits. **Save View for This Folder** saves a separate choice for the current local folder. **Reset Folder to Default** removes that choice and applies the current default. Other open windows keep their current view until you change folders.

Odyssey stores these choices under `$XDG_CONFIG_HOME/odyssey/views` (normally `~/.config/odyssey/views`). The saved format is `v1 <mode> <zoom>`. The [view definitions](src/files/view.rs) supply the same mode keys for menu actions and saved settings (`details`, `compact`, `icons`, `gallery`). Zoom steps range from `-1` to `4`, with `0` for normal size. Folder settings use a hash of the local path, so a renamed folder uses the default at its new path. Missing, unreadable or unsupported settings fall back to the default. Image thumbnails remain a temporary choice.

Choose **View → Details Columns…** to show or hide Size, Modified and Type. Use **Tab** to reach each checkbox and width field, **Space** to toggle a column and the arrow keys to adjust its width. Name fills the remaining space. Widths adapt to narrower windows, returning to your choices when space permits. If the active sort column is hidden, Name shows the sort field and direction.

Trash has its own column choices. **Date Deleted** shows when the item entered Trash and sorts by that timestamp. **Original Location** shows its former parent folder, so entries with the same name can be distinguished. A dash means the information is unavailable. Leaving a Trash view sorted by deletion date resets the order to Name.

Choose **View → Icons** for automatic thumbnails. Turn off **View → File Thumbnails** for themed icons. Local JPEGs and non-interlaced, static PNGs can produce thumbnails up to 32 million source pixels and 32 MiB per file. Thumbnails stay within 128 pixels per edge. Choose **Remote Thumbnails (1 MiB each)** separately for a network folder. That choice resets when you change folders or the connection becomes unavailable. Odyssey keeps remote images out of the thumbnail cache.

Reads start when a file enters the viewport. Scrolling away or switching off thumbnails cancels work that no visible tile needs. Two background workers share duplicate local requests. The in-memory cache keeps up to 96 recently used local results, including failed decodes of malformed images. Each thumbnail is at most 128 × 128 pixels, for up to 6 MiB of cached pixel data. Unreadable or unsupported files keep their themed icons.

For local documents and videos, Odyssey checks the freedesktop thumbnail cache first. On a miss, it renders only visible items after a short delay. It runs one automatic renderer at a time and shares up to 16 recent results across directories and Gallery (at most 768 KiB of additional pixels). It does not write to the desktop thumbnail cache.

Automatic rendering requires Bubblewrap with user namespaces. Install Poppler’s `pdftocairo` for PDFs and FFmpeg for video. If the opening frame is nearly black, Odyssey tries one second into the video. Office previews need Poppler and the relevant LibreOffice component, Writer for DOC and DOCX, Impress for PPTX or Calc for XLSX. A temporary profile exports the first page. Each rendering request has a five-second limit. Office files larger than 32 MiB and files that cannot be rendered safely keep their file icons.

Odyssey also saves expensive local previews and thumbnails of images at least 256 KiB in a private disk cache on supported local filesystems. The default cap is 64 MiB. Old entries are replaced automatically as slots fill. Set `ODYSSEY_THUMBNAIL_CACHE_MIB=0` to disable disk caching or set a limit up to 4096 MiB. **View → Clear Thumbnail Cache…** clears Odyssey’s saved thumbnails and leaves original files and the desktop cache alone.

With the previous opt-in default on GTK 4.18.6 under Xvfb, a launch with 100,000 PNG filenames (50,000 hard links to each of two files) produced zero inotify access events on either file through 500 ms after the first populated frame. Opening **Icons** kept the count at zero for another 800 ms. Enabling **Image Thumbnails** generated an access event within 800 ms.

### Browse images in Gallery

Select an image and choose **View → Gallery**. The large preview follows the selection. Click a thumbnail or press **Left** or **Right** to move along the filmstrip in the current sort order. Zoom changes the thumbnail size. Choose **View → Details** to return with the same selection.

Gallery uses the same image formats, size limits and image controls as Preview. The filmstrip shows local thumbnails automatically. For a network image, choose **Load Remote Preview** to read the selected file. Other entries keep their place in the strip and show a message when selected. Leaving Gallery releases the large image and keeps your separate **File Thumbnails** choice for Icons.

### Compare two folders

To keep a source folder visible while browsing a subfolder, select the subfolder and press **Ctrl+Alt+Enter** or choose **Open Folder in Other Pane**. Odyssey creates a split if needed, then focuses the destination. In an existing split, use **Alt+Left** in the destination pane to return to its previous location.

Press **F3** or choose **Tabs → Split View** to open a second pane at the current folder. Click a pane or press **F6** to switch. The highlighted heading and line above the active pane show where toolbar buttons and file shortcuts apply. Each pane keeps its own selection, filter and navigation history.

Drag files to the other pane and choose **Copy Here** or **Move Here**. When names collide, local transfers open a review. For a network conflict, open **Operations → Review…**. Press **F3** again to keep the active pane, or **F4** to browse its folder in Column View. Transfers continue in **Operations** after you close a pane.

For two different local folders, choose **More Actions → Panes → Compare Folders…** or press **Ctrl+Shift+P** and search for **Compare Folders**. The scan includes hidden files in shared subfolders. By default it compares file sizes and modification times. Select **Verify file contents when sizes match** for a byte comparison. You can cancel the scan.

Review the directions and total bytes before choosing **Copy Selected**. Select individual files, one direction, or **Both ways**. Only missing regular files in existing folders are eligible. Odyssey rechecks the source version and destination folder in the copy queue. An occupied name always stays untouched. Compare again to see what remains.

The preview shows the total number and size of eligible files. Use **Previous page** and **Next page** to review up to 100 choices at a time. Direction buttons apply to the current page. Clear the selection before changing pages or copy this batch and compare again. No files are selected by default.

The scanner uses private temporary storage for large comparisons. It stops at 2,000,000 combined entries, 100,000 shared folder pairs or 512 MiB of saved choices. It skips folders below 48 levels and lists up to 500 exclusions. Links, special files, missing folders, conflicts and unsupported destinations require manual review. This operation never deletes files or replaces existing copies.

### Synchronize folders

Press **F3** and navigate to a different folder in each pane. Choose **More Actions → Panes → Synchronize Folders…** or press **Ctrl+Shift+P** and search for **Synchronize Folders**. Try a pair of test folders first.

| Mode | What happens after review |
| --- | --- |
| **Safe** (default) | Copy new files and folders both ways, including empty folders and hidden files. Review replacements and moves to Trash. Skip individual items or choose a side for conflicts. |
| **Automatic** | Apply the reviewed changes and enable this pair. Later one-sided changes propagate in either direction. A deletion moves an unchanged counterpart to Trash. Conflicting edits wait for review. |
| **Mirror** | Update the right side from the left. Right-only items are proposed for Trash. This is a one-time action. |

**Preview** shows up to 40 changes per page. Check the paths and directions. The final confirmation counts changes across **all pages**. Select the parent folders when copying a new tree. Replaced files go to Trash where available. If an old version cannot go to Trash, sync stops and reports its backup location. A failed Trash request never becomes permanent deletion. Sync does not create an Undo entry. Cancelling preserves completed changes. Reopen the preview for that pair and expand **Recent sync activity** to inspect up to 40 completed changes, newest first. The local activity file records relative paths and destinations. A crash or failed verification can leave gaps. Review both folders and any hidden backups before resuming. A cancellation that races with a backup error still reports the error.

Odyssey compares file contents against the last successful comparison. A missing file on the first run counts as new on the other side. If both copies changed differently, or one changed while the other was deleted, the default is **Skip**. Inspect both sides before choosing which version to keep. An updated child prevents automatic removal of a deleted folder tree. Only empty directories go to Trash after their files.

The background worker continues after the last window closes. It checks only enabled pairs, slows down when idle or on battery and retries unavailable locations. Reopening Odyssey restarts enabled pairs. Open **Synchronize Folders…** from any tab to see their status or **Stop** a pair even when a drive is offline. Stop a pair before reviewing it manually. Stopping the last pair ends the worker. No login service is installed.

**Supported locations and limits**

- Use local folders, mounted drives or connected SFTP, SMB and WebDAV locations. Sign in through Odyssey first. Automatic mode needs stable folder identities. Choose Safe when the server lacks them. Server permissions, rename and Trash support vary.
- Each side supports 99,999 entries and 64 levels. Links, special files, Odyssey working files and desktop Trash are protected. Nested mounts, overlapping roots and incomplete scans stop the operation. New local directories are private. Sync does not replicate ownership, ACLs or hard-link relationships.
- The private directory under `$XDG_STATE_HOME/odyssey/sync` (normally `~/.local/state/odyssey/sync`) contains path and version records, checksums and enabled folder addresses. Avoid simultaneous edits. An interrupted update pauses automatic replay. Review replacements and deletions explicitly, even in Mirror mode. Skipping a change that would replay automatically keeps the pair paused. If verification fails after replacement, check both locations and the reported hidden `.odyssey-sync-…` or `.odyssey-backup-…` file before continuing.

### Browse a folder hierarchy

Press **F4** or choose **Tabs → Column View**. Selecting a folder shows its contents to the right. Press **Right** to enter it and **Left** to return to the previous column. Each column keeps its selection. Selecting a sibling replaces the columns to its right. The highlighted heading identifies which folder the toolbar and file commands act on.

Each tab keeps up to three columns open. **Back** and **Up** can return to earlier folders. A directory symlink requires an explicit **Right** or double-click. An unavailable folder displays an error in its column. Press **F4** again to keep browsing the focused folder and release the other columns.

### Open With

Right-click a single regular file or press **Shift+F10** or **Menu** on its row, then choose **Open With…**. Select an installed application and press **Open** for this launch only. Cancelling keeps the file closed. **Open** still uses your desktop default.

For several regular documents, choose **Open** or press **Enter**. Each uses its own default application. If the selection includes folders, links or other non-regular entries, nothing opens. Odyssey asks before opening more than five documents and limits each batch to 100. It reports any files it could not open and keeps the selection.

### Open another window

Use **Tabs → New Window** (**Ctrl+N**) to open the current location in a new window. To open one selected folder instead, right-click it and choose **Open Folder in New Window** or press **Ctrl+Shift+Enter**. Each window keeps its own history, selection, focus and scroll position. File jobs continue when you close the window that started them. Check **Operations** (**Ctrl+J**) in any window.

### Browse a folder tree

Choose **View → Folder Tree** or right-click the sidebar and choose **Folder Tree** to switch between shortcuts and a tree. The tree starts with the current local folder, its parent, Home and the filesystem root, omitting duplicates. Press **Right** to expand one level and **Left** to collapse it. Use **Up** and **Down** to select a row, then **Enter** to visit that location. **Back** returns to your previous folder.

Each expansion respects the current **Show hidden** setting and skips symbolic links. Collapse and reopen a branch to refresh it.

### Convert a JPEG to PNG

Right-click one local JPEG and choose **Convert Image → PNG**. Odyssey checks the file contents and previews the output name. **Save a copy** creates `photo.png` alongside `photo.jpg` by default. Edit the name to save another copy. Overwriting an existing file always requires separate permission.

**Replace original** asks you to confirm both paths. Odyssey writes a temporary PNG, decodes it to check its dimensions, publishes it, then checks that the original is unchanged before moving it to Trash. If that last step fails, both files remain. Use **Operations** (**Ctrl+J**) to cancel a conversion or review errors.

Conversion accepts JPEG files up to 8 MiB and 8 million pixels. PNG preserves the displayed orientation and dimensions and adds no compression loss. The result stays opaque. Camera, location and other embedded metadata are discarded.

### Sort the file list

Click **Name**, **Size** or **Modified**, or focus the header with **Tab** and press **Enter** or **Space**. New windows open in ascending name order. Select **Size** to see the largest files first or **Modified** to see the newest entries first. Activate the same header again to reverse it. An arrow shows the active direction and the button’s accessible name announces it.

The order follows you as you navigate in that window. Folders stay first in either direction. Within each group, unavailable values come last and equal sizes or timestamps use ascending filename order. Size compares file bytes and Modified compares timestamps, including fractions of a second when the filesystem supplies them.

### Group a folder

Choose **View → Group By**. Each heading keeps the current sort order beneath it. The arrow keys, **Shift** selection, **Ctrl+A** and file actions work across headings.

- **Kind** uses the file type and name. **Unknown** covers unrecognized files.
- **Extension** uses the last suffix and ignores case. `photo.JPG` and `scan.jpg` appear together. Folders stay separate, and `.env` and unsuffixed names appear under **No extension**.
- **Modified Date** groups by local calendar day. **Month modified** groups by month and year. The newest dates come first and unavailable timestamps appear under **Unknown**.
- **Related formats** puts `cover.jpg`, `cover.png` and `cover.svg` under **cover**. Unmatched files go under **Other files**. This uses filenames only and leaves the files in place.

Odyssey remembers grouping automatically for each local folder in `$XDG_CONFIG_HOME/odyssey/views/groups`. Choose **None** to clear that folder’s grouping and return to the flat list. Grouping in Trash and remote locations lasts for the current visit.

### Trash and restore

Odyssey checks which local items you selected before queuing a move to Trash. Failure to capture the selection stops submission. A file replaced while waiting is refused when the worker checks it again. The final desktop Trash call uses the path, so avoid editing these names during removal.

With the file list focused, select files or folders and press **Delete** or choose **Move to Trash**. This also works for partial downloads. Failed items stay at their source and appear under **Operations** (**Ctrl+J**). Odyssey has no permanent-delete fallback.

Open **Library → Trash**, select items, then choose **Restore** from the context menu (**Shift+F10** from the keyboard). Hover over a name to see its original path when two entries look alike. If another item occupies the destination, choose **Keep in Trash** or enter a different filename to restore alongside it. Odyssey attempts the rest of the batch before asking about conflicts.

For one item, choose **Restore To…** to pick another local folder on the same filesystem, including when its original folder has been removed. The chooser shows the original filename. If that name is occupied, you can keep the item in Trash or rename it in the chosen folder.

In **Library → Trash**, select items and choose **Delete Permanently…**, or right-click empty space and choose **Empty Trash…**. Empty Trash includes hidden entries and items omitted by filters. Review the count before confirming. Items arriving afterward stay in Trash. Check **Operations → View Errors** for items that could not be removed. Permanent deletion cannot be undone. Odyssey verifies the captured file and its Trash record before deletion. If another operation prevents returning them to Trash, View Errors shows the private recovery directory on that volume.

Odyssey uses the desktop’s Trash locations and recorded original paths. Restore publishes each file, folder or symlink with a single no-overwrite rename. A missing original parent, inaccessible volume or unsupported move leaves the item in Trash. [Desktop Trash specification](https://specifications.freedesktop.org/trash/latest/) · [GIO Trash](https://docs.gtk.org/gio/method.File.trash.html) · [GVfs restore implementation](https://github.com/GNOME/gvfs/blob/master/daemon/trashlib/trashitem.c)

Opening Trash starts its GVfs monitor on demand. Additions and removals refresh the affected rows. Ordinary folder entries use the existing compact filename storage, and the Trash view shares the file-operation worker used for copies.

When a restore reaches the worker, it checks the selected file and its Trash record. A download can keep writing through an open file descriptor and still be restored. If another file manager has already restored the item and reused its Trash name, Odyssey reports the stale selection.

### Undo and redo file operations

Copy a regular file, rename the copy, then undo the rename and undo the copy. Odyssey follows its own verified rename through both steps and still refuses an independently edited copy.

Press **Ctrl+Z** to review Undo or **Ctrl+Shift+Z** to review Redo. You can also open **Operations** (**Ctrl+J**) when the queue is idle. Check the paths before confirming. In a text field these shortcuts apply to the text. The history is shared across Odyssey windows and lasts until the app exits.

| Operation | What Undo does |
| --- | --- |
| Change local permissions | Restores the previous mode after confirming the file identity and recorded metadata. Redo reapplies the edit. |
| New Folder on a supported local filesystem | Moves the empty folder to Trash. Redo restores the same directory and refuses to replace another item. |
| Rename or Bulk Rename | Restores the previous names in reverse order. Redo reapplies them in the original order. |
| Queued local copy of a regular file | Moves the unchanged copy to Trash. Redo restores that copy without reading the source again. |
| Local Cut and Paste or Move Here on the same filesystem | Moves each item back to its original folder. Edits to the same file travel with it. |
| Move to Trash | Restores the recorded items. Redo sends them back to Trash and records their new Trash entries. |

Permission history covers folders and single-link regular files on supported ext-family, Btrfs and tmpfs filesystems. Remote changes and special mode bits are excluded. Review the octal modes and any increase in access. Later changes can invalidate a receipt. Avoid simultaneous edits because checking and changing a mode are separate operations.

For a queued local copy, Odyssey retains a handle to the published file without keeping it open for writing. Undo and Redo check the file, its parent, timestamps, size, owner, permissions and link count. They refuse a changed file, an extra hard link or an occupied restore name. If Odyssey cannot pin the output, the copy still succeeds and Operations reports the exclusion. Keep the item in Trash if you want to redo the copy. Metadata checks cannot detect every simultaneous edit. If a move to Trash races with a change, inspect both locations before retrying.

New Folder uses a private staging directory to record the new folder's identity. If the filesystem cannot provide this, Odyssey can still create a folder and warns that it cannot undo the operation. Undo checks for new contents before and after moving to Trash and attempts to restore the folder if a writer added a child during the move. The desktop Trash service cannot perform the identity check, emptiness check and move in a single atomic operation. Avoid changing the folder while Undo runs.

Odyssey checks the item, its parent folders and any Trash record. It refuses to overwrite occupied names. If a conflict or cancellation interrupts a batch, **Retry Undo** or **Retry Redo** shows only the unfinished items. Check **View Errors**, free the name if needed, then review again. Completed items can be reversed separately. A restored file stays restored even if cleaning up its Trash record fails.

Open **Operations → History…** to review Undo and Redo in the order they would run. Use the Undo or Redo button in Operations to review the next action before running it. While the queue is idle, choose a shared limit of 2 to 16 operations and select **Apply Limit**. Reducing the limit can immediately forget older actions. Only the limit is saved across sessions.

Undo and Redo together default to 16 operations and can keep at most 100 items. Odyssey shares verified folder handles within a batch. It keeps at most 128 item and original-folder handles in history, so operations spanning many folders can retain fewer items. Moves also keep their destination folder open. When you select more than 100 items for Trash, Odyssey checks them in the background before enabling confirmation. Review the warning about Undo coverage or choose Cancel. The worker checks identities again before moving each item. The temporary selection list holds metadata in memory up to 256 KiB and then spills to a temporary file. **Operations** reports exclusions, including cross-filesystem moves that copied and removed the source. Copies of folders and links, network transfers and permanent deletion are outside this history. See [Background file operations](#background-file-operations) for copy retries.

In two 30-pair runs on AC, the 100-file rename worker retained all 100 changes with 101 open handles. The earlier worker at `5e021e6` retained 64 with 128 handles. Median rename time went from 1.68 to 1.59 ms in the first run and 2.41 to 2.33 ms in the second. The optimized Rust probe alternated the workers on Fedora 44, Core Ultra 5 125H and Btrfs. It timed renaming and recording the changes in one folder. It excluded preview, queueing and GTK, and checked every filename and byte afterward.

A new recorded edit clears ordinary Redo history. A pending **Retry Redo** can survive a rename that frees an occupied name. **Forget Undo** and **Forget Redo** remove the reviewed entry without changing files. If another window changes the history, reopen the review before confirming.

### Background file operations

For a finished local copy job, **Operations** shows its destination and failed count. After fixing the destination, choose **Retry Failed** to start a new job for those paths. If you cancel during a copy, **Retry Interrupted Item** restarts that item from the beginning. If earlier items also failed, **Retry Failed and Interrupted** includes them in the same attempt. The skipped count tells you how many unstarted items to select again. Each attempt keeps its own errors. Select the item again if its identity, size or timestamps changed or the original source was unavailable. For a folder, Retry checks the selected folder itself and copies its current children. Select the destination again if Odyssey could not open it on the first attempt or its identity changed.

Select files or folders, press **Ctrl+C** to copy or **Ctrl+X** to cut, then open the destination and press **Ctrl+V** to paste. The same commands are in the context menu. You can also drag a selection onto a folder or drop it in the current folder, then choose **Copy Here** or **Move Here**. Odyssey accepts local and supported network file URIs and the GNOME copied-files clipboard format. See [Work on a share](#work-on-a-share) for move and conflict handling.

To work in the same folder, select local files, folders or symbolic links and right-click or press **Shift+F10**. Choose **Duplicate** for an independent copy or **Create Symbolic Link** for a relative link to each selected name. Review the generated names before confirming. For example, if `Copy of notes.txt` is taken, the preview offers `Copy 2 of notes.txt`. A name taken after the preview is skipped and reported in **Operations**. Duplicating a symbolic link copies the link itself, including a broken link.

For a single symbolic link, **Show Target** opens its containing folder and selects the resolved target without launching it. Relative targets are resolved from the link’s folder. A missing target or loop leaves the current folder open and displays the error in the status bar.

For a destination picker, right-click a regular file or a group of files and choose **Copy Files To…**. Press **Ctrl+J** or open **Operations** to see the destination, progress and any per-file errors. You can navigate away and return while the job continues.

#### Local copy and move behavior

Cross-drive moves refuse to enter nested mounts, including bind mounts on the same filesystem. Within one moved folder tree, Odyssey preserves ordinary read, write and execute permissions and links between regular files. If it cannot preserve these during staging, it stops before publishing the tree. This guarantee excludes separately selected top-level items, ownership, ACLs and extended attributes.

When an interactive transfer encounters a name collision, compare the source and destination. Choose **Skip**, **Keep Both**, **Use New Name** or **Cancel Batch**. If a network source has no version information, skip or cancel and select it again. Repeat Skip or Keep Both for matching pairs of item types in that batch. Skipped items stay out of local **Retry Failed**. If copying under a different name fails, select the item again. For a cross-drive move under a new name, copy first and verify the destination. Existing folders are never merged by this dialog.

The local copy worker opens the destination folder once per batch. Each regular file uses that same directory handle for the conflict check, staging and publication. Copies of local regular files keep the source modification time to the precision supported by the destination filesystem. Before publication, the worker verifies the byte count for nonzero source sizes and checks the open source again for changes to its size or modification time. If this check or setting the modification time fails, Operations reports the error and the file stays unpublished. These checks depend on filesystem timestamp precision and do not lock out other writers.

Jobs run in submission order. Cancelling a queued job skips it entirely. Cancelling a running job keeps copies already published, discards the unfinished copy and skips the remaining files. If a name becomes occupied after review, publication fails without overwriting it. Folder copies include hidden items and preserve symlinks without following them. A special file, a folder nested more than 256 levels deep or a destination inside the source prevents publication of that tree. A finished job stays in Operations until you dismiss it.

Odyssey publishes each complete file or tree atomically. A move on the same filesystem uses a single rename. Across filesystems, Odyssey checks for source changes and publishes the staged copy before removing the original entries. Cancellation before publication leaves the source intact. On filesystems that require a named temporary file, the destination must allow Odyssey to protect the staging area from other writers. If it cannot, the operation reports the error for that file.

For a local folder copy, Odyssey records the identities of the items it creates before publishing the tree. It checks these records against the staged folder and rejects missing, replaced or unexpected entries. A cross-volume move checks the published tree again before removing any source items. Keep both locations available until Operations finishes.

The worker walks the destination with a stack of open directories. The new staging log spills to a temporary file above 256 KiB. It contains filenames and file metadata for the active operation. The separate source list for cross-volume moves still grows with the number of entries. This log is temporary and cannot resume a transfer after a restart.

When cleanup cannot verify an item, it can leave a hidden staging folder behind. Inspect both locations before retrying or removing anything manually. A crash before publication can leave private temporary files. A crash after publication can leave both copies. Identity checks and filesystem changes happen in separate system calls. They cannot detect every edit that preserves file size. Leave active staging folders alone.

The Rust queue starts a single worker on demand and releases it when the queue drains. Selected files share one buffer of raw filenames until the worker needs their paths. The progress panel is created on first use and subscribes to changes only while visible. The design draws on Arke’s operation queue, KDE’s separation of jobs from progress views, and Nautilus’s coalesced progress signals. [Arke](https://github.com/Koimsurai/Arke#features) · [KDE KJob](https://api.kde.org/kjob.html) · [Nautilus progress implementation](https://github.com/GNOME/nautilus/blob/main/src/nautilus-progress-info.c)

### Review an interrupted local job

Open **Operations** with **Ctrl+J** and enable **Keep interruption records** to save the active item and a limited preview of upcoming paths for a queued local copy, move, bulk rename or move to Trash. The setting is off by default. It takes effect when the next supported job starts. It adds writes for each item and saves local paths. The network transfer checkpoints described above work independently.

The review saves up to 32 upcoming items within an 8 KiB limit, including proposed names for bulk renames. Long paths or identity records can reduce this number. The panel shows how much of the remaining selection was recorded. These paths are reminders for manual review and cannot authorize a replay. Ordinary records cover unexpected process exits and may be lost in a power failure.

For a **Cross-drive move** interrupted around publication, inspect the original, destination and staging folder. **Check locations** compares the two parent folders and the two root entries with the saved identifiers. It cannot verify file contents. If the locations match and cleanup has not started, **Keep Both** rechecks the locations and clears only the record. **Decide Later** leaves it available. If cleanup started, inspect individual files on both drives because some originals may already have been removed. Recovery never deletes an original to finish the move.

After an unexpected exit, the warning icon on **File Operations** indicates that there are records to check. The startup check stops at the first readable, valid record. Open **Operations** to load the review list. New records show a selectable batch ID and the item’s position, so you can match separate cross-drive move records to the same job after a restart. Older records have no batch ID. An ID alone cannot authorize a retry. Expand a row to see the source, requested destination, total item count and the number of earlier successes and the combined count of failures and skips. The row also shows the recorded result for the current item and how many items followed it in the queue. **Completed** means the worker reported success. A failure or interruption can leave partial changes. If Odyssey exited before recording the result, it shows **Current item result unknown** even if the file was already published. Inspect both locations and Trash where applicable. Only retry items you have verified still need work. **Dismiss record** removes the record and leaves your files alone. Disabling the preference leaves existing records available.

Only copies with an unknown result and a verified regular file can offer a restart. Completed and failed items stay review-only, even if a destination later disappears. To start over, expand an eligible record and choose **Restart copy from beginning**. This queues a complete new copy. It checks the source version and destination folder again and refuses to overwrite an existing name. Inspect the result in Operations before dismissing the old record. Restart never removes the original, reuses a partial copy or continues the rest of the selection.

This action requires a recorded copy with both filesystems recognized as ext-family, Btrfs or tmpfs and creation timestamps available for the opened file and destination folder. The record includes device and inode numbers, timestamps and file size. These metadata checks cannot prove content integrity. Older records, moves, folders, links, renames, Trash and copies interrupted before verification remain review-only.

The worker uses a private file under `$XDG_STATE_HOME/odyssey/local` (default `~/.local/state/odyssey/local`). Its two alternating slots hold up to 16 KiB each. They may retain bytes from previous paths and metadata in the same job. They contain no file contents. Another instance skips locked files. Normal completion or cancellation removes the record. Operations shows up to 32 unlocked records at a time. Dismissing an entry refreshes the list. If a record cannot be kept, ordinary jobs can continue and Operations reports the problem. A cross-drive move with recording enabled stops before publication if it cannot save the checkpoint. Copying a folder that holds the state directory can include previously saved records.

Older versions can skip records with a completed or failed result. Reopen those records with the current version. This covers a process exit. A power failure can lose the last writes. The record does not contain the remaining queue, a resumable byte offset or persistent Undo history. Odyssey never automatically repeats a local action from a record.

### Find identical files

In a local folder, right-click the background and choose **Find Identical Files…**. Select **Include subfolders** to scan descendants, then choose **Scan**. The scan includes hidden regular files, skips symbolic links and counts hard links to the same file once. Groups show each path and file size. Choose **Reveal in Folder** to select a result. **Cancel Scan** stops the worker.

### Search subfolders

Turn on **Subfolders** or press **Ctrl+Shift+F**. Matches appear in the active pane with their parent paths. Press **Down** to focus the results. Press **Enter** to reveal the selected result, double-click it or choose **Show in Folder**. **Cancel** stops the walk and keeps the matches found so far. **Ctrl+F** applies the same query and options to the current folder. **Escape** returns to the unfiltered folder.

Local search respects **Show hidden**, including each folder’s `.hidden` list. It skips inaccessible items and never descends into directory symlinks. A files-only search still traverses folders. If a share goes offline, Odyssey exits recursive search and drops its results. Press **F5** to retry the folder listing.

In both scopes, the default search uses Unicode case folding. For example, `ss` matches `Straße`. Odyssey prepares the matcher once per query and reuses it across filenames. By default, search reads names and item types without inspecting file contents.

For a local **Subfolders** search, type a literal phrase into **Containing text**. Leave the name blank to search all eligible files, or combine it with the filename filters. **Match case** applies to both fields. A query can contain up to 4 KiB of text. The worker scans regular UTF-8 files up to 8 MiB using 32 KiB reads. The default search saves no index. It skips binary files, links, nested mounts and folders whose hidden-name list cannot be read safely. A mounted filesystem opened as a native path counts as local. **Ctrl+F** returns to the current folder and drops the content filter.

In local **Subfolders** searches, use **Exact tag** and **Minimum rating** alone or together with the name and content filters. Odyssey reads the library once on a worker, then checks matching file identities. Location-only legacy entries are still visible in Starred. The worker uses a 16 MiB budget for matching records. When that fills, it looks up additional candidates individually so the filter can still return matches.

With `content-index` enabled, use **Text index → Build or refresh index** to prioritize likely matches in the current local tree. Only an explicit request builds the index. **Pause** and **Resume** work between files. Cancelling preserves the previous snapshot if exclusions are unchanged. The scan still verifies every eligible file. A query with fewer than three folded characters or an unavailable index falls back to ordinary scanning. Hidden items, folders below dot-prefixed directories, and Odyssey’s own configuration, cache, data and state directories are excluded from indexing. The private cache under `$XDG_CACHE_HOME/odyssey/content-v1` stores potentially sensitive text fragments and is limited to 512 MiB across roots. Use **Delete index** in the same folder to remove its snapshot. Rebuild after changes for better hints.

If Odyssey cannot read the exclusions from an existing index, rebuilding is disabled. You can still search live files. Before using **Delete index**, save any exclusion list you can recover. Re-enter exclusions before building a new index.

In **Text index**, list excluded files or folders as relative paths, one per line. These exclusions affect the saved hints. Explicit live searches still check eligible files. Changing exclusions removes the old snapshot before rebuilding, including when the replacement is cancelled. Indexing yields more often during other CPU-intensive Odyssey work, under system CPU or I/O pressure, and in low-power mode. Use **Other text indexes** to remove a snapshot for a folder that is unavailable. Older snapshots can be identified by cache filename.

### Archive management

Open a supported local archive or choose **Browse Archive** from its context menu. The archive opens in the current pane. **Back** goes up one level and then returns to the original folder and selection. Switch between list and grid, toggle hidden entries with **Ctrl+H**, or search by path, type or displayed size. A search includes descendants of the current archive folder.

To retrieve one PDF from a large ZIP, search for its name, select it and choose **Extract Selected**. Choose a **new** output folder. Odyssey preserves the relative path, validates the ZIP structure and reads the selected payload without inflating unrelated files. **Test** reads every supported file and checks the available integrity information. A successful listing or selected extraction does not verify the other payloads. Sequential formats and solid blocks can require decoding unrelated data.

- Open a member or press **Space** for a read-only text or hex preview. Odyssey retains up to 128 KiB for preview and reads through the end to check the file. It never launches the member. PDF pages are not rendered.
- Select files or whole subfolders. **Ctrl+C** and dragging out offer temporary local copies to compatible applications. Extraction starts when the receiver asks for file URIs. The clipboard offer expires after ten minutes. Use **Extract Selected** for a permanent copy.
- Select one or more archives in the folder and choose **Extract Here** or **Extract to Folder…**. Each archive gets its own new folder and job. For example, `photos.tar.gz` becomes `photos`. **Operations** shows progress, cancellation and retry where the inputs can be checked again. Changed inputs need a fresh selection.
- Choose **Compress Selection…** to create an archive. The suffix selects the format and a missing extension defaults to ZIP. The chooser offers default, fast and balanced compression. Plain TAR always stores uncompressed data. ZIP and 7z creation require UTF-8 filenames. TAR can preserve raw Linux filenames.

| Format | Browse, preview, test and extract | Create | Replace after verification |
| --- | --- | --- | --- |
| ZIP | Stored and Deflate, including supported AES entries | Yes | Unencrypted originals only |
| TAR, TAR.GZ / TGZ, TAR.XZ / TXZ | Yes | Yes | Yes |
| TAR.ZST | One Zstandard frame, up to a 16 MiB window | No | Save As |
| 7z | Supported methods and passwords, including split sets starting at `.7z.001` | Single volume, up to 10,000 entries | Save As |
| RAR 3/4 and 5 | Supported regular entries in complete, unencrypted single volumes | No | Save As |

Use **Unlock** in the archive pane for ZIP or 7z passwords. Enter the password there, then select the files to extract. Passwords are session-only. Unsupported methods, missing volumes, links, device files, unsafe paths, ambiguous names and oversized dictionaries can prevent an operation. Archive processing uses Rust libraries and requires no external archive program.

**Editing and recovery.** Use **Edit** to add or replace a local file, rename entries, remove selections or undo pending edits. The listing still represents the original until you save. **Review and Save** rebuilds the archive in a private sibling directory, verifies paths, lengths and content checksums, and then exchanges the files atomically. This requires filesystem support and enough space for the new version. The recovery record allows Odyssey to finish cleanup when you reopen an interrupted save. Conflicting versions are retained for inspection. Completed replacements cannot be undone. Read-only mode, multiple hard links and password entry route the review to **Save As**. **Save As** creates a new ZIP, TAR, TAR.GZ or TAR.XZ without replacing the original. Rebuilt files are unencrypted and can lose timestamps, permissions, comments and extra metadata.

**Resource limits.** The first rows are provisional until the listing completes. Pause and resume long scans. TAR scans ask before continuing beyond 256 MiB of input or decoded data. Browsing allows 200,000 rows including implicit folders, paths up to 4 KiB and 128 components, 48 MiB of indexed names and 32 MiB of ZIP metadata reads. Ordinary names spill to private temporary storage in sorted runs after 8 MiB. The browser keeps protected names in memory and stops if they cannot fit. Extraction has separate limits of 250,000 entries, 64 MiB of path data and 1 TiB of processed payload. Individual codecs can impose lower limits. New files and folders are staged on the destination filesystem and published without overwriting an existing name.

#### Archive measurements

Ten warm-cache runs per size on Fedora 44, Core Ultra 5 125H, Btrfs on NVMe, balanced power, Rust 1.97.1 and GTK 4.22.5. The release test build used the local workspace based on `55ba9d6`. Each run opened a shuffled ZIP of stored eight-byte files in an existing window on a private KWin Wayland desktop using Cairo. Values are **median / slowest** or **median / highest**. Fixture creation and application startup are excluded.

| ZIP entries | First painted row | Complete listing | One-match search to paint | Peak extra browsing RAM | Extract one file |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 30.2 / 34.2 ms | 66.0 / 91.6 ms | 17.2 / 20.7 ms | 8.89 / 9.07 MiB | 16.1 / 20.0 ms |
| 100,000 | 33.0 / 36.6 ms | 186.8 / 289.2 ms | 21.6 / 33.5 ms | 13.73 / 14.13 MiB | 125.8 / 232.3 ms |

The 100,000-entry listing used 239 ms median process CPU. Idle CPU measured zero ticks over three seconds in all runs. Browsing RAM is peak RSS through search minus the same process’s resting folder RSS. Median total RSS after listing was 70.22 MiB. Extraction uses a separate ZIP validation index. Total process peak through extraction reached 92.93 MiB. Extraction excludes the chooser. A separate sparse 5 GiB ZIP64 regression test checks that selecting one PDF only publishes that PDF.

The 30 ms search-to-paint goal is still open. With 100,000 entries, no matches took 16.6 / 29.6 ms. Matching every entry took 29.9 / 49.5 ms. Five all-match runs and one single-match run exceeded 30 ms. In a separate index-only test, 100,000 longer ZIP names triggered disk spill and took 157 ms with 13.45 MiB of additional peak RSS.

**Batch extraction comparison.** Ten alternating runs extracted the same 1,000 empty files from a stored ZIP into fresh local destinations. The Odyssey release test process took 32.7 / 46.6 ms, including output checks and cleanup. Ark 26.12.0 in batch mode took 162.4 / 539.0 ms from launch to exit, with output checks and cleanup outside that interval. Odyssey’s extraction engine alone took 6.9 / 10.1 ms. These timings include different process startup costs and cannot establish a ranking of interactive file managers or compression performance.

#### Ordinary folder launch check

Ten alternating pairs per size compared the local pre-archive snapshot at `55ba9d6` with the archive changes applied in isolation on the same hardware. The harness used a ready private desktop and included navigation. These are warm development results, separate from the main file manager comparison. They do not measure other simultaneous workspace changes.

| Ordinary files | Median launch, reference → archive build | Slowest archive build launch | Median launch CPU, reference → archive build | Median RSS, reference → archive build |
| ---: | ---: | ---: | ---: | ---: |
| 1,000 | 168.70 → 162.75 ms | 337.60 ms | 135 → 120 ms | 57.34 → 57.81 MiB |
| 100,000 | 139.65 → 145.35 ms | 204.60 ms | 155 → 150 ms | 58.95 → 59.58 MiB |

The first build exceeded the existing RAM tolerance. Grouping archive functions in the release executable reduced the paired 100,000-file RSS difference from 1.38 to 0.63 MiB. Both sizes then passed the existing launch, navigation, CPU and RSS checks, including the 700 ms ceiling for every launch. The extra codecs and UI increased the stripped executable from 4.13 to 6.85 MiB. On x86-64 GNU/Linux, the Rust [build script](build.rs) groups archive code and other optional tools onto separate pages in release builds. The system can load these pages on demand. Set `ODYSSEY_DEFAULT_LAYOUT=1` at build time for linkers without GNU linker script support.

#### Reproducing archive measurements

Build the release test binary and use the executable path printed by Cargo. Run the GTK probe on a private Linux desktop with a session bus. The fixture generator requires a new output directory and records file sizes and CRC32 values for 18 flat and mixed ZIP, TAR and gzip fixtures. Its optional second binary must implement the same index probe.

```sh
cargo test --locked --release -p odyssey --bin odyssey --no-run
# Set TEST_BINARY to the executable printed above.
ODYSSEY_ARCHIVE_BENCH=1 "$TEST_BINARY" archive::browse::benchmark::zip_pane --exact --ignored --nocapture
ODYSSEY_ARCHIVE_BENCH=1 "$TEST_BINARY" archive::browse::tests::zip_index_benchmark --exact --ignored --nocapture
cargo run --locked --release --example compare-archive -- target/archive-fixtures --run "$TEST_BINARY"
ODYSSEY_ARCHIVE_BENCH=1 ODYSSEY_FLAT_ZIP=target/archive-fixtures/flat-1000.zip "$TEST_BINARY" archive::browse::benchmark::extract_flat_zip --exact --ignored --nocapture
```


### Which file actions are available

A supported share can stay readable after it becomes read-only. You can still copy files from it. Cut, rename and paste into the share are disabled. A stale listing must be refreshed before acting on it. Archive contents are read-only. Extract selected entries to work on local copies.

Odyssey rechecks the destination after a confirmation dialog. If a share denies a direct rename, a supported copy can still finish while leaving the original in place. Check Operations for the outcome. Local file permissions are enforced when the worker opens or publishes the item.

The [shared Rust policy](crates/odyssey-core/src/backend.rs) uses the current folder state without fetching more metadata for each row. [Directory](src/directory/listing.rs) owns cancellation and publishes local and remote listings. [Visible rows](src/files.rs) request metadata, [previews](src/inspect/preview.rs) own cancellable reads, and the [archive browser](src/archive/browse.rs) validates the enclosing file. [Local](src/transfer.rs) and [remote](src/network/copy.rs) workers check actual permissions and identity before committing a transfer.

### How listing works

[Directory listing](src/directory/listing.rs) runs in three stages. The GTK thread captures a request with the current sort order, snapshot and pending changes. A worker builds the next snapshot without touching widgets. GTK publishes it only if the request still belongs to the open folder. If a sort cancels a scan, Odyssey combines the captured edits with any newer changes before trying again.

Odyssey starts monitoring and scanning the initial folder during application startup. A background worker reads and sorts the entries. GTK receives the sorted list. Each row requests its size, modification time, and icon when GTK maps it for display. If GTK unmaps or reuses a row, Odyssey cancels its pending request. Navigating away cancels the previous scan.

On Linux the scanner reads directory entries into a reusable buffer. Ordinary UTF-8 names up to 14 bytes fit inside the entry itself. Longer names share chunks of up to 256 entries and 65,535 bytes. Both representations use the same bytes for display and opening the file. Entries with a different display name retain their original filename bytes. [Native traversal](crates/odyssey-core/src/native.rs) and [row indexing](crates/odyssey-core/src/rows.rs) live in `odyssey-core`, which builds without GTK or GIO. The application maps native types and errors to GIO and manages file monitoring, cancellation and selection.

When filtering a large folder, Odyssey stores a few long stretches of matching filenames as ranges. A million entries with four such stretches need **96 bytes** for the row index on x86-64, down from at least **3.81 MiB** for 999,996 individual indices. These numbers cover the index alone. They exclude filenames, GTK widgets and display buffers. For more than 32 stretches, Odyssey keeps direct lookups in a flat table. Run `cargo test -p odyssey-core rows::tests` to check filtering, selection and the storage limits.

For an ungrouped list or one ordered group, one or two contiguous runs need no index arrays. Fragmented filters store sorted indices and use binary search for reverse lookup. Reordered groups use a second array for direct reverse lookup. At 100,000 rows, the two arrays use 800,000 bytes combined, down from 1,600,000 on a 64-bit machine. These figures exclude the snapshot, group definitions, headings and allocator overhead. Wide indices remain available for larger snapshots. [Directory scanner](src/scan.rs) · [GTK list model](src/directory.rs) · [Arke’s directory service](https://github.com/Koimsurai/Arke/blob/5b5261e9eb49b39b8fbd8acf46c46f1031a909b2/crates/core/src/service.rs)

Selection uses a compressed set of row positions. When a filter changes, Odyssey uses each entry’s position in the same directory snapshot to retain the matching selection. For a local selection, the size worker opens the containing folder once and reads metadata using packed filenames, avoiding a full path allocation per file. During live updates, Odyssey remaps selected rows by their original filename bytes and follows renames reported by the directory monitor.

For a network filesystem mounted as a local path, Odyssey starts folder monitoring off the GTK thread. If setup takes longer than 100 ms, listing can proceed and Odyssey checks again when the monitor becomes available. Reopening the same stalled path waits for its existing scan without taking another worker. Four different blocked paths can still occupy all four scan workers until a filesystem call returns. Use **F5** to check for changes if the mount does not deliver notifications.

When a folder starts with names in order and the rest are in reverse order, Odyssey checks that the two parts fit together. If they do, it reverses the second part in place without allocating another list.

The sidebar reserves folder positions in Rust while checks run independently. A missing shortcut needs no temporary GTK widget. The selection total and folder calculator appear on first selection. Offscreen list rows keep accessible filenames, and only rows promoted to show icons need handlers to cancel metadata reads.

Folder scans use up to four Rust workers. They start on demand and retire after 15 seconds without work. If a scan cannot start or a worker fails, press **F5** to reopen the folder and restart monitoring. A remote folder keeps its previous rows with a warning that the listing may be stale.

After a local folder opens, Odyssey batches creates, deletes, and renames. It looks up the affected names, sorts the replacements, and merges them with the existing list in memory. A large batch, an ambiguous event, or a change to the folder’s hidden-file rules triggers a fresh scan.

Size and Modified collect the active sort field on a background worker. On Linux the worker opens the directory once and requests size or modification time with `statx`. Virtual folders such as Trash request that field during GIO enumeration. The worker keeps numeric keys alongside the sorted entries so a direction change can reuse them. Local name order needs no numeric key storage. Remote rows retain available sizes and timestamps in shared chunks for later sorts. Common modification times use eight bytes per entry with full nanosecond precision. If a timestamp exceeds the packed range, the worker widens the column and preserves the original values. Dolphin also requests data for its active sort field, and GTK documents incremental sorting for large lists. Odyssey uses its existing worker so filesystem queries stay off the GTK thread. [Dolphin file-item model](https://github.com/KDE/dolphin/blob/master/src/kitemviews/kfileitemmodel.cpp) · [GTK sorting model](https://docs.gtk.org/gtk4/class.SortListModel.html) · [GIO attribute queries](https://docs.gtk.org/gio/method.File.query_info.html)

## Benchmark details

### Workflow release checks

We compared `b579afc` with `3010142` (release SHA-256 prefix `34e3e3663bca`) on AC with Fedora 44, Core Ultra 5 125H, GTK 4.22.5 and a private desktop. For each folder size, 20 pairs of fresh processes alternated launch order with warm caches. CPU covers startup through the full count. This short check sampled RSS **200 ms after the first frame check**. The five-manager comparison above samples at four seconds.

- **1,000 files** reached the count in a median 95.40 ms, previously 97.94 ms. Median CPU was 90 ms, previously 85 ms. RSS was 56.34 MiB, previously 55.91 MiB.
- **100,000 files** reached the count in a median 95.39 ms, previously 94.62 ms. Median CPU stayed at 110 ms. RSS was 58.01 MiB, previously 57.59 MiB.
- **1,000,000 files** passed all five launches of the million-file check. Median full count was 322.1 ms, the slowest was 335.6 ms, and median first populated frame was 273.1 ms. Median launch CPU was 380 ms, median settled RSS was 72.02 MiB and peak RSS reached 86.10 MiB. Each three-second idle sample recorded zero CPU ticks.

The same binary completed **10,000 consecutive launches with zero failures** on a private desktop with 1,000 visible files and one hidden file. Each new process had to report the expected count, paint the folder and exit cleanly. The observed count took 93.72 ms by median, 107.08 ms at p95 and 193.25 ms at worst. First populated frame took 70.41 ms by median and 79.24 ms at p95. Reproduce this run with `target/release/examples/smoke-linux --stress 10000 --files 1000 target/release/odyssey`.

Both smaller folders missed the 50 MiB RSS goal. The 10 ms CPU counter resolution and run-to-run timing variation limit conclusions about small differences. These AC results apply to that build only.

### Battery screening

After [PR #275](https://github.com/Kochi-Labs/odyssey/pull/275), the GTK startup changes reduced resident RAM in both workloads. **Total CPU and RAM still exceed 150 ms and 50 MiB.** The results below compare `116045d` with `9a2ef37` on battery. Each number is the median of ten fresh launches per build and folder size across two runs.

- **1,000 files** reached the sorted count in 207.25 ms, up from 195.40 ms. CPU through the count rose from 170 to 185 ms and cumulative CPU four seconds later rose from 180 to 190 ms. RSS fell from 62.49 to 62.07 MiB.
- **100,000 files** reached the count in 185.80 ms, down from 204.15 ms. CPU through the count fell from 235 to 220 ms and cumulative CPU fell from 235 to 230 ms. RSS fell from 63.95 to 63.26 MiB.

The small-folder slowdown crossed the regression threshold in the first run. It did not repeat in the second run or in a separate 120-launch speed check. The results do not establish that launch speed is preserved. See [individual runs, GTK memory measurements and raw data](docs/benchmarks/2026-12-23-gtk.md).

#### Previous comparison after PR #274

On battery, Odyssey used **245 ms of total CPU and 64.62 MiB of RAM** at 100,000 files. Both exceed the goals of under 150 ms and under 50 MiB. The results below are medians from six alternating pairs of fresh launches per folder size, comparing the [merge of #274](https://github.com/Kochi-Labs/odyssey/pull/274) with `71a9bb8` on the same discharging laptop.

- **1,000 files** reached the full sorted count in 203.10 ms, up from 194.60 ms. CPU through the count fell from 180 to 175 ms. Cumulative CPU four seconds later rose from 180 to 185 ms. Resident RAM fell from 63.66 to 62.72 MiB.
- **100,000 files** reached the count in 191.05 ms, down from 203.05 ms. CPU through the count fell from 260 to 235 ms. Cumulative CPU fell from 265 to 245 ms. Resident RAM was essentially unchanged at 64.62 MiB, previously 64.63 MiB.

A separate 80-launch speed check found nearly identical small-folder times and a slower large-folder median for the new build. The results do not establish a consistent speed improvement. See the [test conditions, repeats and raw data](docs/benchmarks/2026-12-23-screening.md#launch-after-pr-274).

#### Earlier screens

The first 23 December screening compared the default Rust release at `eaf0313` with a staged build at `71a0860`. Each folder size had two alternating pairs. The laptop was discharging under the balanced profile. Times below are medians from a fresh process to the full sorted count. These short runs cannot qualify a release.

- **1,000 files** took 221.30 ms, up from 207.55 ms. CPU through the count rose from 170 to 210 ms. Four-second CPU rose from 180 to 215 ms, crossing the relative CPU regression limit. Settled RSS fell from 60.84 to 60.60 MiB.
- **100,000 files** took 182.60 ms, down from 200.25 ms. Both CPU measurements fell from 245 to 230 ms. Settled and peak RSS went from 62.32 to 62.40 MiB.

Both workloads missed the 150 ms CPU and 50 MiB RSS targets. All eight launches had zero idle CPU ticks. A separate smaller-shadow experiment also missed both targets and was removed. These tests preceded the network safeguards and new desktop workflows. See the [screening notes and raw samples](docs/benchmarks/2026-12-23-screening.md).

A later [installed-build screen on AC](docs/benchmarks/2026-12-23-screening.md#installed-executable-on-ac) at `962cc6b` also missed the memory target at both sizes. The 100,000-file median count rose from 113.05 to 136.65 ms and CPU through count rose from 150 to 185 ms over four alternating pairs.

After upgrading to `7143e29`, a [four-pair AC repeat](docs/benchmarks/2026-12-23-upgrade-ac.jsonl) measured 121.95 ms to count 1,000 files and 118.05 ms to count 100,000 files. Launch CPU measured 100 and 155 ms, cumulative CPU at four seconds measured 110 and 160 ms, and RSS measured 61.42 and 63.13 MiB respectively. The larger slowdown did not repeat. The baseline counted the same folders in 119.20 and 115.55 ms. These short runs do not establish a speed improvement.

### Launch on AC and battery

In the [million-file AC navigation test](docs/benchmarks/2026-12-23-million.md#extended-validation), the highest RSS across 20 extra returns fell from **94.11 MiB to 78.86 MiB**. The candidate stayed below 90 MiB at every settled, navigation, scroll and return check. Median full-count time was 555.0 ms against 560.8 ms on the control. Both used 720 ms median CPU through the count. These five-launch runs measure a separate workload from the 1,000-file and 100,000-file tests.

The [23 December AC control](docs/benchmarks/2026-12-23-p0-control-ac.jsonl) alternated two pairs per size between the default release at `6c564b2` and a disposable user installation with identical executable bytes. On the same Fedora 44 laptop with a balanced profile and tmpfs fixtures, the installed copy reached the full count in 134.2 ms for 1,000 files and 181.4 ms for 100,000 files (medians). CPU through four seconds after the count was 130 ms and 220 ms respectively. Resident memory was 61.92 MiB and 62.80 MiB. Both sizes missed the memory target and the larger one missed the CPU target. This short control measures variation on AC. Battery qualification remains open.

We compared `7961e5f` with `ccdc0b2` (release binary SHA-256 prefix `0a15ec61bd98`) on a Core Ultra 5 125H with Fedora 44, Btrfs on NVMe, GTK 4.22.5, Cairo, Adwaita and AT-SPI. Each pair started two fresh processes in alternating order on a running desktop. Load time ends at the full sorted count. RSS and settled CPU were sampled four seconds later. CPU counters advance in 10 ms steps. [Paired measurements](https://github.com/Kochi-Labs/odyssey/pull/203)

On AC at the 80% charge limit, ten alternating pairs per size used `balance_performance`. All 40 launches recorded zero idle CPU ticks. Every candidate launch finished in under 200 ms and median launch CPU stayed below 150 ms. Both sizes exceeded the 50 MiB RSS target.

- **1,000 files** took 111.55 ms by median, down from 117.30 ms. The slowest candidate took 119.1 ms. The median first populated frame went from 79.0 to 75.6 ms. Median CPU was 90 ms at both samples for both builds. Median RSS went from 55.48 to 55.50 MiB and **Back** navigation from 306.70 to 305.45 ms.
- **100,000 files** took 117.85 ms by median, down from 129.45 ms. The slowest candidate took 136.4 ms. The median first populated frame went from 90.40 to 82.95 ms, launch CPU from 115 to 110 ms and four-second CPU from 120 to 115 ms. Median RSS was essentially unchanged at 57.170 and 57.175 MiB. **Back** navigation went from 313.65 to 313.50 ms.

On **battery**, we compared `8549637` with `cf0b9d7` (release SHA-256 prefix `b4fe8e358381`) on the same setup. All 40 fresh launches used warm filesystem caches, recorded `Discharging` and `balance_power` before and after the run, and spent zero CPU ticks in the three-second idle window. The executable grew by 544 bytes to 3,712,368 bytes.

- **1,000 files** loaded in **189.25 ms** by median, down from 194.00 ms. First paint went from 130.75 to 125.20 ms and Back from 339.10 to 342.00 ms. Launch CPU stayed at 140 ms and cumulative CPU at four seconds went from 145 to 150 ms. Median RSS rose from 55.58 to 55.69 MiB and peak RSS reached 56.00 MiB.
- **100,000 files** loaded in **184.00 ms** by median, up from 179.60 ms. First paint went from 120.05 to 122.85 ms and Back from 361.15 to 342.70 ms. Launch CPU stayed at 165 ms and cumulative CPU at four seconds went from 170 to 175 ms. Median RSS rose from 57.21 to 57.48 MiB and peak RSS reached 57.96 MiB.

In ten alternating pairs per size, four small and two large candidate launches missed the 200 ms target. The respective slowest times were 212.4 and 219.8 ms. Both sizes exceeded 50 MiB and the larger folder missed the [150 ms CPU target](https://github.com/Kochi-Labs/odyssey/issues/140). The smaller amount of work per file row did not reduce median launch CPU.

### Compact directory entries on AC power

Each directory entry now occupies 16 bytes on x86-64, down from 24. Short names still fit inline. Longer names share storage within a batch. Unusual file types retain the full provider value.

We compared `daefaa1` with `b129185` plus the compact entry change (release binary SHA-256 prefix `706961b23499`). The run predates the download recovery merge. Ten alternating pairs per size used a Core Ultra 5 125H on AC at its charge limit, Fedora 44, Btrfs on NVMe, GTK 4.22.5, Cairo, Adwaita and AT-SPI. CPU counters advance in 10 ms increments.

- **1,000 files** took 124.8 ms by median, previously 128.5 ms. The first populated frame took 85.5 ms. Median CPU was 90 ms at both the count and the four-second sample. Median RSS was 55.43 MiB. Eight launches were under 200 ms. The other two took 203.0 and 299.9 ms.
- **100,000 files** took 143.2 ms by median, previously 144.9 ms. The slowest launch took 185.3 ms. The first populated frame took 97.4 ms. Median launch CPU fell from 130 to 125 ms and settled CPU fell from 135 to 130 ms. Median settled and peak RSS fell from 57.73 to 56.89 MiB. Median **Back** time rose from 324.0 to 334.8 ms.
- **1,000,000 files** took 222.5 ms by median across five launches (153.4–606.6 ms). Median first frame was 183.1 ms, CPU was 270 ms, settled RSS was 71.39 MiB and peak RSS reached 71.82 MiB. The earlier series had a different background load.

All 40 paired launches and five million-file launches recorded zero idle ticks. The two smaller workloads met the median CPU target on AC. Both missed the 50 MiB memory target. The 1,000-file case missed the per-launch time limit. That comparison did not include a battery run.

### Battery performance

We compared `e61c3a3` with `82f3e97` on a Core Ultra 5 125H with Btrfs on NVMe, Fedora 44, Linux 7.3.9, Rust 1.97.1, GTK 4.22.5, Cairo and Adwaita. We alternated launch order in ten pairs per size and repeated the 100,000-file test for another ten pairs. The table includes both sets. Each launch used a fresh process and warm filesystem caches. The laptop was discharging with `balance_power` before and after each launch. [Raw measurements and profiles](https://github.com/Kochi-Labs/odyssey/pull/176) · [Previous battery comparisons](https://github.com/Kochi-Labs/odyssey/blob/e61c3a3/README.md#battery-performance)

Odyssey now creates the address field, connection controls and folder tree scroller when you first use them. Release builds use Rust’s thin link-time optimization, one code generation unit and stripped symbols. The executable shrank from 6,086,280 to 3,484,752 bytes.

**1,000 files.** Median load time went from 224.4 to 221.7 ms, the slowest load from 250.9 to 252.8 ms, the first populated frame from 142.7 to 143.0 ms and **Back** navigation from 348.6 to 361.4 ms. Median CPU through the count went from 160 to 170 ms and cumulative CPU four seconds later from 170 to 175 ms. Median resident memory went from 56.09 to 55.62 MiB and the highest peak from 56.29 to 55.86 MiB.

**100,000 files.** Median load time went from 212.3 to 212.0 ms, the slowest load from 248.2 to 251.7 ms, the first populated frame from 138.4 to 142.9 ms and **Back** navigation from 353.4 to 350.8 ms. Median CPU through the count went from 210 to 200 ms. Four seconds later both builds had used 210 ms. Median resident memory went from 58.43 to 58.07 MiB. The highest peak rose from 58.71 to 58.82 MiB.

Resident memory fell in 28 of 30 pairs. The new build loaded 100,000 files faster in 9 of 20 pairs. The first set was 2.4 ms slower by median load time and the second was 4.4 ms faster. We saw no consistent change in total load time.

**Targets.** All 30 candidate loads finished in under 450 ms. All 60 three-second idle samples recorded zero CPU ticks. Neither folder size met the [under 150 ms launch CPU goal](https://github.com/Kochi-Labs/odyssey/issues/140). CPU counters advance in 10 ms steps. The median paired CPU difference was zero at both sizes.

### Browsing 100,000 files on battery

In ten alternating pairs of instrumented release builds, scrolling 50 pages took 813.8 ms before and 812.1 ms after. CPU fell from 483.6 to 469.0 ms and resident memory after scrolling fell from 70.84 to 69.96 MiB. Both builds bound 205 rows and submitted 12 metadata requests by the first visible file size.

- **View changes.** Switching to Icons went from 55.3 to 54.4 ms. Returning to Details went from 22.9 to 23.4 ms.
- **Filtering and sorting.** Filtering went from 29.4 to 28.8 ms, reversing name order from 204.5 to 206.5 ms and grouping from 28.0 to 27.2 ms. Showing a newly created file went from 92.6 to 91.9 ms.
- **Selection.** Selecting all took 7.8 ms in both builds. Calculating the total went from 231.5 to 230.7 ms.
- **Recursive search.** Across 40 pairs, elapsed time for zero, 100 and 100,000 matches went from 21.1 to 21.0 ms, 36.0 to 38.0 ms and 75.4 to 75.8 ms respectively. CPU went from 26.3 to 25.8 ms, 46.9 to 49.2 ms and 78.0 to 79.8 ms. The 100-match search remained slower after repeating the test.

**File operations.** Across ten pairs, copying 1,000 files of 4 KiB each went from 51.0 to 51.9 ms and copying a 64 MiB file from 1.67 to 1.57 ms. These Btrfs timings exclude disk flushes. Cancelling a copy went from 0.16 to 0.14 ms, resuming it from 1.09 to 1.00 ms and retrying 100 resolved conflicts from 10.4 to 5.7 ms.

**WebDAV.** In three pairs per size against a loopback server with a 10 ms delay per request, the full count took 168.3 to 172.5 ms for 1,000 files and 4.20 to 4.40 s for 100,000 files. Each sequence made one OPTIONS and four folder PROPFIND requests, with no per-file requests. At 100,000 files the median longest GTK timer gap fell from 23.0 to 20.6 ms.

### Delayed WebDAV listing

The original probe opened each folder from an existing window in a private GVfs session on the same machine. The loopback server added 10 ms per OPTIONS and PROPFIND. These are single observations on `d88a83e`. Both runs used one OPTIONS, three PROPFINDs and zero GETs.

| Entries | First populated paint | Full count | Process CPU | Final RSS |
| ---: | ---: | ---: | ---: | ---: |
| 1,000 | 127.6 ms | 115.2 ms | 81.9 ms | 60.16 MiB |
| 100,000 | 3,344.0 ms | 3,344.2 ms | 1,748.5 ms | 69.12 MiB |

The model publishes sorted rows together. A 2 ms poll observes the count, so the paint callback can run first. CPU and RSS include sorting by Size in both directions, sorting by Modified and scrolling to the end and back. They exclude the server, GVfs and compositor.

The [current probe](#run-authenticated-network-checks) also enables Type, groups by month and tracks the largest gap between 10 ms GTK timer callbacks. The fixture uses a common file size and modification time. Odyssey stores each repeated value once per batch of up to 255 rows. Distinct values use packed columns. Files with a display label different from their original filename retain both names and their listing metadata.

We repeated the current probe on battery in ten alternating pairs per size (`384861e` and `adfa78e`). Every listing used one OPTIONS and three PROPFIND requests, with no GET or HEAD requests. Resident memory fell in every pair. At 100,000 entries, median RSS fell from 72.11 to 71.28 MiB. Median count time rose from 4.111 to 4.169 s, although the new build finished sooner in six pairs. Median CPU time through scrolling rose from 2.903 to 2.957 s. The median largest gap between GTK callbacks rose from 21.3 to 23.9 ms.

### Remote browsing and regular file transfers

[PR #145](https://github.com/Kochi-Labs/odyssey/pull/145) compares main (`643520b`) and `269d9e6` on Fedora 44, Core Ultra 5 125H, Btrfs/NVMe, Rust 1.97.1 and GTK 4.22.5. The release builds ran in alternating order. The 1,000-entry WebDAV case and local copy jobs each completed ten pairs. The 100,000-entry WebDAV case is preliminary, with two complete pairs. Values are medians with the slowest elapsed time in parentheses. The WebDAV and copy probes used logical CPUs 0–7.

The read-only loopback WebDAV fixture used GVfs, a 10 ms delay per request and a private KWin Wayland session with Cairo. Each run opened the folder, scrolled to the end and back, enabled Type, sorted by Size, reversed it, sorted by Modified and grouped by month. CPU covers the Odyssey process through grouping. RSS was sampled 220 ms after the first visible size. A 10 ms GLib timer recorded the largest interval between callbacks in each run. These figures exclude the server and GVfs processes.

| Entries | Build | Sorted count ms (slowest) | First paint ms | First visible size ms | Sequence CPU ms | Loaded RSS MiB | Largest GTK timer gap ms |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | Main | 80.2 (84.3) | 99.1 | 153.2 | 152.2 | 58.95 | 18.4 |
| 1,000 | Branch | 78.8 (94.9) | 96.9 | 151.0 | 134.6 | 59.13 | 18.8 |
| 100,000 | Main | 2239.0 (2409.2) | 2256.9 | 2269.8 | 3019.6 | 62.92 | 18.0 |
| 100,000 | Branch | 1906.7 (1988.5) | 1925.2 | 1938.5 | 2850.2 | 62.94 | 18.7 |

Both sizes used one OPTIONS and four folder PROPFIND requests per run. Per-file PROPFIND requests fell from 52 to 27, reducing total requests from 57 to 32. Neither build issued GET or HEAD. At 1,000 entries, median CPU fell 11.6%, loaded RSS rose 0.18 MiB and the slowest count took 10.6 ms longer. The 100,000-entry sample is too small to establish a speedup. This pass did not repeat the local launch benchmark or measure live SFTP latency. The executable grew by 8,800 bytes (0.18%).

| Same-volume Btrfs job | Main ms (slowest) | Branch ms (slowest) | Main CPU ms | Branch CPU ms |
| --- | ---: | ---: | ---: | ---: |
| 1,000 × 4 KiB | 27.789 (38.123) | 27.171 (32.181) | 27.608 | 26.542 |
| 1 × 64 MiB | 0.430 (0.468) | 0.430 (0.459) | 0.122 | 0.095 |
| Retry 100 × 4 KiB after conflicts | 2.665 (3.029) | 2.365 (2.825) | 2.408 | 2.240 |
| Cancel after 1 MiB | 0.078 (1.245) | 0.066 (0.143) | — | — |
| Retry interrupted and conflicted items | 0.305 (0.509) | 0.287 (0.699) | — | — |

Copies used warm sources and fresh destinations on the same Btrfs volume. Timing covered queue submission through idle. The probe checked every output byte and modification time after timing. Cancellation started at the first 1 MiB progress callback of a 4 MiB file. Retry copied the interrupted file from the beginning and retried a conflict after the destination was cleared. Btrfs can share extents, so logical throughput can exceed physical disk bandwidth.

For 1,000 small files, median CPU fell 3.9% and logical throughput rose from 140.6 to 143.8 MiB/s. The 64 MiB job was effectively unchanged at 0.430 ms in both builds. Median cancellation time fell 16%. The slowest retry of the interrupted and conflicted pair rose from 0.509 to 0.699 ms. The last two rows measure elapsed time only.

### Large selections and recursive search

[PR #144](https://github.com/Kochi-Labs/odyssey/pull/144) compares main (`5f7d03e`) with `b67e067` on Fedora 44, Core Ultra 5 125H, Btrfs/NVMe, GTK 4.22.5 and Rust 1.97.1. Each comparison used ten alternating pairs of warm release builds under private KWin Wayland sessions with Cairo. The selection probes ran before the last recursive search changes. The PR includes repeat measurements on the final code. Values are medians. Parentheses give the slowest elapsed time.

| Workload | Main ms (slowest) | Branch ms (slowest) | Main CPU ms | Branch CPU ms |
| --- | ---: | ---: | ---: | ---: |
| Select All to size total | 206.01 (319.47) | 174.49 (179.98) | 144.04 | 107.71 |
| Filter 100,000 selected to 300 | 26.08 (31.64) | 19.38 (25.39) | 25.99 | 19.20 |
| Search, 0 hits | 10.64 (13.73) | 10.19 (11.37) | 12.03 | 11.79 |
| Search, 100 hits | 10.82 (26.78) | 9.46 (16.05) | 16.08 | 13.51 |
| Search, 100,000 hits | 41.20 (52.43) | 41.86 (55.00) | 38.69 | 37.15 |

The selection test waited for the exact total of 100,000 zero-byte files, including the 100 ms delay for rapid selection changes. The filter test timed the synchronous model update with 300 scattered matches still selected. Recursive search covered 100 folders of 1,000 files each, from editing the toolbar query until the model and status agreed, before the next paint. CPU covers the whole process.

Median CPU fell 25% for the size total, 26% for filtering the selection and 16% for 100 search hits. At 100,000 hits, median GTK insert notifications fell from 238.5 to 137.5. CPU fell 4%, while elapsed time rose 0.66 ms. In ten more alternating pairs on logical CPUs 0–7, this same search took 39.79 ms on main and 38.94 ms on the branch. CPU fell from 36.85 to 34.20 ms. The CPU savings repeated. The small elapsed-time difference changed direction.

| Files | Build | Count ms (slowest) | CPU ms at count / 4 s later | RSS MiB at 4 s / max peak | Over 700 ms |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1,000 | 5f7d03e | 475.6 (494.8) | 100 / 100 | 58.24 / 58.96 | 0 |
| 1,000 | b67e067 | 483.8 (545.6) | 100 / 105 | 58.30 / 58.68 | 0 |
| 100,000 | 5f7d03e | 489.5 (631.8) | 140 / 145 | 60.74 / 61.29 | 0 |
| 100,000 | b67e067 | 480.6 (556.8) | 140 / 140 | 60.47 / 61.55 | 0 |

The launch check used fresh generated folders with one extra hidden file. The large case included `--navigation`. Launch CPU has 10 ms resolution. At 100,000 files the median first populated frame improved from 449.4 to 441.4 ms. Back reached the count in 313.0 ms, down from 323.4 ms. The smaller folder took about 8 ms longer to launch. All 40 three-second idle checks recorded zero CPU ticks. The release binary grew by 46,624 bytes (0.94%).

### Metadata for visible rows

GTK prepares extra rows above and below the visible list. Odyssey reserves space for the selected columns immediately and creates their labels when a row first enters view. The filename keeps the same width as the details appear. Recycled rows reuse their labels. A separate 100,000-file run counted 265 GTK labels in the window after startup, down from 651. Detail reads run asynchronously for visible rows. A failed read waits for a new binding or refresh before retrying.

We compared the release code of `261c288` and `e9b930c` in ten alternating release pairs per folder size on Fedora 44, Core Ultra 5 125H, Btrfs/NVMe, GTK 4.22.5 and Rust 1.97.1. Each launch used a fresh warm fixture and private KWin Wayland session with Cairo. Both builds already limited metadata reads to visible rows. The 100,000-file runs included `--navigation`. Values are medians except for the slowest count and maximum peak RSS. CPU covers the Odyssey process and has 10 ms resolution. The second sample includes all CPU through four seconds after the observed count.

| Files | Detail labels | Count | Slowest count | CPU at count | CPU after 4 s | RSS after 4 s | Maximum peak RSS |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | All mapped rows | 506.5 ms | 681.6 ms | 120 ms | 120 ms | 60.46 MiB | 60.69 MiB |
| 1,000 | On first view | 481.7 ms | 701.4 ms | 95 ms | 100 ms | 58.39 MiB | 58.77 MiB |
| 100,000 | All mapped rows | 509.4 ms | 615.3 ms | 165 ms | 165 ms | 63.34 MiB | 63.56 MiB |
| 100,000 | On first view | 481.5 ms | 551.7 ms | 130 ms | 135 ms | 60.78 MiB | 61.47 MiB |

| 100,000 files | Previous | On first view |
| --- | ---: | ---: |
| First populated frame, ms | 467.7 | 439.9 |
| Back to observed count, ms | 320.0 | 317.5 |
| Back to populated frame, ms | 339.8 | 322.6 |
| Back CPU to count, ms | 150 | 150 |
| Back RSS, MiB | 64.30 | 61.64 |
| Show hidden, ms | 257.3 | 257.1 |
| Up to parent, ms | 293.1 | 291.0 |

At 100,000 files, median startup CPU fell 21% and median RSS fell about 2.6 MiB. All ten new launches finished within 700 ms. The 1,000-file median also improved, though its slowest run took 701.4 ms. All 40 three-second idle samples recorded zero CPU ticks. The release executable grew by 5,616 bytes. The [PR measurements](https://github.com/Kochi-Labs/odyssey/pull/143) include raw runs and separate browsing checks.

<details>
<summary>Earlier comparison of metadata reads on main and the first viewport build</summary>

We compared `c3c1152` with `698fb2c` in ten alternating release pairs per folder size on Fedora 44, Core Ultra 5 125H, Btrfs/NVMe, GTK 4.22.5 and Rust 1.97.1. Each launch used a fresh warm fixture and private KWin Wayland session with Cairo. The 100,000-file runs included `--navigation`. Values are medians except for the slowest count and maximum RSS. CPU covers the Odyssey process. The harness samples cumulative CPU again four seconds after the observed count, alongside RSS.

| Files | Build | Count | Slowest count | CPU at count | CPU after 4 s | RSS after 4 s | Maximum peak RSS |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | Main | 492.3 ms | 629.7 ms | 120 ms | 120 ms | 60.21 MiB | 60.41 MiB |
| 1,000 | Visible rows | 495.8 ms | 533.4 ms | 120 ms | 120 ms | 60.26 MiB | 60.97 MiB |
| 100,000 | Main | 528.8 ms | 625.4 ms | 160 ms | 165 ms | 62.95 MiB | 63.35 MiB |
| 100,000 | Visible rows | 516.4 ms | 621.6 ms | 165 ms | 170 ms | 63.05 MiB | 63.18 MiB |

All ten large-folder launches on each build finished under 700 ms. Every idle window recorded zero CPU ticks over three seconds. The first populated frame moved from 493.7 to 480.5 ms. Returning with Back took 316.9 and 341.2 ms to the count, respectively. Median CPU at launch missed the 150 ms target by 15 ms on the new build. A separate trace counted 205 and 12 asynchronous row metadata requests through 1.5 seconds after the first populated frame. The reduction in requests did not translate into lower median launch CPU or RSS in this series.

Five separate alternating pairs of instrumented GTK runs scrolled a 100,000-file list to the bottom. Median time through the next paint fell from 15.51 to 8.33 ms. CPU through 200 ms after paint fell from 21.87 to 13.18 ms. Median RSS after scrolling was 62.32 and 62.41 MiB, respectively. On a separate warm tree, recursive search for 100 matches took 10.57 and 12.76 ms. Searching for 100,000 matches took 43.79 and 40.72 ms.

</details>

### Large-folder search, grouping and live updates

Release builds from `6c5dca2` and `259de0b` ran on the same Fedora 44 system (Core Ultra 5 125H, Rust 1.97.1, GTK 4.22.5). Each workload used 100,000 entries. The worker measurements below exclude directory enumeration and GTK painting.

| Workload | Before | After |
| --- | ---: | ---: |
| Build a recursive result model with 100,000 hits in 100 folders | 8.85 ms | 1.53 ms |
| RSS of that standalone result-model process | 20.93 MiB | 7.24 MiB |
| Group by month with modification times shared by 100 consecutive files | 130.1 ms | 2.6 ms |
| Group by extension with four lowercase suffixes | 4.58 ms | 4.19 ms |
| Merge one deletion into the sorted snapshot | 2.73 ms | 1.15 ms |
| Merge 32 deletions into the sorted snapshot | 2.97 ms | 2.24 ms |

The result-model figures are medians of eleven alternating pairs. The worker packs sibling filenames into batches and GTK constructs full paths as it displays rows. Sparse batches have more bookkeeping per hit. Grouping figures are medians of three passes over the same entries. Date grouping reuses the last converted timestamp and extension grouping borrows lowercase suffixes. The live-update figures are medians of five alternating pairs, each averaging sixteen merges over cached filenames.

Seven alternating pairs of GTK searches on warm Btrfs measured the time from changing the toolbar entry to the model reporting completion. The 100,000-hit median fell from 52.2 to 43.0 ms and process CPU from 57.9 to 40.2 ms. The 100-hit query took 12.3 and 14.8 ms respectively, and the zero-hit query took 10.7 and 10.0 ms. These timings exclude the next frame paint.

In three paired warm launches, the updated build reached the 100,000-item count in a median 601.0 ms (slowest 686.7 ms), compared with 610.2 ms (slowest 734.2 ms) on its parent. Median RSS was 62.72 versus 62.69 MiB and process CPU to the count was 190 versus 170 ms. The fresh-mount fixture could not run in this session because the host denied the FUSE mount.

### First visit to 100,000 files

We compared the remote-listing and copy-retry changes with their parent on Fedora 44 (Core Ultra 5 125H, GTK 4.22.5, private KWin Wayland session, Cairo renderer, NVMe). Each build had three fresh launches on generated Btrfs folders and six on fresh read-only ext4 mounts through fuse2fs 1.47.3. The table reports medians and the slowest observed count. CPU and RSS cover the Odyssey process. All launches recorded zero idle CPU ticks over three seconds.

| Fixture | Revision | First populated frame | Observed count | Slowest count | CPU to count | RSS after 4 s | Under 700 ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Warm Btrfs | `5e9f820` | 443.5 ms | 475.9 ms | 497.3 ms | 150 ms | 62.69 MiB | 3/3 |
| Warm Btrfs | `130e4a4` | 455.9 ms | 488.2 ms | 599.2 ms | 150 ms | 62.64 MiB | 3/3 |
| Fresh ext4/FUSE mount | `5e9f820` | 435.7 ms | 466.8 ms | 502.9 ms | 135 ms | 62.62 MiB | 6/6 |
| Fresh ext4/FUSE mount | `130e4a4` | 437.1 ms | 470.1 ms | 713.8 ms | 130 ms | 62.69 MiB | 5/6 |

For the ext4 runs we unmounted between launches, evicted the 384 MiB backing image from the Linux page cache with `POSIX_FADV_DONTNEED`, and verified zero resident pages with `mincore` before each mount. Desktop libraries and the NVMe controller retained their normal cache state. These runs include FUSE overhead. The warm benchmark creates its fixture immediately before launch.

### Filename search

Seven alternating pairs of release-mode GTK runs searched a warm Btrfs/NVMe tree of 100 folders containing 1,000 files each. Each query followed a 250 ms pause. The clock ran from changing the toolbar or popup text to the result model containing the expected count and the completion status being set. These medians include input handling, traversal and model updates. They exclude the next frame paint.

| Recursive filename query | Matches | Previous popup (`b04c1f7`) | Inline search | Previous / inline process CPU |
| --- | ---: | ---: | ---: | ---: |
| `unfindable.abc` | 0 | 184.2 ms | 10.0 ms | 24.6 / 11.7 ms |
| `FiLe-0999` | 100 | 186.1 ms | 12.4 ms | 34.0 / 18.9 ms |
| `FILE-` | 100,000 | 3,363.5 ms | 47.3 ms | 271.7 / 52.5 ms |

For the 100-match query the first result entered the model after a median 1.0 ms, previously 168.6 ms. In twelve separate alternating pairs, traversal and matching alone took 8.0 ms for 100 hits, down from 17.0 ms. The previous popup also waited 150 ms before starting and delivered at most 512 results per 16 ms interval. Inline search dispatches a settled query immediately and wakes GTK when hits arrive. Closely spaced edits cancel obsolete work and debounce the replacement query for 75 ms.

Each pane creates its search box and scope controls on first use. Reopening a filtered tab restores the controls even when only a file type was selected. Current-folder search reuses the directory snapshot and can narrow an ungrouped query by searching its previous hits. Both scopes compile the case-insensitive matcher once per query and preserve Unicode case folding. Recursive search sends the first match immediately. On Linux the worker then packs up to 512 matches at a time and flushes partial batches before reading more directory entries. Up to 1,024 matches can wait in the queue. GTK creates result rows on demand. No background index is required.

### Startup with the full feature set

Twelve fresh launches per build opened a 100,000-file folder on warm Btrfs/NVMe. Each block ran all three releases with the same `smoke-linux --navigation` harness. We cycled through all six orders twice. Each launch used a fresh fixture and private KWin Wayland and D-Bus session on Fedora 44 (Core Ultra 5 125H, GTK 4.22.5, Cairo). Times and memory below are medians unless marked otherwise.

| 100,000-file workload | Before the feature batch (`b0a143e`) | After the feature batch (`e144020`) | On-demand menus and group rows (`3e70b70`) |
| --- | ---: | ---: | ---: |
| Launch to observed sorted count | 423.2 ms | 450.4 ms | **417.5 ms** |
| Slowest launch to count | 484.3 ms | 571.7 ms | 654.0 ms |
| Launches under 700 ms | 12/12 | 12/12 | **12/12** |
| Launch to first populated frame | 390.4 ms | 416.8 ms | **386.8 ms** |
| Process CPU through observed count | 155 ms | 155 ms | **150 ms** |
| Resident RAM four seconds later | 63.51 MiB | 64.21 MiB | **62.95 MiB** |
| Back to folder, observed count | 355.2 ms | 313.8 ms | 339.9 ms |
| Back to folder, first populated frame | 341.7 ms | 342.0 ms | 341.0 ms |
| Resident RAM after scrolling to the bottom | 64.38 MiB | 65.09 MiB | 63.82 MiB |

The 1,000-file folder opened in a median 410.5 ms over nine fresh launches of `3e70b70`. In all 36 of the 100,000-file launches the process used zero CPU ticks during the three-second idle check. CPU samples have 10 ms resolution. The two endpoints can arrive in either order when navigating Back. GTK records the first populated frame, while a separate accessibility client polls for the count. The release executable measured above has SHA-256 `15f0d42a18a62e0915fcfebc178b58cc1d08e866e9530ae70139e55f8a9b319a`.

Three separate `/proc/self/smaps` profiles per build, sampled 2.5 seconds after window presentation, found a mean 645 KiB RSS increase between `b0a143e` and `e144020`. About 385 KiB came from resident pages of the executable, 104 KiB from the heap, and 51 KiB from other anonymous mappings. The directory scanner and default sort were unchanged. Constructing View, Select and Tabs popovers on first use removed 189 widgets from startup. Ordinary Details rows now attach directly to their list item, adding a container only when they first display a group heading. This removed 205 more widgets in the fixture, bringing the initial widget count from 1,798 to 1,404. Shortcuts and menu actions remain available as soon as the window opens.

Six additional instrumented launches per build measured process CPU inside GTK startup. From activation to calling `gtk_window_present`, the median went from 7.7 ms on `e144020` to 4.9 ms. From activation through the first populated frame it went from 76.3 ms to 71.0 ms. Part of the menu work moves to first use. The first View popup call took a median 4.6 ms, up from 2.9 ms, and reopening it took about 1 ms on both builds. These popup timings end when GTK returns from the call.

### Earlier scanner and memory comparison

We compared the baseline (`695e98b`) with the optimized release (`10c2017`). Across 10 launches of the 100,000-file fixture, the optimized build used 2.49 MiB less resident RAM and 10 ms less process CPU at the median. Median launch to the observed count rose by 8.7 ms, and the slowest optimized launch took 604.5 ms.

### Native scanner and executable size

At the time of this measurement, an x86-64 directory entry occupied 24 bytes, down from 40 on `695e98b`. A release-mode driver timed reading and name-sorting 100,000 local files, with nine alternating warm-cache runs per build. These measurements exclude GTK startup and painting.

| Filename workload | Baseline scan and sort | Optimized scan and sort |
| --- | ---: | ---: |
| 12-byte names, created in order | 19.64 ms | 11.75 ms |
| 12-byte names, shuffled creation order | 47.69 ms | 31.38 ms |
| 70-byte names, created in order | 26.33 ms | 19.32 ms |
| 70-byte names, shuffled creation order | 55.52 ms | 40.67 ms |

In a separate instrumented run, short names took 21 Rust allocations or reallocations during the scan, down from 200,804. For long names the count fell to 3,933. The release executable went from 1,591,944 to 1,547,008 bytes with the same build profile and the same direct shared-library dependencies. This measures the executable on disk, excluding system libraries.

### Sorting 100,000 files

Five alternating pairs of private Wayland runs used sparse files with varied sizes and modification times. Each timing starts with an AT-SPI header activation and stops when the expected filename appears at row one. This includes GTK activation, metadata collection when needed, list publication and the accessibility probe. CPU and RSS cover the Odyssey process. RSS is sampled as soon as the new first row is observed.

| Action | Baseline elapsed | Optimized elapsed | Baseline CPU | Optimized CPU | Baseline RSS | Optimized RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Size, largest first | 516.8 ms | 496.6 ms | 0.28 s | 0.26 s | 64.73 MiB | 60.77 MiB |
| Reverse Size, smallest first | 416.5 ms | 414.4 ms | 0.17 s | 0.18 s | 64.12 MiB | 60.88 MiB |
| Modified, newest first | 539.6 ms | 510.8 ms | 0.31 s | 0.28 s | 70.36 MiB | 64.63 MiB |

Changing direction walks the already ordered groups and keeps ties in filename order. In a separate release microbenchmark on 100,000 cached distinct sizes, median snapshot construction and reversal took 1.59 ms, down from 30.06 ms when re-sorting indices. The linear pass also removed an 800,000-byte temporary index on x86-64. These timings exclude GTK.

### Desktop Trash

Five release runs each moved 256 small files to a private desktop Trash on Btrfs/NVMe, restored them, and checked their names and contents. The times below cover the backend calls with GVfs already running. Enumeration, verification and GTK rendering were outside the timed loops. Process CPU excludes the separate GVfs daemon.

| Operation on 256 files | Median elapsed time | Median process CPU |
| --- | ---: | ---: |
| Move to Trash | 81.75 ms | 52.73 ms |
| Restore to original paths | 114.45 ms | 37.37 ms |

In one private Wayland session, opening the populated Trash from an existing window took 371.1 ms to show all 256 entries. Odyssey used 57.52 MiB RSS four seconds later and accumulated 0 CPU ticks over the following 60 seconds (10 ms per tick). An item trashed by another process appeared in the count after 115.8 ms.

### Background copies

A release-mode driver submitted real jobs to the Rust queue and waited for it to drain. Nine alternating runs per build used warm source files and a fresh destination on the same Btrfs/NVMe volume. Output file counts and SHA-256 contents were checked after timing.

| Copy workload | Baseline (`695e98b`) elapsed / CPU | Optimized elapsed / CPU |
| --- | ---: | ---: |
| 1,000 files, 4 KiB each | 27.13 / 26.90 ms | 26.28 / 25.91 ms |
| One 64 MiB file | 1.15 / 1.00 ms | 1.07 / 0.76 ms |

These timings cover the queue and filesystem work. The picker, GTK rendering and disk flush are outside the measurement. Same-volume Btrfs can share file extents, so a copy to another drive can take substantially longer.

### Folder listing

Each process opened a newly generated folder of empty files plus one hidden file. The timer started at process launch and stopped when the accessibility tree reported the full visible count. For Odyssey and Dolphin the harness reads the item-count label. For Nautilus it reads the `setsize` attribute on the first visible file in the default grid view. Odyssey publishes its count when the complete sorted list is available. Painting and row detail queries can continue afterward.

We compared the optimized build with `695e98b` in 10 alternating pairs on the 100,000-file fixture. The first populated frame records when GTK paints the sorted filenames. The launch-to-count timing records when the external accessibility probe observes the count.

| 100,000-file workload | Baseline (`695e98b`) | Optimized |
| --- | ---: | ---: |
| Launch to sorted count, median | 406.6 ms | 415.3 ms |
| Launch to sorted count, slowest | 577.8 ms | 604.5 ms |
| First populated frame, median | 376.0 ms | 374.4 ms |
| Process CPU through observed count, median | 155 ms | 145 ms |
| Resident RAM after four seconds, median | 59.91 MiB | 57.42 MiB |
| Back to the folder, median time to observed count | 325.4 ms | 309.5 ms |
| Resident RAM after scrolling to the bottom, median | 63.95 MiB | 60.38 MiB |

The optimized build met the 700 ms target in 10/10 launches, compared with 10/10 on the baseline. Both builds recorded zero idle CPU ticks in every three-second sample. Across nine 1,000-file launches per build, median launch to observed count was 406.2 ms on the baseline and 418.0 ms on the optimized build. Median process CPU was 110 ms for both. The launch measurements include a 25 ms polling interval.

We also tested deferring row details until after layout. Although this reduced fixture metadata lookups from 205 to 13, it kept a second 2.27 MiB Wayland drawing buffer resident in a 1,000-file folder. The optimized build keeps the existing row-loading behavior.

In an earlier comparison, the sortable-header build and its parent (`df13619`) each opened 100,000 files in the default name order five times, alternating the starting build.

| Build | Median launch to count | Slowest launch | Under 700 ms | Median resident RAM | Median CPU to count |
| --- | ---: | ---: | ---: | ---: | ---: |
| Parent | 413.6 ms | 472.5 ms | 5/5 | 59.05 MiB | 0.16 s |
| Sortable headers | 432.5 ms | 491.3 ms | 5/5 | 59.85 MiB | 0.17 s |

A separate `strace` run counted the distinct fixture filenames appearing in `statx` and `newfstatat` calls across launch, showing hidden files and navigating up. There were 205 out of 100,000 on the sortable build and 205 on the parent. The scanner test also checks for zero sort-key lookups when opening 100,000 files in name order.

In an earlier comparison, the Trash build and its parent (`47b2342`) each opened the 100,000-file folder five times, alternating which build ran first. Odyssey recorded zero CPU ticks during the three-second idle window in 5/5 parent runs and 5/5 Trash-build runs.

| Build | Median launch to count | Slowest launch | Under 700 ms | Median resident RAM | Median CPU to count |
| --- | ---: | ---: | ---: | ---: | ---: |
| Parent | 411.4 ms | 491.6 ms | 5/5 | 59.02 MiB | 0.16 s |
| Trash and restore | 407.4 ms | 568.3 ms | 5/5 | 59.17 MiB | 0.16 s |

The three 1,000-file launches ranged from 398.7 to 812.6 ms, with a median of 399.0 ms.

In an earlier comparison, the background-job build and its parent (`5655283`) each opened the 100,000-file folder five times, alternating which build ran first in each pair. The Operations panel stayed closed. The parent recorded zero CPU ticks in 5/5 three-second idle samples. The background-job build recorded zero in 5/5.

| Build | Median launch to count | Slowest launch | Under 700 ms | Median resident RAM | Median CPU to count |
| --- | ---: | ---: | ---: | ---: | ---: |
| Parent | 413.4 ms | 497.0 ms | 5/5 | 58.88 MiB | 0.16 s |
| Background jobs | 404.0 ms | 579.2 ms | 5/5 | 59.15 MiB | 0.15 s |

In an earlier comparison we alternated the single-selection build (`d2c2f24`) with the multi-selection build for five launches each at 100,000 files. The first populated frame is measured after GTK paints the list.

| Odyssey build | Median launch to count | Slowest launch to count | Launches under 700 ms | Median first populated frame | Median resident RAM | Median CPU time |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Single selection | 390.3 ms | 492.7 ms | 5/5 | 362.3 ms | 58.57 MiB | 0.15 s |
| Multi-selection | 395.8 ms | 486.9 ms | 5/5 | 368.2 ms | 58.90 MiB | 0.14 s |

On the multi-selection build, returning to the folder with **Back** took a median of 320.4 ms to the observed count and 347.2 ms to the first populated frame. Median RSS after scrolling to the bottom was 62.21 MiB.

In a separate Xwayland input test on the same volume, pressing **Ctrl+A** in a 100,000-file folder took 25 ms for accessibility to report “100000 selected”. Process RSS increased by 2.42 MiB in that single run. The model regression test also checks that selecting all 100,000 rows creates zero file-info objects.

An earlier local monitor test, recorded for `d2c2f24`, started with 100,000 visible files. Each burst renamed 32 files, deleted 32 and created 33. Across four bursts per build, the median time from starting the edits to observing the new count and filenames in the model fell from 116.1 ms to 79.2 ms. Both timings include the 60 ms wait used to batch monitor events.

Historical `10c2017` release executable SHA-256 `e0947eae7e6705c3c30cf706cf9a217497c54726d0ecece198ae2484b0685c94`. Sortable-header release executable SHA-256 `cd6e7e5537cf4cde3d4ca302ef9e3eb8d285d574fb89c7559909d0c9d868a41b`. Trash release executable SHA-256 `f8e79fee5c6449e4ad7ff9b19b80fd02a13978eba67e14973f25d522e5d215ce`. Background-job release executable SHA-256 `2abdef5d14920bf0e39cdb0c436eeff01495693f5a6b28e18adf5cf38ebe3e65`.

CPU time sums user and kernel time across the file manager’s threads through the observed count. RSS is resident memory four seconds later. Both cover the main application process, excluding the compositor and helper processes such as Dolphin’s KIO workers.

The tests used warm filesystem caches on Fedora 44, Linux 7.3.3 x86_64, Intel Core Ultra 5 125H, GTK 4.22.5 and Rust 1.97.1. Each run used a private KWin Wayland display and D-Bus session. Odyssey and Nautilus used the Cairo renderer and local GIO. The Nautilus trials ran separately on the same machine using Fedora’s 50.4-2.fc44 package in a temporary read-only overlay. The harness waits 25 ms between accessibility probes. [Earlier tmpfs comparison and 10,000-file results](https://github.com/Kochi-Labs/odyssey/blob/9eba8a56e958ed86f34956e64a9172d4daecacd2/README.md#benchmark-details)

### Reproduce the measurements

The Linux test harness needs KWin Wayland, `wayland-info` from wayland-utils, D-Bus session tools, AT-SPI2 and `getconf`. Run these commands from the repository root. The fixture lives on the filesystem containing `TMPDIR`.

```sh
cargo build --release --locked --bin odyssey --example smoke-linux --example compare-launch
export TMPDIR="$PWD/target"
bench=target/release/examples/smoke-linux
"$bench" --ready-desktop --files 1000 --navigation --max-load-ms 450 target/release/odyssey
"$bench" --ready-desktop --files 100000 --navigation --max-load-ms 450 target/release/odyssey
```

The timer starts when the harness launches the file manager on a running desktop. It stops when the complete sorted count is accessible. The `--navigation` flag also records the first populated frame and the time to return with **Back**. Omit `--max-load-ms 450` to record timings regardless of duration.

The Rust probe also reports `settled_memory` at four seconds and `return_memory` after scrolling and two more trips up and back. Linux reports private and shared pages in `smaps_rollup`. Proportional set size (PSS) counts each shared page in proportion to the processes using it. Anonymous, file-backed and shared-memory pages from `status` describe the same process by backing type. These groups overlap. Shared memory can include Wayland buffers, and the probe excludes separate compositor and GPU allocations. Missing counters produce `null`. The RSS target still applies to the full resident set. Peak measurements use the greater of the kernel high-water mark and every RSS sample observed through that stage. The probe also preserves the raw kernel readings.

To check startup stability, run `"$bench" --stress 1000 --files 1000 target/release/odyssey`. Each fresh process must show the exact visible count, paint the requested folder and exit successfully after closing the only tab. The run stops at the first failure and reports its launch number. The desktop and folder are reused. The JSON keeps count and first-frame samples in launch order and reports the median, nearest-rank p95 and extremes in milliseconds.

On AC, the staged default release at `962cc6b` (SHA-256 prefix `1960d02c1a4f`) passed [1,000 consecutive launches](docs/benchmarks/2026-12-23-stress.json) with 1,000 visible files on the Fedora 44 host. The full count took 154.32 ms by median, 260.65 ms at p95 and 604.29 ms at worst. The first populated frame took 115.72 ms by median and 189.55 ms at p95. Other builds ran during part of the test. This checks reliability on a private Wayland desktop and leaves battery performance and system integration open.

On battery, release `c6b320a` (SHA-256 prefix `b4fe8e358381`) ran on a Core Ultra 5 125H with Fedora 44, GTK 4.22.5, Cairo, Adwaita and AT-SPI. Each fixture also contained one hidden file.

- **1,000 visible files** passed 1,000 consecutive launches with zero failures. The full count took 157.98 ms by median, 183.74 ms at p95 and 277.13 ms at worst. First paint took 127.71 ms by median and 145.86 ms at p95.
- **100,000 visible files** passed a separate 500 consecutive launches with zero failures. The full count took 157.63 ms by median, 184.06 ms at p95 and 250.69 ms at worst. First paint took 128.50 ms by median and 146.62 ms at p95.

One launch in each series exceeded 200 ms. These stress runs reuse a warm desktop and close each process promptly. The [paired launch comparisons](#launch-on-ac-and-battery) also check four-second CPU, memory and navigation.

To test a million visible files, run `target/release/examples/compare-launch --million target/release/odyssey`. For a battery run, use `target/release/examples/compare-launch --battery --million target/release/odyssey`. Odyssey checks for discharge before creating the fixture and compares power settings before and after each launch. A missing or changed sample stops the run and marks that row as excluded. Keep excluded rows with the results.

The test creates 1,000,000 empty files and one hidden file under `TMPDIR`, runs five fresh processes against that folder and removes the temporary directory. Allow space for the directory entries and inodes. Creation and cleanup are outside the timer. Each line of standard output is a numbered JSON measurement. Each launch checks scrolling and two parent-folder round trips. After those measurements, launch five makes 20 more trips. The test waits for the full count, then samples resident memory one second after each return. Every settled, navigation, post-scroll and return sample must stay below 90 MiB. Peak resident memory including navigation must stay below 110 MiB. See the [million-file experiments](docs/benchmarks/2026-12-23-million.md) for tested builds and limitations. Keep the JSON lines and the summary from standard error together.

The budget requires a median full count below 1,000 ms, every count below 1,500 ms, settled RSS below 90 MiB, peak RSS below 110 MiB and zero idle ticks in each three-second window. On Fedora 44, Core Ultra 5 125H, Btrfs/NVMe and GTK 4.22.5, build `daefaa1` passed while charging. The median count took **308.7 ms** (281.1–1,169.4 ms), the median first populated frame took 302.9 ms, and median launch CPU was 410 ms. Median settled RSS was **78.69 MiB** and maximum peak RSS was 78.84 MiB. These figures cover short names in a freshly created local folder. Other work ran during part of the series.

For repeatable performance checks, follow the [controlled launch procedure](docs/quality-evidence.md). Use the [Odyssey-only study](docs/quality-gate.md#odyssey-only-study) to check all 400 observations per environment against a frozen plan. A failed check blocks 10/10. Missing or mismatched evidence is incomplete. A [Dolphin comparison](docs/quality-gate.md#prepare-the-comparative-study) requires its own paired observations.

To compare two releases, save the first executable as `target/odyssey-before` before rebuilding. On battery, run

```sh
target/release/examples/compare-launch target/odyssey-before target/release/odyssey \
  --ready-desktop --battery --pairs 20 --max-p95-ms 200 --max-load-ms 200 --max-cpu-ms 150 --max-settled-cpu-ms 150 --max-rss-mib 50 \
  --output target/launch-pairs.jsonl
```

The Rust tool alternates launch order. The command above uses 20 pairs per folder size. Use a new output path for each run. It verifies the binaries, counts, idle CPU ticks and power settings. The p95 limit applies separately to each size using nearest rank. With fewer than 20 pairs, p95 is the slowest launch. The example also sets `--max-load-ms 200` for a strict limit on every candidate launch and a list of missed pairs. The two CPU limits apply separately to the median at count and to cumulative CPU four seconds later. A battery run requires discharge and rejects a connected mains adapter. Omit `--battery` on AC. The tool still rejects changes to the observed power settings. It also checks the first frame, full count, **Back**, launch and settled CPU, and resident and peak memory against the baseline. The paired check also rejects a consistently positive cost increase inside those limits. The default screening limits are 10% for time and CPU, with at least one clock tick or 10 ms for CPU, and 2% for memory.

The JSON lines include executable size, SHA-256, pair number, power settings and each observation. The harness checks both first frames and measures RAM after navigation, after scrolling to the end and after two more trips up and back. Each RAM median gets its own relative check. The absolute RSS limit uses the original four-second sample. An incomplete sample or power change exits with code 2. A missed target or regression exits with code 1. Save the complete log with the two Git revisions and machine details. CI exercises the checks with synthetic successes and failures. Hardware targets require a controlled run.

To measure whole-laptop energy, unplug the laptop, keep display brightness and background work steady and run `"$bench" --energy --stress 500 --files 100000 target/release/odyssey`. The Rust tool samples a single system battery’s Linux `energy_now` counter during each launch cycle and during 60 seconds of idle time on either side. The desktop and fixture are ready before measurement. A cycle includes the fresh process, count and frame checks, normal shutdown, compositor and test harness.

Gross joules per launch equal the discharge in µWh times 0.0036 divided by the number of launches. The incremental estimate subtracts the average idle power times seconds per launch. The JSON includes raw discharge, duration, observed step size and the half-range between idle estimates. That range reflects idle drift only. Background activity, counter quantization and sensor lag can still affect the estimate. Repeat the run and compare the spread. The tool rejects observed power transitions, increasing energy, long sampling gaps and short or coarse measurements. Increase the launch count if the active window is under 60 seconds.

On the Core Ultra 5 125H laptop, the [raw stress measurements](https://github.com/Kochi-Labs/odyssey/pull/244#issuecomment-7938265829) for release `c6b320a` used a discharging battery and 60 seconds of idle sampling on each side of each workload. The observed counter step was 10,000 µWh (36 J). The report divides that step by the launch count in `work_step_j_per_launch`.

- **1,000 files, 1,000 launches** took 179.28 s and consumed 1.85 Wh. Each cycle used **6.66 J** gross. Subtracting an estimated 5.59 J at idle leaves **1.07 J** incremental, with an idle half-range of 0.215 J and a counter step equivalent to 0.036 J per cycle.
- **100,000 files, 500 launches** took 89.79 s and consumed 0.95 Wh. Each cycle used **6.84 J** gross. Subtracting 6.03 J at idle leaves **0.81 J** incremental, with an idle half-range of 0.108 J and a counter step equivalent to 0.072 J per cycle.

Idle power averaged 31.17 W and 33.57 W respectively. These single series describe the whole laptop under different background loads. They cannot establish which folder size costs more energy or isolate Odyssey's own consumption.

#### Five-manager measurements

With `dolphin`, `nautilus`, `thunar` and `nemo` on your PATH, run the release benchmark on a steady power source.

```sh
bench=target/release/examples/smoke-linux
"$bench" --compare-managers --files 1000 target/release/odyssey > managers-1000.jsonl
"$bench" --compare-managers --files 100000 target/release/odyssey > managers-100000.jsonl
```

Each command creates one private Wayland desktop and one folder of visible, empty files with zero-padded names. Round zero warms the applications. Rounds 1–10 start fresh processes and rotate the order so each application runs twice in each position. The harness verifies that the accessible count belongs to the new process. It records failed launches and changes in power settings and exits unsuccessfully if either occurs. Keep AC, battery and cold-cache results separate.

**The count signals differ.** Odyssey and Dolphin expose labels, Nautilus reports a model size, Thunar exposes a status bar and Nemo reports icon children. These signals cannot establish that final sorting and painting finished at equivalent points. Only Odyssey reports a first populated paint. Each folder size used a fresh private profile. Sort, view and thumbnail behavior followed application defaults. Treat the following as diagnostic timings.

On AC while charging (`balance_performance`), all 100 measured launches succeeded on Fedora 44 with a Core Ultra 5 125H, Btrfs/NVMe and AT-SPI. We tested Odyssey `09e2c57`, Dolphin 26.12.0, Nautilus 50.4, Thunar 4.20.9 and Nemo 6.6.3. Odyssey’s median first populated paint took 76.34 ms at 1,000 files and 78.46 ms at 100,000 files. Its slowest counts took 123.52 and 115.28 ms respectively.

The last three applications ran from extracted Fedora packages. Nautilus lacked its tag database resources, Thunar lacked its thumbnail service and Nemo could not save custom view metadata. The main process reports CPU at count and four seconds later, peak RSS and settled RSS. The session fields separately account for other readable processes still connected to the private bus, including the compositor. Proportional set size (PSS) divides shared pages among processes. A helper that exited early or never connected is absent. A missing baseline can leave helper CPU unknown.

For individual runs of Dolphin or Nautilus, repeat these commands with each folder size.

```sh
"$bench" --ready-desktop --files 100000 --dolphin "$(command -v dolphin)"
"$bench" --ready-desktop --files 100000 --nautilus "$(command -v nautilus)"
```

To measure 50 full-page jumps in Details, use a private display with default preferences. Point `ODYSSEY_BROWSE_FIXTURE` at a directory containing 100,000 visible empty files named `entry-000000` through `entry-099999`. Run the benchmark alone.

```sh
ODYSSEY_BROWSE_FIXTURE=/absolute/path/to/listing GIO_USE_VFS=local GSK_RENDERER=cairo \
  GTK_THEME=Adwaita GSETTINGS_BACKEND=memory GTK_A11Y=none GDK_DEBUG=no-portals \
  cargo test --release --locked --bin odyssey -- --ignored --exact tests::scroll::fifty_pages --test-threads=1 --nocapture
```

On AC power, ten alternating release pairs on Fedora 44 with GTK 4.22.5 and a Core Ultra 5 125H compared `daefaa1` with deferred local metadata reads during consecutive large jumps. Median process CPU fell **38.6%**, from 386.5 to 237.3 ms. Median elapsed time for 50 painted pages went from 820.3 to 821.5 ms. The median slowest frame went from 20.8 to 21.1 ms. CPU includes 250 ms of settling after the last page. All 20 runs checked the last page’s file sizes. The scrolling microbenchmark disables accessibility. The launch measurements use AT-SPI.

To verify live updates against a fresh scan after a burst of edits, run `cargo test --locked monitor_burst_matches_a_fresh_scan`.

For a first visit to a prepared directory, pass its known visible count. The benchmark opens the directory as supplied and records the first populated frame, observed count, CPU and RSS. It leaves the folder contents alone. The cache state depends on how you prepared the filesystem.

```sh
"$bench" --existing-folder /mnt/fixture/listing --files 100000 target/release/odyssey
```

For the sort measurements, add `--sorting` to the 100,000-file Odyssey command. The harness creates varied sparse files and checks the spoken header direction and the first reordered filename after each activation.

To reproduce the 256-file Trash timings, install GVfs and run this from the repository root. The test creates its own home, data directory and D-Bus session.

```sh
mkdir -p target
TMPDIR="$PWD/target" cargo test --release --locked trash::tests::measure_256_trash_and_restore -- --ignored --exact --nocapture
```

## Development checks

Run the directory tests without a graphical desktop or GTK development packages.

```sh
cargo test --locked -p odyssey-core
```

Shared versions and features live in `[workspace.dependencies]` in the root Cargo manifest. The core uses `rustix` at runtime and `tempfile` only in tests. For a dependency update, run `cargo update -p <crate>`, review the lockfile diff and inspect `cargo tree --locked -p odyssey-core -e normal,build` and `cargo tree --locked -p odyssey -e features`. With GTK installed and dependencies fetched, run `cargo test --locked --offline --test dependency_graph`. The workspace test checks for desktop libraries in the core and its build and test dependencies, changes to direct production dependencies and additional GTK, rustix or ZIP features. Review the size and launch impact before changing the [approved dependencies](tests/dependency_graph.rs).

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

To exercise native thumbnail rendering, install the preview tools described above and set `ODYSSEY_TEST_BWRAP=1`, `ODYSSEY_TEST_WORD=1` and `ODYSSEY_TEST_OFFICE=1` before running the private desktop checks. These enable real PDF, video, DOCX, PPTX and XLSX fixtures. The Office test creates disposable slides and a spreadsheet using a temporary LibreOffice profile. For timing the 10,000-note Starred filter, run the following separately.

```sh
ODYSSEY_NOTES_BENCH=1 cargo test --release --locked --bin odyssey filter_ten_thousand_notes -- --ignored --nocapture
```
