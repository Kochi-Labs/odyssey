#!/usr/bin/env bash
# Extended checks for a provisioned Linux host. Run after the four profile
# jobs, with a frozen installer and executable from the previous build.
set -euo pipefail
[[ $# == 2 ]] || { echo "Usage: $0 OLD_INSTALLER OLD_BINARY" >&2; exit 2; }
previous=$(realpath -e -- "$1")
baseline=$(realpath -e -- "$2")
cd "$(dirname "$0")/.."
for helper in bwrap ffmpeg pdftocairo soffice mksquashfs unsquashfs; do
    command -v "$helper"
done
export ODYSSEY_TEST_BWRAP=1 ODYSSEY_TEST_WORD=1 ODYSSEY_TEST_OFFICE=1
export ODYSSEY_TEST_SQUASHFS=1
# Keep a single queue alive through many full history evictions.
export ODYSSEY_REPLAY_CYCLES=1000
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
git rev-parse HEAD
cargo build --locked --bin odyssey --example desktop-install
dir=${CARGO_TARGET_DIR:-target}/debug
env -u DISPLAY -u WAYLAND_DISPLAY "$dir/odyssey" --diagnostics
scripts/test-desktop-rollback.sh "$previous" "$baseline" "$dir/examples/desktop-install" "$dir/odyssey"
cargo test --locked --example package-linux round_trip_squashfs -- --ignored | tee "$work/squashfs"
grep -Fq "test result: ok. 1 passed; 0 failed; 0 ignored" "$work/squashfs"
tests=(
    sustained_replay_preserves_bytes_and_releases_evicted_pins
    exdev_refuses_nested_mounts_before_publication
    isolated_audio_follows_video_timestamps_and_stops_on_mute
    isolated_pdf_and_video_are_bounded_and_seekable
    poster_skips_black_opening_frame
    isolated_word_first_page_contains_the_source_text
    cached_pdfs_and_cancelled_requests_do_not_wait_for_other_renderers
    isolated_child_cannot_reach_host_and_cancellation_releases_descendants
    isolated_spreadsheet_and_slides_render_their_first_page
)
unset WAYLAND_DISPLAY AT_SPI_BUS_ADDRESS NO_AT_BRIDGE
export XDG_RUNTIME_DIR=$work GDK_BACKEND=x11 GSK_RENDERER=cairo
export ATSPI_DBUS_IMPLEMENTATION=dbus-daemon GSETTINGS_BACKEND=memory GDK_DEBUG=no-portals
xvfb-run -a dbus-run-session -- cargo test --locked --bin odyssey --all-features \
    -- --ignored --nocapture --test-threads=1 "${tests[@]}" 2>&1 | tee "$work/log"
grep -Fq 'replay cycles=1000 retained_pins=' "$work/log"
for fixture in "${tests[@]}"; do
    grep -Fq "::$fixture ..." "$work/log" || { echo "Missing $fixture" >&2; exit 1; }
done
grep -Fq "test result: ok. ${#tests[@]} passed; 0 failed; 0 ignored" "$work/log"
if grep -Eiq 'Skipped .*fixture|Set ODYSSEY_TEST_' "$work/log"; then
    echo "Required fixture skipped" >&2
    exit 1
fi
