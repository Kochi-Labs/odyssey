#!/usr/bin/env bash
# Build on the distribution and architecture you intend to ship.
set -euo pipefail
case "${1:-}" in
    deb|rpm|flatpak|arch|appimage) ;;
    *) echo "Usage: $0 deb|rpm|flatpak|arch|appimage [output-directory]" >&2; exit 2 ;;
esac
# Keep relative output paths anchored to the caller's working directory.
exec cargo run --locked --manifest-path "$(dirname "$0")/../Cargo.toml" --example package-linux -- "$@"
