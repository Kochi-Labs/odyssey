# Fedora preview rehearsal

The first candidate is an unsigned local review build. Its proposed evaluation target is one default-feature Fedora 44 x86-64 RPM on Plasma Wayland. The [stable checklist](release-checklist.md) and [desktop matrix](release-matrix.md) remain in force. No automation in this process publishes a tag, selects a default file manager or handles production signing credentials.

## Prepare the review kit

Use a clean checkout of the reviewed commit. Confirm the linked PRs, passing CI on that exact commit, the intended version in Cargo and AppStream, and the [preview notes](preview.md). Confirm the date before any public build. Use the documented [build tools](../README.md#run-locally) plus rpm-build, rpm, cpio, git, gettext, desktop-file-utils, jq and gzip. Keep Cargo target directories separate across source checkouts. Build on the target distribution. Run from the repository root.

```sh
cargo fmt --all -- --check
scripts/check-i18n.sh
scripts/test-preview-kit.sh
scripts/preview-kit.sh build target/preview-review
scripts/preview-kit.sh verify target/preview-review
```

The builder stages a new default RPM from locked inputs. It checks RPM metadata and digests, extracts the payload and checks launchers, translations, icons, AppStream and the executable version. It exports the source revision, a Cargo package and license inventory for this platform, the RPM dependency list and toolchain details. The inventory includes build and development dependencies. Review optional tools and system libraries separately. Use a new output directory on every attempt. The verifier rejects extra files, symlinks and incomplete lists. An attacker could replace both a file and its checksum, so authenticate the manifest separately.

Keep the unsigned rehearsal separate from production. An authorized release engineer must use the organization's established key and signing process. Never create a new trust identity for a test run. After signing the final RPM, refresh its digest, sign the exact final manifest and verify both signatures independently against the approved fingerprints in a clean environment. Keep the detached signature outside the checked directory. Requalify the signed package before public distribution.

## Record a decision

| Owner | Evidence required before a public preview |
| --- | --- |
| Engineering lead | Reviewed source and CI on the exact revision, lockfile advisory scan and license review, failed-write and interrupted-operation results, no unresolved critical trust or file safety issue |
| Packaging lead | RPM and executable digests, signature verification, clean dependency resolution, two logins, installation, interrupted upgrade, removal and rollback on the intended target |
| QA lead | Recorded keyboard, Orca, appearance and recovery checks, visible limitations and performance exceptions for the exact build |
| Release manager | Dated sign-offs, on-call contact, tested rollback target and explicit permission to publish the identified files |

Record the result and evidence for every row. Missing evidence means hold. For a preview, outstanding startup and battery measurements must be disclosed and accepted explicitly. They remain required for stable promotion. Keep the first preview available only for disposable test data.

Use the [desktop worksheet](release-matrix.md) to collect both logins. The full matrix verifier requires all stable targets. Keep subset results separate. After the final blocking fix, observe a candidate for at least seven days with independent testers before considering a stable release.

## Respond to problems

At launch, redownload and verify the published bytes from a clean machine. Check reports after 24 hours, 72 hours and one week. Triage possible data loss or unexpected execution immediately. Pause distribution, mark affected builds, ask users to stop writes and preserve backups and metadata. Follow the [private reporting policy](../SECURITY.md) for sensitive cases. Restore the previous verified package and a compatible snapshot in a test account before recommending recovery. For the first preview, return to the existing system file manager. Ship a corrected version under a new tag. Never silently replace published files.

## Review sustained load

Run the optimized bench-workflows example and the all-feature test binary from the same commit. Use an isolated desktop with working AT-SPI, record the power source and keep the existing CPU, memory and latency limits. Preserve standard output and errors alongside the new JSONL file. With `ODYSSEY_BENCH_SCOPE=1`, the terminal and mixed workloads report the Rust compiler cost separately as `producer compiler scope`. Each session still runs its own copy of the producer. The measured group includes the app, the producer, the decoder, other helpers and charged file pages.

Before alpha.2 the compiler ran inside every loaded terminal arm. Comparisons across that change must distinguish compiler preparation from the workload. Retain failed runs, check each runner exit status, and investigate any resource limit breach even when the next run passes. A direct invocation of the ignored test without the example still builds its own fixture.
