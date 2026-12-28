# Odyssey for Windows — 1.0.0-rc.4

This standalone Rust workspace builds the custom Odyssey window. The root Linux workspace does not depend on this crate. Windows settings and recovery records live under `%LOCALAPPDATA%\Odyssey`. No installer or default file manager change is required. Use disposable data while testing.

## Open the app

Run the portable executable with an optional folder argument. Pass `--shell` before the path to open the previous Windows Shell interface. Close Odyssey and run your previous executable to roll back. Keep the Odyssey application data directory while there are unresolved operations.

| Task | Control |
| --- | --- |
| Find and run a command, browse shortcuts | Ctrl+Shift+P, F1 |
| Grid, list, columns, gallery | Ctrl+1 through Ctrl+4 |
| Location, current folder filter | Ctrl+L, Ctrl+F |
| Search options and saved filters | Alt+Down in the search field or Sort → Search options |
| Search subfolders or text | Type a filter and press Ctrl+Enter or Ctrl+Shift+Enter |
| Preview, rename, new folder | Space, F2, Ctrl+Shift+N |
| Select several | Drag from blank space, Shift or Ctrl+click |
| Open, close or cycle tabs | Ctrl+T, Ctrl+W, Ctrl+Tab |
| Jump to a tab | Alt+1 through Alt+8, Alt+9 for the last tab |
| Toggle split view or switch panes | F3, F6 |
| Open a selected folder in the other pane | Ctrl+Alt+Enter |
| Toggle Columns, enter a selected folder or go up | F4, Right, Left |
| Toggle sidebar or open compact places menu | F9 |
| Adjust the active pane’s icon size | Drag the footer slider, Ctrl+mouse wheel, Ctrl+Plus or Ctrl+Minus. Ctrl+0 resets it |
| Refresh | F5 or Ctrl+R |
| Compare top-level files | Open two panes and choose Compare folders from More |
| Trash, undo, redo | Delete, Ctrl+Z, Ctrl+Y or Ctrl+Shift+Z |
| Per-tab command panel | Ctrl+backtick to show or hide it, Ctrl+Shift+F6 to switch focus, Ctrl+Shift+O for an external terminal |
| Customize local folders | Select folders and right-click → Customize folders, or More → View → Customize this folder |
| Customize toolbar buttons | More → View → Customize toolbar |
| Action packs | More → Applications → Manage action packs. Select files and right-click → Custom actions to run |
| Copy one file with resume | Right-click → Copy or resume to… and choose a local destination |
| Browse a supported archive | Right-click → Show archive contents. Type to filter, use the arrow keys and press Enter to inspect a name |
| Operations and interruption review | Ctrl+J |
| Build or rebuild the current name index | Ctrl+Shift+I |
| Query an existing name index | Ctrl+I |
| Batch rename | Select several items, press F2, enter a prefix and review the numbered names |
| Index exclusions and removal | More → Search index |
| Save or forget this folder’s view and filter | More menu |
| Themes, motion, status bar and language | More menu |
| Choose or manage an approved program | More → Choose custom app or Manage custom app |
| Map and disconnect drives | More menu |
| Local playback | Right-click a supported file → Play media. Use More to pause, resume or stop |

Comparison can copy missing ordinary files from left to right after confirmation. It skips subdirectories. Interrupted jobs are review records only. Check both locations before retrying. This window keeps receipts for Trash, supported local renames, numbered batch renames, creation of empty folders, verified single-file moves and eligible local copies up to 16 MiB. Review the confirmation before reversing a change. Merged transfers and outputs without a receipt cannot be undone automatically. Windows uses Recycle Bin item receipts. Wine uses private recovery directories inside the Wine profile, on the same volume only.

New profiles start in the icon grid. Previously saved views are retained. In compact windows, use More → View to change modes. Scroll inside the sidebar to reach additional locations or tags. Gallery shows a horizontal strip and follows keyboard selection. Columns shows up to three ancestors beside the active folder. It retains at most six snapshots within a 4 MiB listing budget. A saved folder layout includes zoom and filter options.

Search supports contains, starts with, ends with, exact names, wildcard patterns, extensions such as `jpg, .png, tar.gz`, fuzzy matching and bounded Rust regular expressions. Choose the type and case setting separately. Reparse points are grouped with symbolic links. Use live search for links. Content search always treats the query literally. Each pane can keep up to 12 filters until it closes. Save a folder layout explicitly to keep its current filter after restarting.

The command panel starts a local cmd.exe session on demand. It uses redirected streams with bounded scrollback. Enter runs the typed command with your Windows permissions. Use the external terminal for interactive console programs. Hiding the panel preserves the session. Closing the panel or tab ends it.

## Files and privacy

- Ctrl+J shows running work and queued transfers. Each window accepts up to 12 waiting transfers of up to 256 sources each. The queue checks file and destination identities again before starting. Queued transfers are held in memory. Interrupted operation records are for review. Recheck both paths before retrying a move. Archive a record only after resolving it.
- Copy or resume to… transfers one regular file’s contents to a local directory. After a pause, choose the same file and destination. Odyssey checks the source identity and saved prefix, verifies the result with SHA-256, and refuses to replace an existing file. This mode does not preserve ACLs, alternate streams or filesystem metadata. For ordinary transfers, use Copy and Paste.
- ZIP, TAR, TAR.GZ and TAR.XZ creation, listing and extraction support cancellation. TGZ and TXZ are also recognized for reading. Use an empty destination. Links, special entries, duplicates and unsafe paths are rejected. Limits include 20,000 entries, 64 levels, 2 MiB of names and 8 GiB of unpacked data.
- Recursive search and indexing support cancellation. Rebuild the name index after renaming files, adding files or changing exclusions. Each index is an opt-in local snapshot limited to 250,000 names and 32 MiB. The index contains paths. Remove it through the Search index menu. Live search works independently.
- Connect to Server accepts UNC, SMB, secure WebDAV and SFTP addresses. Odyssey converts these to Windows paths. Access depends on the installed provider and its authentication UI. See [WebDAV paths](https://learn.microsoft.com/en-us/answers/questions/642528/how-to-download-ev-archived-files-from-sharepoint) and [SSHFS-Win paths](https://github.com/winfsp/sshfs-win#unc-syntax). Omit passwords from addresses.
- A custom program is a local executable you explicitly approve. It runs with your permissions and receives the selected path. Odyssey verifies its identity and SHA-256 before launch and keeps one previous approval for rollback. Approvals are stored in the current user's registry.
- Folder appearance stores local path hashes with a color, symbol and optional background tint. Apply one change to up to 1,024 selected folders. Restore defaults removes the stored choices. These choices are path-specific and stay on this device.
- Action packs start disabled. Review the program, filters and arguments before enabling a pack. Each launch requires confirmation. You can disable or remove packs and roll back an update. The catalog supports 64 packs and common MIME types.
- Icons and Gallery use a per-window cache of up to 48 local thumbnails. Automatic preview reads use cached Shell thumbnails and bounded PNG and BMP fallbacks. Explicit previews can show image dimensions, audio properties and movie duration when available.
- Playback depends on Windows media codecs. In Wine, use Restore from Trash on a private Trash entry to review recovery after restarting. On Windows use the system Recycle Bin after restarting.

## Build and check

Use the Windows x64 MSVC Rust target and the Windows SDK in a developer shell. Run these commands in this directory.

```text
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked --release
target\release\odyssey.exe --smoke-test "C:\A nonempty sample folder"
cargo run --locked --release --example first_paint -- target\release\odyssey.exe 1000 3
cargo run --locked --release --example window_input -- target\release\odyssey.exe
cargo run --locked --release --example settled -- target\release\odyssey.exe "C:\Sample with 1000 files" 1000
```

The smoke check resizes the actual window and verifies both panes and toolbar hit targets. Run the ignored clipboard test only in an isolated desktop with a disposable clipboard and ODYSSEY_PRIVATE_CLIPBOARD set to 1. The first-paint diagnostic creates its own temporary files. It reports elapsed time from Rust main, process CPU and Windows working set at first paint. It excludes helper processes and does not measure settled or idle usage. Use a fresh path for ODYSSEY_METRICS_PATH when collecting a single launch.

Use an isolated desktop for the live keyboard and settled examples. Give the settled example a disposable folder and the exact visible count. It samples working set one second after the populated window appears and observes three idle seconds. Compare CPU counters on native Windows. The external observer and in-process CPU can disagree under Wine.

For an unsigned x64 MSIX, follow the [Rust builder instructions](tools/msix/README.md) in the source tree. Use the portable build for local testing.

## Release limits

This is a preview. UI Automation and MSAA are available on Windows. Wine uses MSAA because its UI Automation bridge failed during selection testing. Static labels are available in English, German, Spanish, French and Malayalam. Some dialogs, errors and status messages remain English. Screen-reader testing, language review, live provider and codec coverage, signed installation and upgrades, sustained performance and complete Linux workflow parity still require work or qualification.
