#!/usr/bin/env bash
# One entry point for every CI job, on every CI system. [NFR-OSS-1] [RC-07]
#
#   bash tools/ci/run.sh list              the jobs
#   bash tools/ci/run.sh platform          what this script thinks it is running on
#   bash tools/ci/run.sh <job> [ARG...]    run one
#
# The pipeline definitions — .github/workflows/*.yml and .gitlab-ci.yml — contain no
# build logic. Each of their jobs is one line: `bash tools/ci/run.sh <job>`. What a job
# does is written here, once, so the two pipelines cannot drift apart in substance,
# and a developer can run any job locally exactly as CI does. `tools/ci/pipelines.sh
# --check` (the `selftest` job) fails if either pipeline calls a job that does not
# exist or the two call different sets.
#
# Jobs marked [toolchain] run inside the digest-pinned toolchain image with no network
# (tools/ci/in-toolchain.sh); build it first with the `toolchain` job. The rest run on
# the host. GitLab's merge-request jobs already run inside the published toolchain image
# (MIDGARD_IN_TOOLCHAIN=1), so there the [toolchain] jobs run in place, offline by
# `cargo --offline` and the vendor check rather than by a network sandbox.
set -euo pipefail

cd "$(dirname "$0")/../.."
. tools/ci/lib.sh

IMAGE="${TOOLCHAIN_IMAGE:-midgard-acceptance:1.82.0}"
export TOOLCHAIN_IMAGE="$IMAGE"
TOOLCHAIN_LABEL=dev.midgard.toolchain.dockerfile
# Where a saved copy of the toolchain image is kept between jobs, when the CI system
# caches this directory.
CACHE_DIR="${MIDGARD_CI_CACHE:-.ci-cache}"
# The digest of the published toolchain image GitLab's merge-request jobs run in.
TOOLCHAIN_DIGEST_FILE=tools/ci/toolchain.digest

# gitleaks, pinned by release and by the checksums that release publishes.
GITLEAKS_VERSION=8.30.1
GITLEAKS_SHA256_linux_x64=551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb
GITLEAKS_SHA256_linux_arm64=e4a487ee7ccd7d3a7f7ec08657610aa3606637dab924210b3aee62570fb4b080
GITLEAKS_SHA256_darwin_x64=dfe101a4db2255fc85120ac7f3d25e4342c3c20cf749f2c20a18081af1952709
GITLEAKS_SHA256_darwin_arm64=b40ab0ae55c505963e365f271a8d3846efbc170aa17f2607f13df610a9aeb6a5

# name|where|what — the one list of jobs. `list` prints it and pipelines.sh reads it.
JOBS='
selftest|host|the CI scripts test themselves, and both pipelines call the same jobs
provenance|host|changed sources under governed trees cite a requirement
commits|host|every commit the change brings is signed by a key in deploy/trust/commit_signers, or is a merge the forge made
vendor|host|/vendor is exactly the crates Cargo.lock names, and Cargo is pinned to it
claims|host|every row of the claims ledger cites files, lines and tests that exist
gate-record|host|the committed gate record is what its logs give, and the status tables are what it gives
numbers|host|docs/compliance/NUMBERS.md matches the tree, and no swept document quotes a figure that differs from it
secrets|host|no credential is committed (gitleaks)
k8s-render|host|deploy/k8s/enclosure.yaml is what the Helm chart renders, and each secrets provider renders as it should (needs helm)
toolchain|host|build or restore the digest-pinned toolchain image (the only online step); inside it, check it is the pinned one
toolchain-publish|host|push the toolchain image to the GitLab project registry; its digest must be the committed one
fmt|toolchain|formatting
lint|toolchain|clippy at deny-warnings
build|toolchain|release build of the workspace, whose graph never enables the test backend
check-backends|toolchain|no release binary can carry the insecure test backend; the compile guard fires
test|toolchain|the test suite, both crypto backends; its log is kept in target/gate
repro|toolchain|two normalised builds of the workspace are bit-identical
scan|toolchain|advisory and licence scan of the dependency graph, PR mode
advisory-refresh|host|weekly: refresh the advisory snapshots, re-scan, and propose the change when they moved
acceptance|host|the full acceptance suite under a genuine air gap; its log is kept in target/gate
js-build|host|install the JS workspace and build every JavaScript artefact twice, bit-identical
host-packages|host|fetch the pinned packages of the Linux image for a user computer (deploy/host-image), or check the ones already there
release-dry-run|toolchain|the whole release gate with throwaway keys, publishing nothing
release-preflight|host|the signing runner is provisioned
release-tag|host|the release tag is annotated, signed, and verifies against deploy/trust/allowed_signers
release|toolchain|gate every binary, admit each to Bifrost, account for all of them
release-images|host|build the verify-before-run images from the gated binaries
release-bundle|toolchain|pack the signed air-gap bundle
release-publish|host|publish the release: a draft pre-release on the forge, or with no forge a local directory with SHA256SUMS
release-offline|host|the whole release, in order, with no forge: release-offline <tag>
shell-audit|host|build one client shell and audit it on this runner: shell-audit <shell> <release>
shell-audit-gate|host|every shell has a fresh passing audit record: shell-audit-gate <release>
windows-client|host|on Windows: build the UI of the Windows client, then format, lint, build and test it (clients/shells/desktop-tauri) and walk its six consoles once
windows-client-scan|host|advisory and licence scan of the Cargo.lock of the Windows client, PR mode
windows-client-package|host|on Windows: build the Microsoft Store packages of the Windows client (x64 and ARM64 MSIX and their bundle) into clients/shells/desktop-tauri/target/msix
'

in_toolchain() { bash tools/ci/in-toolchain.sh "$@"; }

need() {
    command -v "$1" >/dev/null 2>&1 || {
        ci_error "$2"
        exit 1
    }
}

# The release this run is for: the tag when there is one, else the workspace version.
release_name() {
    local tag
    tag="$(ci_tag)"
    if [ -n "$tag" ]; then
        echo "${tag#v}"
    else
        bash tools/ci/release-artefacts.sh --version
    fi
}

# The arguments that hand the signing material to the toolchain container: each
# keystore and its passphrase file mounted read-only at a fixed path, the registry
# read-write, and the variables renamed to match. Nothing else from the runner's
# environment goes in. [VLD-ANB-MIDGARD-0007]
signing_mounts() {
    local -n into="$1"
    into=()
    : "${MIDGARD_SIGNING_KEYSTORE:?the release signing keystore is not configured (docs/ops/PKI.md)}"
    : "${MIDGARD_BIFROST_KEYSTORE:?the Bifrost admission keystore is not configured (docs/ops/PKI.md)}"
    : "${MIDGARD_BIFROST_REGISTRY:?the Bifrost registry directory is not configured (docs/ops/PKI.md)}"
    : "${MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE:?the release keystore passphrase is not configured (docs/ops/PKI.md)}"
    : "${MIDGARD_BIFROST_KEYSTORE_PASSPHRASE_FILE:?the admission keystore passphrase is not configured (docs/ops/PKI.md)}"
    into+=(--mount "$MIDGARD_SIGNING_KEYSTORE:/keys/release.keystore:ro"
           --env MIDGARD_SIGNING_KEYSTORE=/keys/release.keystore
           --mount "$MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE:/keys/release.passphrase:ro"
           --env MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE=/keys/release.passphrase
           --mount "$MIDGARD_BIFROST_KEYSTORE:/keys/admission.keystore:ro"
           --env MIDGARD_BIFROST_KEYSTORE=/keys/admission.keystore
           --mount "$MIDGARD_BIFROST_KEYSTORE_PASSPHRASE_FILE:/keys/admission.passphrase:ro"
           --env MIDGARD_BIFROST_KEYSTORE_PASSPHRASE_FILE=/keys/admission.passphrase
           --mount "$MIDGARD_BIFROST_REGISTRY:/registry"
           --env MIDGARD_BIFROST_REGISTRY=/registry)
}

job_selftest() {
    bash tools/ci/pipelines.sh --check
    for t in tools/ci/tests/*.test.sh; do
        ci_group "$t"
        bash "$t"
        ci_endgroup
    done
}

job_provenance() { bash tools/ci/provenance-lint.sh; }

# The change set's commits are signed, so provenance starts at the change and not at the
# tag. [VLD-ANB-MIDGARD-0069]
job_commits() { bash tools/ci/verify-commits.sh "$@"; }

job_vendor() { bash tools/ci/vendor-check.sh; }

job_claims() { bash tools/ci/claims.sh --check --strict; }

# `gate-record --release` is the release's form: the record must also be of the commit
# being released, apart from the record itself and the prose generated from it.
job_gate_record() { bash tools/ci/gate-record.sh --check "$@"; }

job_numbers() { bash tools/ci/numbers.sh --check; }

job_secrets() {
    local bin=gitleaks os arch want got dir
    if ! command -v gitleaks >/dev/null 2>&1; then
        case "$(uname -s)" in Linux) os=linux ;; Darwin) os=darwin ;; *) ci_error "secrets: install gitleaks $GITLEAKS_VERSION on this platform"; exit 1 ;; esac
        case "$(uname -m)" in x86_64|amd64) arch=x64 ;; aarch64|arm64) arch=arm64 ;; *) ci_error "secrets: no pinned gitleaks for $(uname -m)"; exit 1 ;; esac
        want_var="GITLEAKS_SHA256_${os}_${arch}"
        want="${!want_var}"
        dir="$CACHE_DIR/gitleaks-$GITLEAKS_VERSION"
        mkdir -p "$dir"
        if [ ! -x "$dir/gitleaks" ]; then
            need curl "secrets: curl is needed to fetch gitleaks"
            curl -fsSL -o "$dir/gitleaks.tar.gz" \
                "https://github.com/gitleaks/gitleaks/releases/download/v$GITLEAKS_VERSION/gitleaks_${GITLEAKS_VERSION}_${os}_${arch}.tar.gz"
            got="$( (sha256sum "$dir/gitleaks.tar.gz" 2>/dev/null || shasum -a 256 "$dir/gitleaks.tar.gz") | awk '{print $1}')"
            if [ "$got" != "$want" ]; then
                rm -f "$dir/gitleaks.tar.gz"
                ci_error "secrets: the gitleaks download does not match its pinned checksum (got $got)"
                exit 1
            fi
            tar -xzf "$dir/gitleaks.tar.gz" -C "$dir" gitleaks
        fi
        bin="$dir/gitleaks"
    fi
    "$bin" detect --source . --config .gitleaks.toml --redact --no-banner
}

# Every commit in the change verifies against deploy/trust/commit_signers. [AC-25.4]
# (VLD-ANB-MIDGARD-0088)

job_k8s_render() {
    need "${HELM:-helm}" "k8s-render: helm is not on PATH"
    bash deploy/k8s/render.sh --check
    bash deploy/helm/midgard/tests/render-providers.sh
}

# Restore the toolchain image from the cache directory when the CI system kept one for
# this Dockerfile; build it, and save it for next time, when it did not.
# The Dockerfile an image was built from, as recorded in its label; empty when the
# image is absent or carries no label.
toolchain_built_from() {
    docker image inspect --format "{{ index .Config.Labels \"$TOOLCHAIN_LABEL\" }}" "$IMAGE" 2>/dev/null || true
}

# The first 16 hex digits of the Dockerfile's SHA-256: the label an image carries, and
# the tag the published image is pushed under.
toolchain_key() {
    (sha256sum deploy/acceptance/Dockerfile 2>/dev/null || shasum -a 256 deploy/acceptance/Dockerfile) | cut -c1-16
}

# The digest tools/ci/toolchain.digest pins: its first line that is not a comment, when
# that is a sha256 digest; empty when the file holds none.
committed_toolchain_digest() {
    local line
    line="$(tr -d '\r' < "$TOOLCHAIN_DIGEST_FILE" 2>/dev/null | sed 's/#.*//' | awk 'NF { print $1; exit }')"
    [[ "$line" =~ ^sha256:[0-9a-f]{64}$ ]] && echo "$line"
    return 0
}

# Inside the published image (GitLab's merge-request jobs) there is nothing to build:
# the job is the check that the image GitLab started is the one this commit pins. The
# image is chosen from MIDGARD_TOOLCHAIN_DIGEST, declared in .gitlab-ci.yml, before any
# script runs, so a value left behind when the file moved on fails here, closed.
# [VLD-ANB-MIDGARD-0043]
toolchain_assert_pinned() {
    local want recorded
    want="$(committed_toolchain_digest)"
    [ -n "$want" ] || {
        ci_error "toolchain: $TOOLCHAIN_DIGEST_FILE pins no published digest yet; run toolchain-publish on main and commit the digest it prints, here and in .gitlab-ci.yml" "$TOOLCHAIN_DIGEST_FILE"
        exit 1
    }
    [ "${MIDGARD_TOOLCHAIN_DIGEST:-}" = "$want" ] || {
        ci_error "toolchain: this job runs in toolchain@${MIDGARD_TOOLCHAIN_DIGEST:-<unset>}, but $TOOLCHAIN_DIGEST_FILE pins $want; set MIDGARD_TOOLCHAIN_DIGEST in .gitlab-ci.yml from $TOOLCHAIN_DIGEST_FILE" "$TOOLCHAIN_DIGEST_FILE"
        exit 1
    }
    recorded="$(sed -n 's/^# *dockerfile-sha16: *\([0-9a-f]\{16\}\).*/\1/p' "$TOOLCHAIN_DIGEST_FILE" | head -1)"
    [ "$recorded" = "$(toolchain_key)" ] ||
        ci_warning "toolchain: $TOOLCHAIN_DIGEST_FILE was published from Dockerfile ${recorded:-<unrecorded>}, not this one ($(toolchain_key)); run toolchain-publish once this is merged"
    echo "toolchain: running in the pinned toolchain image, $want"
}

job_toolchain() {
    local key tarball
    if [ "${MIDGARD_IN_TOOLCHAIN:-}" = 1 ]; then
        toolchain_assert_pinned
        return
    fi
    need docker "toolchain: docker is not available"
    # The tag names the Rust version and says nothing about the rest of the Dockerfile,
    # so an image built before the Dockerfile last changed still answers to it. The
    # label does say: an image is current only when it records this Dockerfile.
    key="$(toolchain_key)"
    if [ "$(toolchain_built_from)" = "$key" ]; then
        echo "toolchain: $IMAGE is already present and current"
        return
    fi
    if docker image inspect "$IMAGE" >/dev/null 2>&1; then
        echo "toolchain: $IMAGE was built from another Dockerfile; replacing it"
    fi
    tarball="$CACHE_DIR/toolchain-$key.tar"
    if [ -f "$tarball" ]; then
        docker load -i "$tarball"
    fi
    if [ "$(toolchain_built_from)" != "$key" ]; then
        # No COPY in the Dockerfile, so the build context is empty: nothing of the
        # checkout is sent to the daemon.
        docker build --label "$TOOLCHAIN_LABEL=$key" -t "$IMAGE" - < deploy/acceptance/Dockerfile
        if [ "${MIDGARD_CI_SAVE_TOOLCHAIN:-1}" = 1 ]; then
            mkdir -p "$CACHE_DIR"
            rm -f "$CACHE_DIR"/toolchain-*.tar
            docker save -o "$tarball" "$IMAGE" || ci_warning "toolchain: could not save the image for reuse"
        fi
    fi
}

# Build the toolchain image and push it to the GitLab project registry, where the
# merge-request jobs run it by digest. Runs only on the privileged runner, by hand, on a
# protected branch. The digest a push gets cannot be known before it, so the job fails,
# printing it, until it is committed to tools/ci/toolchain.digest and .gitlab-ci.yml;
# then a rerun finds that image already published from this Dockerfile, pushing nothing.
# [VLD-ANB-MIDGARD-0043]
job_toolchain_publish() {
    local key repo want got line
    if [ "$(ci_platform)" = github ]; then
        echo "toolchain-publish: not applicable: GitHub builds the toolchain per run"
        return 0
    fi
    need docker "toolchain-publish: docker is not available"
    [ -n "${CI_REGISTRY_IMAGE:-}" ] || {
        ci_error "toolchain-publish: CI_REGISTRY_IMAGE is not set; this job publishes to a GitLab project registry"
        exit 1
    }
    key="$(toolchain_key)"
    repo="$CI_REGISTRY_IMAGE/toolchain"
    want="$(committed_toolchain_digest)"
    if [ -n "${CI_REGISTRY:-}" ] && [ -n "${CI_REGISTRY_USER:-}" ]; then
        printf '%s' "${CI_REGISTRY_PASSWORD:-${CI_JOB_TOKEN:-}}" |
            docker login --username "$CI_REGISTRY_USER" --password-stdin "$CI_REGISTRY" >/dev/null
    fi
    if [ -n "$want" ] && docker pull "$repo@$want" >/dev/null 2>&1 &&
        [ "$(docker image inspect --format "{{ index .Config.Labels \"$TOOLCHAIN_LABEL\" }}" "$repo@$want" 2>/dev/null)" = "$key" ]; then
        echo "toolchain-publish: $repo@$want is published, built from this Dockerfile ($key); nothing to push"
        return 0
    fi
    MIDGARD_CI_SAVE_TOOLCHAIN=0 job_toolchain
    docker tag "$IMAGE" "$repo:$key"
    docker push "$repo:$key"
    got=""
    while IFS= read -r line; do
        line="${line%$'\r'}"
        [[ "$line" == "$repo@"* ]] && { got="${line#"$repo@"}"; break; }
    done < <(docker image inspect --format '{{range .RepoDigests}}{{println .}}{{end}}' "$repo:$key")
    [[ "$got" =~ ^sha256:[0-9a-f]{64}$ ]] || {
        ci_error "toolchain-publish: pushed $repo:$key but could not read the digest it was given"
        exit 1
    }
    echo "toolchain-publish: pushed $repo:$key as $repo@$got"
    if [ "$got" != "$want" ]; then
        ci_error "toolchain-publish: the pushed image is $got, but $TOOLCHAIN_DIGEST_FILE pins ${want:-nothing}; commit the new digest to $TOOLCHAIN_DIGEST_FILE, and to MIDGARD_TOOLCHAIN_DIGEST in .gitlab-ci.yml" "$TOOLCHAIN_DIGEST_FILE"
        echo "$TOOLCHAIN_DIGEST_FILE should end:"
        printf '# dockerfile-sha16: %s\n%s\n' "$key" "$got"
        printf '.gitlab-ci.yml should declare, under variables:\n  MIDGARD_TOOLCHAIN_DIGEST: "%s"\n' "$got"
        exit 1
    fi
}

job_fmt() { in_toolchain just fmt-check; }
job_lint() { in_toolchain just lint; }
# The release build, then the check that nothing in its graph enables the insecure
# test backend. [MG-SEC-15]
job_build() {
    in_toolchain just build-rust
    in_toolchain bash tools/ci/no-test-backend.sh
}
# Every package in the release matrix resolves without the test backend, a release
# build with it fails on the compile guard, and the FIPS release build succeeds.
# [RT-08] [VLD-ANB-MIDGARD-0067]
job_check_backends() { in_toolchain just check-backends; }
# The two parts of the acceptance gate go through gate-run.sh, which runs them exactly
# as before and keeps the log and its metadata in target/gate. The pipelines keep that
# directory; tools/ci/gate-record.sh makes the gate record from it.
job_test() { bash tools/ci/gate-run.sh test; }

# Four jobs pinned, so the report is the same on a runner of any size. repro.json is
# the artefact the pipelines keep.
job_repro() { in_toolchain just repro "" 4; }

# The SBOM is derived from Cargo.lock, so it needs no built binary to describe.
job_scan() {
    in_toolchain bash -c 'mkdir -p target/ci && just sbom target/ci/workspace && just scan-advisory target/ci/workspace'
}

# --- the weekly advisory refresh [AC-P4.5] (VLD-ANB-MIDGARD-0076) --------------------
# The vendored snapshots are only as good as their last refresh, so a schedule runs
# this every week on both forges. The downloads happen here on the runner; the offline
# toolchain then rewrites vendor/advisory-db, vendor/advisory-db-npm and
# vendor/advisory-db-host from them (the same just recipes a maintainer runs). If any moved: on GitHub the
# snapshots leave as the run's artefact and an issue, carrying the scan diff, asks a
# maintainer to commit them signed (the workflow token cannot sign a commit that dev or
# main accepts); on GitLab the change is committed to deps/advisory-refresh-<date> and
# proposed as a merge request. Nothing is merged here: a person reviews it.
RUSTSEC_REPO=https://github.com/rustsec/advisory-db.git
NPM_OSV_EXPORT=https://osv-vulnerabilities.storage.googleapis.com/npm/all.zip
GO_OSV_EXPORT=https://osv-vulnerabilities.storage.googleapis.com/Go/all.zip
UBUNTU_OSV_EXPORT=https://security-metadata.canonical.com/osv/osv-all.tar.xz

# What the scan says about every workspace SBOM against the snapshots as they stand:
# the Rust workspace (the scan job, PR mode), each JavaScript artefact's production
# closure, and the packages of Midgard's own Linux, whose BLOCK lines name what a new
# deploy/host-image/host-image.lock would fix. Findings and summaries only, so two runs compare line by line; a scan that
# fails still has a result.
advisory_scan_result() {
    local js
    js="$(bash tools/ci/js-artefacts.sh --rows | awk 'NF { print $2, $3 }')"
    {
        echo "== workspace (Cargo.lock)"
        job_scan 2>&1 || true
        in_toolchain bash -c '
            while read -r id dir; do
                [ -n "$id" ] || continue
                echo "== $id ($dir)"
                cargo run -q --release -p mg-sbom -- --pnpm-lock pnpm-lock.yaml --importer "$dir" \
                    --out "target/ci/$id.sbom.cdx.json" "$id" >/dev/null 2>&1
                cargo run -q --release -p mg-scan -- "target/ci/$id.sbom.cdx.json" --advisory-only 2>&1
            done <<<"$1"
            echo "== midgard-host-wsl (deploy/host-image)"
            cargo run -q --release -p mg-sbom -- --deb-lock deploy/host-image/host-image.lock \
                --deb-licences deploy/host-image/licences.txt --arch amd64 \
                --out target/ci/host-image.sbom.cdx.json midgard-host-wsl >/dev/null 2>&1
            cargo run -q --release -p mg-scan -- target/ci/host-image.sbom.cdx.json \
                --policy-dir supply-chain/host-image 2>&1
            true' _ "$js"
    } | tr -d '\r' | grep -E '^(== |BLOCK|note |mg-scan: )' | grep -v '^mg-scan: wrote ' || true
}

# A git credential helper that answers with a token read from the environment when
# git asks, so the token is never on a command line or in .git/config.
token_helper() { echo "!f() { echo username=$1; echo \"password=\$$2\"; }; f"; }

job_advisory_refresh() {
    local work=target/advisory-refresh date branch base remote user token
    need git "advisory-refresh: git is needed"
    need curl "advisory-refresh: curl is needed"
    need unzip "advisory-refresh: unzip is needed"
    date="$(date -u +%F)"
    branch="deps/advisory-refresh-$date"
    rm -rf "$work"
    mkdir -p "$work/osv" "$work/host/go"

    ci_group "fetch the RustSec database, the OSV npm and Go exports, and Ubuntu's"
    git clone -q --depth 1 "$RUSTSEC_REPO" "$work/rustsec"
    curl -fsSL -o "$work/npm.zip" "$NPM_OSV_EXPORT"
    unzip -q "$work/npm.zip" -d "$work/osv"
    curl -fsSL -o "$work/go.zip" "$GO_OSV_EXPORT"
    unzip -q "$work/go.zip" -d "$work/host/go"
    curl -fsSL -o "$work/host/ubuntu.tar.xz" "$UBUNTU_OSV_EXPORT"
    rm -f "$work/npm.zip" "$work/go.zip"
    ci_endgroup

    ci_group "scan against the committed snapshots"
    advisory_scan_result > "$work/scan-before.txt"
    ci_endgroup
    ci_group "refresh the snapshots, offline"
    in_toolchain just advisory-db-refresh "$work/rustsec"
    in_toolchain just advisory-db-npm-refresh "$work/osv"
    in_toolchain just advisory-db-host-refresh "$work/host"
    ci_endgroup
    ci_group "scan against the refreshed snapshots"
    advisory_scan_result > "$work/scan-after.txt"
    ci_endgroup

    # The scan reads nothing but the snapshots and the lockfiles, so a scan result that
    # moved without a snapshot moving cannot happen within one run: the snapshot
    # directories decide.
    if [ -z "$(git status --porcelain -- vendor/advisory-db vendor/advisory-db-npm vendor/advisory-db-host)" ]; then
        echo "advisory-refresh: the snapshots are already current; no change to propose"
        return 0
    fi

    {
        echo "Weekly refresh of the vendored advisory snapshots (\`tools/ci/run.sh advisory-refresh\`)."
        echo
        echo "| Snapshot | Date | Advisories |"
        echo "|---|---|---|"
        for db in vendor/advisory-db vendor/advisory-db-npm vendor/advisory-db-host; do
            echo "| \`$db\` | $(sed -n 's/^date = "\(.*\)"/\1/p' "$db/snapshot.toml" | head -1) | $(sed -n 's/^advisory_count = //p' "$db/snapshot.toml" | head -1) |"
        done
        echo
        echo "Scan result before and after (the Rust workspace, every JavaScript artefact and Midgard's own Linux):"
        echo
        echo '```diff'
        diff -u --label before --label after "$work/scan-before.txt" "$work/scan-after.txt" | head -c 60000 \
            || true
        echo '```'
        echo
        echo "Review the snapshot diff: a shrinking advisory count means something went wrong."
    } > "$work/body.md"

    case "$(ci_platform)" in
        github)
            # GitHub: no branch, no commit, no pull request. A commit to dev or main
            # must be signed by a key in deploy/trust/commit_signers, which the
            # workflow token is not, and the repository does not let Actions open
            # pull requests. So the refreshed snapshots leave as a run artefact, and
            # an issue asks a maintainer to commit them, signed.
            advisory_refresh_github "$work" "$date"
            return
            ;;
        gitlab)
            # CI_JOB_TOKEN can neither push nor open a merge request: a project access
            # token with api scope, given only to the scheduled pipeline, does both.
            : "${MIDGARD_MR_TOKEN:?advisory-refresh: MIDGARD_MR_TOKEN is not set (docs/dev/CI.md)}"
            : "${CI_SERVER_URL:?}" "${CI_PROJECT_PATH:?}" "${CI_API_V4_URL:?}" "${CI_PROJECT_ID:?}"
            remote="$CI_SERVER_URL/$CI_PROJECT_PATH.git"
            base="${CI_COMMIT_BRANCH:?}"
            user=oauth2 token=MIDGARD_MR_TOKEN
            ;;
        *)
            ci_error "advisory-refresh: the snapshots changed; commit vendor/advisory-db, vendor/advisory-db-npm and vendor/advisory-db-host (the scan diff is in $work/body.md)"
            exit 1
            ;;
    esac

    git checkout -q -B "$branch"
    git add -A -- vendor/advisory-db vendor/advisory-db-npm vendor/advisory-db-host
    git -c user.name="${MIDGARD_BOT_NAME:-midgard-advisory-refresh}" \
        -c user.email="${MIDGARD_BOT_EMAIL:-advisory-refresh@users.noreply.invalid}" \
        commit -q -m "chore(advisories): refresh snapshots $date"
    git -c credential.helper= -c credential.helper="$(token_helper "$user" "$token")" \
        push -q --force "$remote" "HEAD:refs/heads/$branch"

    local header="$work/mr-token.header"
    (umask 077 && printf 'PRIVATE-TOKEN: %s\n' "$MIDGARD_MR_TOKEN" > "$header")
    curl --fail --silent --show-error -H @"$header" \
        --data-urlencode "source_branch=$branch" \
        --data-urlencode "target_branch=$base" \
        --data-urlencode "title=chore(advisories): refresh snapshots $date" \
        --data-urlencode "description@$work/body.md" \
        --data-urlencode "labels=dependencies" \
        --data-urlencode "remove_source_branch=true" \
        "$CI_API_V4_URL/projects/$CI_PROJECT_ID/merge_requests" >/dev/null
    rm -f "$header"
    echo "advisory-refresh: merge request opened from $branch into $base"
}

# The issue the GitHub refresh opens, or the open one it adds to: a fixed title, so a
# week the snapshots move again while nobody has committed the last ones adds a comment
# rather than a second issue.
ADVISORY_ISSUE_TITLE="Advisory snapshots refreshed: commit them, signed"

# advisory_refresh_github WORK DATE: pack the refreshed snapshots as the run artefact
# (the workflow uploads WORK/out as `advisory-refresh`) and open or update the issue
# that says how to commit them. The token is GH_TOKEN, read by gh from the environment.
advisory_refresh_github() {
    local work="$1" date="$2" run_url issue
    : "${GH_TOKEN:?advisory-refresh: GH_TOKEN is not set}" "${GITHUB_REPOSITORY:?}"
    run_url="${GITHUB_SERVER_URL:-https://github.com}/$GITHUB_REPOSITORY/actions/runs/${GITHUB_RUN_ID:-}"
    mkdir -p "$work/out"
    tar -cf "$work/out/advisory-snapshots.tar" vendor/advisory-db vendor/advisory-db-npm vendor/advisory-db-host
    cp "$work/body.md" "$work/out/body.md"
    {
        echo "The weekly refresh on $date moved the vendored advisory snapshots. They are the"
        echo "artefact \`advisory-refresh\` of $run_url. Commit them with a signed commit (a"
        echo "key in \`deploy/trust/commit_signers\`) and propose that to \`dev\`, from the"
        echo "repository root:"
        echo
        echo '```bash'
        echo "gh run download ${GITHUB_RUN_ID:-<run>} --repo $GITHUB_REPOSITORY -n advisory-refresh -D target/advisory-refresh"
        echo "rm -rf vendor/advisory-db vendor/advisory-db-npm vendor/advisory-db-host"
        echo "tar -xf target/advisory-refresh/advisory-snapshots.tar"
        echo "git add -A vendor/advisory-db vendor/advisory-db-npm vendor/advisory-db-host"
        echo "git commit -m \"chore(advisories): refresh snapshots $date\""
        echo '```'
        echo
        echo "The archive keeps the bytes as the refresh wrote them (vendor/ is \`-text\`). Close"
        echo "this issue once the commit is on \`dev\`; while it is open, each later refresh adds"
        echo "a comment here with its own run, and the newest one is the one to commit."
        echo
        cat "$work/body.md"
    } > "$work/issue.md"
    issue="$(gh issue list --repo "$GITHUB_REPOSITORY" --state open --search "\"$ADVISORY_ISSUE_TITLE\" in:title" \
        --json number,title --jq ".[] | select(.title == \"$ADVISORY_ISSUE_TITLE\") | .number" | head -1)"
    if [ -n "$issue" ]; then
        gh issue comment "$issue" --repo "$GITHUB_REPOSITORY" --body-file "$work/issue.md"
        echo "advisory-refresh: the snapshots moved; added this run to issue #$issue"
    else
        gh issue create --repo "$GITHUB_REPOSITORY" --title "$ADVISORY_ISSUE_TITLE" --body-file "$work/issue.md"
        echo "advisory-refresh: the snapshots moved; opened an issue to commit them"
    fi
}

# --- the Windows client [RF-CL-5] ----------------------------------------------------
# clients/shells/desktop-tauri is its own Cargo workspace, built only on Windows, pinned by
# its Cargo.lock and run through its cargo.sh (docs/plans/2026-12-09-windows-client-design.md,
# section 5). Neither job touches the main workspace's /vendor or the toolchain image.
DESKTOP=clients/shells/desktop-tauri

# The app's own pinned toolchain ($DESKTOP/rust-toolchain.toml, newer than the server's),
# with both Windows targets for the Store's packages, installed if the runner lacks it:
# cargo.sh names it explicitly.
desktop_toolchain() {
    local pinned
    pinned="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$DESKTOP/rust-toolchain.toml" | tr -d '\r')"
    need rustup "windows-client: rustup is needed"
    rustup toolchain list | grep -q "^$pinned" ||
        rustup toolchain install "$pinned" --profile minimal --component rustfmt,clippy
    rustup target add --toolchain "$pinned" x86_64-pc-windows-msvc aarch64-pc-windows-msvc
}

job_windows_client() {
    case "$(uname -s)" in
        MINGW* | MSYS* | CYGWIN*) ;;
        *) ci_error "windows-client: the Windows client builds on Windows only"; exit 1 ;;
    esac
    desktop_toolchain
    # The app's UI (its page and the six consoles built for it) is embedded at compile
    # time, so it is built first, from the pinned lockfile. --ignore-scripts as in
    # js-build: no dependency's lifecycle script runs.
    ci_group "the app's UI"
    need node "windows-client: node is not on PATH"
    if ! command -v pnpm >/dev/null 2>&1; then
        need corepack "windows-client: neither pnpm nor corepack is on PATH"
        corepack enable pnpm
    fi
    pnpm install --frozen-lockfile --prefer-offline --ignore-scripts
    bash "$DESKTOP/build-ui.sh"
    ci_endgroup
    ci_group "format and lint"
    bash "$DESKTOP/cargo.sh" fmt --all -- --check
    bash "$DESKTOP/cargo.sh" clippy --locked --all-targets -- -D warnings
    ci_endgroup
    ci_group "build"
    bash "$DESKTOP/cargo.sh" build --locked
    ci_endgroup
    ci_group "test"
    bash "$DESKTOP/cargo.sh" test --locked
    ci_endgroup
    # The start check (main.rs): the window opens, a persona signs in, and each of the six
    # consoles opens and reads through the core. A debug build, with no Windows Hello
    # prompt: runners have none (presence.rs).
    ci_group "start once"
    MIDGARD_NO_PROMPT=1 "$DESKTOP/target/debug/midgard.exe" --smoke
    ci_endgroup
}

# The client's crates come from crates.io, not /vendor, so they are fetched into the
# client's own git-ignored vendor/ for the licences mg-sbom reads, by a Cargo new enough
# to parse every manifest in the lock (some crates for other platforms use edition 2024).
# mg-sbom and mg-scan are the main workspace's, built from /vendor as usual; the main
# workspace's own crates, which the client reaches by path, take their licences from it.
job_windows_client_scan() {
    local out=target/ci
    need cargo "windows-client-scan: cargo is needed"
    mkdir -p "$out"
    cargo build -q --release --locked -p mg-sbom -p mg-scan
    rm -rf "$DESKTOP/vendor"
    MIDGARD_CARGO_TOOLCHAIN="${MIDGARD_VENDOR_TOOLCHAIN:-stable}" \
        bash "$DESKTOP/cargo.sh" vendor --locked --versioned-dirs "$PWD/$DESKTOP/vendor" > /dev/null
    (cd "$DESKTOP" && "$OLDPWD/target/release/mg-sbom" --member-workspace "$OLDPWD" \
        --out "$OLDPWD/$out/desktop-tauri.sbom.cdx.json" midgard-desktop)
    target/release/mg-scan "$out/desktop-tauri.sbom.cdx.json" --advisory-only
}

# The Microsoft Store packages (clients/shells/desktop-tauri/packaging/package.sh): the
# app's UI, then a release build for x64 and for ARM64, each packed as an MSIX with its
# tiles and third-party notices, and the .msixbundle of both. The Partner Center identity
# comes from MIDGARD_MSIX_* when set; without it the packages carry a test identity.
job_windows_client_package() {
    case "$(uname -s)" in
        MINGW* | MSYS* | CYGWIN*) ;;
        *) ci_error "windows-client-package: the Windows client is packaged on Windows only"; exit 1 ;;
    esac
    desktop_toolchain
    need node "windows-client-package: node is not on PATH"
    if ! command -v pnpm >/dev/null 2>&1; then
        need corepack "windows-client-package: neither pnpm nor corepack is on PATH"
        corepack enable pnpm
    fi
    pnpm install --frozen-lockfile --prefer-offline --ignore-scripts
    bash "$DESKTOP/packaging/package.sh" x64 arm64
}

job_acceptance() { bash tools/ci/gate-run.sh acceptance; }

# The JavaScript artefacts, built where node is — the Rust toolchain image has none —
# and left in target/js-out for the release to gate. `pnpm install` is the online step
# here, as building the toolchain image is for Rust; --frozen-lockfile makes it install
# exactly what pnpm-lock.yaml pins, by integrity hash, or fail. A runner with no route
# to the registry installs from a store filled in advance (`pnpm fetch`).
# --ignore-scripts: this runs on the signing runner, so no dependency's lifecycle script
# runs. None is needed: esbuild and rollup take their native binaries from the optional
# per-platform packages the lockfile pins (esbuild's postinstall only checks for one,
# and downloads one if it is missing), and the workspace's own packages have none.
# [VLD-ANB-MIDGARD-0058]
job_js_build() {
    need node "js-build: node is not on PATH"
    if ! command -v pnpm >/dev/null 2>&1; then
        need corepack "js-build: neither pnpm nor corepack is on PATH"
        corepack enable pnpm
    fi
    pnpm install --frozen-lockfile --prefer-offline --ignore-scripts
    # The selftest job has no installed workspace, so the mock-bundle test runs here:
    # an http build of the midgard console holds no mock fixture. [AC-25.2]
    bash tools/ci/tests/js-mock-bundle.test.sh
    # The client demo fixtures and read models come from the SDK's TypeScript through
    # node scripts; a selftest without node (GitLab's) skips their tests, so they also
    # run here.
    # [AC-C-13] [FR-C-1]
    bash tools/ci/tests/demo-fixtures.test.sh
    # The apps' sample data is extracted from the same mocks, with its drift check
    # against the signed tag; here a missing tag fails instead of warning. [AC-C-13]
    # [FR-C-5]
    MIDGARD_REQUIRE_TAG=1 bash tools/ci/tests/sample-data.test.sh
    bash tools/ci/tests/gen-read-models.test.sh
    # The Midgard console's unit tests: it shows no invented figure or fixed claim. [AC-M-4]
    pnpm --filter @midgard/console-midgard test
    # The Heimdall console's unit tests (the tile source setting, the allow-lists, the
    # loader's limits, the decode limits, the pause and the rest), and the bundle test:
    # a none build (the default, and the signed one) holds no tile host or tile code, a
    # mirror build only its mirror, a public build the three public hosts, and any other
    # VITE_HEIMDALL_TILE_SOURCE fails: the controls the residual-risk register's tile
    # entry rests on. [FR-H-1] [NFR-PRV-1]
    pnpm --filter @midgard/console-heimdall test
    pnpm --filter @midgard/console-heimdall test:bundle
    bash tools/ci/js-artefacts.sh build --all --out "${MIDGARD_JS_OUT:-target/js-out}"
}

# The packages of Midgard's own Linux, for the release to build it from offline: every file
# deploy/host-image/host-image.lock pins, fetched by its SHA-256. An online step on the
# runner, as js-build is. Files already there are checked, not fetched: a machine with no
# route out names a folder filled in advance in MIDGARD_HOST_PACKAGES (docs/ops/PKI.md).
job_host_packages() {
    need curl "host-packages: curl is needed"
    if [ -n "${MIDGARD_HOST_PACKAGES:-}" ]; then
        mkdir -p target/host-packages
        cp -R "$MIDGARD_HOST_PACKAGES/." target/host-packages/
    fi
    bash deploy/host-image/host-image.sh fetch target/host-packages
}

job_release_dry_run() { in_toolchain bash tools/ci/release.sh --dry-run "$@"; }

job_release_preflight() { bash tools/ci/release-preflight.sh; }

# A release is built from a signed tag, verified here before anything is built or signed.
job_release_tag() { bash tools/ci/verify-tag.sh "$@"; }

# The tag a release run here is for: the one named, or the release tag on the commit
# checked out. Empty when there is none.
release_tag_here() {
    local tag="${1:-${MIDGARD_RELEASE_TAG:-$(ci_tag)}}"
    [ -n "$tag" ] || tag="$(git tag --points-at HEAD --list 'v*' | head -n 1)"
    echo "$tag"
}

job_release() {
    local mounts tag
    # In a pipeline the preflight job has verified the tag, from a checkout of main. With
    # no forge nothing has, so the signed tag is verified here, on the host, before
    # anything is signed: a release is never made from an unverified commit.
    # [VLD-ANB-MIDGARD-0035]
    if [ "$(ci_platform)" = local ]; then
        tag="$(release_tag_here "${1:-}")"
        [ -n "$tag" ] || {
            ci_error "release: no release tag on this commit; make one with tools/ci/tag-release.sh"
            exit 1
        }
        bash tools/ci/verify-tag.sh "$tag" || exit 1
    fi
    signing_mounts mounts
    in_toolchain "${mounts[@]}" -- bash tools/ci/release.sh
}

# The images are built on the host (the toolchain container has no docker), from the
# gated binaries; the lock file naming them is then signed like any other artefact.
# The chart is rendered from the lock's digests, also on the host (helm), and the
# values file and the rendering are signed beside it, so a release deploys each
# service's signed image by digest and never by a tag. [VLD-ANB-MIDGARD-0012]
# Each image holds both architectures, and a release starts every binary on both:
# the runner emulates the one that is not its own (QEMU through binfmt_misc; docs/ops/
# PKI.md, "Signing runner"), and an image that cannot be started there fails the job.
job_release_images() {
    local version out=target/release-out mounts
    version="$(release_name)"
    [ -s "$out/release-manifest.txt" ] || {
        ci_error "release-images: $out holds no completed release; run the release job first"
        exit 1
    }
    need "${HELM:-helm}" "release-images: helm is not on PATH; it renders the release chart"
    # The trust bundle the release published, carried in every image. [AC-RF-SC-8b]
    local bundle=""
    [ -f "$out/release-trust.bundle" ] && bundle="$out/release-trust.bundle"
    MIDGARD_TRUST_BUNDLE="$bundle" MIDGARD_IMAGES_START_ALL="${MIDGARD_IMAGES_START_ALL:-1}" \
        bash deploy/images/build.sh --version "$version" --verified "$out" \
        --trust "${MIDGARD_TRUST_ANCHORS:-deploy/trust/release-trust.pub}" --out "$out/images"
    bash deploy/helm/set-digests.sh "$out/images/images.lock" deploy/helm/midgard/values.yaml \
        --out "$out/chart/values.yaml"
    # The release values keep the kubernetes secrets provider, which the chart refuses to
    # render without secrets.acknowledgeEtcdEncryption; the reference rendering sets it,
    # as deploy/k8s/render.sh does, and an operator on another provider renders the
    # signed values.yaml with their own. [VLD-ANB-MIDGARD-0018]
    "${HELM:-helm}" template midgard deploy/helm/midgard -f "$out/chart/values.yaml" \
        --namespace default --set secrets.acknowledgeEtcdEncryption=true \
        | tr -d '\r' > "$out/chart/enclosure.yaml"
    signing_mounts mounts
    in_toolchain "${mounts[@]}" \
        --env "MIDGARD_TRUST_ANCHORS=${MIDGARD_TRUST_ANCHORS:-deploy/trust/release-trust.pub}" \
        --env "MIDGARD_TRUST_BUNDLE=${bundle:-deploy/trust/release-trust.bundle}" -- \
        bash -c "just sbom $out/images/images.lock && just scan $out/images/images.lock \
                 && just sign $out/images/images.lock && just verify $out/images/images.lock \
                 && for f in $out/chart/values.yaml $out/chart/enclosure.yaml; do \
                        just sbom \$f && just sign \$f && just verify \$f || exit 1; done"
}

# Everything an install from the bundle alone needs, packed and signed for import on
# the far side of an air gap (deploy/air-gap-bundle/README.md): every gated binary with
# its signature and provenance; the service images release-images built, with the
# signed images.lock; the signed chart values and rendering; the chart itself, packaged
# by helm; the deploy kit (install.sh and what it runs); and every image in
# deploy/images/externals.lock, as an OCI archive that keeps its pinned digest, from the
# directory `deploy/images/externals.sh fetch` filled while the release machine was
# connected (MIDGARD_EXTERNAL_IMAGES, outside the checkout). Nothing is fetched here. It
# refuses, packing nothing, when any part is missing or an external archive is not as
# pinned. MIDGARD_RELEASE_OUT names the release directory, as for release-publish, and
# EXTERNALS_LOCK another lock (its tests use both); the kit carries the lock packed.
# [FR-B-5] [VLD-ANB-MIDGARD-0035]
job_release_bundle() {
    local version out="${MIDGARD_RELEASE_OUT:-target/release-out}" mounts specs=() component
    local externals="${MIDGARD_EXTERNAL_IMAGES:-}" missing=() id file f part ref digest name member use
    version="$(release_name)"
    [ -s "$out/release-manifest.txt" ] || {
        ci_error "release-bundle: $out holds no completed release; run the release job first"
        exit 1
    }
    [ -n "$externals" ] || {
        ci_error "release-bundle: MIDGARD_EXTERNAL_IMAGES is not set; it names the directory deploy/images/externals.sh fetch filled (docs/ops/PKI.md, \"Releasing without a forge\")"
        exit 1
    }
    bash deploy/images/externals.sh check "$externals" || {
        ci_error "release-bundle: the external images in $externals are not all there as pinned"
        exit 1
    }
    for f in images/images.lock chart/values.yaml chart/enclosure.yaml; do
        for part in "$f" "$f.sig" "$f.att"; do
            [ -s "$out/$part" ] || missing+=("$out/$part")
        done
    done
    while read -r ref digest; do
        [ -n "$ref" ] || continue
        name="${ref##*/}"
        name="${name%:*}"
        [ -s "$out/images/$name.oci.tar" ] || missing+=("$out/images/$name.oci.tar")
    done < <(tr -d '\r' < "$out/images/images.lock" 2>/dev/null)
    [ "${#missing[@]}" -eq 0 ] || {
        ci_error "release-bundle: an install needs what is missing here; run release-images first: ${missing[*]}"
        exit 1
    }

    # The release's own chart, which install.sh deploys instead of a checkout's.
    need "${HELM:-helm}" "release-bundle: helm is not on PATH; it packages the release chart"
    mkdir -p "$out/bundle"
    rm -f "$out/bundle/"midgard-*.tgz
    "${HELM:-helm}" package deploy/helm/midgard --destination "$out/bundle" >/dev/null
    local chart
    chart="$(ls "$out/bundle/"midgard-*.tgz 2>/dev/null | head -1)"
    [ -n "$chart" ] && [ "$(tar -xzOf "$chart" midgard/Chart.yaml | tr -d '\r' \
        | sed -n 's/^appVersion: *"\{0,1\}\([^"]*\)"\{0,1\}$/\1/p')" = "$version" ] || {
        ci_error "release-bundle: the chart's appVersion is not $version"
        exit 1
    }
    bash deploy/air-gap-bundle/kit.sh "$out/bundle/deploy-kit.tar"

    # Inside the toolchain container the release directory is /release-out and the
    # external images /externals, read-only.
    local o=/release-out
    # id version component file — what the release gated, binaries and JS alike.
    while read -r id _ component file; do
        [ -n "$id" ] || continue
        # Midgard's own Linux is for a user's computer, not for a cluster behind the gap.
        [ "$component" != host-image ] || continue
        specs+=("$component=$id:$version:$o/$file"
                "attestation=$id.sig:$version:$o/$file.sig"
                "attestation=$id.att:$version:$o/$file.att")
    done < "$out/artefacts.txt"
    while read -r ref digest; do
        [ -n "$ref" ] || continue
        name="${ref##*/}"
        name="${name%:*}"
        specs+=("image=$name.oci.tar:$version:$o/images/$name.oci.tar")
    done < <(tr -d '\r' < "$out/images/images.lock")
    for f in images.lock:images/images.lock chart-values.yaml:chart/values.yaml \
        enclosure.yaml:chart/enclosure.yaml; do
        specs+=("deploy=${f%%:*}:$version:$o/${f#*:}"
                "attestation=${f%%:*}.sig:$version:$o/${f#*:}.sig"
                "attestation=${f%%:*}.att:$version:$o/${f#*:}.att")
    done
    specs+=("deploy=helm-chart.tgz:$version:$o/bundle/$(basename "$chart")"
            "deploy=deploy-kit.tar:$version:$o/bundle/deploy-kit.tar")
    while read -r ref digest member use; do
        specs+=("image=$member:$version:/externals/$member")
    done < <(tr -d '\r' < "${EXTERNALS_LOCK:-deploy/images/externals.lock}" | sed 's/#.*//' | awk 'NF')

    signing_mounts mounts
    mounts+=(--mount "$(cd "$out" && pwd):$o" --mount "$(cd "$externals" && pwd):/externals:ro")
    in_toolchain "${mounts[@]}" -- bash deploy/air-gap-bundle/produce.sh \
        "$o/midgard-$version.mgbundle" "midgard-$version" "v$version" \
        /keys/admission.keystore "${specs[@]}"
}

# The release a tag's own run made, fetched into OUT. Publishing never builds or signs
# again: a second release of the same version is refused by the Bifrost registry (each
# signature is fresh, so its .sig conflicts with the one already admitted), and what is
# published must be what was released. So the publish run is made on the tag, with the
# tag's own files, and takes the output of the tag's push run.
fetch_tag_release() {
    local tag="$1" out="$2" commit run
    [ "$(ci_tag)" = "$tag" ] || {
        case "$(ci_platform)" in
            github) ci_error "release-publish: run this on the tag itself, so its own files publish it: gh workflow run release.yml --ref $tag -f mode=release -f publish=$tag" ;;
            *) ci_error "release-publish: run this pipeline on the tag $tag itself, so its own files publish it" ;;
        esac
        exit 1
    }
    mkdir -p "$out"
    case "$(ci_platform)" in
        github)
            need gh "release-publish: the gh CLI is needed"
            : "${GITHUB_REPOSITORY:?}"
            # On the tag, the commit this run builds is the tag's.
            commit="$(ci_sha)"
            # The tag is checked above to be a plain release tag, so it is safe in the
            # filter. The latest successful push run of this workflow on the tag.
            run="$(gh run list --repo "$GITHUB_REPOSITORY" --workflow release.yml --event push \
                --commit "$commit" --status success --limit 20 --json databaseId,headBranch \
                --jq "map(select(.headBranch == \"$tag\")) | .[0].databaseId // empty")"
            [ -n "$run" ] || {
                ci_error "release-publish: $tag has no successful release run to publish; its own run must pass first"
                exit 1
            }
            gh run download "$run" --repo "$GITHUB_REPOSITORY" --name release --dir "$out"
            echo "release-publish: the release $tag's run $run made"
            ;;
        gitlab)
            need curl "release-publish: curl is needed"
            need unzip "release-publish: unzip is needed"
            : "${CI_JOB_TOKEN:?}" "${CI_API_V4_URL:?}" "${CI_PROJECT_ID:?}"
            # The artefacts of the latest successful `release` job on the tag; they hold
            # target/release-out/, so they unpack into place from the checkout's root.
            curl --fail --silent --show-error --location --header "JOB-TOKEN: $CI_JOB_TOKEN" \
                --output "$out.zip" \
                "$CI_API_V4_URL/projects/$CI_PROJECT_ID/jobs/artifacts/$tag/download?job=release" || {
                ci_error "release-publish: $tag has no successful release job to publish; its own pipeline must pass first"
                exit 1
            }
            unzip -q -o "$out.zip" && rm -f "$out.zip"
            echo "release-publish: the release $tag's pipeline made"
            ;;
        *)
            ci_error "release-publish: $out holds no completed release, and only a pipeline can fetch one"
            exit 1
            ;;
    esac
}

# What is published is what was released: every artefact the manifest names is there,
# with its signature and provenance, and hashes to the digest the release recorded.
check_release() {
    local out="$1" tag="$2" id version sha file got f n=0
    [ -s "$out/release-manifest.txt" ] && [ -s "$out/artefacts.txt" ] || {
        ci_error "release-publish: $out holds no completed release"
        exit 1
    }
    while read -r id version _ sha; do
        case "$id" in \#* | "") continue ;; esac
        [ "v$version" = "$tag" ] || {
            ci_error "release-publish: the release holds $id $version, not $tag"
            exit 1
        }
        file="$(tr -d '\r' < "$out/artefacts.txt" | awk -v id="$id" '$1 == id { print $4 }')"
        for f in "$file" "$file.sig" "$file.att"; do
            [ -n "$file" ] && [ -f "$out/$f" ] || {
                ci_error "release-publish: $id is in the manifest but $out/${f:-its file} is missing"
                exit 1
            }
        done
        got="$( (sha256sum "$out/$file" 2>/dev/null || shasum -a 256 "$out/$file") | awk '{print $1}')"
        [ "$got" = "$sha" ] || {
            ci_error "release-publish: $out/$file does not hash to the digest the release recorded"
            exit 1
        }
        n=$((n + 1))
    done < <(tr -d '\r' < "$out/release-manifest.txt")
    [ "$n" -gt 0 ] || {
        ci_error "release-publish: the release manifest names no artefact"
        exit 1
    }
    echo "release-publish: $n artefacts, each as the release recorded it"
}

# A DRAFT pre-release at most: nothing here makes a release public. On GitHub that is
# a draft release. GitLab has no draft state, so the files go to the project's package
# registry and the release entry is left for a person to create. It publishes the
# release the tag's own run made (fetch_tag_release), never a new one.
job_release_publish() {
    local tag out="${MIDGARD_RELEASE_OUT:-target/release-out}" files=() f
    tag="${1:-${MIDGARD_PUBLISH_TAG:-$(ci_tag)}}"
    [[ "$tag" =~ ^v[0-9A-Za-z.+-]+$ ]] || [ -z "$tag" ] || {
        ci_error "release-publish: $tag is not a release tag"
        exit 1
    }
    [ -n "$tag" ] || {
        ci_error "release-publish: no tag to publish as"
        exit 1
    }
    [ -s "$out/release-manifest.txt" ] || fetch_tag_release "$tag" "$out"
    check_release "$out" "$tag"
    while IFS= read -r f; do files+=("$f"); done < <(
        find "$out" -maxdepth 2 -type f \
            \( -name '*.sig' -o -name '*.att' -o -name '*.sbom.cdx.json' -o -name '*.repro.json' \
               -o -name '*.mgbundle' -o -name 'images.lock' -o -name 'release-manifest.txt' \
               -o -name 'get.sh' -o -name 'release-trust.bundle' \
               -o -path "$out/chart/*.yaml" \) | sort
        awk 'NF { print $4 }' "$out/artefacts.txt" | while read -r file; do echo "$out/$file"; done
    )
    # The gate run the release rests on, with its raw logs, and the numbers sheet: what a
    # reader needs to check every figure the release states. The preflight has already
    # required that the record covers this commit.
    local gate
    gate="$(tr -d ' \r\n' < docs/compliance/gate-runs/CURRENT 2>/dev/null || true)"
    [ -n "$gate" ] && [ -d "docs/compliance/gate-runs/$gate" ] || {
        ci_error "release-publish: no gate run is recorded (docs/compliance/gate-runs/CURRENT)"
        exit 1
    }
    files+=("docs/compliance/NUMBERS.md" "docs/compliance/gate-runs/$gate.md" "docs/compliance/gate-runs/$gate"/*)
    case "$(ci_platform)" in
        github)
            need gh "release-publish: the gh CLI is needed"
            gh release create "$tag" --draft --prerelease --verify-tag \
                --title "Midgard $tag" --notes "Draft pre-release assembled by the release pipeline. Verify any binary with mg-verify against deploy/trust/release-trust.pub." \
                "${files[@]}"
            ;;
        gitlab)
            need curl "release-publish: curl is needed"
            : "${CI_JOB_TOKEN:?}" "${CI_API_V4_URL:?}" "${CI_PROJECT_ID:?}"
            for f in "${files[@]}"; do
                curl --fail --silent --show-error --header "JOB-TOKEN: $CI_JOB_TOKEN" --upload-file "$f" \
                    "$CI_API_V4_URL/projects/$CI_PROJECT_ID/packages/generic/midgard/${tag#v}/$(basename "$f")" >/dev/null
                echo "uploaded $(basename "$f")"
            done
            echo "release-publish: ${#files[@]} file(s) are in the package registry as midgard/${tag#v}; no release entry was created"
            ;;
        *)
            # No forge: the same files, in a directory of their own with a checksum list,
            # ready to carry to the enclosure or to put wherever releases are kept. Nothing
            # here needs a forge, and an existing release is never written over.
            # [VLD-ANB-MIDGARD-0035]
            local dest="${MIDGARD_RELEASE_DIR:-target/release-publish}/$tag"
            [ ! -e "$dest" ] || {
                ci_error "release-publish: $dest already exists; a published release is never replaced"
                exit 1
            }
            local staging="$dest.partial"
            rm -rf "$staging"
            mkdir -p "$staging"
            for f in "${files[@]}"; do
                [ ! -e "$staging/$(basename "$f")" ] || {
                    ci_error "release-publish: two files are named $(basename "$f")"
                    rm -rf "$staging"
                    exit 1
                }
                cp -p "$f" "$staging/"
            done
            (cd "$staging" && find . -maxdepth 1 -type f ! -name SHA256SUMS -printf '%f\n' | LC_ALL=C sort |
                xargs sha256sum > SHA256SUMS)
            mv "$staging" "$dest"
            echo "release-publish: ${#files[@]} file(s) and SHA256SUMS are in $dest"
            ;;
    esac
}

# The whole release, in the order a forge's release pipeline runs it, on this machine
# and with no forge: the signed tag, the preflight, the gate record, the numbers, the
# JavaScript build, the gate and admission, the images, the air-gap bundle, and a local
# publish. Each step stops the rest when it fails. The signing runner's settings are
# the same as a pipeline's (docs/ops/PKI.md, "Releasing without a forge").
# [VLD-ANB-MIDGARD-0035]
job_release_offline() {
    local tag
    tag="$(release_tag_here "${1:-}")"
    [ -n "$tag" ] || {
        ci_error "release-offline: name the tag, or check out the commit it is on (make it with tools/ci/tag-release.sh)"
        exit 1
    }
    [ "$(git rev-parse --verify --quiet "refs/tags/$tag^{commit}" || true)" = "$(git rev-parse HEAD)" ] || {
        ci_error "release-offline: check out $tag first; a release is built from exactly the commit its tag names"
        exit 1
    }
    local step
    for step in "release-tag $tag" release-preflight "gate-record --release" numbers js-build host-packages \
        "release $tag" release-images release-bundle "release-publish $tag"; do
        ci_group "release-offline: $step"
        # shellcheck disable=SC2086 # a step and its arguments, split on purpose
        bash tools/ci/run.sh $step || {
            ci_error "release-offline: $step failed; the release stops here"
            exit 1
        }
        ci_endgroup
    done
    echo "release-offline: $tag is released, with no forge involved"
}

# Build one shell and audit it on this runner, writing the record the release gate
# reads. Fails closed when the shell has no buildable project: an audit is never
# recorded for a UI that did not run. [RC-49]
job_shell_audit() {
    local shell="${1:?usage: shell-audit <shell> <release>}" release="${2:-$(release_name)}"
    local root="clients/shells/$shell" report="shell-audit/$shell-$release.json" failed
    [ -f "$root/accessibility.toml" ] || {
        ci_error "shell-audit: there is no shell called $shell"
        exit 2
    }
    export MIDGARD_CI_COMMIT="$(ci_sha)" MIDGARD_CI_RUNNER="$(ci_runner)"
    mkdir -p shell-audit
    no_project() {
        ci_error "shell-audit: the $shell shell has no buildable project yet ($1 is missing) — nothing ran, so nothing is recorded (RC-49)"
        exit 1
    }
    case "$shell" in
        web|extension)
            [ -f "$root/package.json" ] || no_project "$root/package.json"
            need node "shell-audit: node is needed for the $shell audit"
            (cd "$root" && npm ci && npm run build)
            # The server and the wait come from the CI-owned lockfile, never fetched by
            # name at run time: the record they help write gates the release. [VLD-ANB-MIDGARD-0058]
            (cd tools/ci/shell-audit && npm ci --ignore-scripts --no-audit --no-fund)
            local bin="$PWD/tools/ci/shell-audit/node_modules/.bin"
            "$bin/http-server" "$root/dist" -p 4173 -s >/dev/null 2>&1 &
            local server=$!
            trap "kill $server 2>/dev/null || true" EXIT
            "$bin/wait-on" http://127.0.0.1:4173
            node clients/shells/web/a11y/axe-audit.mjs --url http://127.0.0.1:4173 --shell "$shell" \
                --release "$release" --out "$root/audits/$release.toml" --report "$report"
            ;;
        desktop-tauri)
            # On Windows: the app in its own WebView2, axe-core over its DevTools port,
            # every page a user reaches (clients/shells/tools/tauri-webview-axe.sh). The
            # app's toolchain and the consoles' packages first, as windows-client has.
            desktop_toolchain
            need node "shell-audit: node is needed for the desktop-tauri audit"
            if ! command -v pnpm >/dev/null 2>&1; then
                need corepack "shell-audit: neither pnpm nor corepack is on PATH"
                corepack enable pnpm
            fi
            pnpm install --frozen-lockfile --prefer-offline --ignore-scripts
            failed="$(bash clients/shells/tools/tauri-webview-axe.sh "$release")" || {
                ci_error "shell-audit: the Windows client could not be audited — nothing is recorded (RC-49)"
                exit 1
            }
            bash clients/shells/tools/record-audit.sh "$shell" "$release" "$(ci_runner)" \
                "$(cat "${report%.json}.device")" "WebView2 DevTools + axe-core (WCAG 2.1 AA)" \
                "axe-core $(node -p "require('./tools/ci/shell-audit/node_modules/axe-core/package.json').version")" \
                "$report" $failed
            ;;
        linux-gtk)
            failed="$(bash clients/shells/tools/atspi-walk.sh "$release")"
            bash clients/shells/tools/record-audit.sh "$shell" "$release" "$(ci_runner)" \
                "GTK4 under Xvfb" "AT-SPI2 tree walk" "$(pkg-config --modversion atspi-2 2>/dev/null || echo unknown)" \
                "$report" $failed
            ;;
        apple)
            [ -e "$root/Package.swift" ] || compgen -G "$root/*.xcodeproj" >/dev/null || no_project "an Xcode project in $root"
            need xcodebuild "shell-audit: the apple audit needs a macOS runner with Xcode"
            failed="$(bash "$root/audit.sh" "$release" "$report")"
            # audit.sh names the devices it audited (simulator and runtime, and the Mac).
            bash clients/shells/tools/record-audit.sh "$shell" "$release" "$(ci_runner)" \
                "${MIDGARD_AUDIT_DEVICE:-$(cat "${report%.json}.device")}" "XCUITest + XCUIAccessibilityAudit" \
                "$(xcodebuild -version | head -1)" "$report" $failed
            ;;
        android)
            [ -x "$root/gradlew" ] || no_project "$root/gradlew"
            failed="$(bash "$root/audit.sh" "$release" "$report")"
            bash clients/shells/tools/record-audit.sh "$shell" "$release" "$(ci_runner)" \
                "${MIDGARD_AUDIT_DEVICE:-Android emulator}" "Espresso + Accessibility Test Framework" \
                "$("$root/gradlew" --version 2>/dev/null | sed -n 's/^Gradle //p' | head -1)" "$report" $failed
            ;;
        *)
            ci_error "shell-audit: no audit is defined for $shell"
            exit 2
            ;;
    esac
}

job_shell_audit_gate() {
    bash deploy/acceptance/verify-shell-audits.sh "${1:-$(release_name)}"
}

case "${1:-}" in
    list)
        awk -F'|' 'NF == 3 { printf "%-18s %-10s %s\n", $1, "[" $2 "]", $3 }' <<<"$JOBS"
        ;;
    names)
        awk -F'|' 'NF == 3 { print $1 }' <<<"$JOBS"
        ;;
    platform)
        echo "ci system: $(ci_platform)"
        echo "forge:     $(ci_forge)"
        echo "commit:    $(ci_sha)"
        echo "tag:       $(ci_tag)"
        echo "runner:    $(ci_runner)"
        ;;
    '')
        echo "usage: $0 list | platform | <job> [ARG...]" >&2
        exit 2
        ;;
    *)
        job="$1"
        shift
        if ! awk -F'|' -v j="$job" '$1 == j { found = 1 } END { exit !found }' <<<"$JOBS"; then
            echo "run: there is no job called $job (see: $0 list)" >&2
            exit 2
        fi
        "job_${job//-/_}" "$@"
        ;;
esac
