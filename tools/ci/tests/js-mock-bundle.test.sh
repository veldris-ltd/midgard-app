#!/usr/bin/env bash
# The mock gateway and its fixtures stay out of the midgard and admin consoles' http
# builds. [AC-25.2] [RF-CA-11] (VLD-ANB-MIDGARD-0086)
#
#   bash tools/ci/tests/js-mock-bundle.test.sh
#
# The console loads `@midgard/sdk/mock` by dynamic import in mock mode only, so a build
# with VITE_GATEWAY=http must hold no trace of it, and one with VITE_GATEWAY=mock must.
# The witness is AUD-1042, the id of the first seeded audit record in
# sdk/ts/src/mock/fixtures.ts: a string that exists in the mock fixtures and nowhere
# else in the workspace's sources. The admin console's is security-duty, in the
# demonstration break-glass screen's made-up alert list.
#
# Needs pnpm and an installed workspace (`pnpm install --frozen-lockfile`); without
# them it skips, so the selftest job, which has no node, still passes. The js-build
# job, which has both, runs it.
set -uo pipefail

cd "$(dirname "$0")/../../.."
failures=0

pass() { echo "ok    $1"; }
fail() {
    echo "FAIL  $1"
    failures=$((failures + 1))
}

if ! command -v pnpm >/dev/null 2>&1; then
    echo "skip  js-mock-bundle: pnpm is not on PATH"
    exit 0
fi
if [ ! -d products/midgard/ui/node_modules/vite ] || [ ! -d products/admin/ui/node_modules/vite ]; then
    echo "skip  js-mock-bundle: the workspace is not installed (pnpm install --frozen-lockfile)"
    exit 0
fi

# build CONSOLE MODE: build it with VITE_GATEWAY=MODE into $dist; 0 when it built.
build() {
    rm -rf "$dist"
    VITE_GATEWAY="$2" pnpm --filter "@midgard/console-$1" build >/dev/null 2>&1
}

# bundled LITERAL: 0 when it is in any emitted script.
bundled() { grep -l -- "$1" "$dist"/assets/*.js >/dev/null 2>&1; }

# check CONSOLE LITERAL SOURCE: LITERAL is in SOURCE alone, in the mock build, and not
# in the http one.
check() {
    local console="$1" literal="$2" source="$3" others
    dist="products/$console/ui/dist"
    # The witness must be fixture-only, or its absence proves nothing.
    others="$(grep -rl --include='*.ts' --include='*.tsx' -- "$literal" sdk ui products 2>/dev/null \
        | grep -v -e '/node_modules/' -e '/dist/' | grep -vxF -- "$source" || true)"
    if [ -z "$others" ] && grep -q -- "$literal" "$source"; then
        pass "$literal appears in $source and in no other source"
    else
        fail "$literal is not a fixture-only literal (also in: ${others:-nothing, and not in $source})"
    fi
    if ! build "$console" http; then
        fail "the $console http build failed (VITE_GATEWAY=http pnpm --filter @midgard/console-$console build)"
    elif bundled "$literal"; then
        fail "the $console http build holds the fixtures ($literal in $(grep -l -- "$literal" "$dist"/assets/*.js | tr '\n' ' '))"
    else
        pass "the $console http build holds no fixture"
    fi
    if ! build "$console" mock; then
        fail "the $console mock build failed (VITE_GATEWAY=mock pnpm --filter @midgard/console-$console build)"
    elif bundled "$literal"; then
        pass "the $console mock build holds the fixtures"
    else
        fail "the $console mock build does not hold $literal: the witness no longer tells the builds apart"
    fi
    # Later steps see nothing of this test.
    rm -rf "$dist"
}

check midgard AUD-1042 sdk/ts/src/mock/fixtures.ts
check admin security-duty products/admin/ui/src/screens/BreakGlassScreen.tsx

if [ "$failures" -ne 0 ]; then
    echo "js-mock-bundle: $failures failure(s)"
    exit 1
fi
echo "js-mock-bundle: all passed"
