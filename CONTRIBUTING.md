# Contributing to Odyssey

A useful contribution can be a reproducible bug, a translation, a clearer instruction, or a code change. Start with the task a person is trying to finish and describe what gets in the way.

## Report a problem

- **Possible data loss or unexpected execution** — Stop the operation. Preserve the source, destination, backups and recovery records. [Report sensitive details privately](SECURITY.md). A report is useful even if repeating the problem would be unsafe.
- **Bug or accessibility barrier** — [Search existing issues](https://github.com/Kochi-Labs/odyssey/issues) and [open a report](https://github.com/Kochi-Labs/odyssey/issues/new?template=preview.yml) if needed. Include the build, operating system, input method, steps, expected result and actual result. For a screen reader, include the control you focused and what it announced.
- **Feature idea** — [Describe the workflow](https://github.com/Kochi-Labs/odyssey/issues/new/choose), how you handle it today and an example of the outcome you want. For a large change, discussing the behavior first can save a rewrite.

Use invented filenames and disposable folders. Check screenshots and logs for personal paths, account names, network addresses, tokens and document contents before sharing.

## Set up a change

Fork the repository, clone your fork, and create a short-lived branch from the branch you intend to change. For the Linux app, follow the [build prerequisites](docs/development.md#run-locally). From the repository root, open a private sample folder.

```sh
demo=$(mktemp -d) &&
  mkdir "$demo/Archive" &&
  cp README.md LICENSE "$demo/" &&
  cargo run --locked -- "$demo"
```

Use a disposable account for tests that change desktop defaults, Trash, remote shares or recovery state. Keep real data out of test fixtures.

| Working on | Start here | Check |
| --- | --- | --- |
| Folder listing and search | [Shared Rust code](crates/odyssey-core/src) | `cargo test --locked -p odyssey-core` |
| Linux interface | [File views](src/files) and [user guide](docs/guide.md) | Try the affected action by keyboard and pointer, in light and dark themes and at a narrow width. |
| Transfers and recovery | [Transfer code](src/transfer) and [recovery behavior](docs/guide.md#review-an-interrupted-local-job) | Exercise cancellation, conflicts and partial writes. Compare both sides with a separate reference copy. |
| Translations | [Translation guide](po/README.md) and [language list](po/LINGUAS) | Run `scripts/check-i18n.sh`. Preserve placeholders, plurals and keyboard mnemonics. |
| Windows | [Windows crate](https://github.com/Kochi-Labs/odyssey/tree/50383dfbfc80283c6084e92ad250737d1931178f/crates/odyssey-windows) and [build instructions](https://github.com/Kochi-Labs/odyssey/blob/50383dfbfc80283c6084e92ad250737d1931178f/docs/platforms.md#windows) | In the linked platform checkout, run `./scripts/package-windows.ps1` on Windows. Try the affected action in both panes. |
| Documentation | [README](README.md) and [guides](docs) | Follow the steps from a fresh checkout, check links and use sample data in screenshots. |

## Verify your work

For a bug, reproduce it safely and add a regression check where practical. Run the narrowest relevant test first. For Linux code, run the following checks with the [development dependencies](docs/development.md#development-checks) installed.

```sh
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --workspace --all-targets -- -D warnings
```

Follow the [desktop test instructions](docs/development.md#development-checks) for ignored tests and optional features. Run [network tests](docs/development.md#run-authenticated-network-checks) only with the documented local fixtures.

For performance changes, compare the same workload on the before and after builds. Record revisions, hardware, power mode, desktop, build features, file count, units and sample count. Include raw observations, outliers and failed attempts. The [benchmark guide](docs/performance.md#reproduce-the-measurements) explains the probes.

## Open a pull request

Keep each change focused. Link the issue if one exists, summarize the user-visible effect and include the commands you ran, results and any checks you skipped. For a visual change, show the same task before and after. For file operations, explain what happens to existing files on failure. Update the user guide when behavior changes.

Odyssey is distributed under [GPL-3.0-only](LICENSE). Include the source and license of any new third-party assets.
