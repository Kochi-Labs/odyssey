# Odyssey 0.1.0-alpha.2

**Local review build · Hold public distribution.** Intended test environment is Fedora 44 x86-64 with KDE Plasma on Wayland. Use a disposable account and copies of test files. Keep your regular file manager and folder defaults. This build has no stable support commitment.

## Try a five-minute workflow

1. Open a folder of sample photos and documents. Select a group by dragging. Change icon size and check that the selection follows the files.
2. Open a second folder in split view. Copy the selection, then compare names, sizes and contents. Repeat with a duplicate filename and cancel the conflict.
3. Search by name, inspect a local PDF and open a ZIP without extracting it. Try a tab, keyboard navigation and a narrow window.
4. Rename a disposable copy, undo the change, move it to Trash and restore it. Check both folders.
5. Report which step was confusing or failed. If anything appears missing, stop and keep both folders and all recovery records.

The sidebar shows drive usage. Selection totals and navigation controls load when needed. German, Spanish, French and Malayalam cover additional sidebar and file-list text. A failed copy retry checks that the destination folder is still the original one.

## Limits

- This unsigned kit is for supervised evaluation. Confirm provenance independently before running any binary. File hashes identify bytes and cannot authenticate the publisher.
- No real two-login desktop, physical removable-drive or independent screen-reader qualification is claimed. Translations are partial. The test environment supplies an SMB backend separately.
- This RPM omits the optional content index and integrated terminal. Trash and remote shares require working desktop services. Rich previews depend on available helpers. Skip untrusted archives, external action packs and network writes during this evaluation.
- File operations can be irreversible. A recovery log cannot undo every batch or guarantee recovery after a power failure. Use backups. Avoid syncing real folders.
- Startup, battery and idle limits remain open. Historical measurements use different binaries. They do not predict this build's performance.

## Installation and removal rehearsal

Use a clean disposable Fedora virtual machine. Snapshot it before installing. Verify the reviewed RPM digest through a trusted channel and inspect the dependency transaction before approving it. Install only the reviewed local RPM with Fedora's package manager. Confirm `odyssey --version` returns `Odyssey 0.1.0-alpha.2`. Check `odyssey --diagnostics`, then launch the app from the desktop. Repeat after signing out and back in.

Before removal, finish all transfers and close the app. If you opted in to folder handling, choose **Restore Previous Default** under Desktop Integration and verify your previous file manager opens folders. Preserve any edits and recovery records outside the test profile. Review the removal transaction for `sudo dnf remove odyssey`. Restore the VM snapshot to revert the entire rehearsal. Never downgrade over newer application data. There is no previous public version.

[Send ordinary feedback](https://github.com/Kochi-Labs/odyssey/issues/new/choose) with your version, desktop, session and safe reproduction. [Report a security concern privately](https://github.com/Kochi-Labs/odyssey/security/advisories/new). Remove paths, credentials, server names and personal content from all reports.
