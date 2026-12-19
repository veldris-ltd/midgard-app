#!/usr/bin/env bash
# Start one binary of a built image through the image's own entrypoint, as a pod does,
# and give up if it does not exit in time. [RC-18] [AC-B-1]
#
#   bash deploy/images/start.sh PLATFORM BINARY IMAGE
#
# Runs IMAGE for PLATFORM (linux/amd64, linux/arm64) with MIDGARD_SERVICE=BINARY and
# the argument --help, with no network, detached, and waits for it to exit. Prints
# everything the container printed, and why it could not start if it could not.
# deploy/images/build.sh reads the entrypoint's verdict from that output.
#
# Exit 0 when the container exited, whatever its own status (the binary is given --help
# only so that it exits; its verdict is in the output). Exit 1 when docker could not
# start it. Exit 124 when it was still running after MIDGARD_IMAGES_START_TIMEOUT
# seconds (default 120): it is removed, and what it printed so far is shown. A start
# under emulation that hangs (QEMU 8.2 does, on an aarch64 runner, for x86_64) fails
# here in minutes instead of holding a release job until the forge cancels it.
#
# A start through `docker run` in the foreground cannot be bounded this way: on a
# timeout, docker passes the signal to the container, and a hung emulator ignores it.
set -uo pipefail

[ "$#" -eq 3 ] || { sed -n '5,5p' "$0" | sed 's/^# *//' >&2; exit 2; }
platform="$1" bin="$2" image="$3"
limit="${MIDGARD_IMAGES_START_TIMEOUT:-120}"
case "$limit" in '' | *[!0-9]*) echo "start: MIDGARD_IMAGES_START_TIMEOUT must be a number of seconds" >&2; exit 2 ;; esac
DOCKER="${DOCKER:-docker}"
name="mg-start-$$-${RANDOM}"

cleanup() { "$DOCKER" rm -f "$name" >/dev/null 2>&1 || true; }
trap cleanup EXIT

if ! err="$("$DOCKER" run -d --name "$name" --network none --platform "$platform" \
    -e MIDGARD_SERVICE="$bin" "$image" --help 2>&1 >/dev/null)"; then
    printf '%s\n' "$err"
    "$DOCKER" logs "$name" 2>&1 || true
    exit 1
fi

waited=0
while [ "$("$DOCKER" inspect -f '{{.State.Running}}' "$name" 2>/dev/null)" = true ]; do
    if [ "$waited" -ge "$limit" ]; then
        "$DOCKER" logs "$name" 2>&1 || true
        echo "start: $bin ($platform) was still running after ${limit}s, so it was stopped"
        exit 124
    fi
    sleep 1
    waited=$((waited + 1))
done
"$DOCKER" logs "$name" 2>&1 || true
state="$("$DOCKER" inspect -f '{{.State.Error}}' "$name" 2>/dev/null || true)"
[ -z "$state" ] || printf '%s\n' "$state"
exit 0
