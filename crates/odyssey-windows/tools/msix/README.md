# Odyssey MSIX builder

This standalone Rust tool packages a previously built Windows x64 GUI executable.
It has its own Cargo workspace and lockfile. It reads Odyssey's icon and numeric
file version from the Windows project at compile time.

From the repository root, run the following with an existing release binary
and a new output filename.

```sh
cargo run --locked --manifest-path crates/odyssey-windows/tools/msix/Cargo.toml -- \
  path/to/odyssey.exe Odyssey-x64-unsigned.msix
```

The optional third and fourth arguments set the certificate subject and package
version. They default to `CN=Kochi Labs` and the four numeric components of
`odyssey.rc`. For a signing build, supply the exact publisher subject matching
the certificate. Keep the same package name and publisher across upgrades.
The tool rejects an existing output path.

The package declares `KochiLabs.Odyssey`, an x64 desktop app using the
[full-trust desktop manifest](https://learn.microsoft.com/en-us/windows/msix/desktop/desktop-to-uwp-manual-conversion).
The three PNG logos are generated from the largest image in `odyssey.ico`.
The package uses stored ZIP entries with SHA-256 hashes over each
[64 KiB block](https://learn.microsoft.com/en-us/uwp/schemas/blockmapschema/element-block).

The result is **unsigned**. Validate the package with the Windows SDK and
sign it with the appropriate trusted certificate before distributing it.
Test installation, launching, upgrading and uninstalling on Windows. The local
checks below cover the builder and package structure.

```sh
cargo test --locked --manifest-path crates/odyssey-windows/tools/msix/Cargo.toml
cargo clippy --locked --manifest-path crates/odyssey-windows/tools/msix/Cargo.toml --all-targets -- -D warnings
```
