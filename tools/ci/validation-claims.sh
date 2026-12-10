#!/usr/bin/env bash
# No document or source file claims a validation the project does not hold.
# [AMN-CAV-003] [NFR-OSS-1]
#
#   bash tools/ci/validation-claims.sh
#
# No Midgard cryptographic implementation holds a CAVP algorithm certificate, and no
# module holds a FIPS 140-3 certificate. Until one does, nothing in the tree may call
# the cryptography "ACVP-validated", "CAVP-validated", "FIPS-validated",
# "FIPS 140-3 validated" or "FIPS-certified", in any spelling. The repository is
# public, so a stray claim is a public misstatement.
#
# A line that has to name the phrase in order to deny it (a policy statement such as
# this header) carries the marker `validation-claim: denied` on the same line. The
# check reads every tracked text file except vendor/, this script and its self-test.
#
# When a certificate exists, add its number here with the implementation it covers,
# and allow the claim only on lines that cite that number.
#
# MIDGARD_VALIDATION_ROOT names another directory to scan, for the self-test.
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
. "$here/lib.sh"
root="${MIDGARD_VALIDATION_ROOT:-$here/../..}"
cd "$root" || exit 1

pattern='(acvp|cavp|cmvp|fips)[ _-]*(140[ -]*[23][ _-]*)?(validated|certified)'

if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    hits="$(git grep --untracked -I -n -i -E "$pattern" -- \
        ':!vendor' ':!tools/ci/validation-claims.sh' \
        ':!tools/ci/tests/validation-claims.test.sh' 2>/dev/null)"
else
    hits="$(grep -r -I -n -i -E "$pattern" . 2>/dev/null | sed 's|^\./||')"
fi

offending="$(printf '%s\n' "$hits" | grep -v 'validation-claim: denied' | grep -v '^$')"
if [ -n "$offending" ]; then
    ci_error "validation-claims: the tree claims a CAVP or FIPS 140-3 validation that does not exist"
    printf '%s\n' "$offending" | sed 's/^/  /' >&2
    echo "  Say what is true (for example: tested against NIST sample vectors, no certificate)," >&2
    echo "  or mark a line that denies the claim with 'validation-claim: denied'." >&2
    exit 1
fi
echo "validation-claims: no unsupported validation claim"
