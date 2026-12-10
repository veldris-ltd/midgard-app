#!/usr/bin/env bash
# tools/ci/no-demo-credentials.sh fails a binary that holds a demo password.
# (AMN-CRY-044) [MG-SEC-06]
#
#   bash tools/ci/tests/no-demo-credentials.test.sh
set -uo pipefail

repo_root="$(cd "$(dirname "$0")/../../.." && pwd)"
check="$repo_root/tools/ci/no-demo-credentials.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failures=0

printf '\x7fELF\0\0release bytes\0' > "$work/clean"
printf '\x7fELF\0\0midgard-demo\0more' > "$work/demo"
printf '\x7fELF\0midgard-approve\0' > "$work/approver"

expect() {
    bash "$check" "$2" > "$work/out" 2>&1
    local rc=$?
    if [ "$rc" -eq "$3" ]; then echo "ok    $1"; else
        echo "FAIL  $1 (exit $rc)"; sed 's/^/      /' "$work/out"; failures=$((failures + 1)); fi
}
expect "a binary without the passwords passes" "$work/clean" 0
expect "the operator password fails" "$work/demo" 1
expect "the approver password fails" "$work/approver" 1
expect "a missing binary fails" "$work/absent" 1
[ "$failures" -eq 0 ]
