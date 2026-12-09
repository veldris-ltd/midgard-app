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
# The toolchain is the repository's pinned one (rust-toolchain.toml), named explicitly
# because rustup finds rust-toolchain.toml from the working directory too. Updating the
# lock needs a Cargo of 1.84 or later for the MSRV-aware resolver; set
# MIDGARD_CARGO_TOOLCHAIN for that.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
pinned="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$root/rust-toolchain.toml" | tr -d '\r')"
toolchain="${MIDGARD_CARGO_TOOLCHAIN:-$pinned}"
outside="${TMPDIR:-${TEMP:-/tmp}}"
cd "$outside"
sub="$1"
shift
# cargo-config.toml holds only the resolver's MSRV policy, which only a lock update
# reads; a 1.82 Cargo warns about it, so it is passed to those commands alone.
config=()
case "$sub" in update | generate-lockfile) config=(--config "$here/cargo-config.toml") ;; esac
exec cargo "+$toolchain" "$sub" --manifest-path "$here/Cargo.toml" "${config[@]}" "$@"
