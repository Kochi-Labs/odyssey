# Odyssey action packs

Use **View → Plugins** to open the action pack manager. Import a local copy of [open-text.action](../examples/actions/open-text.action). The example uses Kate. Adjust the absolute program path and arguments to an editor you trust before importing.

1. Inspect the ID, selection rules, program and fixed arguments. New packs start disabled.
2. Choose **Enable**. Select a local text file, open **Custom Actions…** and check the program, arguments and selected paths. Choose **Run** to launch it or **Cancel** to leave everything unchanged.
3. **Disable** hides an action. **Update…** accepts another file with the same ID and keeps one previous version. **Restore previous** swaps those versions. Both operations require fresh approval. **Remove** deletes the installed pack and its saved version. The original imported file and program stay in place.

**External commands have your permissions.** A command can change or delete data, read private files or access the network. Odyssey cannot undo its changes. Only approve programs and arguments you understand. An interpreter, shell or script can treat arguments as code. A pack's ID and label make no guarantee about its publisher.

## Format

A pack is a UTF-8 text file of at most 64 KiB beginning with one `[Action]` line. Use one `Key=value` per line, with no added whitespace around `=`. Empty lines and lines beginning with `#` after the header are ignored. Line endings may be LF or CRLF. No quoting or escape processing occurs.

| Key | Rule |
| --- | --- |
| `Version` | Required, exactly `1` |
| `Id` | Required, 1–128 ASCII letters, digits, periods, hyphens, underscores or plus signs, beginning with a letter or digit. Prefer reverse DNS names. |
| `Name` | Required, nonempty label up to 128 bytes |
| `Name[de]` | Optional localized label, once per locale. GLib language preferences select a match with fallback to `Name`. |
| `Program` | Required, absolute executable path |
| `Arg` | Optional, up to 64 literal arguments in order, including empty values |
| `Kind` | Required, exactly `file` or `folder`, applies to every target |
| `Mime` | Optional for files, exact type such as `text/plain`. Based on GIO filename guessing. Uncertain matches are excluded. This is a convenience filter, never a security check. |
| `MinSelection`, `MaxSelection` | Both required, inclusive decimal counts, 1 ≤ minimum ≤ maximum ≤ 64 |

Unknown keys, duplicate singleton fields and unsupported versions fail validation. Only regular local files or folders qualify. Odyssey appends one absolute native path per target, preserving non-UTF-8 path bytes. It sets the working directory to `/`, discards standard streams, and reports startup errors and unsuccessful exit status. It performs no wildcard, variable, placeholder or shell expansion.

## Storage and compatibility

The configuration root is `$XDG_CONFIG_HOME`, normally `~/.config`. Existing `odyssey/actions.conf` sections keep their original order and format.

```ini
[Open in Kate]
Program=/usr/bin/kate
Arg=--new
```

The manager stores packs in `odyssey/actions.d/<Id>.action`. It reserves the sibling suffixes `.approved` for the SHA-256 digest of the exact approved bytes and `.previous` for updates. Imported files must be owned by the current user, singly linked and free of group or other write permissions. The same requirements apply to installed files. The configuration root and its Odyssey subdirectories must belong to the current user and deny group and other writes. Symbolic links are rejected in those paths. Keep the configuration local.

Pack discovery runs only when you open the manager or review actions. It scans at most 256 directory entries and 64 manifest files. Malformed packs and files with mismatched IDs are skipped. Exceeding the directory limits suppresses the pack catalog. Legacy actions remain available. The combined menu holds 64 actions, with legacy actions first. A legacy settings error must be resolved before running actions.

Odyssey checks the reviewed action, executable identity and target metadata again before starting a program. A file can still change after that check. The installed files are user-controlled preferences. The digest detects edits and is no protection against another process with your permissions.
