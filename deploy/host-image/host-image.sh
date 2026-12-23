#!/usr/bin/env bash
# Midgard's own Linux for a user's computer, as one signed file per architecture that the
# Windows client imports into WSL (docs/plans/2026-12-23-desktop-server-design.md,
# section 2; deploy/host-image/README.md). [RC-33] [RC-07] [AC-M-6]
#
#   bash deploy/host-image/host-image.sh fetch DIR     connected: every pinned file into DIR
#   bash deploy/host-image/host-image.sh check DIR     offline: every file is there, as pinned
#   bash deploy/host-image/host-image.sh build --arch x86_64|aarch64 --from DIR --out OUT
#                                                      offline: build it twice, compare, emit
#
# The image is Ubuntu's base file system, byte for byte, with files added after it: the
# packages of host-image.lock, not yet installed, and the few files in files/. Building
# it runs nothing from inside it, so either architecture is built on any machine, with
# no emulation, no root and no network, and always to the same bytes. files/host-setup
# installs the packages on the first start.
#
# `build` writes, into OUT:
#   midgard-host-wsl-<arch>.tar.gz        the root file system, for `wsl --import`
#   midgard-host-wsl-<arch>.repro.json    the report mg-sign embeds, in mg-repro's format
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
LOCK="${HOST_IMAGE_LOCK:-$here/host-image.lock}"

die() { echo "host-image: $*" >&2; exit 1; }
usage() { sed -n '6,9p' "$0" | sed 's/^# *//' >&2; exit 2; }
sha256() { sha256sum "$1" | awk '{print $1}'; }

# "arch sha256 file url" for every file the lock pins; arch is all, amd64 or arm64.
files() {
    [ -f "$LOCK" ] || die "no lock file $LOCK"
    tr -d '\r' < "$LOCK" | awk '
        /^#/ || !NF { next }
        $1 == "in-base" && NF == 6 || $1 == "module" && NF == 4 { next }
        { s = f = u = "" }
        $1 == "base" && NF == 4 { a = $2; s = $3; f = "base-" $2 ".tar.gz"; u = $4 }
        $1 == "key"  && NF == 4 { a = $2; s = $3; f = "docker.asc"; u = $4 }
        $1 == "deb"  && NF == 8 { a = $2; s = $7; f = $3 "_" $2 ".deb"; u = $8 }
        length(s) != 64 || s !~ /^[0-9a-f]+$/ || f !~ /^[A-Za-z0-9][A-Za-z0-9.+_-]*$/ || u !~ /^https:\/\// {
            print "host-image: malformed lock line: " $0 > "/dev/stderr"; bad = 1; exit
        }
        { print a, s, f, u }
        END { exit bad }'
}

check() { # check DIR [ARCH]
    local dir="$1" only="${2:-}" list arch sha file _ problems=0
    list="$(files)" || exit 1
    while read -r arch sha file _; do
        [ -z "$only" ] || [ "$arch" = "$only" ] || [ "$arch" = all ] || continue
        if [ ! -f "$dir/$file" ]; then
            echo "host-image: $dir/$file is missing" >&2; problems=1
        elif [ "$(sha256 "$dir/$file")" != "$sha" ]; then
            echo "host-image: $dir/$file is not the file the lock pins" >&2; problems=1
        fi
    done <<<"$list"
    [ "$problems" = 0 ]
}

fetch() {
    local dir="$1" list
    mkdir -p "$dir"
    list="$(files)" || exit 1
    # Six at a time; each lands under its name only once it is the pinned file.
    # shellcheck disable=SC2016  # expanded by the inner shell
    awk '{print $2, $3, $4}' <<<"$list" | xargs -P 6 -L 1 bash -c '
        sha="$1" out="$0/$2" url="$3"
        [ -f "$out" ] && [ "$(sha256sum "$out" | cut -d" " -f1)" = "$sha" ] && exit 0
        curl -fsSL --proto "=https" --tlsv1.2 --retry 4 --retry-all-errors --max-time 300 -o "$out.part" "$url" ||
            { echo "host-image: could not fetch $url" >&2; exit 1; }
        [ "$(sha256sum "$out.part" | cut -d" " -f1)" = "$sha" ] ||
            { echo "host-image: $url is not the file the lock pins" >&2; exit 1; }
        mv "$out.part" "$out"' "$dir" || die "not every file could be fetched"
    check "$dir" || die "the fetched files are not all as pinned"
    echo "host-image: $(wc -l <<<"$list" | tr -d ' ') files in $dir, each as pinned"
}

pack() { # pack DEBARCH DIR OUT SCRATCH: SCRATCH is a new folder of this build's own
    local deb="$1" dir="$2" out="$3" s="$4" root="$4/root" name f
    mkdir -p "$root/etc/midgard" "$root/etc/apt/keyrings" "$root/etc/apt/sources.list.d" \
        "$root/usr/lib/midgard" "$root/var/cache/midgard-host"
    echo wsl > "$root/etc/midgard/hosted"
    tr -d '\r' < "$here/files/wsl.conf" > "$root/etc/wsl.conf"
    tr -d '\r' < "$here/files/host-setup" > "$root/usr/lib/midgard/host-setup"
    cp "$dir/docker.asc" "$root/etc/apt/keyrings/docker.asc"
    # The line mg-install writes, so Docker's updates arrive as on any server.
    echo "deb [arch=$deb signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/ubuntu noble stable" \
        > "$root/etc/apt/sources.list.d/docker.list"
    files | awk -v a="$deb" '$1 == a && $3 ~ /\.deb$/ {print $2 "  " $3}' | LC_ALL=C sort -k2 \
        > "$root/var/cache/midgard-host/SHA256SUMS"
    while read -r _ name; do cp "$dir/$name" "$root/var/cache/midgard-host/$name"; done \
        < "$root/var/cache/midgard-host/SHA256SUMS"
    gzip -dc "$dir/base-$deb.tar.gz" > "$s/image.tar"
    # The base's entries stay as Ubuntu made them. A folder it already has is not added
    # again; a file it already has would be silently replaced, so that is refused.
    tar -tf "$s/image.tar" | sed 's|^\./||; s|/$||' | LC_ALL=C sort > "$s/has"
    (cd "$root" && find . -mindepth 1 | sed 's|^\./||' | LC_ALL=C sort) > "$s/adds"
    : > "$s/list"
    while read -r f; do
        if grep -qxF -- "$f" "$s/has"; then
            [ -d "$root/$f" ] || die "the base image already holds /$f"
        elif [ "$f" != usr/lib/midgard/host-setup ]; then
            echo "./$f" >> "$s/list"
        fi
    done < "$s/adds"
    # The base is a pax archive, so what is added is too, and tar would write each file's
    # access and change times beside the fixed one.
    local fixed=(--no-recursion --mtime=@1 --owner=0 --group=0 --numeric-owner --format=posix
        "--pax-option=delete=atime,delete=ctime")
    tar --append -f "$s/image.tar" -C "$root" "${fixed[@]}" --mode='u=rwX,go=rX' -T "$s/list"
    tar --append -f "$s/image.tar" -C "$root" "${fixed[@]}" --mode=0755 ./usr/lib/midgard/host-setup
    # The packages are compressed already, so a higher level saves next to nothing.
    gzip -n -1 < "$s/image.tar" > "$out"
}

build() {
    local arch="$1" from="$2" out="$3" deb id file d1 d2 same=false p1 p2
    case "$arch" in x86_64) deb=amd64 ;; aarch64) deb=arm64 ;; *) usage ;; esac
    id="midgard-host-wsl-$arch"; file="$id.tar.gz"
    check "$from" "$deb" || die "$from does not hold every pinned file; run: bash deploy/host-image/host-image.sh fetch $from"
    mkdir -p "$out"
    scratch="$(mktemp -d)"
    trap 'rm -rf "${scratch:?}"' EXIT
    mkdir "$scratch/a" "$scratch/b"
    pack "$deb" "$from" "$scratch/1.tar.gz" "$scratch/a" & p1=$!
    pack "$deb" "$from" "$scratch/2.tar.gz" "$scratch/b" & p2=$!
    wait "$p1" || die "$id did not build"
    wait "$p2" || die "$id did not build"
    d1="$(sha256 "$scratch/1.tar.gz")"; d2="$(sha256 "$scratch/2.tar.gz")"
    [ "$d1" = "$d2" ] && same=true
    printf '{\n  "target": "%s-unknown-linux-gnu",\n  "packages": [\n    { "package": "%s", "artefact": "%s", "sha256": "%s", "digest_run1": "%s", "digest_run2": "%s", "reproducible": %s, "excepted": false }\n  ]\n}\n' \
        "$arch" "$id" "$file" "$d1" "$d1" "$d2" "$same" > "$out/$id.repro.json"
    [ "$same" = true ] || die "two builds differ ($d1, $d2): $id is not reproducible"
    cp "$scratch/1.tar.gz" "$out/$file"
    echo "host-image: $out/$file ($(wc -c < "$out/$file" | tr -d ' ') bytes, $d1), built twice to the same bytes"
}

case "${1:-}" in
    fetch) [ "$#" = 2 ] || usage; fetch "$2" ;;
    check) [ "$#" = 2 ] || usage; check "$2" && echo "host-image: every file in $2 is as pinned" ;;
    build)
        [ "$#" = 7 ] && [ "$2" = --arch ] && [ "$4" = --from ] && [ "$6" = --out ] || usage
        build "$3" "$5" "$7" ;;
    *) usage ;;
esac
