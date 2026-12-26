#!/usr/bin/env bash
# Write host-image.lock again: every package of Midgard's own Linux at its newest version.
# A maintainer's step, connected, needing docker; review the difference and commit it.
#
#   bash deploy/host-image/lock.sh [SNAPSHOT]     SNAPSHOT is YYYYMMDDTHHMMSSZ (default: today 00:00 UTC)
#
# apt does the resolving, in a throwaway container, for both architectures, from Ubuntu's
# dated snapshot of its archive and from Docker's repository. It checks both archives'
# signatures (Ubuntu's keyring, and Docker's key by the fingerprint below), so each
# SHA-256 written here comes from signed metadata. The snapshot keeps every file
# available after Ubuntu has replaced it. The base image is checked against Ubuntu's
# signed SHA256SUMS.
#
# Docker's packages are not in Ubuntu's advisories, so their `module` lines name the Go
# modules they were built from. The engine's module is numbered apart from its packages
# (v2.0.0-beta.N): the line has the newest one whose commit a release candidate of the
# same minor version was cut from, so it may understate the version and never overstates it.
set -euo pipefail
export MSYS_NO_PATHCONV=1
here="$(cd "$(dirname "$0")" && pwd)"
snapshot="${1:-$(date -u +%Y%m%dT000000Z)}"
[[ "$snapshot" =~ ^20[0-9]{6}T[0-9]{6}Z$ ]] || { echo "usage: $0 [YYYYMMDDTHHMMSSZ]" >&2; exit 2; }
BASE="${HOST_BASE:-24.04.5}"
FPR=9DC858229FC7DD38854AE2D88D81803C0EBFCD88    # Docker's, as in mg-install
WANT="systemd systemd-sysv dbus ca-certificates curl gnupg openssl iproute2 iptables python3 nginx
docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin"
# shellcheck disable=SC2016  # the script runs in the container
docker run --rm -i -e S="$snapshot" -e BASE="$BASE" -e FPR="$FPR" -e WANT="$(tr '\n' ' ' <<<"$WANT")" \
    ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09 bash -s \
    > "$here/host-image.lock.new" <<'IN'
set -euo pipefail
exec 3>&1 1>&2
{ apt-get update -qq; apt-get install -y -qq --no-install-recommends curl ca-certificates git gpg gpgv ubuntu-keyring; } >/dev/null </dev/null
get() { curl -fsSL --proto '=https' --retry 4 "$@"; }
site=https://cdimage.ubuntu.com/ubuntu-base/releases/24.04/release
mkdir -p /w; cd /w
get "$site/SHA256SUMS" -o SHA256SUMS; get "$site/SHA256SUMS.gpg" -o SHA256SUMS.gpg
gpgv -q --keyring /usr/share/keyrings/ubuntu-archive-keyring.gpg SHA256SUMS.gpg SHA256SUMS
key=https://download.docker.com/linux/ubuntu/gpg
get "$key" -o docker.asc
[ "$(gpg --batch --show-keys --with-colons docker.asc 2>/dev/null | awk -F: '/^fpr:/{print $10; exit}')" = "$FPR" ] ||
    { echo "Docker's key is not the one expected"; exit 1; }

one() { # one ARCH: its rows, into rows-ARCH
    local a="$1" r="/w/$1" tgz="ubuntu-base-$BASE-base-$1.tar.gz" O sum p v s
    mkdir -p "$r/etc/sources.list.d" "$r/etc/apt.conf.d" "$r/etc/preferences.d" "$r/state/lists/partial" "$r/cache/archives/partial"
    get "$site/$tgz" -o "$r/$tgz"
    sum="$(awk -v f="*$tgz" '$2 == f {print $1}' SHA256SUMS)"
    [ -n "$sum" ] && [ "$(sha256sum "$r/$tgz" | cut -d' ' -f1)" = "$sum" ] || { echo "$tgz is not as signed"; return 1; }
    tar -xzOf "$r/$tgz" --wildcards '*var/lib/dpkg/status' > "$r/status"
    for s in noble noble-updates noble-security; do
        echo "deb [arch=$a signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] https://snapshot.ubuntu.com/ubuntu/$S $s main universe"
    done > "$r/etc/sources.list"
    echo "deb [arch=$a signed-by=/w/docker.asc] https://download.docker.com/linux/ubuntu noble stable" >> "$r/etc/sources.list"
    O=(-o "Dir::Etc=$r/etc" -o "Dir::State=$r/state" -o "Dir::State::status=$r/status" -o "Dir::Cache=$r/cache"
       -o "APT::Architecture=$a" -o "APT::Architectures::=$a" -o Acquire::Check-Valid-Until=false -o APT::Sandbox::User=root)
    apt-get "${O[@]}" -qq update
    # shellcheck disable=SC2086
    apt-get "${O[@]}" -y -s --no-install-recommends dist-upgrade $WANT > "$r/plan"
    ! grep -q '^Remv ' "$r/plan" || { echo "$a: the plan removes a package"; return 1; }
    {
        echo "base $a $sum $site/$tgz"
        # "Inst name [old] (new Suite [arch])"
        sed -n 's/^Inst \([^ ]*\) \(\[[^]]*\] \)\{0,1\}(\([^ ]*\) .*/\1 \3/p' "$r/plan" | LC_ALL=C sort | while read -r p v; do
            apt-cache "${O[@]}" show "$p=$v" > "$r/show"
            awk -v a="$a" -v snap="https://snapshot.ubuntu.com/ubuntu/$S/" '
                /^$/ { exit }
                /^Package: / { p = $2 } /^Version: / { v = $2 } /^SHA256: / { h = $2 } /^Filename: / { f = $2 }
                /^Source: / { s = $2; sv = $3; gsub(/[()]/, "", sv) }
                END {
                    if (s == "") s = p
                    if (sv == "") sv = v
                    print "deb", a, p, v, s, sv, h, (f ~ /^dists\// ? "https://download.docker.com/linux/ubuntu/" : snap) f
                }' "$r/show"
        done
        # What the base already holds and nothing above replaces.
        awk -v a="$a" -v plan="$r/plan" '
            BEGIN { while ((getline l < plan) > 0) if (split(l, w, " ") && w[1] == "Inst") gone[w[2]] = 1 }
            function out() { if (p != "" && ok && !(p in gone)) print "in-base", a, p, v, (s == "" ? p : s), (sv == "" ? v : sv) }
            /^$/ { out(); p = s = sv = v = ""; ok = 0 }
            /^Package: / { p = $2 } /^Version: / { v = $2 } /^Status: install ok installed/ { ok = 1 }
            /^Source: / { s = $2; sv = $3; gsub(/[()]/, "", sv) }
            END { out() }' "$r/status" | LC_ALL=C sort
    } > "/w/rows-$a"
}
upstream() { awk -v p="$1" '$1 == "deb" && $3 == p { sub(/^[0-9]*:/, "", $4); sub(/-.*/, "", $4); print $4; exit }' rows-amd64; }
modules() {
    local engine beta deb runc
    engine="$(upstream docker-ce)"
    beta="$(git ls-remote --tags https://github.com/moby/moby "docker-v${engine%.*}.0-rc.*" 'v2.0.0-beta.*' | sort | awk '
        { tag = $2; sub(/^refs\/tags\//, "", tag); if (!sub(/\^\{\}$/, "", tag)) next }
        tag ~ /^docker-/ { rc[$1] = 1 } tag ~ /^v2/ { v2[$1] = tag }
        END { for (c in rc) if (c in v2) print substr(v2[c], 2) }' | sort -V | tail -1)"
    [ -n "$beta" ] || { echo "no moby/v2 version found for Docker $engine; add its module line by hand"; return 1; }
    # runc comes inside containerd.io, and only the binary says which version.
    deb="$(awk -v a="$(dpkg --print-architecture)" '$1 == "deb" && $2 == a && $3 == "containerd.io" { print $7, $8 }' rows-amd64 rows-arm64)"
    get "${deb#* }" -o containerd.deb
    echo "${deb% *}  containerd.deb" | sha256sum --quiet -c
    dpkg-deb -x containerd.deb containerd
    runc="$(containerd/usr/bin/runc --version | awk 'NR == 1 { print $3 }')"
    [ -n "$runc" ] || return 1
    echo "module docker-ce github.com/moby/moby/v2 $beta"
    echo "module docker-ce-cli github.com/docker/cli $(upstream docker-ce-cli)"
    echo "module containerd.io github.com/containerd/containerd/v2 $(upstream containerd.io)"
    echo "module containerd.io github.com/opencontainers/runc $runc"
    echo "module docker-buildx-plugin github.com/docker/buildx $(upstream docker-buildx-plugin)"
    echo "module docker-compose-plugin github.com/docker/compose/v5 $(upstream docker-compose-plugin)"
}
one amd64 & x=$!; one arm64 & y=$!; wait $x; wait $y
modules > rows-modules
{
    echo "# Everything in Midgard's own Linux (deploy/host-image), pinned. Written by lock.sh from"
    echo "# Ubuntu's archive as of $S and Docker's repository; do not edit."
    echo "#   base     arch sha256 url                                         Ubuntu's base file system"
    echo "#   key      all  sha256 url                                         Docker's package signing key"
    echo "#   deb      arch package version source source-version sha256 url   installed on the first start"
    echo "#   module   package go-module version                               what Docker built it from"
    echo "#   in-base  arch package version source source-version              already in the base"
    echo "key all $(sha256sum docker.asc | cut -d' ' -f1) $key"
    cat rows-modules rows-amd64 rows-arm64
} >&3
IN
mv "$here/host-image.lock.new" "$here/host-image.lock"
echo "host-image.lock: $(grep -c '^deb amd64' "$here/host-image.lock") packages for amd64, $(grep -c '^deb arm64' "$here/host-image.lock") for arm64, from $snapshot"
