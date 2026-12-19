#!/usr/bin/env bash
# Tests for deploy/images/start.sh, which starts one binary of a release image through
# its entrypoint and gives up when it does not exit in time. [RC-18] [AC-B-1]
#
#   bash tools/ci/tests/image-start.test.sh
#
# No docker is needed: DOCKER names a stand-in that plays a container which exits, one
# docker cannot start, and one that never exits (as a hung emulator does), so that a
# start can never again hold a release job for hours.
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
start="$here/../../../deploy/images/start.sh"
failures=0
pass() { echo "ok    $1"; }
fail() {
    echo "FAIL  $1"
    failures=$((failures + 1))
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# The stand-in docker. FAKE_MODE: exits | refused | hangs. It records every call.
cat > "$work/docker" <<'EOF'
#!/usr/bin/env bash
echo "$*" >> "$FAKE_LOG"
case "$1" in
    run)
        [ "$FAKE_MODE" = refused ] && { echo "exec /usr/local/bin/mg-verify: exec format error" >&2; exit 125; }
        echo cid ;;
    inspect)
        case "$3" in
            '{{.State.Running}}') [ "$FAKE_MODE" = hangs ] && echo true || echo false ;;
            '{{.State.Error}}') echo "" ;;
        esac ;;
    logs)
        echo "verify-before-run: OK — starting bifrost-fleet"
        [ "$FAKE_MODE" = hangs ] && echo "x86_64-binfmt-P: QEMU internal SIGSEGV" ;;
    rm) : ;;
esac
EOF
chmod +x "$work/docker"

run_start() { # MODE [ENV...]
    local mode="$1"; shift
    : > "$work/calls"
    out="$(env DOCKER="$work/docker" FAKE_LOG="$work/calls" FAKE_MODE="$mode" "$@" \
        bash "$start" linux/amd64 bifrost-fleet registry.example/bifrost-fleet:1 2>&1)"
    status=$?
}

run_start exits
[ "$status" = 0 ] && grep -q 'verify-before-run: OK — starting bifrost-fleet' <<<"$out" &&
    pass "a container that exits gives its output and exit 0" ||
    fail "a container that exits gives its output and exit 0 (status $status): $out"
grep -q -- '--network none --platform linux/amd64 -e MIDGARD_SERVICE=bifrost-fleet registry.example/bifrost-fleet:1 --help' "$work/calls" &&
    pass "it starts the image detached, with no network, for the platform asked" ||
    fail "it starts the image detached, with no network, for the platform asked: $(cat "$work/calls")"
grep -q '^rm -f mg-start-' "$work/calls" &&
    pass "the container is removed afterwards" || fail "the container is removed afterwards: $(cat "$work/calls")"

run_start refused
[ "$status" = 1 ] && grep -q 'exec format error' <<<"$out" &&
    pass "a container docker cannot start gives exit 1 and the reason" ||
    fail "a container docker cannot start gives exit 1 and the reason (status $status): $out"

SECONDS=0
run_start hangs MIDGARD_IMAGES_START_TIMEOUT=2
took=$SECONDS
[ "$status" = 124 ] && grep -q 'was still running after 2s, so it was stopped' <<<"$out" &&
    pass "a container that never exits is stopped after the timeout, with exit 124" ||
    fail "a container that never exits is stopped after the timeout, with exit 124 (status $status): $out"
[ "$took" -lt 10 ] && pass "the timeout bounds the wait (${took}s)" || fail "the timeout bounds the wait: took ${took}s"
grep -q 'QEMU internal SIGSEGV' <<<"$out" &&
    pass "what a hung container printed is shown" || fail "what a hung container printed is shown: $out"
grep -q '^rm -f mg-start-' "$work/calls" &&
    pass "a hung container is removed" || fail "a hung container is removed: $(cat "$work/calls")"

run_start exits MIDGARD_IMAGES_START_TIMEOUT=soon
[ "$status" = 2 ] && pass "a timeout that is not a number is refused" ||
    fail "a timeout that is not a number is refused (status $status): $out"

# build.sh starts every image through start.sh, never through a foreground docker run.
build="$here/../../../deploy/images/build.sh"
grep -q 'bash deploy/images/start.sh "linux/$d" "$bin" "$tag"' "$build" &&
    ! grep -q 'docker run --rm' "$build" &&
    pass "build.sh starts images only through start.sh" ||
    fail "build.sh starts images only through start.sh"
# The deploy kit carries start.sh beside build.sh, for install.sh --rebuild.
grep -q 'deploy/images/build.sh deploy/images/start.sh' "$here/../../../deploy/air-gap-bundle/kit.sh" &&
    pass "the air-gap deploy kit carries start.sh with build.sh" ||
    fail "the air-gap deploy kit carries start.sh with build.sh"

[ "$failures" -eq 0 ] || { echo "$failures failure(s)"; exit 1; }
echo "image-start: all checks passed"
