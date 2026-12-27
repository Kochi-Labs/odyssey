# Odyssey user guide

[Overview](../README.md) · [Installation](development.md) · [Appearance](#adjust-the-view) · [Split view](#compare-two-folders) · [Recovery](#review-an-interrupted-local-job) · [Archives](#archive-management)

Use disposable copies while testing. If an operation appears to have lost data, stop writing to both folders and preserve the originals, backups and recovery records.

## Browse a folder

Omit the path to open your home directory. Use **Back** (Alt+Left) or **Forward** (Alt+Right) to return to your previous position. Each tab remembers the focused item and scroll position for up to 128 visits. **Up** (Alt+Up) highlights the folder you just left. If an item disappeared or is hidden, Odyssey scrolls nearby without selecting a different file. **Places** lists Home and your personal folders. **Library** groups Recent, Starred and Trash. **Locations** lists File System, servers and mounted volumes. **Show hidden** (Ctrl+H) reveals dotfiles and entries named in a local folder’s `.hidden` file.

Press **F5** or **Ctrl+R**, or choose **View → Refresh Folder**, to reread the active folder. Refresh keeps the current filter and surviving selections. It also retries a folder that failed to open. Press **F1** or choose **View → Odyssey → Keyboard Shortcuts** to search commands by name or key.

Press **Ctrl+Shift+P** or choose **View → Odyssey → Find a Command…**. Type words such as `view gallery` or a shortcut such as `Ctrl+R`. Use the arrow keys and **Enter** to run a matching command in the active pane. **Escape** cancels. The list omits disabled actions and destructive commands. **F9** toggles the sidebar. A narrow window hides it automatically and restores it when space returns if you left it open. The **Details** and **Icons** buttons switch views directly in wider windows. The history button to the right of **View** opens **File Operations** (**Ctrl+J**). **Ctrl+Shift+O** opens a terminal in the current local folder.

### Starred, Recent and tags

Choose **Library → Recent** for GTK’s shared recent files or **Library → Starred** for Odyssey’s saved files and folders. Both open in the active pane and support Back, Forward, **Open**, **Show in Folder** and **Copy Location (URI)**. Right-click a file or folder to star it. In Starred, switch between **List** and **Icons**, toggle **Thumbnails**, or sort by location, name or rating. The parent folder helps distinguish items with the same name.

Right-click a Starred item for **Open With…**, **Properties**, **Tags & Rating…** and **Unstar**. Right-click inside a selection to edit tags or unstar several items together. Right-click outside the selection to act on that item alone. Unstarring keeps the files, tags and ratings. Select **Include unstarred items** to see notes on items without a star.

Select files or folders and use the **Tags** toolbar button to add a tag in place. Sidebar tags browse matching items. **All Tags…** shows items with at least one tag. **Manage Tags…** lets you customize the seven default tags and create your own names and colors. Renaming updates items and saved filters. Renaming to an existing name asks for confirmation before merging and keeps the destination color.

Open **Tags and Rating…** to add or remove tags and set a rating. A mixed checkbox means only part of the selection has that tag. You can enter up to 16 comma-separated tags of 64 characters each. Clear the tags and choose **Unrated** to remove the note. Folder edits affect only the selected folder by default. **Apply to Contents** adds its tags to existing files and subfolders while keeping their other tags and ratings. It skips symlinks and other filesystems, limits descent to 64 levels and reports failures. Stopping keeps completed edits.

Odyssey checks file identity before applying new notes. External drives need a creation timestamp. Network shares also need stable file and filesystem identifiers. A share that lacks these details can still have a location bookmark in Starred. Opening Starred does not fetch previews from remote URIs.

Use **Saved filters** to name a combination of an exact tag, minimum rating and inclusion of unstarred notes. Apply or remove a saved filter from the same menu. Only an explicit **Save** writes the criteria. Current filename and content terms stay out of the saved record. In the Starred search field, put filename terms before a multiword tag, for example `budget #New York`.

Odyssey stores these details privately under `$XDG_DATA_HOME/odyssey/starred`. New local notes use the device, inode and creation time to detect replacements. Older location-only records remain readable. Close older versions of Odyssey before editing. They cannot display the new record format. Back up this directory before downgrading. For verified local moves and folder renames, Odyssey records pending changes before moving the files. Reopening Starred retries recovery after an interruption. An unavailable destination can keep the library read-only until it returns. When restoring from Trash, Odyssey checks the original note against the restored file. A move that Odyssey cannot verify, including a copy to a different filesystem, may leave a note at the original location. Keep the original and any pending move record for manual recovery.

Odyssey honors the desktop GTK recent-history setting and private entries. For remote addresses with login details, query parameters or fragments, Recent shows the public location. **Open** uses the original link for that request. Odyssey skips saving these addresses in Recent and Starred. **Clear Recent History…** asks before clearing the shared GTK list for all applications. Starred references are stored in the user data directory and persist across launches.

### Sort and filter the current folder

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

## Create documents

In a local folder, right-click empty space and choose **New Document…**, or press **Ctrl+Alt+N**. Choose **Empty File** or a desktop template, enter a filename and press **Enter**. Odyssey keeps existing files intact and selects the new file when it appears.

To save copied text or a PNG screenshot, right-click the background of a writable local folder and choose **Paste as New File…**. Confirm the file format and name, then choose **Save**. Existing files are kept, and cancelling discards the staged data.

Only opening the New Document dialog reads the XDG Templates folder (by default `~/Templates`). It lists regular files in visible subfolders and skips hidden entries and links. **Empty File** is available even if templates are disabled or unavailable.

## Free space and selection size

The bottom of the sidebar shows **Total**, **Used** and **Free** space on the drive containing the current folder. The bar shows the fraction used. Reserved space can make Used plus Free less than Total. A dash means the figure is unavailable. The panel stays visible when you hide the status bar. It disappears in Recent, Starred, Trash and subfolder search results.

The status bar below each folder shows the item count and available space on that drive, for example **24 items, 82 GB available**. Selecting files changes the count to **3 of 24 selected**. Recent, Starred, Trash and subfolder searches show only the item count. **View → Show Status Bar** starts enabled and remembers your choice across windows and restarts.

Both displays share one background check when you navigate, return to a window, finish a file operation or change the folder’s contents. Press **F5** to update the figure after another app uses space elsewhere on the drive. An unknown reading is distinct from zero.

The path bar shows the size of selected regular files. Hover over the total for the exact byte count. A partial total excludes folders, links, special files or items Odyssey could not read. Use **Include folder contents** to count files inside selected folders, including hidden ones. Odyssey skips symbolic links. Toggle the button off or change the selection to cancel.

## Custom file actions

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

## Open in Terminal

In a build with `terminal-panel`, press **Ctrl+Shift+P** and choose **Terminal Panel** in a local folder. Each tab can run its own shell. Hiding it keeps the session alive. **Restart Here** starts a fresh shell in the active folder. **Ctrl+Shift+F6** returns focus to files.

Use **Ctrl++**, **Ctrl+-** and **Ctrl+0** or the panel controls to zoom the current terminal from 60% to 240% or reset its size. Paste review displays control and directional characters so you can inspect them before sending the original text to the shell. Terminal pastes above 64 KiB are rejected in full.

Right-click empty space in a local folder or a single folder row and choose **Open in Terminal**. Odyssey sets the working directory directly. Set `TERMINAL` to an executable name or path to override the desktop choice. Otherwise Odyssey tries `xdg-terminal-exec`. Without that helper it checks the desktop-specific and general `xdg-terminals.list` files in your user configuration for a simple terminal executable, then tries `x-terminal-emulator`. If the override is unavailable or Odyssey cannot find a default, choose a trusted executable for this launch or cancel. **Ctrl+Shift+O** uses the same settings. Odyssey never chooses a terminal solely because it is installed.

## Show in Folder from another app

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

## Create folders and rename items

Press **Ctrl+Shift+N** to create a folder or **F2** to rename one selected local item. Both commands are also available from the context menu. **Escape** cancels the edit. An occupied name leaves both items untouched. After success, Odyssey reveals and selects the resulting item.

For a regular file, choose **Change only the extension** to preview the full name. **Rename original** replaces the name, while **Save a copy** keeps both files. Both preserve the bytes. The extension can change which app opens a file. Use **Convert Image** ([#53](https://github.com/Kochi-Labs/odyssey/issues/53)) for image format conversion.

### Bulk Rename

Select several local items and press **F2** or choose **Bulk Rename…**. The preview updates as you type. Compare **Current name** with **New name** and check **Status**. Choose **Conflicts only** to see blocked rows or **Preview** to recheck immediately.

1. **Find and case** controls whether literal, case-sensitive replacement and case conversion affect the full name, the name without its final extension, or just the extension. Leave **Find** empty to skip replacement. Case conversion runs next.
2. **Number** adds a sequence before or after the name, or replaces the name. The sequence follows the selected rows in list order. Set the starting number, step, minimum digits and separator.
3. **Prefix** and **Suffix** surround the numbered name before its final extension. Dotted folder names stay together. Changing an extension leaves file contents intact.

For example, to turn `IMG_42.JPG` into `Trip-001-img_42.JPG`, choose **Name only**, **lowercase**, the prefix `Trip-`, **Before name**, and **3** digits. Keep the default start, step and separator.

The preview warns when more than 100 names will change. Undo keeps up to the last 100 successful renames in one folder. The count excludes names that stay the same.

**Rename** is available once all proposed names are valid and free. Swaps and chains that reuse a selected name require separate batches. Odyssey checks again before queuing. In **Operations**, cancel remaining items or open **View Errors** to see individual failures. Completed renames survive cancellation.

On filesystems without creation times, rename hard links to the same file in separate batches. If Odyssey cannot confirm the folder distinguishes uppercase and lowercase names, preview blocks targets that differ only by case. If a conflict appears during the operation, Odyssey reports it in **View Errors** and leaves the existing file intact.

## Open a path and pin folders

Click a folder in the path above the files to jump to it, or use **Tab** and **Enter** to follow a link. The **Parent Folders** arrow beside the path lists all ancestors, nearest first, including folders hidden by a narrow window. Use the arrow keys and **Enter** to choose one. **Alt+Left** returns to the original folder in one step.

Click the pencil beside the path or press **Ctrl+L**, enter an absolute local path or one starting with `~/`, then press **Enter**. Spaces are literal. **Escape** returns to the file list. A missing or unreadable folder leaves the current location and history intact. **Back** returns to the previous folder after a successful visit.

Open a folder and choose **Pin Folder** in the sidebar. Use the pencil beside a bookmark to rename or remove it. A missing target stays pinned so you can retry after reconnecting a drive. Odyssey saves local paths and remote bookmark addresses in `$XDG_CONFIG_HOME/odyssey/bookmarks.ini` (normally `~/.config/odyssey/bookmarks.ini`).

## Browse mounted volumes and network folders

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

### Work on a share

On a writable share, use **Ctrl+Shift+N** for a folder, **Ctrl+Alt+N** for an empty file and **F2** for a single rename. Odyssey checks the selection again before renaming, then reveals the server-confirmed name. If the server stops responding, check the refreshed folder before repeating the edit. **Properties** shows reported permissions. The permission editor appears only when the backend supports UNIX mode changes and supplies sufficient identity and access information. Remote modes with special bits are read-only. Odyssey rechecks the item before applying changes, then reads back the result. **Include folder contents** requests a recursive size calculation up to 512 folders, 100,000 entries and 32 levels. Access, capacity and change notifications depend on the server.

Use **Remove from Share…** to review removal. Server Trash and permanent deletion require explicit confirmation and sufficient identity and access information from the backend. Restore through the same account’s server Trash interface. Odyssey offers only actions supported by the entire selection. A failed Trash request never switches to deletion. After an uncertain reply, inspect the reported path before retrying. **Delete Permanently** requires its own confirmation and cannot be undone.

Use **Copy To**, drag between panes, or press **Ctrl+C** and **Ctrl+V**. **Operations** shows processed items, bytes streamed across the job and progress for the current file. Retries count bytes sent again. One transfer runs at a time. Its shared buffer grows from 4 KiB to at most 128 KiB as needed. Copies preserve names and file contents, with timestamps, ownership and permissions set by the destination. Folder copies include hidden files and empty folders. Links, special files and nesting beyond 64 levels stop the copy. Publication requires a rename without overwrite. At a conflict, compare the source and destination details. Choose **Skip**, **Keep Both** under a new name, or **Cancel** the remaining work. Completed items stay in place. Odyssey does not merge existing folders or replace files on a backend without a conditional commit.

Use **Cut** and **Paste**, or choose **Move Here**. Odyssey clears its cut clipboard only if every network item moved and the clipboard is still unchanged. A move can rename directly on the same mount when the backend supplies a stable identity and version. If it must copy across filesystems, Odyssey keeps the original and reports that in **Operations**. Verify the copy before deciding whether to remove the source.

**Pause** interrupts the current item. Reconnect and choose **Resume** or **Retry** in **Operations**. For a single file download with a known size and revision, Odyssey checks the source revision and verifies the saved bytes locally using SHA-256. It writes only the remaining bytes. Folders restart the current item. Completed items stay in place.

For a regular file uploaded from this computer to SFTP or SMB, Odyssey can resume when the server lets it read, seek and append to the partial file. It checks the local source and compares the bytes actually present on the server before sending the remainder. Odyssey reads back the completed upload if the server cannot identify the append stream or reports conflicting file versions when closing the upload. These checks use the same bounded transfer buffer and add network traffic. Some servers truncate a partial file when asked to append. If Odyssey detects this, it stops before writing the remainder. Choose **Restart Upload** to begin a new copy after verification or append fails. Odyssey leaves any previous partial file on the server. Other upload types restart the current item.

On seekable WebDAV streams with a strong HTTP entity tag, Odyssey seeks directly to the saved offset. For SFTP, SMB and other streams without that guarantee, Odyssey reads the saved portion from the server again and compares its SHA-256 checksum before continuing. These checks count toward bytes streamed while the file position stays fixed. A mismatch stops recovery even when the server reports the original size and timestamp.

After restarting Odyssey, open **Operations** to review interrupted items. Recovery requires your action and retries as a copy. A private `.odyssey-transfer-…` folder beside the destination holds the unfinished download. Checkpoints in `$XDG_STATE_HOME/odyssey/network` (default `~/.local/state/odyssey/network`) store the active item's addresses and metadata, plus the staging identity, byte offset and checksum for a resumable download. For resumable uploads, the checkpoint identifies the temporary file on the server. The displayed byte count is how much Odyssey sent, which can differ from how much the server saved. For downloads, Odyssey records progress every 8 MiB and on pause or connection loss. After a sudden exit, it downloads any bytes beyond the last checkpoint again. When a download resumes and appends new bytes, Odyssey also reads the completed local file once to check that it matches the downloaded content before publishing it. This check uses no extra network transfer. If the staging file was moved or edited, inspect it and the target before trying again.

For folder downloads to a local drive, Odyssey keeps a list of the items it creates in private staging. It checks this list before publishing the folder. After a cancellation or failure, cleanup removes only matching entries. A replacement, an unexpected file or a detected edit can leave a hidden `.odyssey-transfer-…` folder beside the destination. Inspect it before removing anything. The list uses a temporary file beyond 256 KiB and does not provide folder resume after a crash.

If the destination appeared during the interruption, Odyssey blocks replay. Compare the two locations and choose **Skip** for a completed item or **Discard** to forget the checkpoint and remaining queue. A changed source or damaged partial download may require a fresh selection. Server timestamps alone cannot identify every change made while a transfer is running.

Cancelled downloads release their local staging directory. An interrupted upload may leave a hidden `.odyssey-…` sibling. Inspect the path reported in **Operations** before removing it. Odyssey cannot safely delete a remote partial that another client may have replaced.

Applications with URI support can open a remote file directly. For a local-only application, choose a download folder or use **Working Copy** when the address includes an account and the server reports a size and revision. The private copy stays under `$XDG_DATA_HOME/odyssey/working-copies` (normally `~/.local/share/odyssey/working-copies`). Reopen the same address through **Open With** to recover edits, upload them under a separate name or remove the local copy. A changed original blocks upload.

## Browse in tabs

Press **Ctrl+T** to open the current location in a new tab. Use **Ctrl+Enter** on a selected folder to open it in a new tab, or middle-click the folder to open it in the background without changing your selection. Both commands are also in the folder's context menu.

Each tab keeps its own history, selection, filter and scroll position. **Ctrl+H** toggles hidden files only in the active pane.

- **Find a tab or pane** with **Ctrl+Shift+A** or **Tabs → Search Open Tabs**. Type a folder name, part of its path or a tab number. Both sides of a split appear separately. Use the arrow keys and **Enter** to switch, or **Escape** to cancel.
- **Jump directly** with **Alt+1** through **Alt+8**. **Alt+9** selects the last tab. Cycle with **Ctrl+Tab** and **Ctrl+Shift+Tab**, or **Ctrl+Page Down** and **Ctrl+Page Up**.
- **Reorder tabs** by dragging a tab or pressing **Ctrl+Shift+Page Up** or **Ctrl+Shift+Page Down**. Numbered shortcuts follow the visible order.
- **Close a tab** with a middle-click on its label, or close the active tab with **Ctrl+W**. Closing the last tab closes the window.

**Ctrl+Shift+T** or **Tabs → Reopen Closed Tab** restores the tab near its original position. A split tab returns with both locations and the previously focused pane. Each restored pane gets a fresh listing, its own Back and Forward history, filter and hidden-file setting. Column View reopens at the focused folder. Each window remembers up to ten closed tabs in memory. If a folder has disappeared, use **Up** or **Places** from the error view.

## Properties and preview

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

## Adjust the view

Open **View → Appearance…** or press **Ctrl+,**. Under **Color scheme**, choose **System**, **Light**, **Dark** or **Burgundy Lightning**. System follows your desktop by default. Burgundy Lightning pairs a dark cherry background with rose highlights and matching folders. If you already chose custom accent or folder colors, Odyssey keeps them. For matching colors, pick the Burgundy swatch in both **Accent** and **Default folder**, then click **Apply**.

Preview Classic, Lagoon, Grove, Plum, Dusk or **Glass**. Glass adds static gradients, translucent highlights and a tinted sidebar without requiring desktop blur or animation. Strong contrast takes precedence. Adjust the accent, default folder color and file pane background independently. Presets keep your System, Light or Dark choice and your accessibility settings. The preview shows an ordinary row and a selection. Try bold file names, larger text, row spacing, dividers, plain rows and stronger selection outlines before applying. Sidebar tint and reduced transitions are also available. The desktop’s reduced motion preference takes precedence. High contrast takes precedence over decorative backgrounds. **Apply** updates windows in the same process and saves the settings for future launches. **Reset** followed by **Apply** restores app defaults and keeps individual folder settings.

Right-click a local folder and choose **Customize Folder…** to change its color, pick a symbol or choose the background shown inside it. From inside a folder, use **View → Customize This Folder…**. **Use Appearance** follows the app background, while **Plain** keeps that folder plain even when the app uses a gradient. The return arrow in the color row follows the app's default folder color. **Reset** followed by **Apply** clears all three overrides.

Select up to 1,024 local folders and right-click **Customize Folders…** to edit them together. Changes to one property preserve the other properties, even when the selected folders have different symbols or colors. The selection must contain only readable folders, without symbolic links. Preferences use local path hashes under `$XDG_CONFIG_HOME/odyssey/views` and leave folder contents unchanged. If you move or rename a folder, the original path keeps its settings.

Open **View** with the keyboard or mouse. **Details** shows metadata beside each name. **Compact** gives each name the full row with a smaller icon and closer spacing. **Ctrl++** and **Ctrl+−** change icon size, and **Ctrl+0** restores the default size for the chosen layout. Switching layouts keeps the current folder, sort order and selection.

Drag the icon size slider at the bottom right or click its small and large icons to zoom the current pane. Hover over the slider to see the pixel size. Turn on **View → Show Status Bar** if the slider is hidden. Use **Ctrl+0** to return to normal size.

Right-click the toolbar or open **View → Customize Toolbar…** to show or hide navigation and search, add Up, Refresh or Quick Look, and reorder the file controls. The first enabled row appears farthest left. Smaller windows make room for the folder title by showing fewer controls. **View** and **More Actions** stay available.

In **Customize Toolbar**, focus an item and press **Alt+↑** or **Alt+↓** to move it. Focus stays with the item. Choose **Apply** to keep the layout or **Cancel** to discard the changes.

Right-click the sidebar or open **View → Customize Sidebar…** to choose Narrow, Standard or Wide and show or hide individual places, Tags and Drive Storage. Drive Storage shows the current filesystem’s total, used and free space. In RAM-backed folders such as a temporary folder on tmpfs, the sidebar shows **System Drive** capacity while the status bar keeps the current folder’s available space. These choices leave your bookmarks and files intact. **Apply** saves changes across windows and launches. **Reset** followed by **Apply** restores the defaults for the current dialog.

Choose **View → Icon Layout…** or press **Ctrl+Shift+J** to set the base icon size (48–112 px), grid spacing and number of filename lines (1–3). **Apply** updates all open icon views and saves your choices. Each pane keeps its zoom offset. **Reset** followed by **Apply** restores 72 px icons, Standard spacing and two lines. Hover over a shortened name to read it in full.

Set the mode and zoom, then choose **View → View Defaults → Use as Default View** for new windows and folder visits. **Save View for This Folder** saves a separate choice for the current local folder. **Reset Folder to Default** removes that choice and applies the current default. Other open windows keep their current view until you change folders.

Odyssey stores these choices under `$XDG_CONFIG_HOME/odyssey/views` (normally `~/.config/odyssey/views`). The saved format is `v1 <mode> <zoom>`. The [view definitions](../src/files/view.rs) supply the same mode keys for menu actions and saved settings (`details`, `compact`, `icons`, `gallery`). Zoom steps range from `-1` to `4`, with `0` for normal size. Folder settings use a hash of the local path, so a renamed folder uses the default at its new path. Missing, unreadable or unsupported settings fall back to the default. Image thumbnails remain a temporary choice.

Choose **View → Details Columns…** to show or hide Size, Modified and Type. Use **Tab** to reach each checkbox and width field, **Space** to toggle a column and the arrow keys to adjust its width. Name fills the remaining space. Widths adapt to narrower windows, returning to your choices when space permits. If the active sort column is hidden, Name shows the sort field and direction.

Trash has its own column choices. **Date Deleted** shows when the item entered Trash and sorts by that timestamp. **Original Location** shows its former parent folder, so entries with the same name can be distinguished. A dash means the information is unavailable. Leaving a Trash view sorted by deletion date resets the order to Name.

Choose **View → Icons** for automatic thumbnails. Turn off **View → File Thumbnails** for themed icons. Local JPEGs and non-interlaced, static PNGs can produce thumbnails up to 32 million source pixels and 32 MiB per file. Thumbnails stay within 128 pixels per edge. Choose **Remote Thumbnails (1 MiB each)** separately for a network folder. That choice resets when you change folders or the connection becomes unavailable. Odyssey keeps remote images out of the thumbnail cache.

Reads start when a file enters the viewport. Scrolling away or switching off thumbnails cancels work that no visible tile needs. Two background workers share duplicate local requests. The in-memory cache keeps up to 96 recently used local results, including failed decodes of malformed images. Each thumbnail is at most 128 × 128 pixels, for up to 6 MiB of cached pixel data. Unreadable or unsupported files keep their themed icons.

For local documents and videos, Odyssey checks the freedesktop thumbnail cache first. On a miss, it renders only visible items after a short delay. It runs one automatic renderer at a time and shares up to 16 recent results across directories and Gallery (at most 768 KiB of additional pixels). It does not write to the desktop thumbnail cache.

Automatic rendering requires Bubblewrap with user namespaces. Install Poppler’s `pdftocairo` for PDFs and FFmpeg for video. If the opening frame is nearly black, Odyssey tries one second into the video. Office previews need Poppler and the relevant LibreOffice component, Writer for DOC and DOCX, Impress for PPTX or Calc for XLSX. A temporary profile exports the first page. Each rendering request has a five-second limit. Office files larger than 32 MiB and files that cannot be rendered safely keep their file icons.

Odyssey also saves expensive local previews and thumbnails of images at least 256 KiB in a private disk cache on supported local filesystems. The default cap is 64 MiB. Old entries are replaced automatically as slots fill. Set `ODYSSEY_THUMBNAIL_CACHE_MIB=0` to disable disk caching or set a limit up to 4096 MiB. **View → Clear Thumbnail Cache…** clears Odyssey’s saved thumbnails and leaves original files and the desktop cache alone.

With the previous opt-in default on GTK 4.18.6 under Xvfb, a launch with 100,000 PNG filenames (50,000 hard links to each of two files) produced zero inotify access events on either file through 500 ms after the first populated frame. Opening **Icons** kept the count at zero for another 800 ms. Enabling **Image Thumbnails** generated an access event within 800 ms.

## Browse images in Gallery

Select an image and choose **View → Gallery**. The large preview follows the selection. Click a thumbnail or press **Left** or **Right** to move along the filmstrip in the current sort order. Zoom changes the thumbnail size. Choose **View → Details** to return with the same selection.

Gallery uses the same image formats, size limits and image controls as Preview. The filmstrip shows local thumbnails automatically. For a network image, choose **Load Remote Preview** to read the selected file. Other entries keep their place in the strip and show a message when selected. Leaving Gallery releases the large image and keeps your separate **File Thumbnails** choice for Icons.

## Compare two folders

To keep a source folder visible while browsing a subfolder, select the subfolder and press **Ctrl+Alt+Enter** or choose **Open Folder in Other Pane**. Odyssey creates a split if needed, then focuses the destination. In an existing split, use **Alt+Left** in the destination pane to return to its previous location.

Press **F3** or choose **Tabs → Split View** to open a second pane at the current folder. The panes stack in narrow windows and return side by side when you widen the window. Click a pane or press **F6** to switch. The highlighted heading and line above the active pane show where toolbar buttons and file shortcuts apply. Each pane keeps its own selection, filter and navigation history.

Drag files to the other pane and choose **Copy Here** or **Move Here**. When names collide, local transfers open a review. For a network conflict, open **Operations → Review…**. Press **F3** again to keep the active pane, or **F4** to browse its folder in Column View. Transfers continue in **Operations** after you close a pane.

For two different local folders, choose **More Actions → Panes → Compare Folders…** or press **Ctrl+Shift+P** and search for **Compare Folders**. The scan includes hidden files in shared subfolders. By default it compares file sizes and modification times. Select **Verify file contents when sizes match** for a byte comparison. You can cancel the scan.

Review the directions and total bytes before choosing **Copy Selected**. Select individual files, one direction, or **Both ways**. Only missing regular files in existing folders are eligible. Odyssey rechecks the source version and destination folder in the copy queue. An occupied name always stays untouched. Compare again to see what remains.

The preview shows the total number and size of eligible files. Use **Previous page** and **Next page** to review up to 100 choices at a time. Direction buttons apply to the current page. Clear the selection before changing pages or copy this batch and compare again. No files are selected by default.

The scanner uses private temporary storage for large comparisons. It stops at 2,000,000 combined entries, 100,000 shared folder pairs or 512 MiB of saved choices. It skips folders below 48 levels and lists up to 500 exclusions. Links, special files, missing folders, conflicts and unsupported destinations require manual review. This operation never deletes files or replaces existing copies.

## Synchronize folders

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

## Browse a folder hierarchy

Press **F4** or choose **Tabs → Column View**. Selecting a folder shows its contents to the right. Press **Right** to enter it and **Left** to return to the previous column. Each column keeps its selection. Selecting a sibling replaces the columns to its right. The highlighted heading identifies which folder the toolbar and file commands act on.

Each tab keeps up to three columns open. **Back** and **Up** can return to earlier folders. A directory symlink requires an explicit **Right** or double-click. An unavailable folder displays an error in its column. Press **F4** again to keep browsing the focused folder and release the other columns.

## Open With

Right-click a single regular file or press **Shift+F10** or **Menu** on its row, then choose **Open With…**. Select an installed application and press **Open** for this launch only. Cancelling keeps the file closed. **Open** still uses your desktop default.

For several regular documents, choose **Open** or press **Enter**. Each uses its own default application. If the selection includes folders, links or other non-regular entries, nothing opens. Odyssey asks before opening more than five documents and limits each batch to 100. It reports any files it could not open and keeps the selection.

## Open another window

Use **Tabs → New Window** (**Ctrl+N**) to open the current location in a new window. To open one selected folder instead, right-click it and choose **Open Folder in New Window** or press **Ctrl+Shift+Enter**. Each window keeps its own history, selection, focus and scroll position. File jobs continue when you close the window that started them. Check **Operations** (**Ctrl+J**) in any window.

## Browse a folder tree

Choose **View → Folder Tree** or right-click the sidebar and choose **Folder Tree** to switch between shortcuts and a tree. The tree starts with the current local folder, its parent, Home and the filesystem root, omitting duplicates. Press **Right** to expand one level and **Left** to collapse it. Use **Up** and **Down** to select a row, then **Enter** to visit that location. **Back** returns to your previous folder.

Each expansion respects the current **Show hidden** setting and skips symbolic links. Collapse and reopen a branch to refresh it.

## Convert a JPEG to PNG

Right-click one local JPEG and choose **Convert Image → PNG**. Odyssey checks the file contents and previews the output name. **Save a copy** creates `photo.png` alongside `photo.jpg` by default. Edit the name to save another copy. Overwriting an existing file always requires separate permission.

**Replace original** asks you to confirm both paths. Odyssey writes a temporary PNG, decodes it to check its dimensions, publishes it, then checks that the original is unchanged before moving it to Trash. If that last step fails, both files remain. Use **Operations** (**Ctrl+J**) to cancel a conversion or review errors.

Conversion accepts JPEG files up to 8 MiB and 8 million pixels. PNG preserves the displayed orientation and dimensions and adds no compression loss. The result stays opaque. Camera, location and other embedded metadata are discarded.

## Sort the file list

Click **Name**, **Size** or **Modified**, or focus the header with **Tab** and press **Enter** or **Space**. New windows open in ascending name order. Select **Size** to see the largest files first or **Modified** to see the newest entries first. Activate the same header again to reverse it. An arrow shows the active direction and the button’s accessible name announces it.

The order follows you as you navigate in that window. Folders stay first in either direction. Within each group, unavailable values come last and equal sizes or timestamps use ascending filename order. Size compares file bytes and Modified compares timestamps, including fractions of a second when the filesystem supplies them.

## Group a folder

Choose **View → Group By**. Each heading keeps the current sort order beneath it. The arrow keys, **Shift** selection, **Ctrl+A** and file actions work across headings.

- **Kind** uses the file type and name. **Unknown** covers unrecognized files.
- **Extension** uses the last suffix and ignores case. `photo.JPG` and `scan.jpg` appear together. Folders stay separate, and `.env` and unsuffixed names appear under **No extension**.
- **Modified Date** groups by local calendar day. **Month modified** groups by month and year. The newest dates come first and unavailable timestamps appear under **Unknown**.
- **Related formats** puts `cover.jpg`, `cover.png` and `cover.svg` under **cover**. Unmatched files go under **Other files**. This uses filenames only and leaves the files in place.

Odyssey remembers grouping automatically for each local folder in `$XDG_CONFIG_HOME/odyssey/views/groups`. Choose **None** to clear that folder’s grouping and return to the flat list. Grouping in Trash and remote locations lasts for the current visit.

## Trash and restore

Odyssey checks which local items you selected before queuing a move to Trash. Failure to capture the selection stops submission. A file replaced while waiting is refused when the worker checks it again. The final desktop Trash call uses the path, so avoid editing these names during removal.

With the file list focused, select files or folders and press **Delete** or choose **Move to Trash**. This also works for partial downloads. Failed items stay at their source and appear under **Operations** (**Ctrl+J**). Odyssey has no permanent-delete fallback.

Open **Library → Trash**, select items, then choose **Restore** from the context menu (**Shift+F10** from the keyboard). Hover over a name to see its original path when two entries look alike. If another item occupies the destination, choose **Keep in Trash** or enter a different filename to restore alongside it. Odyssey attempts the rest of the batch before asking about conflicts.

For one item, choose **Restore To…** to pick another local folder on the same filesystem, including when its original folder has been removed. The chooser shows the original filename. If that name is occupied, you can keep the item in Trash or rename it in the chosen folder.

In **Library → Trash**, select items and choose **Delete Permanently…**, or right-click empty space and choose **Empty Trash…**. Empty Trash includes hidden entries and items omitted by filters. Review the count before confirming. Items arriving afterward stay in Trash. Check **Operations → View Errors** for items that could not be removed. Permanent deletion cannot be undone. Odyssey verifies the captured file and its Trash record before deletion. If another operation prevents returning them to Trash, View Errors shows the private recovery directory on that volume.

Odyssey uses the desktop’s Trash locations and recorded original paths. Restore publishes each file, folder or symlink with a single no-overwrite rename. A missing original parent, inaccessible volume or unsupported move leaves the item in Trash. [Desktop Trash specification](https://specifications.freedesktop.org/trash/latest/) · [GIO Trash](https://docs.gtk.org/gio/method.File.trash.html) · [GVfs restore implementation](https://github.com/GNOME/gvfs/blob/master/daemon/trashlib/trashitem.c)

Opening Trash starts its GVfs monitor on demand. Additions and removals refresh the affected rows. Ordinary folder entries use the existing compact filename storage, and the Trash view shares the file-operation worker used for copies.

When a restore reaches the worker, it checks the selected file and its Trash record. A download can keep writing through an open file descriptor and still be restored. If another file manager has already restored the item and reused its Trash name, Odyssey reports the stale selection.

## Undo and redo file operations

Copy a regular file, rename the copy, then undo the rename and undo the copy. Odyssey follows its own verified rename through both steps and still refuses an independently edited copy.

Press **Ctrl+Z** to review Undo or **Ctrl+Shift+Z** to review Redo. You can also open **Operations** (**Ctrl+J**) when the queue is idle. Check the paths before confirming. In a text field these shortcuts apply to the text. The history is shared across Odyssey windows and lasts until the app exits.

| Operation | What Undo does |
| --- | --- |
| Change local permissions | Restores the previous mode after confirming the file identity and recorded metadata. Redo reapplies the edit. |
| New Folder on a supported local filesystem | Moves the empty folder to Trash. Redo restores the same directory and refuses to replace another item. |
| Rename or Bulk Rename | Restores the previous names in reverse order. Redo reapplies them in the original order. |
| Queued local copy or Duplicate of a regular file | Moves the unchanged copy to Trash. Redo restores that copy without reading the source again. |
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

## Background file operations

Press **Ctrl+J** to open **File Operations**. Running work appears first. Check **Needs attention** for incomplete jobs and **Queued** for work waiting to start. Expand **Completed** to see successful local jobs. The number next to **Completed** counts jobs, so copying a group of files in one operation counts once.

For a batch, the progress bar counts selected items processed, including failures and skips. The text shows successful items separately. For a single item, the bar tracks the current file when its byte length is known.

Choose an action beside the transfer it affects. Local jobs support cancellation. Network transfers can also offer pause and resume. **Undo** and **Redo** appear when available. Choose **History…** to review the session.

For a finished local copy job, **Operations** shows its destination and failed count. After fixing the destination, choose **Retry Failed** to start a new job for those paths. If you cancel during a copy, **Retry Interrupted Item** restarts that item from the beginning. If earlier items also failed, **Retry Failed and Interrupted** includes them in the same attempt. The skipped count tells you how many unstarted items to select again. Each attempt keeps its own errors. Select the item again if its identity, size or timestamps changed or the original source was unavailable. For a folder, Retry checks the selected folder itself and copies its current children. Select the destination again if Odyssey could not open it on the first attempt or its identity changed.

Select files or folders, press **Ctrl+C** to copy or **Ctrl+X** to cut, then open the destination and press **Ctrl+V** to paste. The same commands are in the context menu. You can also drag a selection onto a folder or drop it in the current folder, then choose **Copy Here** or **Move Here**. Odyssey accepts local and supported network file URIs and the GNOME copied-files clipboard format. See [Work on a share](#work-on-a-share) for move and conflict handling.

To work in the same folder, select local files, folders or symbolic links and right-click or press **Shift+F10**. Choose **Duplicate** or press **Ctrl+D** in the file view for an independent copy or **Create Symbolic Link** for a relative link to each selected name. Review the generated names before confirming. For example, if `Copy of notes.txt` is taken, the preview offers `Copy 2 of notes.txt`. A name taken after the preview is skipped and reported in **Operations**. Duplicating a symbolic link copies the link itself, including a broken link.

**Duplicate** warns before you confirm if you select folders, symbolic links or more than 100 items. Undo covers up to 100 unchanged regular files. Check **Operations** (**Ctrl+J**) for the number excluded from Undo. Odyssey leaves edited duplicates in place.

For a single symbolic link, **Show Target** opens its containing folder and selects the resolved target without launching it. Relative targets are resolved from the link’s folder. A missing target or loop leaves the current folder open and displays the error in the status bar.

For a destination picker, select files or folders and choose **Copy Files To…** or **Move Files To…** from the context menu or Share. To paste directly into a single folder without opening it, right-click it and choose **Paste Into Folder**. **Ctrl+V** still pastes into the current folder. Press **Ctrl+J** or open **Operations** to see the destination, progress and any per-file errors. You can navigate away and return while the job continues.

### Local copy and move behavior

Cross-drive moves refuse to enter nested mounts, including bind mounts on the same filesystem. Within one moved folder tree, Odyssey preserves ordinary read, write and execute permissions and links between regular files. If it cannot preserve these during staging, it stops before publishing the tree. This guarantee excludes separately selected top-level items, ownership, ACLs and extended attributes.

When an interactive transfer encounters a name collision, compare the source and destination. Choose **Skip**, **Keep Both**, **Use New Name** or **Cancel Batch**. If a network source has no version information, skip or cancel and select it again. Repeat Skip or Keep Both for matching pairs of item types in that batch. Skipped items stay out of local **Retry Failed**. If copying under a different name fails, select the item again. For a cross-drive move under a new name, copy first and verify the destination. Existing folders are never merged by this dialog.

The local copy worker opens the destination folder once per batch. Each regular file uses that same directory handle for the conflict check, staging and publication. Copies of local regular files keep the source modification time to the precision supported by the destination filesystem. Before publication, the worker verifies the byte count for nonzero source sizes and checks the open source again for changes to its size or modification time. If this check or setting the modification time fails, Operations reports the error and the file stays unpublished. These checks depend on filesystem timestamp precision and do not lock out other writers.

Jobs run in submission order. Cancelling a queued job skips it entirely. Cancelling a running job keeps copies already published, discards the unfinished copy and skips the remaining files. If a name becomes occupied after review, publication fails without overwriting it. Folder copies include hidden items and preserve symlinks without following them. A special file, a folder nested more than 256 levels deep or a destination inside the source prevents publication of that tree. A finished job stays in Operations until you dismiss it.

Odyssey publishes each complete file or tree atomically. A move on the same filesystem uses a single rename. Across filesystems, Odyssey checks for source changes and publishes the staged copy before removing the original entries. Cancellation before publication leaves the source intact. On filesystems that require a named temporary file, the destination must allow Odyssey to protect the staging area from other writers. If it cannot, the operation reports the error for that file.

For a local folder copy, Odyssey records the identities of the items it creates before publishing the tree. It checks these records against the staged folder and rejects missing, replaced or unexpected entries. A cross-volume move checks the published tree again before removing any source items. Keep both locations available until Operations finishes.

The worker walks the destination with a stack of open directories. The new staging log spills to a temporary file above 256 KiB. It contains filenames and file metadata for the active operation. The separate source list for cross-volume moves still grows with the number of entries. This log is temporary and cannot resume a transfer after a restart.

When cleanup cannot verify an item, it can leave a hidden staging folder behind. Inspect both locations before retrying or removing anything manually. A crash before publication can leave private temporary files. A crash after publication can leave both copies. Identity checks and filesystem changes happen in separate system calls. They cannot detect every edit that preserves file size. Leave active staging folders alone.

The Rust queue starts a single worker on demand and releases it when the queue drains. Selected files share one buffer of raw filenames until the worker needs their paths. The progress panel is created on first use and subscribes to changes only while visible. The design draws on Arke’s operation queue, KDE’s separation of jobs from progress views, and Nautilus’s coalesced progress signals. [Arke](https://github.com/Koimsurai/Arke#features) · [KDE KJob](https://api.kde.org/kjob.html) · [Nautilus progress implementation](https://github.com/GNOME/nautilus/blob/main/src/nautilus-progress-info.c)

## Review an interrupted local job

Open **Operations** with **Ctrl+J**, select **Operation settings** (the gear) and enable **Keep interruption records** to save the active item and a limited preview of upcoming paths for a queued local copy, move, bulk rename or move to Trash. The setting is off by default. It takes effect when the next supported job starts. It adds writes for each item and saves local paths. The network transfer checkpoints described above work independently.

The review saves up to 32 upcoming items within an 8 KiB limit, including proposed names for bulk renames. Long paths or identity records can reduce this number. The panel shows how much of the remaining selection was recorded. These paths are reminders for manual review and cannot authorize a replay. Ordinary records cover unexpected process exits and may be lost in a power failure.

For a **Cross-drive move** interrupted around publication, inspect the original, destination and staging folder. **Check locations** compares the two parent folders and the two root entries with the saved identifiers. For regular files, choose **Compare file contents** after the locations match. Odyssey reads both files and reports whether their bytes match. You can cancel this check. It leaves the originals and the recovery record in place. If the locations match and cleanup has not started, **Keep Both** rechecks the locations and clears only the record. **Decide Later** leaves it available. If cleanup started, inspect individual files on both drives because some originals may already have been removed. Recovery never deletes an original to finish the move.

After an unexpected exit, the warning icon on **File Operations** indicates that there are records to check. The startup check stops at the first readable, valid record. Open **Operations** to load the review list. New records show a selectable batch ID and the item’s position, so you can match separate cross-drive move records to the same job after a restart. Older records have no batch ID. An ID alone cannot authorize a retry. Expand a row to see the source, requested destination, total item count and the number of earlier successes and the combined count of failures and skips. The row also shows the recorded result for the current item and how many items followed it in the queue. **Completed** means the worker reported success. A failure or interruption can leave partial changes. If Odyssey exited before recording the result, it shows **Current item result unknown** even if the file was already published. Inspect both locations and Trash where applicable. Only retry items you have verified still need work. **Dismiss record** removes the record and leaves your files alone. Disabling the preference leaves existing records available.

Only copies with an unknown result and a verified regular file can offer a restart. Completed and failed items stay review-only, even if a destination later disappears. To start over, expand an eligible record and choose **Restart copy from beginning**. This queues a complete new copy. It checks the source version and destination folder again and refuses to overwrite an existing name. Inspect the result in Operations before dismissing the old record. Restart never removes the original, reuses a partial copy or continues the rest of the selection.

This action requires a recorded copy with both filesystems recognized as ext-family, Btrfs or tmpfs and creation timestamps available for the opened file and destination folder. The record includes device and inode numbers, timestamps and file size. These metadata checks cannot prove content integrity. Older records, moves, folders, links, renames, Trash and copies interrupted before verification remain review-only.

The worker uses a private file under `$XDG_STATE_HOME/odyssey/local` (default `~/.local/state/odyssey/local`). Its two alternating slots hold up to 16 KiB each. They may retain bytes from previous paths and metadata in the same job. They contain no file contents. Another instance skips locked files. Normal completion or cancellation removes the record. Operations shows up to 32 unlocked records at a time. Dismissing an entry refreshes the list. If a record cannot be kept, ordinary jobs can continue and Operations reports the problem. A cross-drive move with recording enabled stops before publication if it cannot save the checkpoint. Copying a folder that holds the state directory can include previously saved records.

Older versions can skip records with a completed or failed result. Reopen those records with the current version. This covers a process exit. A power failure can lose the last writes. The record does not contain the remaining queue, a resumable byte offset or persistent Undo history. Odyssey never automatically repeats a local action from a record.

## Find identical files

In a local folder, right-click the background and choose **Find Identical Files…**. Select **Include subfolders** to scan descendants, then choose **Scan**. The scan includes hidden regular files, skips symbolic links and counts hard links to the same file once. Groups show each path and file size. Choose **Reveal in Folder** to select a result. **Cancel Scan** stops the worker.

## Search subfolders

Turn on **Subfolders** or press **Ctrl+Shift+F**. Matches appear in the active pane with their parent paths. Press **Down** to focus the results. Press **Enter** to reveal the selected result, double-click it or choose **Show in Folder**. **Cancel** stops the walk and keeps the matches found so far. **Ctrl+F** applies the same query and options to the current folder. **Escape** returns to the unfiltered folder.

Local search respects **Show hidden**, including each folder’s `.hidden` list. It skips inaccessible items and never descends into directory symlinks. A files-only search still traverses folders. If a share goes offline, Odyssey exits recursive search and drops its results. Press **F5** to retry the folder listing.

In both scopes, the default search uses Unicode case folding. For example, `ss` matches `Straße`. Odyssey prepares the matcher once per query and reuses it across filenames. By default, search reads names and item types without inspecting file contents.

For a local **Subfolders** search, type a literal phrase into **Containing text**. Leave the name blank to search all eligible files, or combine it with the filename filters. **Match case** applies to both fields. A query can contain up to 4 KiB of text. The worker scans regular UTF-8 files up to 8 MiB using 32 KiB reads. The default search saves no index. It skips binary files, links, nested mounts and folders whose hidden-name list cannot be read safely. A mounted filesystem opened as a native path counts as local. **Ctrl+F** returns to the current folder and drops the content filter.

In local **Subfolders** searches, use **Exact tag** and **Minimum rating** alone or together with the name and content filters. Odyssey reads the library once on a worker, then checks matching file identities. Location-only legacy entries are still visible in Starred. The worker uses a 16 MiB budget for matching records. When that fills, it looks up additional candidates individually so the filter can still return matches.

With `content-index` enabled, use **Text index → Build or refresh index** to prioritize likely matches in the current local tree. Only an explicit request builds the index. **Pause** and **Resume** work between files. Cancelling preserves the previous snapshot if exclusions are unchanged. The scan still verifies every eligible file. A query with fewer than three folded characters or an unavailable index falls back to ordinary scanning. Hidden items, folders below dot-prefixed directories, and Odyssey’s own configuration, cache, data and state directories are excluded from indexing. The private cache under `$XDG_CACHE_HOME/odyssey/content-v1` stores potentially sensitive text fragments and is limited to 512 MiB across roots. Use **Delete index** in the same folder to remove its snapshot. Rebuild after changes for better hints.

If Odyssey cannot read the exclusions from an existing index, rebuilding is disabled. You can still search live files. Before using **Delete index**, save any exclusion list you can recover. Re-enter exclusions before building a new index.

In **Text index**, list excluded files or folders as relative paths, one per line. These exclusions affect the saved hints. Explicit live searches still check eligible files. Changing exclusions removes the old snapshot before rebuilding, including when the replacement is cancelled. Indexing yields more often during other CPU-intensive Odyssey work, under system CPU or I/O pressure, and in low-power mode. Use **Other text indexes** to remove a snapshot for a folder that is unavailable. Older snapshots can be identified by cache filename.

## Archive management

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

## Which file actions are available

A supported share can stay readable after it becomes read-only. You can still copy files from it. Cut, rename and paste into the share are disabled. A stale listing must be refreshed before acting on it. Archive contents are read-only. Extract selected entries to work on local copies.

Odyssey rechecks the destination after a confirmation dialog. If a share denies a direct rename, a supported copy can still finish while leaving the original in place. Check Operations for the outcome. Local file permissions are enforced when the worker opens or publishes the item.

The [shared Rust policy](../crates/odyssey-core/src/backend.rs) uses the current folder state without fetching more metadata for each row. [Directory](../src/directory/listing.rs) owns cancellation and publishes local and remote listings. [Visible rows](../src/files.rs) request metadata, [previews](../src/inspect/preview.rs) own cancellable reads, and the [archive browser](../src/archive/browse.rs) validates the enclosing file. [Local](../src/transfer.rs) and [remote](../src/network/copy.rs) workers check actual permissions and identity before committing a transfer.
