#!/usr/bin/env bash
# The release, end to end: gate every artefact the workspace ships, admit each to the
# Bifrost registry, and prove the admitted set is exactly the gated set.
# [RC-07] [AC-B-1] [NFR-PQ-3] [AC-RF-SC-5a] [AC-RF-SC-5b] [AC-RF-SC-5c] [AC-RF-SC-5d]
# [AC-RF-SC-5e]
#
#   bash tools/ci/release.sh                       the release, on a provisioned signing runner
#   bash tools/ci/release.sh --dry-run             the whole gate, publishing nothing
#   bash tools/ci/release.sh --dry-run --only a,b  the same for some artefacts (dry run only)
#   ... --out DIR                                  where the bundles land (default target/release-out)
#
# What it does, in order, failing closed at the first refusal:
#   1. derives the release manifest from the workspace: every Rust binary
#      (tools/ci/release-artefacts.sh) and every JavaScript artefact — UI bundles and
#      npm packages (tools/ci/js-artefacts.sh);
#   2. gates each into one fresh directory. The stages are the same for every kind:
#      a reproducible build (two builds, bit-identical), an SBOM, the advisory and
#      licence scan, an ML-DSA signature, and verification;
#   3. admits each artefact to the Bifrost registry (`mg-register`), which re-verifies
#      the release bundle and records the artefact, its signature, its provenance and
#      its reproducibility report;
#   4. compares what the registry holds for this version with the manifest. An artefact
#      that was gated and is not there, or is there and was not gated, fails the release.
#
# A real release reads, and has no default for (the runner secrets they come from are
# in brackets; docs/ops/PKI.md, "Signing runner"):
#   MIDGARD_SIGNING_KEYSTORE   the release signing keystore (ML-DSA-87)
#                              [MIDGARD_SIGNING_KEYSTORE_PATH]
#   MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE  the passphrase its root is wrapped under
#                              [MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE]
#   MIDGARD_BIFROST_KEYSTORE   the Bifrost admission keystore (ML-DSA-65)
#                              [MIDGARD_BIFROST_KEYSTORE_PATH]
#   MIDGARD_BIFROST_KEYSTORE_PASSPHRASE_FILE  the passphrase its root is wrapped under
#                              [MIDGARD_BIFROST_KEYSTORE_PASSPHRASE_FILE]
#   MIDGARD_BIFROST_REGISTRY   the Bifrost artefact registry directory
#                              [MIDGARD_BIFROST_REGISTRY_PATH]
# Each passphrase file is a secret of its own, mounted read-only like its keystore and
# never printed.
# and the pinned anchors deploy/trust/release-trust.pub and deploy/trust/bifrost-trust.pub
# (MIDGARD_TRUST_ANCHORS and MIDGARD_BIFROST_ANCHOR name others).
#
# The release-key trust bundle, deploy/trust/release-trust.bundle (MIDGARD_TRUST_BUNDLE
# names another), once the release key has signed one (supply-chain/KEYS.md): it must
# verify against the release anchor, the release key signs only inside its window, the
# registry adopts it before anything is admitted, and it is published with the release
# and carried in every image. A dry run makes and signs a throwaway one, so the path is
# exercised on every release-affecting change. [AC-RF-SC-8b] [AC-RF-SC-8c]
#
# JavaScript artefacts are built by tools/ci/js-artefacts.sh. Where pnpm is on PATH this
# script builds them itself; where it is not — inside the Rust toolchain image — it
# takes them from MIDGARD_JS_OUT (default target/js-out), where the `js-build` job left
# them, and refuses any that were built from a different source revision.
#
# Midgard's own Linux for a user's computer (deploy/host-image), one image per
# architecture, is built here from files the `host-packages` job fetched while connected,
# into MIDGARD_HOST_PACKAGES (default target/host-packages). Every one is checked against
# deploy/host-image/host-image.lock again here, where there is no network.
#
# A dry run generates throwaway keys and a throwaway registry outside the checkout,
# runs every stage above against them, and removes them. Nothing it signs is trusted
# by anything, and nothing is published. It is the release-affecting change's proof
# that the gate still works.
set -euo pipefail

cd "$(dirname "$0")/../.."
. tools/ci/lib.sh

dry_run=0
only=""
out=target/release-out
while [ "$#" -gt 0 ]; do
    case "$1" in
        --dry-run) dry_run=1; shift ;;
        --only) only="${2:?--only needs a comma-separated list of artefacts}"; shift 2 ;;
        --out) out="${2:?--out needs a directory}"; shift 2 ;;
        *) echo "usage: $0 [--dry-run] [--only name[,name...]] [--out DIR]" >&2; exit 2 ;;
    esac
done
if [ -n "$only" ] && [ "$dry_run" -ne 1 ]; then
    echo "release: --only is for dry runs; a release gates every artefact or none" >&2
    exit 2
fi

fail() {
    ci_error "release: $*"
    exit 1
}

# --- 1. the manifest ---------------------------------------------------------------
version="$(bash tools/ci/release-artefacts.sh --version)"
[ -n "$version" ] || fail "the workspace declares no version"
# package binary component image
manifest="$(bash tools/ci/release-artefacts.sh --rows)"
# kind id dir file package
js_manifest="$(bash tools/ci/js-artefacts.sh --rows)"
# The single-server installer kit (tools/ci/installer-kit.sh): one archive, gated as a
# `deploy` artefact.
kit=1
# Midgard's own Linux, once per architecture, under these ids.
host_images="midgard-host-wsl-x86_64 midgard-host-wsl-aarch64"
if [ -n "$only" ]; then
    wanted=" ${only//,/ } "
    # Collected first: `grep -q` in a pipeline exits at the first match, and under
    # pipefail the writer it cut off would then fail the whole test.
    shipped="$(awk 'NF {print $2}' <<<"$manifest"; awk 'NF {print $2}' <<<"$js_manifest"; echo midgard-installer-kit; printf '%s\n' $host_images)"
    for name in ${only//,/ }; do
        grep -qx "$name" <<<"$shipped" || fail "--only names $name, which the workspace does not ship"
    done
    manifest="$(awk -v wanted="$wanted" 'index(wanted, " " $2 " ")' <<<"$manifest")"
    js_manifest="$(awk -v wanted="$wanted" 'index(wanted, " " $2 " ")' <<<"$js_manifest")"
    [[ "$wanted" == *" midgard-installer-kit "* ]] || kit=0
    host_wanted=""
    for name in $host_images; do [[ "$wanted" != *" $name "* ]] || host_wanted="$host_wanted $name"; done
    host_images="$host_wanted"
fi
lines() { awk 'NF' <<<"$1" | wc -l | tr -d ' '; }
# Every Rust binary is gated once per Linux architecture a release ships, each
# cross-compiled where it is not this runner's, under the id `<bin>-linux-<arch>`
# (docs/plans/2026-12-09-server-installer-design.md, section 2). MIDGARD_RELEASE_TARGETS
# narrows the list for a dry run; a release gates both.
targets="${MIDGARD_RELEASE_TARGETS:-x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu}"
for t in $targets; do
    case "$t" in
        x86_64-unknown-linux-gnu | aarch64-unknown-linux-gnu) ;;
        *) fail "MIDGARD_RELEASE_TARGETS names $t; a release ships x86_64-unknown-linux-gnu and aarch64-unknown-linux-gnu" ;;
    esac
done
if [ "$dry_run" -ne 1 ] && [ "$targets" != "x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu" ]; then
    fail "MIDGARD_RELEASE_TARGETS is for dry runs; a release gates every architecture"
fi
ntargets="$(wc -w <<<"$targets" | tr -d ' ')"
# A dry run for one architecture builds that one's image.
for name in $host_images; do
    [[ " $targets " == *" ${name##*-}-unknown-linux-gnu "* ]] || host_images="${host_images/$name/}"
done
count=$(( $(lines "$manifest") * ntargets + $(lines "$js_manifest") + kit + $(wc -w <<<"$host_images") ))
[ "$count" -gt 0 ] || fail "the release manifest is empty — nothing would be gated"
clash="$({ awk 'NF {print $2}' <<<"$manifest"; awk 'NF {print $2}' <<<"$js_manifest"; } | sort | uniq -d)"
[ -z "$clash" ] || fail "one registry id for two artefacts: $(echo $clash)"

# --- keys and registry -------------------------------------------------------------
scratch=""
cleanup() { [ -z "$scratch" ] || rm -rf "$scratch"; }
trap cleanup EXIT

if [ "$dry_run" -eq 1 ]; then
    # Outside the checkout, like real key material, and gone when this exits.
    scratch="$(mktemp -d)"
    echo "release: DRY RUN — throwaway keys and registry in $scratch; nothing is published"
    # Throwaway passphrases too: keystores wrap their root under one. [VLD-ANB-MIDGARD-0007]
    for name in release admission; do
        (umask 077; head -c 32 /dev/urandom | od -An -vtx1 | tr -d ' \n' >"$scratch/$name.passphrase")
    done
    export MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE="$scratch/release.passphrase"
    export MIDGARD_BIFROST_KEYSTORE_PASSPHRASE_FILE="$scratch/admission.passphrase"
    cargo run -q --release -p mg-sign -- keygen --key-id dry-run-release \
        --keystore "$scratch/release.keystore" --export-verifying-key "$scratch/release.pub" \
        --keystore-passphrase-file "$MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE"
    cargo run -q --release -p mg-sign -- keygen --key-id dry-run-admission --alg ML-DSA-65 \
        --keystore "$scratch/admission.keystore" --export-verifying-key "$scratch/admission.pub" \
        --keystore-passphrase-file "$MIDGARD_BIFROST_KEYSTORE_PASSPHRASE_FILE"
    export MIDGARD_SIGNING_KEYSTORE="$scratch/release.keystore"
    export MIDGARD_TRUST_ANCHORS="$scratch/release.pub"
    now="$(date +%s)"
    cargo run -q --release -p mg-sign -- trust-bundle draft --trust-anchor "$scratch/release.pub" \
        --not-before "$((now - 3600))" --not-after "$((now + 86400))" >"$scratch/release-trust.bundle"
    cargo run -q --release -p mg-sign -- trust-bundle sign "$scratch/release-trust.bundle" \
        --keystore "$MIDGARD_SIGNING_KEYSTORE" \
        --keystore-passphrase-file "$MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE" >/dev/null
    export MIDGARD_TRUST_BUNDLE="$scratch/release-trust.bundle"
    admission_keystore="$scratch/admission.keystore"
    admission_anchor="$scratch/admission.pub"
    registry="$scratch/registry"
else
    : "${MIDGARD_SIGNING_KEYSTORE:?the release signing keystore is not configured (docs/ops/PKI.md)}"
    admission_keystore="${MIDGARD_BIFROST_KEYSTORE:?the Bifrost admission keystore is not configured (docs/ops/PKI.md)}"
    : "${MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE:?the release keystore passphrase is not configured (docs/ops/PKI.md)}"
    : "${MIDGARD_BIFROST_KEYSTORE_PASSPHRASE_FILE:?the admission keystore passphrase is not configured (docs/ops/PKI.md)}"
    registry="${MIDGARD_BIFROST_REGISTRY:?the Bifrost registry directory is not configured (docs/ops/PKI.md)}"
    export MIDGARD_TRUST_ANCHORS="${MIDGARD_TRUST_ANCHORS:-deploy/trust/release-trust.pub}"
    admission_anchor="${MIDGARD_BIFROST_ANCHOR:-deploy/trust/bifrost-trust.pub}"
    for anchor in "$MIDGARD_TRUST_ANCHORS" "$admission_anchor"; do
        [ -s "$anchor" ] || fail "$anchor is not committed; the key ceremony publishes it (docs/ops/PKI.md)"
    done
    if [ -z "${MIDGARD_TRUST_BUNDLE:-}" ] && [ -f deploy/trust/release-trust.bundle ]; then
        export MIDGARD_TRUST_BUNDLE=deploy/trust/release-trust.bundle
    fi
fi

# The trust bundle, when there is one, verifies against the release anchor before
# anything is signed under it. [AC-RF-SC-8b]
if [ -n "${MIDGARD_TRUST_BUNDLE:-}" ]; then
    cargo run -q --release -p mg-sign -- trust-bundle check "$MIDGARD_TRUST_BUNDLE" \
        --trust-anchor "$MIDGARD_TRUST_ANCHORS" || fail "$MIDGARD_TRUST_BUNDLE does not verify against $MIDGARD_TRUST_ANCHORS"
fi

# --- 2. gate everything into one fresh directory ------------------------------------
# Fresh, so nothing from an earlier run — an older binary with an older, still valid
# signature — can be picked up by a later stage as if this run had produced it.
rm -rf "$out"
mkdir -p "$out"
export MIDGARD_GATE_OUT="$out"
# id version component file — every artefact this run gates, of either kind.
: > "$out/artefacts.txt"

plural() { [ "$1" -eq 1 ] && echo "$2" || echo "$3"; }
echo "release: $version — $count $(plural "$count" artefact artefacts) to gate"

# 2a. Rust binaries: `just gate` reproduces, SBOMs, scans, signs and verifies, once per
#     architecture.
for triple in $targets; do
    arch="${triple%%-*}"
    while read -r package bin component image; do
        [ -n "$package" ] || continue
        id="$bin-linux-$arch"
        ci_group "gate $id ($package, $triple)"
        # stdin is the manifest this loop is reading; nothing inside may consume it.
        just gate "$package" "$bin" "$triple" </dev/null || fail "$id did not pass the gate"
        ci_endgroup
        [ -f "$out/$id" ] || fail "$id: the gate left no binary"
        echo "$id $version $component $id" >> "$out/artefacts.txt"
    done <<<"$manifest"
done

# 2b. JavaScript artefacts: the same five stages. The reproducible build is
#     tools/ci/js-artefacts.sh (two builds, compared); the other four are the same
#     tools the binaries go through.
if [ -n "$js_manifest" ]; then
    js_out="${MIDGARD_JS_OUT:-target/js-out}"
    revision="$(bash tools/ci/js-artefacts.sh --commit)"
    if command -v pnpm >/dev/null 2>&1; then
        ci_group "build $(lines "$js_manifest") JavaScript $(plural "$(lines "$js_manifest")" artefact artefacts), twice each"
        # shellcheck disable=SC2046  # the ids are single words
        bash tools/ci/js-artefacts.sh build $(awk '{print $2}' <<<"$js_manifest") --out "$js_out" </dev/null \
            || fail "a JavaScript artefact did not build reproducibly"
        ci_endgroup
    elif [ ! -f "$js_out/.commit" ]; then
        fail "pnpm is not available here and $js_out holds no prebuilt JavaScript artefacts; run the js-build job first"
    elif [ "$(cat "$js_out/.commit")" != "$revision" ]; then
        fail "the JavaScript artefacts in $js_out were built from $(cat "$js_out/.commit"), not from $revision"
    fi

    while read -r kind id dir file name; do
        [ -n "$kind" ] || continue
        ci_group "gate $id ($kind)"
        for built in "$file" "$id.repro.json"; do
            [ -s "$js_out/$built" ] || fail "$id was not built: $js_out/$built is missing"
            cp "$js_out/$built" "$out/$built"
        done
        cargo run -q --release -p mg-sbom -- --pnpm-lock pnpm-lock.yaml --importer "$dir" \
            --out "$out/$file.sbom.cdx.json" "$out/$file" </dev/null || fail "$id: no SBOM"
        cargo run -q --release -p mg-scan -- "$out/$file.sbom.cdx.json" \
            --out "$out/$id.scan-findings.json" </dev/null || fail "$id did not pass the scan"
        MIDGARD_REPRO_REPORT="$out/$id.repro.json" just sign "$out/$file" </dev/null \
            || fail "$id could not be signed"
        just verify "$out/$file" </dev/null || fail "$id did not verify"
        ci_endgroup
        echo "gate passed: $name $id ($out/$file)"
        echo "$id $version $kind $file" >> "$out/artefacts.txt"
    done <<<"$js_manifest"
fi

# 2c. The installer kit: the same five stages. installer-kit.sh is its reproducible
#     build (two packs, compared), the others are the tools every artefact goes through.
if [ "$kit" = 1 ]; then
    ci_group "gate midgard-installer-kit (deploy)"
    bash tools/ci/installer-kit.sh build --out "$out" </dev/null || fail "the installer kit did not build reproducibly"
    kitfile="$out/midgard-installer-kit.tar.gz"
    cargo run -q --release -p mg-sbom -- --out "$kitfile.sbom.cdx.json" "$kitfile" </dev/null \
        || fail "midgard-installer-kit: no SBOM"
    cargo run -q --release -p mg-scan -- "$kitfile.sbom.cdx.json" \
        --out "$out/midgard-installer-kit.scan-findings.json" </dev/null || fail "midgard-installer-kit did not pass the scan"
    MIDGARD_REPRO_REPORT="$out/midgard-installer-kit.repro.json" just sign "$kitfile" </dev/null \
        || fail "midgard-installer-kit could not be signed"
    just verify "$kitfile" </dev/null || fail "midgard-installer-kit did not verify"
    ci_endgroup
    echo "gate passed: midgard-installer-kit ($kitfile)"
    echo "midgard-installer-kit $version deploy midgard-installer-kit.tar.gz" >> "$out/artefacts.txt"
fi

# 2d. Midgard's own Linux: the same five stages. host-image.sh is its reproducible build;
#     its bill of materials lists every operating-system package, and is scanned against
#     Ubuntu's and Docker's advisories under a licence policy of its own.
for id in $host_images; do
    ci_group "gate $id (host-image)"
    arch="${id##*-}"
    case "$arch" in x86_64) debarch=amd64 ;; *) debarch=arm64 ;; esac
    bash deploy/host-image/host-image.sh build --arch "$arch" \
        --from "${MIDGARD_HOST_PACKAGES:-target/host-packages}" --out "$out" </dev/null \
        || fail "$id did not build reproducibly (its files come from the host-packages job)"
    image="$out/$id.tar.gz"
    cargo run -q --release -p mg-sbom -- --deb-lock deploy/host-image/host-image.lock \
        --deb-licences deploy/host-image/licences.txt --arch "$debarch" --artefact-version "$version" \
        --out "$image.sbom.cdx.json" "$image" </dev/null || fail "$id: no SBOM"
    cargo run -q --release -p mg-scan -- "$image.sbom.cdx.json" --policy-dir supply-chain/host-image \
        --out "$out/$id.scan-findings.json" </dev/null || fail "$id did not pass the scan"
    MIDGARD_REPRO_REPORT="$out/$id.repro.json" just sign "$image" </dev/null || fail "$id could not be signed"
    just verify "$image" </dev/null || fail "$id did not verify"
    ci_endgroup
    echo "gate passed: $id ($image)"
    echo "$id $version host-image $id.tar.gz" >> "$out/artefacts.txt"
done

# --- 3. admit each to the Bifrost registry -------------------------------------------
# The trust bundle first: the registry adopts it (a successor of the one it holds), and
# then admits only what a key it lists, unrevoked and in its window, signed. Published
# with the release, for get.sh and the images. [AC-RF-SC-8c]
if [ -n "${MIDGARD_TRUST_BUNDLE:-}" ]; then
    mkdir -p "$registry"
    cargo run -q --release -p mg-register -- trust \
        --registry "$registry" --trust-bundle "$MIDGARD_TRUST_BUNDLE" \
        --release-anchor "$MIDGARD_TRUST_ANCHORS" --admission-anchor "$admission_anchor" </dev/null \
        || fail "the registry refused the trust bundle $MIDGARD_TRUST_BUNDLE"
    cp "$MIDGARD_TRUST_BUNDLE" "$out/release-trust.bundle"
    cp "$MIDGARD_TRUST_BUNDLE.sig" "$out/release-trust.bundle.sig"
fi
: > "$out/registered.txt"
while read -r id _ component file; do
    [ -n "$id" ] || continue
    cargo run -q --release -p mg-register -- register \
        --registry "$registry" --artefact "$out/$file" \
        --id "$id" --version "$version" --component "$component" \
        --repro "$out/$id.repro.json" \
        --keystore "$admission_keystore" \
        --keystore-passphrase-file "$MIDGARD_BIFROST_KEYSTORE_PASSPHRASE_FILE" \
        --release-anchor "$MIDGARD_TRUST_ANCHORS" --admission-anchor "$admission_anchor" </dev/null \
        | tee -a "$out/registered.txt" || fail "$id was gated but the registry refused it"
done < "$out/artefacts.txt"

# --- 4. the published set must equal the gated set -----------------------------------
# Asked of the registry itself, which re-verifies everything it holds on the way.
listing="$(cargo run -q --release -p mg-register -- list \
    --registry "$registry" --admission-anchor "$admission_anchor")" \
    || fail "the registry could not be read back"

gated="$(awk '{print $1}' "$out/artefacts.txt" | sort -u)"
published="$(awk -v v="$version" '$2 == v && $3 != "attestation" {print $1}' <<<"$listing" | sort -u)"
attested="$(awk -v v="$version" '$2 == v && $3 == "attestation" {print $1}' <<<"$listing" | sort -u)"

problems=0
dropped="$(comm -23 <(echo "$gated") <(echo "$published"))"
ungated="$(comm -13 <(echo "$gated") <(echo "$published"))"
if [ -n "$dropped" ]; then
    ci_error "release: gated but NOT in the registry for $version: $(echo $dropped)"
    problems=1
fi
if [ -n "$ungated" ]; then
    ci_error "release: in the registry for $version but NOT gated by this release: $(echo $ungated)"
    problems=1
fi
# Every published artefact carries its release signature, provenance and repro report.
for id in $gated; do
    for part in sig att repro.json; do
        grep -qx "$id.$part" <<<"$attested" || {
            ci_error "release: $id is in the registry without its $part"
            problems=1
        }
    done
done
[ "$problems" -eq 0 ] || fail "the published set and the gated set differ"

{
    echo "# Midgard $version — gated and admitted. id version component sha256"
    awk -v v="$version" '$2 == v && $3 != "attestation"' <<<"$listing"
} > "$out/release-manifest.txt"

# --- 5. get.sh: the single-server install's first download ----------------------------
# Written from deploy/installer/get.sh.in with what it checks everything else against:
# this release's tag, the SHA-256 of each architecture's mg-verify from the manifest
# just written, and the release's public key. Published beside the artefacts; it is
# not itself an artefact (it is what the rest is verified with), and reaches a server
# over HTTPS. Only when the kit and mg-verify were gated: a narrowed dry run may not.
manifest_sha() { awk -v id="$1" '$1 == id { print $4 }' "$out/release-manifest.txt"; }
if [ -n "$(manifest_sha midgard-installer-kit)" ] && [ -n "$(manifest_sha mg-verify-linux-${targets%%-*})" ]; then
    anchor="$(tr -d '\r\n' < "$MIDGARD_TRUST_ANCHORS")"
    [[ "$anchor" =~ ^ML-DSA-87\ [A-Za-z0-9._-]+\ [0-9a-f]+$ ]] || fail "$MIDGARD_TRUST_ANCHORS is not one ML-DSA-87 key line"
    sed -e "s|@VERSION@|$version|g" -e "s|@TAG@|v$version|g" \
        -e "s|@REPO@|${GITHUB_REPOSITORY:-veldris-ltd/midgard-app}|g" \
        -e "s|@SHA256_X86_64@|$(manifest_sha mg-verify-linux-x86_64 | grep . || echo none)|g" \
        -e "s|@SHA256_AARCH64@|$(manifest_sha mg-verify-linux-aarch64 | grep . || echo none)|g" \
        -e "s|@TRUST_ANCHOR@|$anchor|g" \
        -e "s|@TRUST_BUNDLE@|$([ -f "$out/release-trust.bundle" ] && echo yes || echo no)|g" \
        deploy/installer/get.sh.in > "$out/get.sh"
    ! grep -q '@[A-Z0-9_]*@' "$out/get.sh" || fail "get.sh still holds a placeholder"
    bash -n "$out/get.sh" || fail "get.sh is not valid bash"
    echo "release: get.sh written for $version"
fi

ci_output release_version "$version" >/dev/null
ci_output release_out "$out" >/dev/null
echo "release: $count $(plural "$count" artefact artefacts) gated, admitted, and accounted for"
echo "release: bundles in $out; the manifest is $out/release-manifest.txt"
if [ "$dry_run" -eq 1 ]; then
    echo "release: DRY RUN complete — the throwaway keys and registry are removed; nothing was published"
fi
