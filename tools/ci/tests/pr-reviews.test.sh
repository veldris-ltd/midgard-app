#!/usr/bin/env bash
# Tests for tools/ci/pr-reviews.sh, against a stub gh that answers from fixtures and
# never reaches GitHub. [AMN-SOC-011] [VLD-ANB-MIDGARD-0069]
#
#   bash tools/ci/tests/pr-reviews.test.sh
#
# The claim under test: the export holds every pull request merged into the named
# bases inside the period and no other (not a closed, unmerged one, not one merged the
# second before or after); each record carries its author and approving reviews; a
# pull request counts as independently approved only when someone other than its
# author approved it, and as approved on its head commit only when such an approval
# names the head; the script exits 1, after writing the file, when one is not
# independently approved, and 0 when all are; it makes only reads; bad arguments stop
# it before any call. Fixtures are in tests/fixtures/pr-reviews: canned API answers
# with made-up logins, where pulls-main.json is two pages back to back, as
# `gh api --paginate` prints them, and reviews-<n>.json is pull request n's reviews.
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../pr-reviews.sh"
fixtures="$here/fixtures/pr-reviews"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failures=0

pass() { echo "ok    $1"; }
fail() {
    echo "FAIL  $1"
    failures=$((failures + 1))
}

if ! command -v python3 >/dev/null 2>&1; then
    echo "skip  pr-reviews: python3 is not on this runner"
    exit 0
fi

mkdir -p "$work/stubs"
cat > "$work/stubs/gh" <<'STUB'
#!/usr/bin/env bash
args="$*"
echo "gh $args" >> "$STUB_LOG"
case "$args" in
    *"-X "* | *"--method"*) echo "stub gh: a write was attempted: $args" >&2; exit 1 ;;
    "api repos/veldris-ltd/midgard-app/pulls?state=closed&base="*"&per_page=100 --paginate")
        base="${args#*base=}"; base="${base%%&*}"
        cat "$STUB_FIXTURES/pulls-$base.json" 2>/dev/null || echo '[]'
        ;;
    "api repos/veldris-ltd/midgard-app/pulls/"*"/reviews?per_page=100 --paginate")
        n="${args#*pulls/}"; n="${n%%/*}"
        cat "$STUB_FIXTURES/reviews-$n.json" 2>/dev/null || echo '[]'
        ;;
    *) echo "stub gh: unexpected call: $args" >&2; exit 1 ;;
esac
STUB
chmod +x "$work/stubs/gh"

run() { # run ARG... ; sets $out and $status
    : > "$work/log"
    out="$(STUB_LOG="$work/log" STUB_FIXTURES="$fixtures" PATH="$work/stubs:$PATH" bash "$script" "$@" 2>&1)"
    status=$?
}

# Read a field of the export with python3: q FILE EXPRESSION (d is the document).
q() { python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1],encoding="utf-8")); print(eval(sys.argv[2]))' "$1" "$2" | tr -d '\r'; }

# --- bad arguments stop before any call -------------------------------------------------
for args in "--since 2026-10-01" "--repo veldris-ltd/midgard-app" \
    "--repo veldris-ltd/midgard-app --since 1 Oct" \
    "--repo veldris-ltd/midgard-app --since 2026-12-01 --until 2026-11-01" \
    "--repo bad --since 2026-10-01" "--repo veldris-ltd/midgard-app --since 2026-10-01 --base 'main dev'"; do
    eval "run $args"
    if [ "$status" = 2 ] && [ ! -s "$work/log" ]; then pass "usage error, no call: $args"
    else fail "usage error, no call: $args (status $status, calls: $(cat "$work/log"))"; fi
done

# --- the period across main and dev: one pull request lacks an independent approval ---
run --repo veldris-ltd/midgard-app --since 2026-10-01 --until 2026-12-31 --out "$work/ev" --date 2026-12-10
file="$work/ev/pr-reviews-2026-12-10.json"
[ "$status" = 1 ] && pass "exit 1 when a merged pull request has no independent approval" ||
    fail "exit 1 when a merged pull request has no independent approval (status $status): $out"
[ -s "$file" ] && pass "the export is written even then, as evidence of the exception" ||
    fail "the export is written: $out"
grep -q '#105' <<<"$out" && pass "the exception is named" || fail "the exception is named: $out"

if [ -s "$file" ]; then
    [ "$(q "$file" '[p["number"] for p in d["pull_requests"]]')" = "[101, 104, 105]" ] &&
        pass "exactly the pull requests merged in the period, closed-unmerged and out-of-period ones left out" ||
        fail "the pull requests in the period: $(q "$file" '[p["number"] for p in d["pull_requests"]]')"
    [ "$(q "$file" 'd["summary"]')" = "{'independently_approved': 2, 'independently_approved_on_head_commit': 1, 'merged': 3, 'not_independently_approved': [105]}" ] &&
        pass "the summary counts approvals by someone other than the author" ||
        fail "the summary: $(q "$file" 'd["summary"]')"
    [ "$(q "$file" '[(p["author"], [a["reviewer"] for a in p["approvals"]]) for p in d["pull_requests"]]')" = "[('alice', ['bob']), ('bob', ['alice']), ('alice', ['alice'])]" ] &&
        pass "each record carries its author and approvers; comments and change requests are not approvals" ||
        fail "authors and approvers: $(q "$file" '[(p["author"], [a["reviewer"] for a in p["approvals"]]) for p in d["pull_requests"]]')"
    [ "$(q "$file" '[p["independently_approved_on_head_commit"] for p in d["pull_requests"]]')" = "[True, False, False]" ] &&
        pass "an approval of an earlier commit is not an approval of the head" ||
        fail "approved on the head commit: $(q "$file" '[p["independently_approved_on_head_commit"] for p in d["pull_requests"]]')"
    [ "$(q "$file" '(d["repository"], d["exported_on"], d["period"], d["bases"])')" = "('veldris-ltd/midgard-app', '2026-12-10', {'since': '2026-10-01', 'until': '2026-12-31'}, ['main', 'dev'])" ] &&
        pass "the export names its repository, date, period and bases" ||
        fail "the export's header: $(q "$file" '(d["repository"], d["exported_on"], d["period"], d["bases"])')"
    python3 -I -c 'import json,sys; t=open(sys.argv[1],encoding="utf-8").read(); sys.exit(0 if t == json.dumps(json.loads(t), indent=2, sort_keys=True, ensure_ascii=False) + "\n" else 1)' "$file" &&
        pass "keys are sorted, so two exports diff cleanly" || fail "keys are sorted"
fi
grep -q 'reviews' "$work/log" && ! grep -q 'pulls/10[236]/' "$work/log" &&
    pass "reviews are read only for the pull requests in the export" ||
    fail "reviews read for: $(grep reviews "$work/log")"

# --- main only: every pull request independently approved -------------------------------
run --repo veldris-ltd/midgard-app --since 2026-10-01 --until 2026-12-31 --base main --out "$work/main" --date 2026-12-10
[ "$status" = 0 ] && pass "exit 0 when every merged pull request was approved by someone else" ||
    fail "exit 0 when all are independently approved (status $status): $out"
[ -s "$work/main/pr-reviews-2026-12-10.json" ] &&
    [ "$(q "$work/main/pr-reviews-2026-12-10.json" '[p["number"] for p in d["pull_requests"]]')" = "[101]" ] &&
    pass "--base limits the export to that branch" || fail "--base limits the export: $out"
! grep -q 'base=dev' "$work/log" && pass "and lists no other branch" || fail "lists no other branch: $(cat "$work/log")"

[ "$failures" -eq 0 ] || { echo "pr-reviews.test: $failures failure(s)"; exit 1; }
echo "pr-reviews.test: all passed"
