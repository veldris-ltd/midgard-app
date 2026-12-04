#!/usr/bin/env bash
# The sample data the apps show (MidgardDataSource = sample): extracted afresh from
# the signed release's mocks, then shaped by extract-sample.mjs into
# clients/demo/sample/<release>/sample.json, which the core compiles in.
# [AC-C-13] [FR-C-5]
#
# The mocks are the release tag's, not the working tree's (release-mocks.sh): the web
# mocks may move on after a release while the apps keep the release's sample, until the
# next release tag (owner decision 3 Dec 2026).
#
#   bash clients/demo/tools/extract-sample.sh            write the committed copy
#   bash clients/demo/tools/extract-sample.sh --check [<f>]  compare only (the committed
#                                                        copy, or <f>)
#   bash clients/demo/tools/extract-sample.sh --out <f>  write elsewhere
set -euo pipefail
cd "$(dirname "$0")/../../.."
release="$(bash tools/ci/release-artefacts.sh --version)"
committed="clients/demo/sample/$release/sample.json"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

. clients/demo/tools/release-mocks.sh
release_mocks "$tmp"

extract() {
    (cd "$root" \
        && node --experimental-strip-types --no-warnings --import ./sdk/ts/scripts/ts-resolve.mjs \
            clients/demo/tools/extract-fixtures.mjs --release "$release" --out "$tmp/fixtures" >/dev/null \
        && node clients/demo/tools/extract-sample.mjs --fixtures "$tmp/fixtures" --out "$1")
}

case "${1:-}" in
    --check)
        committed="${2:-$committed}"
        extract "$tmp/sample.json" >/dev/null
        if ! cmp -s "$committed" "$tmp/sample.json"; then
            echo "extract-sample: $committed is not what the $tag mocks serve: bash clients/demo/tools/extract-sample.sh" >&2
            exit 1
        fi
        ;;
    --out)
        out="$2"; case "$out" in /*) ;; *) out="$PWD/$out" ;; esac
        extract "$out"
        ;;
    '')
        extract "$PWD/$committed"
        ;;
    *)
        echo "extract-sample: unknown option $1" >&2
        exit 2
        ;;
esac
