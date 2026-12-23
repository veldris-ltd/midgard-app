# Midgard suite — task runner. Platform-agnostic entry points the CI gate calls.
# Every buildable artefact flows through: build -> repro -> sbom -> scan -> sign -> verify.
# [NFR-OSS-1] [NFR-PQ-3] [NFR-PRV-1]

set shell := ["bash", "-uc"]

# Default: list tasks.
default:
    @just --list

# --- Workspace-wide -------------------------------------------------------

# Generate code from the proto contracts (source of truth for all SDKs). [DD-6]
gen:
    buf lint contracts
    buf generate contracts

# Guard the contract against breaking changes.
proto-breaking:
    buf breaking contracts --against '.git#branch=main,subdir=contracts'

# Build the whole workspace (each language builds its own members).
build: build-rust build-go build-ts build-py

build-rust:
    cargo build --workspace --release

build-go:
    @if [ -f go.work ] && command -v go >/dev/null 2>&1; then go build ./... ; else echo "no go modules"; fi

build-ts:
    @if [ -f pnpm-workspace.yaml ]; then pnpm -r build || true ; fi

build-py:
    @uv sync --frozen || echo "no python members yet"

# --- UI edges (dev) -------------------------------------------------------
# Run the browser-facing HTTP/JSON edge for the console UIs, in development mode
# (seeded data, the published demo logins, loopback only). Point a console at it
# with `VITE_GATEWAY=http pnpm --filter @midgard/console-midgard dev`. [MG-SEC-06]
gateway-http addr="127.0.0.1:7710":
    cargo run -p http-gateway -- --dev {{addr}}

# Run the Midgard console against the real HTTP edge (start `just gateway-http` first).
console-midgard-http:
    VITE_GATEWAY=http pnpm --filter @midgard/console-midgard dev

# --- Services on one machine (docker compose) -----------------------------
# The HTTP edge and the Mimir inference plane, built from source into hardened
# containers (see deploy/compose/compose.yaml). Needs the acceptance toolchain image:
# `docker build -t midgard-acceptance:1.82.0 deploy/acceptance`.
compose-up:
    docker compose -f deploy/compose/compose.yaml up -d --build --wait

compose-down:
    docker compose -f deploy/compose/compose.yaml down

# One PQ-mTLS inference call to the running mimir-server, as a certified consumer.
compose-probe:
    docker compose -f deploy/compose/compose.yaml run --rm probe

# Build, start, probe and restart a throwaway compose enclosure, then tear it down.
compose-smoke:
    bash deploy/compose/smoke.sh

# Stage the default Granite model (Apache-2.0) for compose: copy the downloaded GGUF
# into the models volume, sign it and verify it against the committed anchor
# deploy/trust/model-signing.pub. `just model-stage --development GGUF` signs with a
# development key instead (start compose with compose.dev-model.yaml as well).
# [VLD-ANB-MIDGARD-0028]
model-stage *ARGS:
    bash deploy/compose/stage-model.sh {{ARGS}}

# Serve Granite through compose on throwaway state: a certified inference call must be
# answered by the real model. Needs the llama.cpp server image pinned in
# deploy/compose/compose.granite.yaml.
compose-granite-smoke GGUF="":
    bash deploy/compose/granite-smoke.sh {{GGUF}}

# --- Services on a local Kubernetes cluster (kind + Helm) ----------------
# A three-node kind cluster running the chart in deploy/helm/midgard from an image built
# from this checkout. Needs kind, helm and kubectl on PATH, and the acceptance
# toolchain image (see compose-up).
kind-up:
    bash deploy/kind/up.sh

# Run each mesh client as a Job against the kind deployment.
kind-smoke:
    bash deploy/kind/smoke.sh

# Serve Granite on the kind cluster: load the pinned llama.cpp image and the model staged
# for compose (`just model-stage`) into the cluster, verify it there, and turn on the
# chart's modelServing. Keep it across `kind-up` with MIDGARD_KIND_MODEL=granite.
# `just kind-granite --development` trusts the development key `model-stage
# --development` made, in place of deploy/trust/model-signing.pub.
kind-granite *ARGS:
    bash deploy/kind/model.sh {{ARGS}}

kind-down:
    kind delete cluster --name midgard

# Regenerate deploy/k8s/enclosure.yaml from the chart (CI checks that it matches).
render-k8s:
    bash deploy/k8s/render.sh

# The Forge PostgreSQL and S3 connectors against real servers (PostgreSQL 16 and
# MinIO in throwaway containers on a private network). Needs postgres:16, minio/minio
# and minio/mc locally.
live-connectors:
    bash deploy/acceptance/live-connectors.sh

# The deployment-tier acceptance suite (RC-40) against the cluster KUBECONFIG points
# at. Fails closed without real infrastructure; see deploy/acceptance/deployment.
deploy-accept:
    bash deploy/acceptance/deployment/run-deployment-tier.sh

# --- Code hygiene ---------------------------------------------------------

# Format the workspace. Settings are pinned in rustfmt.toml (defaults only), and
# the toolchain in rust-toolchain.toml, so this is deterministic across machines.
fmt:
    cargo fmt --all

# Fail if anything is unformatted. CI runs this. [NFR-OSS-1]
fmt-check:
    cargo fmt --all --check

# Lint at deny-warnings.
#
# IMPORTANT: like `test`, this CANNOT be `--workspace --all-targets` in one shot.
# The crypto crates gate their backend behind mutually-exclusive features and a
# `compile_error!` guards the combination, so a single workspace invocation
# unifies `test-backend` with `backend-fips` and fails to compile. The groupings
# below mirror `test`'s.
lint:
    cargo clippy -p pqc-agility -p pq-mtls -p audit-writer --features test-backend --all-targets -- -D warnings
    cargo clippy -p pqc-agility -p pq-mtls -p audit-writer --features backend-fips --all-targets -- -D warnings
    cargo clippy -p policy -p iam -p gateway -p http-gateway -p service-runtime -p kms -p governance -p fabric -p scheduler --all-targets -- -D warnings
    cargo clippy -p attest -p mg-sign -p mg-verify -p mg-sbom -p mg-scan -p mg-repro -p mg-bundle -p mg-register -p mg-admin --all-targets -- -D warnings
    cargo clippy -p model-server -p mimir-server -p staging -p mimir-prompts -p oag-retriever -p agent-runtime --features backend-fips --all-targets -- -D warnings
    cargo clippy -p forge-engine -p forge-dataset-store -p forge-connector-sdk -p forge-pipeline -p forge-health -p forge-projection -p forge-ai-assist -p forge-worker --features backend-fips --all-targets -- -D warnings
    cargo clippy -p bifrost-rollout -p bifrost-fleet -p bifrost-fleet-server -p bifrost-risk -p bifrost-artefact -p bifrost-bundle --features backend-fips --all-targets -- -D warnings
    cargo clippy -p heimdall-picture -p heimdall-classify -p heimdall-decision-support -p heimdall-feed-gateway -p heimdall-feed-server -p heimdall-connector -p heimdall-fusion -p heimdall-picture-sync -p heimdall-workflow --features backend-fips --all-targets -- -D warnings
    cargo clippy -p admin-identity -p admin-privilege -p admin-sim -p admin-config -p admin-breakglass -p admin-audit -p admin-ai-assist -p admin-service-identity --features backend-fips --all-targets -- -D warnings
    cargo clippy -p midgard-client-sync -p midgard-client-keystore -p midgard-client-store -p midgard-client-broker -p midgard-client-delivery -p midgard-client-core --features backend-fips --all-targets -- -D warnings
    cargo clippy -p midgard-client-ffi --features backend-fips --all-targets -- -D warnings
    cargo clippy -p midgard-client-enclosure -p midgard-client-inference --features test-backend --all-targets -- -D warnings
    cargo clippy -p telemetry --all-targets -- -D warnings
    cargo clippy -p heimdall-store -p mimir-bridge -p admin-orchestrator -p mg-model --features backend-fips --all-targets -- -D warnings

# The insecure test backend cannot reach a release binary, and the compile guard that
# stops it still fires. pqc-agility's `test-backend` is a seeded, forgeable RNG for
# `cargo test` only; its release guard is keyed on the `midgard_release` cfg its
# build.rs sets for release-profile builds. CI runs this as the `check-backends` job.
# [RT-08] [NFR-PQ-3] [VLD-ANB-MIDGARD-0067]
check-backends:
    #!/usr/bin/env bash
    set -euo pipefail
    # Each package with the features Cargo resolved for it, one per line ("name
    # version (path) feat,feat"), over normal and build edges and every target. Read
    # from `{p} {f}` rather than from the feature-edge graph, whose forward walk does
    # not show a feature the root package's own [features] turn on in a dependency.
    resolved() { cargo tree "$@" --offline --locked --target all -e normal,build -f '{p} {f}' --prefix none; }
    insecure() { grep -E '^[a-z0-9_-]+ v[^ ]+ .*(^| |,)test-backend(,| |$)' | sed 's/ (\*)$//' | sort -u; }
    # (a) The workspace build graph, features unified as `cargo build --workspace`
    # would, selects backend-fips and never test-backend, in any crate. The
    # feature-graph form of this check runs too.
    bash tools/ci/no-test-backend.sh
    tree="$(resolved --workspace)"
    grep -qE '^pqc-agility v[^ ]+ .*backend-fips' <<<"$tree" || {
        echo "check-backends: the workspace build does not resolve pqc-agility with backend-fips" >&2
        exit 1
    }
    if insecure <<<"$tree" | grep .; then
        echo "check-backends: the workspace build resolves the INSECURE test backend (above)" >&2
        exit 1
    fi
    echo "check-backends: the workspace build resolves pqc-agility with backend-fips and never test-backend"
    # (b) Each package the release builds a binary from, resolved on its own as the
    # release gate builds it, enables test-backend nowhere in its graph.
    pkgs="$(bash tools/ci/release-artefacts.sh --rows | awk '{ print $1 }' | sort -u)"
    [ -n "$pkgs" ] || { echo "check-backends: the release matrix names no package" >&2; exit 1; }
    bad=0
    for pkg in $pkgs; do
        if resolved -p "$pkg" | insecure | grep .; then
            echo "check-backends: release package $pkg resolves the INSECURE test backend (above); see what enables it with:" >&2
            echo "  cargo tree -p $pkg -e normal,build,features -i pqc-agility" >&2
            bad=1
        fi
    done
    [ "$bad" -eq 0 ] || exit 1
    echo "check-backends: no release package ($(wc -w <<<"$pkgs") of them) resolves test-backend"
    # (c) Negative control: a release build with test-backend must fail on the guard.
    log="$(mktemp)"
    trap 'rm -f "$log"' EXIT
    if cargo build -p pqc-agility --release --offline --locked --features test-backend >"$log" 2>&1; then
        echo "check-backends: a release build with test-backend SUCCEEDED; the compile guard is gone" >&2
        exit 1
    fi
    grep -q 'INSECURE (seeded, forgeable RNG)' "$log" || {
        echo "check-backends: the release build with test-backend failed, but not on the INSECURE guard:" >&2
        cat "$log" >&2
        exit 1
    }
    echo "check-backends: a release build with test-backend fails on the INSECURE guard"
    # (d) Positive control: the release build with the FIPS backend succeeds.
    cargo build -p pqc-agility --release --offline --locked --features backend-fips
    echo "check-backends: the release build with backend-fips succeeds"

# Run all tests.
# IMPORTANT: the crypto crates gate their backend tests behind a feature; running
# `cargo test --workspace` with no features would compile those tests out (a green
# build that tested nothing). Exercise BOTH backends explicitly:
#   - `test-backend` — the deterministic INSECURE backend, for the shim/handshake/
#                      audit logic tests.
#   - `backend-fips` — the production pure-Rust FIPS 203/204/205 + X25519 backend.
# They are mutually exclusive (a compile_error guards it), so they run in separate
# invocations. Do NOT use `--all-features`.
test:
    cargo test -p pqc-agility -p pq-mtls -p audit-writer --features test-backend
    # Every crypto test that can run on the production backend does, whole crates
    # rather than chosen files: the NIST ACVP vectors (offline), tamper, truncation
    # and downgrade detection, the record layer and resumption. [MG-SEC-15]
    cargo test -p pqc-agility --features backend-fips
    cargo test -p pq-mtls --features backend-fips
    cargo test -p audit-writer --features backend-fips
    cargo test -p policy
    cargo test -p iam
    cargo test -p gateway
    cargo test -p http-gateway
    cargo test -p service-runtime
    cargo test -p kms
    cargo test -p governance
    cargo test -p fabric
    cargo test -p scheduler
    cargo test -p model-server --features backend-fips
    cargo test -p mimir-server --features backend-fips
    cargo test -p mimir-prompts -p oag-retriever -p agent-runtime --features backend-fips
    cargo test -p staging --features backend-fips
    cargo test -p forge-engine
    cargo test -p forge-dataset-store -p forge-connector-sdk -p forge-pipeline --features backend-fips
    cargo test -p forge-health -p forge-projection --features backend-fips
    cargo test -p forge-ai-assist
    cargo test -p forge-worker --features backend-fips
    cargo test -p bifrost-rollout -p bifrost-fleet -p bifrost-risk
    cargo test -p bifrost-fleet-server --features backend-fips
    cargo test -p bifrost-artefact -p bifrost-bundle --features backend-fips
    cargo test -p heimdall-picture -p heimdall-classify -p heimdall-decision-support
    cargo test -p heimdall-feed-gateway -p heimdall-fusion -p heimdall-picture-sync -p heimdall-workflow --features backend-fips
    cargo test -p heimdall-feed-server --features backend-fips
    cargo test -p heimdall-connector --features backend-fips
    cargo test -p admin-identity
    cargo test -p admin-privilege --features backend-fips
    cargo test -p admin-sim
    cargo test -p admin-config
    cargo test -p admin-breakglass
    cargo test -p admin-audit --features backend-fips
    cargo test -p admin-ai-assist
    cargo test -p admin-service-identity
    cargo test -p midgard-client-sync
    cargo test -p midgard-client-keystore --features backend-fips
    cargo test -p midgard-client-store --features backend-fips
    cargo test -p midgard-client-enclosure --features test-backend
    cargo test -p midgard-client-inference --features test-backend
    cargo test -p midgard-client-broker
    cargo test -p midgard-client-delivery --features backend-fips
    cargo test -p midgard-client-core --features backend-fips
    cargo test -p midgard-client-ffi --features backend-fips
    cargo test -p attest
    cargo test -p attest --no-default-features --features backend-fips
    cargo test -p mg-sign -p mg-sbom -p mg-scan -p mg-verify -p mg-repro
    cargo test -p mg-admin
    # Crates whose tests no recipe ran before. [MG-SEC-15]
    cargo test -p telemetry
    cargo test -p heimdall-store -p mimir-bridge -p admin-orchestrator --features backend-fips
    cargo test -p mg-bundle -p mg-model -p mg-register --features backend-fips
    # go.work exists but declares no modules and there are no .go files, so this
    # is a no-op that only ever fails when Go is absent. Whether the Go workspace
    # stays at all is RF-SDK-4.
    @if [ -f go.work ] && command -v go >/dev/null 2>&1; then go test ./... ; fi

# Mimir acceptance verification (grows per Phase-2 prompt). Prompt 2.b: AC-MI-1,
# AC-MI-8. Run under `docker --network none` to also demonstrate AC-MI-1's
# no-outbound-dependency claim concretely.
verify-mimir:
    bash deploy/acceptance/verify-mimir.sh

# Consolidated acceptance verification, AC-M-1..9 (the Phase-1 Definition of Done).
# Maps each criterion to its tests, runs them, and reports PASS/FAIL with real
# output. Run under `docker --network none` to also demonstrate AC-M-5 (air-gap).
verify-core:
    bash deploy/acceptance/verify-core.sh

# Forge acceptance verification, AC-F-1..7 + EV-A6-* (the Phase-4 Definition of
# Done). Maps each criterion to its tests, runs them, and reports PASS/FAIL with
# real output. Run under `docker --network none` to also demonstrate AC-F-7.
verify-forge:
    bash deploy/acceptance/verify-forge.sh

# Bifrost acceptance verification, AC-B-1..6 + EV-A7-* (the Phase-5 Definition of
# Done). Maps each criterion to its tests, runs them, and reports PASS/FAIL with
# real output. Run under `docker --network none` to also demonstrate the air-gap.
verify-bifrost:
    bash deploy/acceptance/verify-bifrost.sh

# Admin Control Panel acceptance verification, the full AC-AD-1..13 matrix (the
# Phase-7 Definition of Done). Maps each criterion to its tests, runs them, and
# reports PASS/FAIL with real output. Run under `docker --network none` to also
# demonstrate AC-AD-12 (break-glass + audit air-gapped).
verify-admin:
    bash deploy/acceptance/verify-admin.sh

# Heimdall acceptance verification, AC-H-1,2,5,6,7 (the Phase-6.b Definition of
# Done: the fusion core). Maps each criterion to its tests, runs them, and reports
# PASS/FAIL with real output. Run under `docker --network none` to also demonstrate
# AC-H-7 (air-gap).
verify-heimdall:
    bash deploy/acceptance/verify-heimdall.sh

# Build and sign the demo dataset for this release (Apple clients; Task A7 of
# docs/plans/2026-11-13-apple-clients-plan.md). Needs the demo key from
# clients/demo/tools/demo-key.sh (dataset) and the demo-audit key from
# `demo-key.sh audit`. [AC-C-13] [NFR-PQ-3]
demo-dataset:
    #!/usr/bin/env bash
    set -euo pipefail
    release="$(bash clients/demo/tools/demo-release.sh)"
    dir="${MIDGARD_DEMO_KEY_DIR:-$HOME/.midgard/demo-keys}"
    bash clients/demo/tools/extract-fixtures.sh --check
    cargo run --offline --locked -q -p midgard-client-core --features backend-fips --example build_demo_dataset -- \
        --fixtures "clients/demo/fixtures/$release" --tag "v$release" \
        --keystore "$dir/demo-dataset.keystore" --keystore-passphrase-file "$dir/passphrase" \
        --anchors clients/demo/trust/demo-dataset.pub \
        --audit-keystore "$dir/demo-audit.keystore" --audit-anchors clients/demo/trust/demo-audit.pub \
        --out "clients/demo/datasets/$release.mgdemo"

# Client Platforms acceptance verification. Prompt 8.b lands the shared-core
# subset of the Phase-8 Definition of Done: AC-C-1,2,3,4,13 (one core, at-rest
# seal, PQ-mTLS fail-closed, offline CRDT sync, clearance scoping). Maps each
# criterion to its tests and reports PASS/FAIL. Run under `docker --network none`
# to also demonstrate the air-gap posture. AC-C-5..12 land in Prompts 8.c/8.d.
verify-clients:
    bash deploy/acceptance/verify-clients.sh

# --- The release gate (§2 of the 0.b proposal) ----------------------------
# Each stage FAILS CLOSED. Run per artefact in CI; runnable locally for one.
#
# Two kinds of name appear below and they are NOT interchangeable:
#   <pkg>  a workspace package, e.g. `mg-sbom`   — what `repro` builds
#   <path> the built deployable, e.g. `target/release/mg-sbom` — what `sbom`,
#          `sign` and `verify` operate on, because they hash actual bytes.
# `gate` takes a package and derives the path.

# 1+2. Reproducibility: build twice, assert every artefact is bit-identical.
# No argument checks the WHOLE workspace (two builds, not two per package) and
# writes repro.json, which mg-sign embeds into the provenance attestation.
# A package name, or `--only a,b`, narrows it. [AC-M-6]
repro pkg="" jobs="":
    cargo run -q --release -p mg-repro -- {{pkg}} --out repro.json {{ if jobs == "" { "" } else { "--jobs " + jobs } }}

# 3. Emit a deterministic CycloneDX SBOM *beside the artefact*, which is where
# `sign` and `verify` look for the bill of materials they bind. [AC-B-4]
sbom path:
    cargo run -q --release -p mg-sbom -- --out "{{path}}.sbom.cdx.json" "{{path}}"

# 4. Vulnerability + licence scan over the SBOM. Sits between `sbom` and `sign`
# so a failing scan can never reach a signature. Offline: the advisory database
# is vendored. [FR-MS-6] [NFR-OSS-1]
scan path:
    cargo run -q --release -p mg-scan -- "{{path}}.sbom.cdx.json" --out scan-findings.json

# Advisory-only mode for PRs: reports everything, blocks only on CRITICAL, so
# exposure surfaces at review time without stalling unrelated work.
scan-advisory path:
    cargo run -q --release -p mg-scan -- "{{path}}.sbom.cdx.json" --advisory-only

# Refresh the vendored advisory database. THE ONLY ONLINE STEP in the gate,
# mirroring deploy/acceptance/Dockerfile's posture. Commit the result and review
# the diff — a shrinking advisory count means something went wrong.
#
# `from` names a clone already fetched, so the offline toolchain can do the rest:
# the scheduled advisory-refresh job clones on the runner and passes it here.
# (VLD-ANB-MIDGARD-0076)
advisory-db-refresh from="":
    #!/usr/bin/env bash
    set -euo pipefail
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    db="{{from}}"
    if [ -z "$db" ]; then
        git clone -q --depth 1 https://github.com/rustsec/advisory-db.git "$tmp/db"
        db="$tmp/db"
    fi
    # A clone made by another user (the runner, outside the container) is still read.
    rev=$(git -c safe.directory='*' -C "$db" rev-parse HEAD)
    date=$(git -c safe.directory='*' -C "$db" show -s --format=%cs HEAD)
    rm -rf vendor/advisory-db/crates
    cp -r "$db/crates" vendor/advisory-db/
    cp "$db/LICENSE.txt" vendor/advisory-db/
    n=$(find vendor/advisory-db/crates -name 'RUSTSEC-*.md' | wc -l | tr -d ' ')
    sed -i.bak \
        -e "s|^revision = .*|revision = \"$rev\"|" \
        -e "s|^date = .*|date = \"$date\"|" \
        -e "s|^advisory_count = .*|advisory_count = $n|" \
        vendor/advisory-db/snapshot.toml
    rm -f vendor/advisory-db/snapshot.toml.bak
    echo "advisory-db: $n advisories at $rev ($date)"

# Refresh the vendored npm advisory snapshot (vendor/advisory-db-npm). ONLINE, like
# `advisory-db-refresh`. Downloads the osv.dev export of every npm advisory and keeps
# the ones that affect a package pnpm-lock.yaml pins, so the snapshot is small enough
# to review and knows which packages it speaks for: `mg-scan` refuses an npm package
# it was not filtered for. Run it again whenever the lockfile gains a package. Commit
# the result and review the diff. [FR-MS-6] [AC-RF-SC-5b]
#
# `from` names that export already downloaded and unpacked, as for
# `advisory-db-refresh`. (VLD-ANB-MIDGARD-0076)
advisory-db-npm-refresh from="":
    #!/usr/bin/env bash
    set -euo pipefail
    source=https://osv-vulnerabilities.storage.googleapis.com/npm/all.zip
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    osv="{{from}}"
    if [ -z "$osv" ]; then
        curl -fsSL -o "$tmp/npm.zip" "$source"
        mkdir "$tmp/osv"
        unzip -q "$tmp/npm.zip" -d "$tmp/osv"
        osv="$tmp/osv"
    fi
    cargo run -q --release -p mg-sbom -- --pnpm-lock pnpm-lock.yaml --list-packages > "$tmp/packages.txt"
    cargo run -q --release -p mg-scan -- import-osv --from "$osv" --packages "$tmp/packages.txt" \
        --out vendor/advisory-db-npm --date "$(date -u +%F)" --source "$source"

# Refresh the vendored advisories for Midgard's own Linux (vendor/advisory-db-host).
# ONLINE, like the two above. Ubuntu's come from Canonical's own export and Docker's from
# osv.dev's for Go, kept for the packages deploy/host-image/host-image.lock pins; run it
# again whenever that lock is written. osv.dev's copy of Ubuntu's is not used: the one for
# 24.04 stopped in October 2024. Ubuntu's export is several gigabytes unpacked, so it is
# read as a stream. [FR-MS-6] [AC-RF-SC-5b]
#
# `from` names a folder already holding ubuntu.tar.xz and go/, as for the others.
advisory-db-host-refresh from="":
    #!/usr/bin/env bash
    set -euo pipefail
    tmp=$(mktemp -d)
    trap 'rm -rf "${tmp:?}"' EXIT
    src="{{from}}"
    if [ -z "$src" ]; then
        src="$tmp"
        curl -fsSL -o "$src/ubuntu.tar.xz" https://security-metadata.canonical.com/osv/osv-all.tar.xz
        curl -fsSL -o "$src/go.zip" https://osv-vulnerabilities.storage.googleapis.com/Go/all.zip
        mkdir "$src/go"
        unzip -q "$src/go.zip" -d "$src/go"
    fi
    cargo run -q --release -p mg-sbom -- --deb-lock deploy/host-image/host-image.lock --list-packages > "$tmp/packages.txt"
    cargo build -q --release -p mg-scan
    xz -dc "$src/ubuntu.tar.xz" | cargo run -q --release -p mg-scan -- import-host --from "$src/go" \
        --packages "$tmp/packages.txt" --out vendor/advisory-db-host --date "$(date -u +%F)"

# Build every JavaScript artefact twice and require the two to be bit-identical: the
# UI bundles and the SDK package. Needs the workspace installed for the UI bundles
# (`pnpm install --frozen-lockfile`). `only` narrows it to named artefacts. [AC-M-6]
js-build *only:
    bash tools/ci/js-artefacts.sh build {{ if only == "" { "--all" } else { only } }} --out target/js-out

# 5. PQ-sign an artefact with ML-DSA (detached sig + DSSE attestation). [NFR-PQ-3]
#
# The signing key is named explicitly and is never searched for: set
# MIDGARD_SIGNING_KEYSTORE to a keystore produced by `just keygen`. Unset means
# the stage fails, which is the point — a release that cannot sign must not pass.
# Its root is wrapped under the passphrase in MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE
# (else the file MIDGARD_KEYSTORE_PASSPHRASE_FILE names). [VLD-ANB-MIDGARD-0007]
# With a release-key trust bundle (MIDGARD_TRUST_BUNDLE, or the committed
# deploy/trust/release-trust.bundle), the key signs only inside its window, never once
# revoked, checked against MIDGARD_TRUST_ANCHORS. [AC-RF-SC-8b]
sign path:
    #!/usr/bin/env bash
    set -euo pipefail
    test -n "${MIDGARD_SIGNING_KEYSTORE:-}" || { echo "MIDGARD_SIGNING_KEYSTORE is unset — refusing to sign" >&2; exit 1; }
    # Fold in mg-repro's report when one exists, so the attestation records which
    # artefacts were proven bit-reproducible for this build.
    repro=()
    [ -n "${MIDGARD_REPRO_REPORT:-}" ] && [ -f "${MIDGARD_REPRO_REPORT}" ] && repro=(--repro "${MIDGARD_REPRO_REPORT}")
    pass=()
    [ -n "${MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE:-}" ] && pass=(--keystore-passphrase-file "${MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE}")
    bundle=()
    b="${MIDGARD_TRUST_BUNDLE:-deploy/trust/release-trust.bundle}"
    if [ -f "$b" ]; then
        test -n "${MIDGARD_TRUST_ANCHORS:-}" || { echo "$b is a trust bundle, and MIDGARD_TRUST_ANCHORS is unset to check it against — refusing to sign" >&2; exit 1; }
        bundle=(--trust-bundle "$b" --trust-anchor "$MIDGARD_TRUST_ANCHORS")
    fi
    cargo run -q --release -p mg-sign -- sign --keystore "$MIDGARD_SIGNING_KEYSTORE" "${pass[@]}" "${repro[@]}" "${bundle[@]}" "{{path}}"

# Generate a signing keystore and export its trust anchor. Local/dev use; real
# key ceremonies, rotation and distribution are RF-SC-8. The keystore's root is wrapped
# under the passphrase in the file MIDGARD_KEYSTORE_PASSPHRASE_FILE names.
keygen keystore="mg.keystore" anchor="mg.pub":
    cargo run -q --release -p mg-sign -- keygen --keystore "{{keystore}}" --export-verifying-key "{{anchor}}"

# 7. Verify signature + SBOM + provenance before publish. Fails closed. [AC-B-1]
#
# Trust anchors are named explicitly and are never searched for: set
# MIDGARD_TRUST_ANCHORS to an anchor file exported by `just keygen`. Unset means
# the stage fails — "I forgot the anchors" and "this artefact is fine" must never
# look the same. With a release-key trust bundle (MIDGARD_TRUST_BUNDLE, or the
# committed deploy/trust/release-trust.bundle), a revoked or unlisted key is refused.
# [AC-RF-SC-8b]
verify path:
    #!/usr/bin/env bash
    set -euo pipefail
    test -n "${MIDGARD_TRUST_ANCHORS:-}" || { echo "MIDGARD_TRUST_ANCHORS is unset — refusing to verify" >&2; exit 1; }
    bundle=()
    b="${MIDGARD_TRUST_BUNDLE:-deploy/trust/release-trust.bundle}"
    [ -f "$b" ] && bundle=(--trust-bundle "$b")
    cargo run -q --release -p mg-verify -- "{{path}}" --trust-anchor "$MIDGARD_TRUST_ANCHORS" "${bundle[@]}"

# Full per-artefact gate, in order, for one binary. `pkg` is a workspace package and
# `bin` the binary it builds, by default the package's own name. Every stage fails
# closed, so the first refusal stops the chain and nothing downstream runs.
#
# Everything the gate produces for a binary lands beside it in one directory —
# target/verified, or MIDGARD_GATE_OUT — under the binary's own name:
#   <bin>  <bin>.sbom.cdx.json  <bin>.sig  <bin>.att
#   <bin>.repro.json  <bin>.scan-findings.json
# so gating one binary never disturbs another's results, and a release that gates
# every binary in turn (tools/ci/release.sh) ends with all of them in that directory.
#
# With a target triple (`just gate http-gateway http-gateway x86_64-unknown-linux-gnu`)
# the binary is built for that target, cross-compiled where it is not this machine's,
# and everything lands under `<bin>-linux-<arch>` (`http-gateway-linux-x86_64`): a
# release gates each binary once per architecture, and the Bifrost registry keys an
# artefact by that name. The repro report names the target.
gate pkg bin="" target="":
    #!/usr/bin/env bash
    set -euo pipefail
    # `repro` builds twice under a normalised environment, proves the outputs are
    # bit-identical, and emits the PROVEN artefact. The gate then SBOMs, signs and
    # verifies that one — not a separately built copy. Signing anything else would
    # produce a signature over a binary a third party cannot reproduce from
    # source, which is the whole point of proving it. [AC-M-6] [AC-B-1]
    out="${MIDGARD_GATE_OUT:-target/verified}"
    built="{{ if bin == "" { pkg } else { bin } }}"
    triple="{{target}}"
    name="$built"
    if [ -n "$triple" ]; then
        case "$triple" in
            *-unknown-linux-gnu) name="$built-linux-${triple%%-*}" ;;
            *) echo "gate: only Linux targets are gated by architecture, not $triple" >&2; exit 2 ;;
        esac
    fi
    mkdir -p "$out"
    # Clear this binary's previous results, and only this binary's. A stale
    # signature beside a fresh binary must never survive a failed stage; another
    # binary's results are not this run's to remove.
    for stem in "$out/$name" "$out/$name.exe"; do
        rm -f "$stem" "$stem.sbom.cdx.json" "$stem.sig" "$stem.att" \
              "$stem.repro.json" "$stem.scan-findings.json"
    done
    if [ -n "$triple" ]; then
        # Emitted beside, then renamed: the proven bytes, under the architecture's name.
        emit="$out/.emit-$triple"
        rm -rf "$emit"
        cargo run -q --release -p mg-repro -- {{pkg}} --target "$triple" \
            --out "$out/$name.repro.json" --emit "$emit"
        [ -f "$emit/$built" ] || { echo "gate: {{pkg}} produced no verified binary $built for $triple" >&2; exit 1; }
        mv "$emit/$built" "$out/$name"
        rm -rf "$emit"
    else
        cargo run -q --release -p mg-repro -- {{pkg}} --out "$out/$name.repro.json" --emit "$out"
    fi
    bin="$out/$name"
    # Prefer the .exe when one exists. Checking the extension-less path first
    # does not work: MSYS's `test -f` transparently resolves `foo` to `foo.exe`,
    # so the check passes and the native tools downstream are then handed a path
    # that does not exist.
    [ -f "$bin.exe" ] && bin="$bin.exe"
    [ -f "$bin" ] || { echo "gate: {{pkg}} produced no verified binary $name" >&2; exit 1; }
    just sbom "$bin"
    cargo run -q --release -p mg-scan -- "$bin.sbom.cdx.json" --out "$out/$name.scan-findings.json"
    MIDGARD_REPRO_REPORT="$out/$name.repro.json" just sign "$bin"
    just verify "$bin"
    echo "gate passed: {{pkg}} $name ($bin)"

# The release manifest: every binary the workspace builds, as the JSON matrix the
# pipelines fan out over. Derived from the workspace, annotated by
# supply-chain/release-artefacts.txt. [AC-RF-SC-5a]
release-manifest:
    @bash tools/ci/release-artefacts.sh --matrix

# The whole release, without publishing: gate every binary, admit each to a
# throwaway registry under throwaway keys, and check the admitted set equals the
# gated set. `only` narrows it to a comma-separated list of binaries. [AC-RF-SC-5e]
release-dry-run only="":
    bash tools/ci/release.sh --dry-run {{ if only == "" { "" } else { "--only " + only } }}

# The release itself, on a provisioned signing runner (docs/ops/PKI.md).
release:
    bash tools/ci/release.sh

# Run the acceptance gate — the acceptance suite and `just test`, in the pinned image
# under --network none — and keep its logs in target/gate.
gate-run *parts:
    bash tools/ci/gate-run.sh {{parts}}

# Make the gate record from target/gate (or `just gate-record --from DIR`), or check
# the committed one: `just gate-record --check`. See docs/compliance/gate-runs/.
gate-record *args:
    bash tools/ci/gate-record.sh {{args}}

# Print the numbers sheet; `just numbers --write` writes docs/compliance/NUMBERS.md and
# `just numbers --check` holds the documents to it.
numbers *args:
    bash tools/ci/numbers.sh {{args}}

# Run one CI job exactly as the pipelines do (`just ci list` names them).
ci job *args:
    bash tools/ci/run.sh {{job}} {{args}}
