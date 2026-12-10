#!/usr/bin/env bash
# tools/ci/validation-claims.sh refuses a claimed CAVP or FIPS validation.
# [AMN-CAV-003]
#
#   bash tools/ci/tests/validation-claims.test.sh
set -uo pipefail

repo_root="$(cd "$(dirname "$0")/../../.." && pwd)"
check="$repo_root/tools/ci/validation-claims.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failures=0
pass() { echo "ok    $1"; }
fail() {
    echo "FAIL  $1"
    failures=$((failures + 1))
}

run() {
    rm -rf "$work/tree"
    mkdir -p "$work/tree"
    printf '%s\n' "$2" > "$work/tree/doc.md"
    MIDGARD_VALIDATION_ROOT="$work/tree" bash "$check" > "$work/out" 2>&1
    local rc=$?
    if [ "$rc" -eq "$3" ]; then pass "$1"; else fail "$1 (exit $rc)"; sed 's/^/      /' "$work/out"; fi
}

run "a true statement passes" 'Pure-Rust FIPS 203 implementation, tested against NIST sample vectors.' 0
run "ACVP-validated fails" 'pure-Rust, ACVP-validated FIPS 203/204/205' 1
run "CAVP validated fails" 'a CAVP validated implementation' 1
run "FIPS-validated fails" 'the "FIPS-validated" backend' 1
run "FIPS 140-3 validated fails" 'a FIPS 140-3 validated module' 1
run "FIPS certified fails, any case" 'Fips Certified cryptography' 1
run "a marked denial passes" 'Nothing here is FIPS-validated. <!-- validation-claim: denied -->' 0

if [ "$failures" -gt 0 ]; then
    echo "$failures case(s) failed"
    exit 1
fi
echo "all cases passed"
