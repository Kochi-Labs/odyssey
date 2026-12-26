# Private release rehearsal and stable kit

Only the [release board](stable-1.0.md#g-qualify-the-exact-files) can approve a candidate. The checks here have no publication or signing step. Keep signing credentials off build machines. Use the existing release signing service and give independent reviewers the approved public key and fingerprint through a separate trusted channel.

## Before the freeze

1. Use a clean checkout on each target, with a locked, populated Cargo cache. Run [all four feature profiles](development.md#development-checks) and the environment-specific checks. Run `scripts/test-stable-kit.sh` to exercise assembly with synthetic inputs. It uses test doubles for package and Cargo metadata. Real package matching is covered separately in the Rust tests for `desktop-release`.
2. Record every build and optional dependency, license and review, including bundled runtimes, helper programs and system packages. Keep application version, AppStream release type and date, installed CLI output and distribution metadata consistent. A numbered alpha still uses [the preview process](preview-process.md). A prerelease cannot enter stable assembly.
3. Build the seven [package targets](release-matrix.md). Rehearse an upgrade and downgrade on disposable data with `scripts/test-desktop-rollback.sh OLD_INSTALLER OLD_BINARY NEW_INSTALLER NEW_BINARY`. Native packaging and portable variants require separate lifecycle checks. Rehearse the incident process below.
4. On the clean final-version revision, have the designated operator sign the final packages where supported. Verify package signatures independently before hashing the files. Retain exact bytes. Complete the [source and desktop manifest](release-matrix.md#freeze-the-inputs), including the hashes of each final package and its installed executable.

## Assemble and verify

Create an input directory outside the checkout. Supply `release.json` from the matrix, reviewed `RELEASE.md` and `NOTICES.txt`, and a `packages` directory. For the default distribution use the following filenames, replacing 1.0.0 with the exact final version. Use one artifact per target for this run. Keep original package names and their digests in the build record.

| Target | Distribution filename |
| --- | --- |
| Fedora | odyssey-1.0.0-fedora-rpm.rpm |
| Debian | odyssey-1.0.0-debian-deb.deb |
| Ubuntu | odyssey-1.0.0-ubuntu-deb.deb |
| Linux Mint | odyssey-1.0.0-linuxmint-deb.deb |
| Arch | odyssey-1.0.0-arch.pkg.tar.zst |
| Flatpak | odyssey-1.0.0-flatpak.flatpak |
| AppImage | odyssey-1.0.0-appimage.AppImage |

Use absolute paths to private directories. Keep the signature, public keyring and test reports outside the kit. Run each command on an isolated, read-only snapshot of the inputs. Stop on any failure.

```sh
scripts/stable-kit.sh prepare "$INPUT" "$NEW_KIT"
```

Review the inventory. Have the authorized signer issue a detached OpenPGP signature over the exact SHA256SUMS file. On a second clean machine with the same Git revision and toolchain, verify the files and the primary key fingerprint. Use an independently authenticated public keyring containing only the approved release key. Retain package signature verification separately.

```sh
scripts/stable-kit.sh verify "$NEW_KIT" "$SIGNATURE" "$KEYRING" "$FINGERPRINT"
cargo run --locked --example desktop-release -- verify-matrix "$REPORTS" "$NEW_KIT/release.json"
```

The verifier recomputes the tracked-source inventory, lock digest, source archive and Cargo dependency inventory. The Cargo inventory covers x86-64 Linux and all Cargo features. Review all external licenses and required notices separately. Package hashes must agree with every matching desktop claim. The verifier never installs or runs binaries from the kit. Test the actual downloads again after approved publication.

## Operations record

Keep a private, read-only snapshot of the reports for each review. Run `scripts/check-release-evidence.sh STAGE SHA256SUMS EVIDENCE_DIR` on the exact checkout. For `pilot` supply A–E decisions and a private build inventory matching E01. For `promote` supply A–G decisions. For `follow-up` include H as well. G and H must match HEAD and the digest of the final signed kit's checksum file. Earlier decisions retain their original evidence and require manual review for continued applicability.

Supply an `index.json` array with one object per [task](stable-1.0.csv) in scope. Each object needs `id`, `status` (only `Pass` clears review), distinct `owner` and `reviewer` identifiers, `utc` in YYYY-MM-DDTHH:MM:SSZ format, full Git `revision`, `manifest` (SHA-256 of SHA256SUMS) and `report_sha256` (SHA-256 of the corresponding file, for example `B02.report`). Use lowercase hex. Include the underlying run digests and any superseded or failed attempts in each report. G06 also needs an `approvals` object with `engineering`, `qa`, `packaging` and `release` entries. Each entry records a distinct `reviewer`, `utc` and `decision` of `Approve`. Authenticate the actual signed decisions separately. This check detects gaps and changed bytes. It cannot determine the truth of reports or authorize publication.

Record one row per decision in a private log with UTC time, build revision, manifest digest, evidence reference, owner and result. Keep the [tracker](stable-1.0.csv) and independent sign-offs with it.

| Decision | Required evidence | Stop condition |
| --- | --- | --- |
| Promote | Reviewed final commit, signatures, CI, matrix, diagnostics, pilot, independent sessions, performance, soak and named release authorization | Any missing or failed mandatory check |
| First download | Clean host, verified signature and bytes, install, launch, transfer, uninstall and restoration | Any mismatch, unexpected write or broken handler |
| 24 hours, 72 hours, day seven | Per-channel incident count, reports reviewed, assigned maintainer, disposition and follow-up date | Suspected data loss, unexpected execution, incorrect artifacts or widespread startup failure |
| Withdraw | Pause all affected channels, record impacted versions and notify users through the approved incident process | Keep suspended until a separately verified corrective release |

On a suspected data-loss incident, stop writes. Preserve both folders, backups and operation records. Use [private reporting](../SECURITY.md). Restore the previous desktop handler and return to the system file manager for a first-release rollback. Keep the newer data untouched and test recovery on copies. Retain readers for pending journals and v2 notes. Publish fixes under a new version with new signed files after fresh review.
