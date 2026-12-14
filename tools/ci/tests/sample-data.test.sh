#!/usr/bin/env bash
# The apps' sample data (MidgardDataSource = sample) is what the signed release's
# mocks serve: the committed clients/demo/sample/<release>/sample.json matches a
# fresh extraction from the release tag's mocks (the tree's may have moved on), two
# extractions are byte-identical, a missing tag fails under MIDGARD_REQUIRE_TAG=1 (CI)
# and only warns without it, and a changed copy is caught. [AC-C-13] [FR-C-5]
#
#   bash tools/ci/tests/sample-data.test.sh
#
# Needs node 22.6 or later, as demo-fixtures.test.sh; without node it skips.
set -uo pipefail
cd "$(dirname "$0")/../../.." || exit 2
failures=0
pass() { echo "ok    $1"; }
fail() { echo "FAIL  $1"; failures=$((failures + 1)); }

if ! command -v node >/dev/null 2>&1; then
    echo "skip  sample-data: node is not on PATH"
    exit 0
fi

release="$(bash clients/demo/tools/demo-release.sh)"
sample="clients/demo/sample/$release/sample.json"
if out="$(bash clients/demo/tools/extract-sample.sh --check 2>&1)"; then
    pass "$sample is what the mocks serve${out:+ ($out)}"
else
    fail "$sample is stale: $out"
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
bash clients/demo/tools/extract-sample.sh --out "$tmp/a.json" >/dev/null 2>&1
bash clients/demo/tools/extract-sample.sh --out "$tmp/b.json" >/dev/null 2>&1
if [ -s "$tmp/a.json" ] && cmp -s "$tmp/a.json" "$tmp/b.json"; then
    pass "two extractions are byte-identical"
else
    fail "extraction is not deterministic"
fi

# A copy with one value changed is refused (the drift the check exists for).
node -e 'const fs = require("fs"); const s = fs.readFileSync(process.argv[1], "utf8");
         fs.writeFileSync(process.argv[2], s.replace("\"conf\":54", "\"conf\":55"));' "$sample" "$tmp/drift.json"
if cmp -s "$sample" "$tmp/drift.json"; then
    fail "the seeded change did not apply"
elif bash clients/demo/tools/extract-sample.sh --check "$tmp/drift.json" >/dev/null 2>&1; then
    fail "a changed sample was accepted"
else
    pass "a changed sample is refused"
fi

# The sample is read from the tag's mocks, not the tree's: checked against a commit
# whose mocks differ from the tag's (the last one that touched sdk/ts/src/mock, when it
# is after the tag), the committed sample is refused. Skipped while the tree's mocks are
# still the tag's, or in a clone without the tag. Only the mocks are compared: the rest
# of sdk/ts/src (the HTTP gateway, @midgard/sdk/core) can change without moving the
# sample, and must not make this check fail. [AC-C-13] [FR-C-5]
tag="v$release"
last="$(git rev-list -1 HEAD -- sdk/ts/src/mock 2>/dev/null)"
if git rev-parse -q --verify "$tag^{commit}" >/dev/null && [ -n "$last" ] \
        && ! git diff --quiet "$tag" "$last" -- sdk/ts/src/mock; then
    out="$(MIDGARD_SAMPLE_TAG="$last" bash clients/demo/tools/extract-sample.sh --check 2>&1)"
    if [ $? -ne 0 ] && grep -q "is not what the $last mocks serve" <<<"$out"; then
        pass "the sample is the tag's mocks, not the tree's (mocks moved since $tag)"
    else
        fail "the sample did not depend on the tag's mocks: $out"
    fi
else
    echo "skip  tag pinning: the tree's mocks are still $tag's, or the tag is not here"
fi

# A missing tag fails where it is required (CI), and only warns where it is not.
missing="v0.0.0-no-such-tag"
if out="$(MIDGARD_SAMPLE_TAG="$missing" MIDGARD_REQUIRE_TAG=1 bash clients/demo/tools/extract-sample.sh --check 2>&1)"; then
    fail "a missing tag was accepted under MIDGARD_REQUIRE_TAG=1"
elif grep -q "MIDGARD_REQUIRE_TAG=1" <<<"$out"; then
    pass "a missing tag fails under MIDGARD_REQUIRE_TAG=1"
else
    fail "a missing tag failed for another reason: $out"
fi
# Without the tag the tree's mocks are used, so the comparison may then fail if they
# have moved since the release; the missing tag itself is only a warning.
out="$(MIDGARD_SAMPLE_TAG="$missing" MIDGARD_REQUIRE_TAG= bash clients/demo/tools/extract-sample.sh --check 2>&1)"
if grep -q "warning: tag $missing not present" <<<"$out" && ! grep -q "MIDGARD_REQUIRE_TAG=1" <<<"$out"; then
    pass "a missing tag only warns without MIDGARD_REQUIRE_TAG"
else
    fail "a missing tag without MIDGARD_REQUIRE_TAG did not just warn: $out"
fi

# Nothing in it that the mocks do not serve: no synthetic hour.
if node -e 'const b = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
            process.exit(b.format === "midgard-sample-data" && !("heimdall.motion" in b.collections) ? 0 : 1);' "$sample"; then
    pass "the sample holds only mock collections"
else
    fail "the sample holds a collection the mocks do not serve"
fi

[ "$failures" -eq 0 ] || { echo "$failures failure(s)"; exit 1; }
