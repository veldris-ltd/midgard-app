#!/usr/bin/env bash
# Run Cargo for the Windows client's own workspace. [RF-CL-5]
#
#   bash clients/shells/desktop-tauri/cargo.sh build --locked
#   bash clients/shells/desktop-tauri/cargo.sh test --locked
#   MIDGARD_CARGO_TOOLCHAIN=1.98.1 bash clients/shells/desktop-tauri/cargo.sh update
#
# The repository's .cargo/config.toml makes crates.io the main workspace's /vendor, and
# Cargo reads config from the directory it runs in and every directory above it; a
# nested config cannot undo a source replacement. So Cargo runs here from outside the
# repository, on this workspace's manifest, and reads no project config at all. This
# workspace resolves from crates.io, pinned by Cargo.lock's checksums, and
# builds with --locked (docs/plans/2026-12-09-windows-client-design.md, section 5).
#
# The toolchain is this app's own pinned one (its rust-toolchain.toml, newer than the
# server's), named explicitly because Cargo runs from outside the repository here.
# MIDGARD_CARGO_TOOLCHAIN overrides it.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
pinned="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$here/rust-toolchain.toml" | tr -d '\r')"
toolchain="${MIDGARD_CARGO_TOOLCHAIN:-$pinned}"
outside="${TMPDIR:-${TEMP:-/tmp}}"
cd "$outside"
sub="$1"
shift
# cargo-config.toml holds only the resolver's MSRV policy, which only a lock update
# reads, so it is passed to those commands alone.
config=()
case "$sub" in update | generate-lockfile) config=(--config "$here/cargo-config.toml") ;; esac
exec cargo "+$toolchain" "$sub" --manifest-path "$here/Cargo.toml" "${config[@]}" "$@"
