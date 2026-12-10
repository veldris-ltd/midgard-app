#!/usr/bin/env bash
# A release gateway binary carries no demo password. (AMN-CRY-044) [MG-SEC-06]
#
#   bash tools/ci/no-demo-credentials.sh BINARY...
#
# The development gateway's demo logins are compiled only with http-gateway's
# `dev-demo` feature. This reads each binary as bytes (what `strings` would show) and
# fails if any demo password is in it. The passwords are read from the source, so the
# check follows them if they change. `just check-demo-credentials` builds the release
# gateway and runs this on it.
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
. "$here/lib.sh"
src="$here/../../services/http-gateway/src/lib.rs"

[ "$#" -ge 1 ] || { echo "usage: $0 BINARY..." >&2; exit 2; }
mapfile -t passwords < <(sed -nE 's/^pub const DEMO_[A-Z_]*PASSWORD: &str = "([^"]+)";/\1/p' "$src")
if [ "${#passwords[@]}" -eq 0 ]; then
    ci_error "no-demo-credentials: no demo password constants found in $src; update this check"
    exit 1
fi
failed=0
for bin in "$@"; do
    [ -f "$bin" ] || { ci_error "no-demo-credentials: $bin not found"; failed=1; continue; }
    for pw in "${passwords[@]}"; do
        if LC_ALL=C grep -aqF -- "$pw" "$bin"; then
            ci_error "no-demo-credentials: $bin contains a demo password"
            failed=1
        fi
    done
done
[ "$failed" -eq 0 ] && echo "no-demo-credentials: no demo password in $*"
exit "$failed"
