#!/usr/bin/env bash
# Build the verify-before-run release images from gate-verified artefacts.
# [RC-18] [AC-B-1] [NFR-PQ-3] [RC-07]
#
#   bash deploy/images/build.sh --version V --verified DIR --trust FILE \
#       [--arch x86_64|aarch64] [--registry REGISTRY] [--out DIR]
#
# A release gates each binary once per architecture, as <bin>-linux-<arch>, and each
# image is built for every architecture the gate left binaries for, x86_64 and aarch64,
# as ONE multi-architecture image (an OCI image index): one digest per image, which
# images.lock, the chart and the air-gap bundle name, and from which each node pulls
# its own architecture. --arch builds one architecture only. Inside the image each
# binary keeps its bare name, which is what mg-verify looks for there. A directory of
# bare names (a release from before architectures were named) builds for this
# machine's architecture only.
#
# For each image named in supply-chain/release-artefacts.txt it:
#   1. assembles a build context from the gate's output, per architecture (DIR holds,
#      per binary, <bin>-linux-<arch> with its .sig, .att and .sbom.cdx.json), the
#      gate-verified mg-verify (also the image's verify-before-run entrypoint) and the
#      pinned trust key;
#   2. builds deploy/images/service.Dockerfile FROM its digest-pinned bases (the
#      toolchain prep stage and the distroless runtime stage), for every architecture
#      at once, with no network, TWICE and uncached, and requires the two image
#      digests to be equal — the image's reproducibility stage, as mg-repro is a
#      binary's. Nothing in the build runs code of the target architecture, so a
#      machine builds both without emulation;
#   3. starts every binary it carries, on each architecture, through the built image's
#      entrypoint (mg-verify --run-service), exactly as a pod does: a binary that would
#      not verify or start (a glibc mismatch with the runtime base, say) is caught here,
#      not on a cluster. This machine's architecture always runs. The other runs where
#      the machine can emulate it (QEMU through binfmt_misc); where it cannot, it is
#      skipped and said so, unless MIDGARD_IMAGES_START_ALL=1 (a release), which
#      refuses instead. Each start has MIDGARD_IMAGES_START_TIMEOUT seconds (default
#      120) to exit (deploy/images/start.sh); one that does not fails the build.
#
# It writes <out>/<image>.oci.tar, the image as an OCI archive, and <out>/images.lock:
# one "<registry>/<image>:<version> <image digest>" line per image, sorted, which the
# release workflow signs like any other artefact. Nothing is pushed. Default registry:
# registry.enclosure.local/midgard (the chart's default). Needs docker with buildx and
# an image store that holds multi-platform images (the containerd store).
set -euo pipefail
export MSYS_NO_PATHCONV=1

cd "$(dirname "$0")/../.."
# docker may be a Windows binary under Git Bash: hand it native paths.
native() { if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else echo "$1"; fi; }
version="" verified="" trust="" registry=registry.enclosure.local/midgard out=target/images only=""
case "$(uname -m)" in x86_64 | amd64) host=x86_64 ;; aarch64 | arm64) host=aarch64 ;; *) host="$(uname -m)" ;; esac
while [ "$#" -gt 0 ]; do
    case "$1" in
        --version) version="$2"; shift 2 ;;
        --verified) verified="$2"; shift 2 ;;
        --trust) trust="$2"; shift 2 ;;
        --arch) only="$2"; shift 2 ;;
        --registry) registry="$2"; shift 2 ;;
        --out) out="$2"; shift 2 ;;
        *) echo "build: unknown option $1" >&2; exit 2 ;;
    esac
done
[ -n "$version" ] && [ -n "$verified" ] && [ -n "$trust" ] || {
    echo "usage: $0 --version V --verified DIR --trust FILE [--arch x86_64|aarch64] [--registry R] [--out DIR]" >&2
    exit 2
}
[ -s "$trust" ] || { echo "build: trust key $trust is missing or empty" >&2; exit 1; }
case "$only" in "" | x86_64 | aarch64) ;; *) echo "build: --arch is x86_64 or aarch64, not $only" >&2; exit 2 ;; esac

# Docker's name for an architecture (the platform, and TARGETARCH in the Dockerfile).
docker_arch() { case "$1" in x86_64) echo amd64 ;; aarch64) echo arm64 ;; esac; }

# The architectures to build, and how their binaries are named in the verified
# directory: by architecture, each that mg-verify was gated for; or, in a directory of
# bare names, this machine's alone.
archs=""
for a in x86_64 aarch64; do
    [ -z "$only" ] || [ "$only" = "$a" ] || continue
    [ -f "$verified/mg-verify-linux-$a" ] && archs="$archs $a"
done
named=1
if [ -z "$archs" ] && [ -f "$verified/mg-verify" ] && { [ -z "$only" ] || [ "$only" = "$host" ]; }; then
    archs=" $host"
    named=0
fi
archs="${archs# }"
[ -n "$archs" ] || {
    echo "build: no gated mg-verify${only:+ for $only} in $verified (mg-verify must pass the gate first)" >&2
    exit 1
}

# gated BIN ARCH: BIN's file in the verified directory for ARCH.
gated() { if [ "$named" = 1 ]; then echo "$1-linux-$2"; else echo "$1"; fi; }

# The image's identity: the digest the archive's index names (the image index of a
# multi-architecture image, the manifest of a single one).
image_digest() { tar -xOf "$1" index.json | grep -o 'sha256:[0-9a-f]\{64\}' | head -1; }

images="$(bash tools/ci/release-artefacts.sh --images | tr -d '[]"' | tr ',' ' ')"
mkdir -p "$out"
lock="$out/images.lock"
: > "$lock.unsorted"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
platforms="$(for a in $archs; do printf 'linux/%s,' "$(docker_arch "$a")"; done)"
platforms="${platforms%,}"
echo "build: $(echo $images | wc -w | tr -d ' ') image(s) for $platforms"

for image in $images; do
    bins="$(bash tools/ci/release-artefacts.sh --bins "$image")"
    ctx="$work/$image"
    for a in $archs; do
        d="$(docker_arch "$a")"
        mkdir -p "$ctx/bundle-$d"
        for bin in $bins mg-verify; do
            from="$(gated "$bin" "$a")"
            for ext in "" .sig .att .sbom.cdx.json; do
                [ -f "$verified/$from$ext" ] || {
                    echo "build: $from$ext is missing from $verified — $bin has not passed the gate for $a" >&2
                    exit 1
                }
            done
        done
        for bin in $bins; do
            from="$(gated "$bin" "$a")"
            # Under its bare name: what mg-verify looks for in the image.
            for ext in "" .sig .att .sbom.cdx.json; do
                cp "$verified/$from$ext" "$ctx/bundle-$d/$bin$ext"
            done
        done
        cp "$verified/$(gated mg-verify "$a")" "$ctx/mg-verify-$d"
    done
    mkdir -p "$ctx/trust"
    cp "$trust" "$ctx/trust/release-trust.pub"
    # The release-key trust bundle beside the anchor, when the release has one: the
    # entrypoint refuses a binary signed by a key it revokes. [AC-RF-SC-8b]
    bundle="${MIDGARD_TRUST_BUNDLE:-$(dirname "$trust")/release-trust.bundle}"
    if [ -f "$bundle" ]; then
        [ -f "$bundle.sig" ] || { echo "build: $bundle has no $bundle.sig" >&2; exit 1; }
        cp "$bundle" "$ctx/trust/release-trust.bundle"
        cp "$bundle.sig" "$ctx/trust/release-trust.bundle.sig"
    fi
    # The committed trust set, model-signing.pub among it, for /etc/midgard/trust.
    # [VLD-ANB-MIDGARD-0028]
    mkdir -p "$ctx/deploy"
    cp -R deploy/trust "$ctx/deploy/trust"

    tag="$registry/$image:$version"
    echo "--- $tag ($(echo $bins); $platforms)"
    # Twice, uncached, into OCI archives. SOURCE_DATE_EPOCH fixes the created time
    # and, with rewrite-timestamp, every file time in every layer; what is left is
    # content, and two builds of the same content must be the same image. BuildKit's own
    # provenance and SBOM attestations are off: they record the build's time and
    # invocation, so no two builds would match, and the release's signed attestation
    # and SBOM, beside each binary in the image, are the provenance that counts.
    for run in 1 2; do
        docker buildx build --network none --no-cache --platform "$platforms" \
            --provenance=false --sbom=false \
            -f deploy/images/service.Dockerfile \
            --build-arg SERVICE="$image" --build-arg SOURCE_DATE_EPOCH=1 \
            --output "type=oci,dest=$(native "$work/$image.$run.tar"),name=$tag,rewrite-timestamp=true" \
            "$(native "$ctx")"
    done
    digest="$(image_digest "$work/$image.1.tar")"
    second="$(image_digest "$work/$image.2.tar")"
    [ -n "$digest" ] || { echo "build: could not read the digest of $tag" >&2; exit 1; }
    if [ "$digest" != "$second" ]; then
        echo "build: $tag is NOT reproducible: two builds gave $digest and $second" >&2
        exit 1
    fi
    echo "  reproducible: $digest"
    cp "$work/$image.1.tar" "$out/$image.oci.tar"
    docker load -i "$(native "$out/$image.oci.tar")" >/dev/null
    # Through the image's own entrypoint, exactly as a pod starts it: the entrypoint must
    # run, verify each binary it carries, and hand over to it. The binary is given
    # --help so it exits at once; only the entrypoint's verdict is checked.
    for a in $archs; do
        d="$(docker_arch "$a")"
        for bin in $bins; do
            status=0
            started="$(bash deploy/images/start.sh "linux/$d" "$bin" "$tag" 2>&1)" || status=$?
            if [ "$status" = 124 ]; then
                echo "build: $tag did not finish starting $bin on $a within ${MIDGARD_IMAGES_START_TIMEOUT:-120}s:" >&2
                sed 's/^/  /' <<<"$started" >&2
                [ "$a" = "$host" ] || echo "build: an emulator that hangs is the usual cause; Ubuntu 24.04's QEMU 8.2 does on an aarch64 runner (docs/ops/PKI.md, \"Signing runner\")" >&2
                exit 1
            fi
            if grep -q "verify-before-run: OK — starting $bin" <<<"$started"; then
                echo "  $bin ($a): verified before run"
                continue
            fi
            if [ "$a" != "$host" ] && grep -qi "exec format error" <<<"$started" \
                && [ "${MIDGARD_IMAGES_START_ALL:-}" != 1 ]; then
                echo "  $bin ($a): NOT started: this machine cannot run $a (no emulation); the release's run starts it"
                continue
            fi
            echo "build: $tag did not verify and start $bin on $a through its entrypoint:" >&2
            sed 's/^/  /' <<<"$started" >&2
            [ "$a" = "$host" ] || echo "build: to start $a here, install QEMU's binfmt handlers (docs/ops/PKI.md, \"Signing runner\")" >&2
            exit 1
        done
    done
    echo "$tag $digest" >> "$lock.unsorted"
done

sort "$lock.unsorted" > "$lock"
rm -f "$lock.unsorted"
echo "build: $(wc -l < "$lock" | tr -d ' ') image(s) for $platforms, each built twice to the same digest and started through its entrypoint -> $lock"
