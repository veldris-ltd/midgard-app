# Build environment

Midgard builds **offline and reproducibly** from a pinned toolchain. There are
two supported ways to get that toolchain; both build the *same* vendored sources.

## Toolchain

- **Rust `1.82.0`** — pinned in [`rust-toolchain.toml`](../../rust-toolchain.toml).
- No C toolchain, CMake, or system libraries are required: the post-quantum
  backend is **pure-Rust** (FIPS 203/204/205 + X25519). This is why liboqs was
  dropped in Phase 1.
- **Node `22.12` or later** and **pnpm `9.12.0`**, for the consoles and the TypeScript
  SDK only — pinned in the root [`package.json`](../../package.json) (`engines`,
  `packageManager`); Vite 7 needs that Node or later.

## Offline / vendored dependencies (sovereign posture) [NFR-PRV-1] [NFR-OSS-1]

Every external crate is committed under [`/vendor`](../../vendor) and wired via
[`.cargo/config.toml`](../../.cargo/config.toml) source-replacement, so the
workspace builds with **no network access**. With no crypto feature enabled the
workspace is std-only and the replacement is inert; under `backend-fips` the
whole FIPS + X25519 graph resolves from `/vendor`.

To add or update a dependency (the only step that touches the network):

```bash
# 1. comment out the [source] block in .cargo/config.toml
cargo update -p <crate> --precise <version>
cargo vendor --versioned-dirs vendor > /tmp/vendor-stanza.toml   # refreshes /vendor
# 2. restore the [source] block; commit /vendor + Cargo.lock
```

Dependencies are pinned to Rust 1.82-compatible versions. Notably `zeroize` is
held at `1.8.1` (1.9's `zeroize_derive` requires edition 2024 / Cargo ≥ 1.85), and
`base64ct` (pulled in by `argon2` / `password-hash`) at `1.6.0`, because later
releases need edition 2024 (`cargo update -p base64ct --precise 1.6.0`).

### The weekly advisory refresh [AC-25.6] [AC-P4.5]

The advisory data the scan judges dependencies against is vendored too:
`vendor/advisory-db` (RustSec), `vendor/advisory-db-npm` (OSV, filtered to what
`pnpm-lock.yaml` pins) and `vendor/advisory-db-host` (Ubuntu's and Go's, filtered to what
`deploy/host-image/host-image.lock` pins). The snapshots are refreshed on a schedule, and dependencies
by Renovate, both as pull or merge requests a person reviews
([CI.md](CI.md), "Dependency updates"):

- **Weekly**, Mondays at 03:17 UTC, `.github/workflows/advisory-refresh.yml` (and a
  GitLab pipeline schedule calling the `advisory-refresh` job) runs
  `bash tools/ci/run.sh advisory-refresh`. It downloads the sources on the runner,
  rewrites the snapshots offline in the toolchain with `just advisory-db-refresh`,
  `just advisory-db-npm-refresh` and `just advisory-db-host-refresh`, re-scans, and, when
  a snapshot moved,
  opens a pull or merge request whose body is the scan diff.
- **The review is a person's.** A maintainer reviews that request within the week:
  the snapshot diff (a shrinking advisory count means something went wrong), any new
  advisory the scan reports against a pinned crate or package, and what to update,
  vendor or waive. A pull request opened with the workflow token does not start the CI
  workflows on GitHub; close and reopen it, or push to it, so the gates run before
  merge.
- On GitLab the job needs `MIDGARD_MR_TOKEN`, a project access token with api scope,
  as a protected, masked CI/CD variable scoped to the `advisory-refresh` environment,
  which only that job enters; `CI_JOB_TOKEN` can neither push nor open a
  merge request. Create the schedule on the default branch.
  (VLD-ANB-MIDGARD-0090) (VLD-ANB-MIDGARD-0076)

## Option A — Docker (canonical; used by CI) [AC-M-5] [AC-M-6]

The authoritative offline, reproducible build path. The toolchain lives in a
**digest-pinned** image ([`deploy/acceptance/Dockerfile`](../../deploy/acceptance/Dockerfile))
that bakes rustc 1.82.0 + rustfmt/clippy + `just`; baking is the only step that
touches the network. Everything after runs from committed `/vendor` with no
outbound connectivity — `--network none` proves it.

```bash
# Bake the pinned image once (online), then build and test fully offline:
docker build -t midgard-acceptance:1.82.0 deploy/acceptance
bash tools/ci/in-toolchain.sh just build-rust
bash tools/ci/in-toolchain.sh just test
```

[`tools/ci/in-toolchain.sh`](../../tools/ci/in-toolchain.sh) runs its arguments in
that image with `--network none` and the checkout mounted at `/work`. CI
(`.github/workflows/ci.yml`) runs every Rust step this way: formatting, lints, the
build, the tests, `just repro "" 4` to assert a byte-for-byte identical rebuild, and
the advisory scan. The full acceptance suite runs in the same image via
[`deploy/acceptance/run-airgapped.sh`](../../deploy/acceptance/run-airgapped.sh).
For day-to-day iteration, keep the build output and the cargo registry in named
volumes (Docker creates them on first use) and drop `--network none`:

```bash
docker run --rm \
  -v "$PWD:/work" -v midgard-target:/target -v midgard-cargo:/usr/local/cargo/registry \
  -w /work -e CARGO_TARGET_DIR=/target \
  midgard-acceptance:1.82.0 cargo test --offline -p pqc-agility --features test-backend
```

The `midgard-target` volume grows to tens of gigabytes. `docker volume rm
midgard-target` reclaims the space, and the next build starts from scratch.

> On Windows Git Bash, prefix `docker` with `MSYS_NO_PATHCONV=1` so `/work` is not
> mangled into a host path.

## Option B — Nix (experimental; BLOCKED — do not treat as reproducible)

`flake.nix` is kept for contributors who prefer Nix, but it is **not** the
reproducibility anchor and does not yet build the workspace:

> ⚠ It has **no committed `flake.lock`** (inputs would resolve from the network,
> defeating the offline claim), and the flake tracks `nixpkgs 24.05`, whose `rustc`
> predates 1.82 and is *older* than the vendored crates' MSRV. To make Nix usable,
> pin Rust 1.82 via the `rust-overlay` and commit a `flake.lock`
> (`nix flake lock`). Until both land, use Option A. [RT-04]

**No automated path depends on Nix.** Both workflows build through Option A, the
digest-pinned toolchain image run with `--network none`:
- `ci.yml` builds the image on GitHub's shared runners, then runs formatting, lints,
  the build, the tests, the reproducibility check and the advisory scan in it, through
  `tools/ci/in-toolchain.sh`.
- `release.yml` runs the same image, provisioned in advance, on the self-hosted
  `[kms]` runners.

Docker is authoritative. `flake.nix` is a contributor convenience only, CI does not
exercise it, and a Nix-only result is unproven. [RT-47]

`tools/ci/in-toolchain.sh` also runs any command that way on a Linux machine, for
example `bash tools/ci/in-toolchain.sh just lint`.

## Test matrix

The crypto crates gate their backend tests behind mutually-exclusive features, so
`cargo test --workspace` with no features compiles them out. Run both backends
(see `just test`):

| Command | Exercises |
|---|---|
| `cargo test -p pqc-agility -p pq-mtls -p audit-writer --features test-backend` | agility shim, handshake, audit chain (deterministic INSECURE backend) |
| `cargo test -p pqc-agility --features backend-fips --test fips_backend` | production FIPS 203/204/205 + X25519 backend |
| `cargo test -p policy` | policy decision point |

## Fuzzing the handshake decoder [NFR-SEC-1]

`crypto/pq-mtls/fuzz` holds a libFuzzer target for `pq_mtls::decode_message`, the
decoder every mesh listener runs on a peer's frames before any certificate is checked.
It is a developer job, and a release-runner job before each release, not part of CI:
cargo-fuzz needs a nightly toolchain and fetches `libfuzzer-sys` from the network, so
the workspace excludes the directory and the offline build never sees it.

```sh
cargo +nightly install cargo-fuzz
cd crypto/pq-mtls/fuzz
cargo +nightly fuzz run --fuzz-dir . decode_message -- -max_total_time=600
```

`crypto/pq-mtls/fuzz/README.md` says where the corpus and any crashing inputs land. A
crash is a security finding: report it as `SECURITY.md` describes.
