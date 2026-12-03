#!/usr/bin/env bash
# Extract the demo fixtures (extract-fixtures.mjs) from the signed release's mocks
# (release-mocks.sh); --check compares with the committed copy instead of writing it.
# [AC-C-13]
#
#   bash clients/demo/tools/extract-fixtures.sh [--out <dir>]   write (the committed copy)
#   bash clients/demo/tools/extract-fixtures.sh --check          compare only
set -euo pipefail
cd "$(dirname "$0")/../../.."
release="$(bash tools/ci/release-artefacts.sh --version)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
. clients/demo/tools/release-mocks.sh
release_mocks "$tmp"
run() {
    (cd "$root" && node --experimental-strip-types --no-warnings --import ./sdk/ts/scripts/ts-resolve.mjs \
        clients/demo/tools/extract-fixtures.mjs --release "$release" "$@")
}
if [ "${1:-}" = --check ]; then
    run --out "$tmp/out" >/dev/null
    diff -r "clients/demo/fixtures/$release" "$tmp/out"
    exit
fi
# Paths given to --out and --overlay are the caller's, so made absolute before the
# extractor runs in $root; without --out, the committed copy is written.
args=() out=""
while [ $# -gt 0 ]; do
    case "$1" in
        --out|--overlay)
            p="$2"; case "$p" in /*) ;; *) p="$PWD/$p" ;; esac
            [ "$1" = --out ] && out="$p"
            args+=("$1" "$p"); shift 2 ;;
        *) args+=("$1"); shift ;;
    esac
done
[ -n "$out" ] || args+=(--out "$PWD/clients/demo/fixtures/$release")
run "${args[@]}"
