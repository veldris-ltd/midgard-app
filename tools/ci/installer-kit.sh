#!/usr/bin/env bash
# The single-server installer kit: what `mg-install` reads to install a release on one
# server, as one reproducible archive the release gates, signs and publishes like any
# other artefact (docs/plans/2026-12-09-server-installer-design.md, section 2, I2c).
# [RC-33] [RC-07] [AC-M-6]
#
#   bash tools/ci/installer-kit.sh --paths         the folders it packs
#   bash tools/ci/installer-kit.sh build --out DIR build it twice, compare, emit
#
# The kit is the installer (deploy/installer), the compose deployment it drives
# (deploy/compose), the trust keys (deploy/trust), the sample data (samples), and the
# design system's tokens and fonts the browser wizard is styled with
# (ui/design-system/src/tokens and fonts): the install's files, without the source it
# would otherwise compile. The binaries and the console come from the release beside
# it, each verified before use.
#
# `build` writes, into DIR:
#   midgard-installer-kit.tar.gz          the kit: entries sorted, times, owners and
#                                         modes fixed (executables stay executable),
#                                         gzip without a name or time
#   midgard-installer-kit.repro.json      the report mg-sign embeds, in mg-repro's format
# Two builds of the same tree are the same bytes, or the build fails.
set -euo pipefail
cd "$(dirname "$0")/../.."

ID=midgard-installer-kit
FILE="$ID.tar.gz"
PATHS=(deploy/installer deploy/compose deploy/trust samples
       ui/design-system/src/tokens ui/design-system/src/fonts)

sha256() { (sha256sum "$1" 2>/dev/null || shasum -a 256 "$1") | awk '{print $1}'; }

pack() { # pack OUT
    local list
    list="$(mktemp)"
    # Files only, sorted, without caches a run of the installer's own tests leaves.
    find "${PATHS[@]}" -type f ! -path '*/__pycache__/*' ! -name '*.pyc' | LC_ALL=C sort > "$list"
    tar --sort=name --mtime=@1 --owner=0 --group=0 --numeric-owner \
        --mode='u=rwX,go=rX' --format=ustar --no-recursion -cf - -T "$list" | gzip -n -9 > "$1"
    rm -f "$list"
}

case "${1:-}" in
    --paths) printf '%s\n' "${PATHS[@]}" ;;
    build)
        [ "${2:-}" = --out ] && [ -n "${3:-}" ] || { echo "usage: $0 build --out DIR" >&2; exit 2; }
        out="$3"
        for p in "${PATHS[@]}"; do [ -d "$p" ] || { echo "installer-kit: $p is missing" >&2; exit 1; }; done
        mkdir -p "$out"
        scratch="$(mktemp -d)"
        trap 'rm -rf "$scratch"' EXIT
        pack "$scratch/1.tar.gz"
        pack "$scratch/2.tar.gz"
        d1="$(sha256 "$scratch/1.tar.gz")"
        d2="$(sha256 "$scratch/2.tar.gz")"
        same=false
        [ "$d1" = "$d2" ] && same=true
        printf '{\n  "target": "any",\n  "packages": [\n    { "package": "%s", "artefact": "%s", "sha256": "%s", "digest_run1": "%s", "digest_run2": "%s", "reproducible": %s, "excepted": false }\n  ]\n}\n' \
            "$ID" "$FILE" "$d1" "$d1" "$d2" "$same" > "$out/$ID.repro.json"
        if [ "$same" != true ]; then
            echo "installer-kit: two builds differ ($d1, $d2): the kit is not reproducible" >&2
            exit 1
        fi
        cp "$scratch/1.tar.gz" "$out/$FILE"
        echo "installer-kit: $out/$FILE ($(wc -c < "$out/$FILE" | tr -d ' ') bytes, $d1), built twice to the same bytes"
        ;;
    *) echo "usage: $0 --paths | build --out DIR" >&2; exit 2 ;;
esac
