#!/usr/bin/env bash
# The release whose mocks the apps' demo data comes from: the fixtures, the golden
# answers, the signed dataset and the sample under clients/demo/<kind>/<release>/.
# [AC-C-13] [FR-C-5]
#
# It is clients/demo/RELEASE, not the workspace version. The apps keep the signed
# release's data while the web mocks move on, until the next release tag (owner
# decision 3 Dec 2026), so a version bump for the next candidate leaves it where it
# is. Move it, and re-extract, only once that candidate's tag exists:
#
#   echo <version> > clients/demo/RELEASE
#   bash clients/demo/tools/extract-fixtures.sh && bash clients/demo/tools/extract-golden.sh \
#     && bash clients/demo/tools/extract-sample.sh
#
# and set the core's DEMO_RELEASE (clients/core/src/lib.rs) to match; the core's
# tests/demo_release.rs fails while the two differ.
set -euo pipefail
cd "$(dirname "$0")/../../.."
release="$(tr -d ' \r\n' < clients/demo/RELEASE)"
case "$release" in
    [0-9]*.[0-9]*.[0-9]*) printf '%s\n' "$release" ;;
    *) echo "demo-release: clients/demo/RELEASE does not hold a version: '$release'" >&2; exit 1 ;;
esac
