# Arch Linux and AppImage candidates

Use a clean x86-64 GNU/Linux build host, a disposable builder account, the [common build prerequisites](development.md#run-locally), gettext, Git and a locked Cargo cache. Run from the project root. Use a fresh artifact directory for every attempt. Both builders verify the staged desktop payload, extract the resulting archive into private temporary storage, compare the payload and refuse to overwrite existing files. Neither installs packages nor signs or publishes a release.

## Arch Linux

Build on Arch Linux with base-devel, pacman, fakeroot, libarchive, GTK 4 and the other runtime libraries installed. Use the default makepkg compression and a clean package configuration. Run as an unprivileged user.

```sh
CARGO_NET_OFFLINE=true scripts/package-linux.sh arch target/arch-candidate
```

The generated PKGBUILD packages the staged binary and assets without stripping a second time. Numbered prereleases such as `1.0.0-rc.1` become `1.0.0rc1`. The builder checks prerelease ordering with vercmp and expects one x86-64 .pkg.tar.zst archive. The optional `ODYSSEY_PACKAGE_PROFILE=full` build adds SQLite and VTE 4. Install GVfs for desktop Trash and add the backend for each tested network protocol.

Inspect package metadata, dependencies, ownership and contents with pacman and bsdtar. Qualify a clean install, update from the previous candidate, rollback, and removal on both Hyprland and Sway. Record any dependency resolution failure.

## AppImage

Use a pinned, independently authenticated standalone x86-64 Type 2 runtime with the ELF section table at the end of the supplied file. Obtain the approved SHA-256 through the release process. Supply both inputs locally. The builder accepts a runtime up to 16 MiB and uses squashfs-tools with gzip compression. It makes no runtime download. Preserve the runtime's license, source and provenance in the release inventory.

```sh
export ODYSSEY_APPIMAGE_RUNTIME=/absolute/path/to/reviewed/runtime-x86_64
export ODYSSEY_APPIMAGE_RUNTIME_SHA256="$APPROVED_RUNTIME_SHA256"
CARGO_NET_OFFLINE=true scripts/package-linux.sh appimage target/image-candidate
```

The image contains the default Odyssey profile, launcher, icon, desktop metadata, translations and GPL text. It relies on host GTK 4, glibc, desktop services and optional preview utilities. Build on the oldest supported compatible host and verify the exact shared-library requirements on every target. Record the minimum runtime versions. A host with unresolved libraries fails qualification.

In a clean disposable test account, verify the signed file and approved digest before running the image. Confirm `--version`, `--diagnostics` and `--appimage-extract` work. Compare the extracted executable and payload against the manifest. Register a host launcher at a stable image path with D-Bus activation disabled, replacing both desktop Exec commands with the absolute quoted image path while retaining `--desktop` and the original URI placeholders. Check folder names containing spaces and non-ASCII text, activation after a fresh login and restoration of the previous handler.

## Verification

```sh
ODYSSEY_TEST_SQUASHFS=1 cargo test --locked --example package-linux -- --include-ignored
cargo test --locked --example desktop-release
```

The local SquashFS test uses a non-executable placeholder prefix and exercises the filesystem round trip only. An authenticated runtime, native Arch builder and [full two-login matrix](release-matrix.md#run-each-claim) are still required for distribution.
