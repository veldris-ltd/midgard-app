#!/usr/bin/env bash
# Tests for Midgard's own Linux (deploy/host-image), offline, with a small stand-in lock:
# the image holds exactly what is pinned, is the same bytes every time, and is refused
# when a file is missing, altered or already in the base. The committed lock, licence
# table, policy and advisory snapshot agree. [RC-33] [AC-M-6]
#
#   bash tools/ci/tests/host-image.test.sh
set -uo pipefail

src="$(cd "$(dirname "$0")/../../.." && pwd)"
tool="$src/deploy/host-image/host-image.sh"
failures=0
pass() { echo "ok    $1"; }
fail() { echo "FAIL  $1"; failures=$((failures + 1)); }
is() { if [ "$2" = "$3" ]; then pass "$1"; else fail "$1: wanted '$2', got '$3'"; fi; }
refuses() { # refuses NAME WORDS COMMAND...
    local name="$1" words="$2" said
    shift 2
    if said="$("$@" 2>&1)"; then fail "$name: it was accepted"; return; fi
    case "$said" in *"$words"*) pass "$name" ;; *) fail "$name: wanted '$words', got '$said'" ;; esac
}
if ! command -v sha256sum >/dev/null 2>&1 || [[ "$(tar --version 2>/dev/null)" != *GNU* ]]; then
    echo "skip  host-image: GNU tar and sha256sum are needed; the release builds on Linux"
    exit 0
fi

tmp="$(mktemp -d)"
trap 'rm -rf "${tmp:?}"' EXIT
sum() { sha256sum "$1" | cut -d' ' -f1; }

# --- a stand-in base, in pax format as Ubuntu's is, two packages and a key -------------
from="$tmp/from"
mkdir -p "$from" "$tmp/base/etc/apt/sources.list.d" "$tmp/base/usr/lib" "$tmp/base/var/cache"
echo base > "$tmp/base/etc/os-release"
base() { tar -C "$tmp/base" --format=posix -cf - . | gzip -n > "$from/base-$1.tar.gz"; }
base amd64; base arm64
echo key > "$from/docker.asc"
for a in amd64 arm64; do echo "one $a" > "$from/one_$a.deb"; echo "two $a" > "$from/libtwo2.0t64_$a.deb"; done
lock() {
    echo "# a stand-in"
    echo "key all $(sum "$from/docker.asc") https://example.invalid/key"
    echo "module one example.invalid/one 1.0"
    for a in amd64 arm64; do
        echo "base $a $(sum "$from/base-$a.tar.gz") https://example.invalid/base"
        echo "deb $a libtwo2.0t64 1:2-1 two 1:2-1 $(sum "$from/libtwo2.0t64_$a.deb") https://example.invalid/two"
        echo "deb $a one 1.0 one 1.0 $(sum "$from/one_$a.deb") https://example.invalid/one"
        echo "in-base $a sh 1 sh 1"
    done
}
export HOST_IMAGE_LOCK="$tmp/lock"
lock > "$HOST_IMAGE_LOCK"

build() { bash "$tool" build --arch "$1" --from "$from" --out "$tmp/$2"; }
build x86_64 a >/dev/null 2>&1
is "the image builds" 0 "$?"
image="$tmp/a/midgard-host-wsl-x86_64.tar.gz"
sleep 1
touch "$from"/*
build x86_64 b >/dev/null 2>&1
is "it is the same bytes another time" "$(sum "$image")" "$(sum "$tmp/b/midgard-host-wsl-x86_64.tar.gz")"
is "the report names those bytes" 1 "$(grep -c "\"sha256\": \"$(sum "$image")\".*\"reproducible\": true" "$tmp/a/midgard-host-wsl-x86_64.repro.json")"

list="$(tar -tzf "$image")"
is "no entry is there twice" "" "$(sort <<<"$list" | uniq -d)"
is "the base is in it unchanged" base "$(tar -xzOf "$image" ./etc/os-release)"
is "it says whose Linux it is" wsl "$(tar -xzOf "$image" ./etc/midgard/hosted)"
is "it holds this architecture's packages and no other's" \
    "libtwo2.0t64_amd64.deb one_amd64.deb " "$(grep -o '[^/]*\.deb$' <<<"$list" | sort | tr '\n' ' ')"
mkdir "$tmp/x"
tar -xzf "$image" -C "$tmp/x"
if (cd "$tmp/x/var/cache/midgard-host" && sha256sum --quiet --strict -c SHA256SUMS); then
    pass "its own list matches its packages"
else
    fail "its own list matches its packages"
fi
verbose="$(tar --numeric-owner -tvzf "$image")"
is "the setup can be run, and everything added is root's" 1 \
    "$(grep -c '^-rwxr-xr-x 0/0 .*usr/lib/midgard/host-setup$' <<<"$verbose")"
is "nothing added can be written by others" "" "$(grep 'midgard\|wsl.conf\|docker' <<<"$verbose" | grep -v '^[-d]rw[x-]r-[x-]r-[x-] 0/0' || true)"
conf="$(tar -xzOf "$image" ./etc/wsl.conf)"
is "Windows' drives and programs are out of reach" 3 "$(grep -c '^enabled=false$\|^appendWindowsPath=false$' <<<"$conf")"
is "systemd is not asked for before it is installed" 0 "$(grep -c '^systemd' <<<"$conf")"

# --- refusals ---------------------------------------------------------------------------
echo changed > "$from/one_arm64.deb"
refuses "a changed package is refused" "one_arm64.deb is not the file the lock pins" build aarch64 c
is "and nothing is left behind" "" "$(find "$tmp/c" -name '*.tar.gz' 2>/dev/null)"
rm "$from/one_arm64.deb"
refuses "a missing package is refused" "one_arm64.deb is missing" bash "$tool" check "$from"
echo "one arm64" > "$from/one_arm64.deb"
mkdir -p "$tmp/base/etc/midgard"
echo server > "$tmp/base/etc/midgard/hosted"
base amd64
lock > "$HOST_IMAGE_LOCK"
refuses "a base that already has one of the files is refused" "already holds /etc/midgard/hosted" build x86_64 d
for bad in "deb amd64 ../x 1 x 1 $(sum "$from/docker.asc") https://x" "deb amd64 x 1 x 1 abc https://x" \
    "deb amd64 x 1 x 1 $(sum "$from/docker.asc") http://x" "what is this"; do
    echo "$bad" > "$HOST_IMAGE_LOCK"
    refuses "a lock line is refused: ${bad:0:22}" "malformed lock line" bash "$tool" check "$from"
done
refuses "an unknown architecture is refused" "host-image.sh" build riscv64 e

# --- host-setup refuses anywhere else ---------------------------------------------------
setup="$tmp/host-setup"
tr -d '\r' < "$src/deploy/host-image/files/host-setup" > "$setup"
if [ ! -e /etc/midgard/host-ready ]; then
    is "elsewhere, the setup says it is not ready" "not ready" "$(sh "$setup" --status)"
    if [ "$(id -u)" = 0 ]; then words="nothing was changed"; else words="run it as root"; fi
    [ -e /etc/midgard/hosted ] || refuses "elsewhere, the setup changes nothing" "$words" sh "$setup"
fi

# --- the committed files agree ----------------------------------------------------------
real="$(tr -d '\r' < "$src/deploy/host-image/host-image.lock")"
rows() { awk -v a="$1" '($1 == "deb" || $1 == "in-base") && $2 == a { print $3, $4 }' <<<"$real" | sort; }
is "both architectures have the same packages at the same versions" "$(rows amd64)" "$(rows arm64)"
sources="$(awk '$1 == "deb" || $1 == "in-base" { print $5 }' <<<"$real" | sort -u)"
is "every source package has a licence, and none is listed for nothing" "$sources" \
    "$(tr -d '\r' < "$src/deploy/host-image/licences.txt" | awk '!/^#/ && NF { print $1 }' | sort -u)"
is "the advisory snapshot was made for these packages" \
    "$({ awk '($1 == "deb" && $8 ~ /snapshot.ubuntu.com/) || $1 == "in-base" { print "ubuntu", $5 }' <<<"$real"
         awk '$1 == "module" { print "go", $3 }' <<<"$real"; } | LC_ALL=C sort -u)" \
    "$(tr -d '\r' < "$src/vendor/advisory-db-host/packages.txt")"

echo
if [ "$failures" -gt 0 ]; then echo "$failures test(s) failed."; exit 1; fi
echo "host-image: all tests passed."
