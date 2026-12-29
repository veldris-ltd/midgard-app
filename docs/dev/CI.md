# Continuous integration and release pipelines

`[NFR-OSS-1]` `[NFR-PRV-1]` `[RC-07]` `[AC-M-6]`

One pipeline, described twice: for GitHub Actions in
[`.github/workflows/`](../../.github/workflows) and for GitLab CI in
[`.gitlab-ci.yml`](../../.gitlab-ci.yml). Both are committed, and each forge reads only
its own, so the repository builds the same way on GitHub, on a GitLab mirror, and on a
fork on either, with nothing to remodel when it moves.

## How it is put together

Neither pipeline file contains build logic. Every step in both is one line:

```bash
bash tools/ci/run.sh <job>
```

What a job does is written once, in [`tools/ci/run.sh`](../../tools/ci/run.sh). The few
things CI systems genuinely do differently — how an error is annotated, how a log
section folds, where the commit, the tag and the merge base are recorded, how a value
reaches a later step — live in [`tools/ci/lib.sh`](../../tools/ci/lib.sh), which works
out which system it is running under from the variables that system always sets
(`GITHUB_ACTIONS`, `GITLAB_CI`), and falls back to a plain shell otherwise.

| File | What it is |
|---|---|
| `tools/ci/run.sh` | every job, by name |
| `tools/ci/lib.sh` | platform detection and the per-system helpers |
| `tools/ci/pipelines.sh` | checks the two pipeline files call the same jobs |
| `tools/ci/in-toolchain.sh` | runs a command in the pinned toolchain image, no network; in place when already inside it |
| `tools/ci/toolchain.digest` | the digest of the published toolchain image GitLab's merge-request jobs run in |
| `tools/ci/release.sh` | the release, end to end, with a dry-run mode |
| `tools/ci/release-artefacts.sh` | the release manifest's Rust binaries, derived from the workspace |
| `tools/ci/js-artefacts.sh` | its JavaScript artefacts, and their reproducible build |
| `tools/ci/release-preflight.sh` | asserts a signing runner is provisioned |
| `tools/ci/vendor-check.sh` | checks `/vendor` is exactly what `Cargo.lock` names, and that Cargo is pinned to it |
| `tools/ci/claims.sh` | renders the claims ledger and checks every row against the files, lines and tests it cites |
| `renovate.json` | the weekly dependency updates for both ecosystems (see [Dependency updates](#dependency-updates)) |
| `tools/ci/shell-audit/` | the exact versions, in a lockfile, of the tools the shell-audit job runs |
| `tools/ci/tests/*.test.sh` | tests for the scripts above |

### Keeping the two in step

`bash tools/ci/pipelines.sh --check` fails if:

- a job is called by one pipeline and not the other;
- either calls a job `run.sh` does not define, or `run.sh` defines one neither calls;
- either pipeline runs something that is not a job (build logic in the YAML);
- a GitLab `image:` or service is not pinned as `name:tag@sha256:<64 hex>` (after
  expanding `$CI_REGISTRY_IMAGE`), or a GitHub `uses:` is not pinned to a 40-hex commit.
  The one reference by variable allowed is the published toolchain image,
  `$CI_REGISTRY_IMAGE/toolchain@$MIDGARD_TOOLCHAIN_DIGEST`, whose jobs check the
  variable first. Each offending line is printed. `[VLD-ANB-MIDGARD-0022]`

It runs as part of the `selftest` job on both forges, so adding a job on one and
forgetting the other turns both red.

### Checkouts and the tools jobs fetch

Every `actions/checkout` step sets `persist-credentials: false`. No job pushes, and
`release-publish` passes its token to `gh` in the environment, so nothing needs the
job token in `.git/config`, where it would otherwise stay for the rest of the job: on
the self-hosted signing runner, beside the key material. The checkout fetches first,
so `fetch-depth: 0` and the history checks are unaffected. `tools/ci/tests/workflows.test.sh`
fails if a checkout step leaves the option out, and the signing runner's own cleanup
is item 5 of [docs/ops/PKI.md](../ops/PKI.md) "Signing runner", asserted by the release
preflight. (VLD-ANB-MIDGARD-0081)

A job never runs a package fetched by name. The shell-audit job's `http-server` and
`wait-on` are pinned to exact versions in `tools/ci/shell-audit/package-lock.json`,
installed with `npm ci --ignore-scripts` and run from its `node_modules/.bin`; see that
directory's README to bump them. `tools/ci/tests/npx-pin.test.sh` fails on `npx --yes`,
`npx -y`, or an `npx` of a package with no exact version, anywhere under `tools/`,
`.github/` or in `.gitlab-ci.yml`. (VLD-ANB-MIDGARD-0058)

## Running a job yourself

```bash
just ci list
```

```bash
just ci platform
```

```bash
just ci selftest
```

`platform` prints what the scripts detected: the CI system, the forge, the commit, the
tag and the runner. Outside CI the forge comes from the `origin` remote — `github.com`
is GitHub; `gitlab.com`, any host containing `gitlab`, and any host of the form
`git.<domain>` are taken to be GitLab. Set `MIDGARD_FORGE` to override the guess.

Jobs marked `[toolchain]` in `just ci list` run inside the digest-pinned image
(`midgard-acceptance:1.82.0`) with `--network none`, so they need Docker and a Linux
host; build the image first with `just ci toolchain`. See [BUILD_ENV.md](BUILD_ENV.md).

## The jobs

| Job | Runs | What it proves |
|---|---|---|
| `selftest` | host | the CI scripts' own tests pass and both pipelines call the same jobs |
| `provenance` | host | changed sources under governed trees cite a requirement |
| `commits` | host | every commit the change brings is signed by a key in `deploy/trust/commit_signers`, or is a two-parent forge merge that GitHub verifies or that adds nothing of its own |
| `vendor` | host | `/vendor` is exactly the crates `Cargo.lock` names, and Cargo is pinned to it |
| `claims` | host | every row of `docs/compliance/claims.toml` cites files, lines and tests that exist, and `CLAIMS.md` is what it renders. The changelog is cited by its text (`CHANGELOG.md::text`), never by line |
| `gate-record` | host | the committed gate record is what its logs give, and the README and GA_READINESS status tables are what it gives |
| `numbers` | host | [`docs/compliance/NUMBERS.md`](../compliance/NUMBERS.md) is what the tree gives, and no swept document quotes a crate, line, test or criteria count that differs from it |
| `secrets` | host | no credential is committed (gitleaks, pinned by version and checksum) |
| `k8s-render` | host | `deploy/k8s/enclosure.yaml` is what the Helm chart renders |
| `toolchain` | host | builds or restores the toolchain image — the only online step; inside the published image, checks it is the one `tools/ci/toolchain.digest` pins |
| `toolchain-publish` | host | GitLab only: pushes the toolchain image to the project registry; fails until its digest is committed. On GitHub, a no-op |
| `fmt`, `lint` | toolchain | formatting; clippy at deny-warnings |
| `build`, `test` | toolchain | the release build; the test suite on both crypto backends, its log kept in `target/gate` |
| `check-backends` | toolchain | `just check-backends`: neither the workspace build nor any package in the release matrix resolves the insecure `test-backend`, a release build with it fails on the compile guard, and the FIPS release build succeeds |
| `repro` | toolchain | two normalised builds of the workspace are bit-identical |
| `scan` | toolchain | advisory and licence scan of the dependency graph, PR mode |
| `advisory-refresh` | host | weekly: both advisory snapshots refreshed, every SBOM re-scanned, and a pull or merge request opened with the scan diff when a snapshot moved |
| `acceptance` | host | the full acceptance suite under a genuine air gap, its log kept in `target/gate` |
| `js-build` | host | every UI bundle and npm package built twice, bit-identical; the midgard console's mock-bundle test; the Heimdall console's unit tests (`pnpm --filter @midgard/console-heimdall test`) and its tile source bundle test (`test:bundle`: `none` holds no tile code, `mirror` only its mirror, `public` the three public hosts, each built twice bit-identical, and any other setting fails), which the residual-risk register's tile entry relies on; the signed bundles are built with `VITE_HEIMDALL_TILE_SOURCE=none` |
| `release-dry-run` | toolchain | the whole release gate, throwaway keys, nothing published |
| `release-preflight` | host | the signing runner is provisioned |
| `release` | toolchain | every artefact gated, admitted to Bifrost, and accounted for; each Rust binary once per Linux architecture (x86_64 and aarch64, cross-compiled where not the runner's), as `<bin>-linux-<arch>` |
| `release-images` | host | the verify-before-run images, each built twice to the same digest, for the runner's architecture from that architecture's binaries |
| `release-bundle` | toolchain | the signed air-gap bundle |
| `release-publish` | host | a draft pre-release (GitHub) or package-registry upload (GitLab) |
| `shell-audit` | host | one client shell built and audited on a real runner |
| `shell-audit-gate` | host | every shell has a fresh, passing audit record |
| `windows-client` | host (Windows) | the Windows client (`clients/shells/desktop-tauri`, its own Cargo workspace, run through its `cargo.sh`): its UI built (`build-ui.sh`: the app's page and the six consoles with `VITE_GATEWAY=core`), formatting and clippy clean, built with `--locked`, its tests pass, and `midgard --smoke` signs in and opens each of the six consoles, each reading through the core |
| `windows-client-scan` | host | advisory and licence scan of the Windows client's `Cargo.lock`, PR mode: its crates fetched into its git-ignored `vendor/`, then `mg-sbom` and `mg-scan` with the repository's policy and snapshots |
| `windows-client-package` | host | on Windows: the Microsoft Store packages (x64 and ARM64 MSIX and their `.msixbundle`) into `clients/shells/desktop-tauri/target/msix`, with the Partner Center identity from `MIDGARD_MSIX_*` when set |

### Changing the web SDK: what the Apple apps check

The iPhone, iPad and Mac apps read the consoles' data through Rust read models that
are generated from the web SDK's TypeScript types. Two checks tie them together, and
both run in `js-build` and `release-dry-run`:

- **The read models follow the SDK's types.** A change to a type in
  `sdk/ts/src/products/*.ts` (a field added, renamed or made optional, as Heimdall's
  tracks gained `lat` and `lon`) fails `gen-read-models.test.sh` until the generated
  Rust is regenerated and committed with the change:

  ```sh
  node clients/demo/tools/gen-read-models.mjs --write --ffi-out clients/ffi/src/generated
  ```

  It needs `rustfmt` on `PATH`. The output is `clients/core/src/consoles/*.rs` and
  `clients/ffi/src/generated/*.rs`.
- **The apps' data stays the release's.** The apps' fixtures, signed demo dataset and
  sample data are extracted from the mocks in the release tag (`v<version>`), not the
  working tree (`clients/demo/tools/release-mocks.sh`), so changing mock *data* under
  `sdk/ts/src/mock/` needs nothing on the apps' side: the apps pick it up at the next
  release tag. CI needs that tag in its checkout; without it the check fails
  (`MIDGARD_REQUIRE_TAG=1`). [FR-C-1] [FR-C-5] [AC-C-13]

## When each runs

| Trigger | GitHub Actions | GitLab CI |
|---|---|---|
| a pull or merge request | `ci.yml`: hygiene, lint, test, repro, scan | the same jobs |
| …that touches release machinery or a UI | `release.yml`: `js-build`, `release-dry-run` | `js-build`, `release-dry-run` |
| a push to `main` or `dev` | `ci.yml`, plus `acceptance` | the same, plus `acceptance` |
| a `v*` tag | `release.yml`: the release | the release |
| a pull request or a push to `main` or `dev` that touches the Windows client, the client core or its FFI | `windows-client.yml`: `windows-client` (on `windows-latest`), `windows-client-scan`; `windows-client-package` by hand and on `main` | by hand: `MIDGARD_RELEASE_MODE` `windows-client`, on a runner tagged `windows` |
| weekly, Mondays 03:17 UTC | `advisory-refresh.yml`: `advisory-refresh` | a pipeline schedule: `advisory-refresh`, and nothing else |
| by hand | *Run workflow* → `mode`: `dry-run` or `release`; `windows-client.yml` too | *Run pipeline* → `MIDGARD_RELEASE_MODE`: `dry-run`, `release`, `audit` or `windows-client` |
| by hand on `main` or `dev`, no mode | — (the toolchain image is built per run) | `toolchain-publish` |

## Dependency updates

`[AC-P4.4]` `[AC-P4.5]` (VLD-ANB-MIDGARD-0076)

Dependencies and the two advisory snapshots move every week, each as a pull or merge
request a person reviews. Nothing floats: every update lands in a pinned file (the
lockfiles, `Cargo.lock` with `/vendor`, an action's commit SHA, an image digest), and
nothing merges itself.

**Renovate** ([`renovate.json`](../../renovate.json)) runs on Monday mornings, at most
three open at a time, labelled `dependencies`, and only for releases at least 14 days
old (the same rule the lockfiles were built to). Its managers:

| Manager | Covers |
|---|---|
| `npm` | the pnpm workspace (`pnpm-lock.yaml`), and `docs/launch/pipeline` with its own `package-lock.json`, grouped as "launch pipeline" |
| `cargo` | every `Cargo.toml` in the workspace, re-vendored as described below |
| `github-actions` | the actions in `.github/workflows/`, kept pinned to a full commit SHA (`pinDigests`) |
| `gitlabci` | the images and services in `.gitlab-ci.yml`, kept pinned by digest (`pinDigests`) |
| `custom.regex` | the digest-pinned base images of the Dockerfiles under `deploy/`: digest refreshes of the tag they name; a new Rust or Node line stays a deliberate change |

Commits are made through the forge API (`platformCommit`), so they carry the forge's
signature. `tools/ci/tests/renovate.test.sh` (part of `selftest`) checks this shape.
The forge setup is the owner's: install the Renovate app on the GitHub repository, or
run a self-hosted Renovate against both forges.

**A Cargo update** cannot be finished by Renovate in place: crates are vendored, and
`.cargo/config.toml` points Cargo at `/vendor`, so `Cargo.lock` cannot be resolved
against the registry and `/vendor` would not match it anyway. On a **self-hosted**
Renovate whose global `allowedCommands` admits them, the cargo rule's
`postUpgradeTasks` do it: set the source replacement aside, `cargo update --package
<crate> --precise <version>`, `cargo vendor --versioned-dirs vendor`, restore the
replacement, run `tools/ci/vendor-check.sh`, and commit `Cargo.lock` and `/vendor`
to the pull request. **Hosted** Renovate cannot run commands, so its pull request
carries the manifest change only and the `vendor` job fails it, which is correct: it
is not mergeable yet. A maintainer finishes it on the branch, online:

```bash
git switch <renovate-branch>
# comment out the [source] block in .cargo/config.toml
cargo update --package <crate> --precise <version>
cargo vendor --versioned-dirs vendor > /dev/null
# cargo vendor deletes everything in vendor/ that is not a crate: put the snapshots back
git checkout -- vendor/advisory-db vendor/advisory-db-npm vendor/advisory-db-host
# restore the [source] block
bash tools/ci/vendor-check.sh
git add Cargo.lock vendor && git commit -S -m "chore(vendor): vendor <crate> <version>"
git push
```

Then let CI build and test it offline as usual. `zeroize` and `base64ct` are held below
1.9 and 1.7 for Rust 1.82 ([BUILD_ENV.md](BUILD_ENV.md)); the toolchain build catches
any other crate that needs a newer compiler.

**An npm update that adds a package** passes CI but is refused by the release gate
(`advisory-uncovered`): the npm advisory snapshot is filtered to the packages the
lockfile named when it was made. Run `just advisory-db-npm-refresh` (online) on the
branch and commit `vendor/advisory-db-npm` with it.

**The advisory snapshots** are refreshed by the `advisory-refresh` job, every Monday at
03:17 UTC: `.github/workflows/advisory-refresh.yml` on GitHub, and on GitLab a pipeline
schedule on the default branch, which runs that job and nothing else. The job clones the
RustSec database and downloads the OSV npm and Go exports and Ubuntu's on the runner,
runs `just advisory-db-refresh`, `just advisory-db-npm-refresh` and
`just advisory-db-host-refresh` from those inside the offline toolchain image, scans the
Rust workspace, every JavaScript artefact and the packages of Midgard's own Linux before
and after. When nothing moved it says so and does nothing more. When a snapshot
moved:

- **On GitHub** nothing is committed or pushed. `dev` and `main` take only commits
  signed by a key in `deploy/trust/commit_signers`, which the workflow token is not, and
  the repository does not let Actions open pull requests. The refreshed snapshots are
  the run's artefact `advisory-refresh` (`advisory-snapshots.tar`, kept 30 days), and
  an issue titled "Advisory snapshots refreshed: commit them, signed" carries the scan
  diff and the commands below; while that issue is open, each later refresh adds a
  comment to it instead of opening another. A maintainer commits them, signed, and
  proposes that to `dev` as an ordinary pull request:

  ```bash
  gh run download <run> -n advisory-refresh -D target/advisory-refresh
  rm -rf vendor/advisory-db vendor/advisory-db-npm vendor/advisory-db-host
  tar -xf target/advisory-refresh/advisory-snapshots.tar
  git add -A vendor/advisory-db vendor/advisory-db-npm vendor/advisory-db-host
  git commit -S -m "chore(advisories): refresh snapshots <date>"
  ```

  The archive keeps the bytes the refresh wrote (`vendor/` is `-text`), so the commit is
  the same on any platform. If the refreshed snapshots find a new blocking advisory,
  the release dry run on that pull request fails until it is fixed or has an exception
  in `supply-chain/advisories.toml`.
- **On GitLab** the job commits them to `deps/advisory-refresh-<date>` as
  "chore(advisories): refresh snapshots <date>" and opens a merge request whose
  description is the scan diff.

`tools/ci/tests/advisory-refresh.test.sh` checks both, and that nothing moves when
nothing changed.

Both snapshots warn at 30 days and the scan refuses them past 45
(`fail_after_days` in each `snapshot.toml`), so a release attempted after six weeks
without a refresh fails closed until someone runs one.

The write access is the scheduled job's alone. On GitHub the workflow grants
`contents: write` and `pull-requests: write` to that job, and passes the workflow
token through the environment of its one step that pushes and opens the pull request
(the toolchain build never sees it), never persisted in the checkout; a pull request
opened with that token does not start other workflows, so close and reopen it (or push
to it) to run CI. On GitLab `CI_JOB_TOKEN` can neither push nor open a merge request:
the owner creates a project access token with `api` scope, stores it as the protected,
masked CI/CD variable `MIDGARD_MR_TOKEN` with its environment scope set to
`advisory-refresh` (the environment only that job enters, as `action: access`, so no
other job can read the token), and creates the weekly pipeline schedule. The
token reaches `git` through a credential helper and `curl` through a header file, never
a command line. The bot's commit is unsigned, and the `commits` job takes the forge's
signature only on a two-parent merge, not on a squash: a maintainer re-signs it with a
key in `deploy/trust/commit_signers` (`git commit --amend -S --no-edit`, then push the
branch) before it is merged.

## The gate record

The acceptance gate is two runs in the toolchain image with no network: the acceptance
suite (`deploy/acceptance/run-airgapped.sh`), which prints a verdict for each acceptance
criterion, and `just test`. The `acceptance` and `test` jobs make those runs through
[`tools/ci/gate-run.sh`](../../tools/ci/gate-run.sh), which leaves each run's complete
log and its metadata (commit, image, toolchain, times, exit status) in `target/gate`.
Both pipelines keep that directory as an artefact: `gate-acceptance` and `gate-test`.

[`tools/ci/gate-record.sh`](../../tools/ci/gate-record.sh) turns one such run into a
record under [`docs/compliance/gate-runs/`](../compliance/gate-runs/README.md), and
rewrites the status tables in the README and `GA_READINESS.md` from it. It refuses a run
that does not give every criterion of the acceptance spec a verdict. To record the run
CI made of a pushed commit:

```bash
gh run download <run-id> -n gate-acceptance -D target/gate
gh run download <run-id> -n gate-test -D target/gate
just gate-record
```

or make the run locally, on a clean checkout of the commit: `just gate-run`, then
`just gate-record`. The record names the commit that was gated, so it is committed
after it. The `gate-record` job checks the committed record on every change, and
`gate-record --release`, in the release's preflight, also requires that the commit
being released differs from the gated commit only in the record and the prose
generated from it.

Every headline figure — crates, lines of Rust, test functions, criteria, and the
gate run's results — is generated into
[`docs/compliance/NUMBERS.md`](../compliance/NUMBERS.md) by
[`tools/ci/numbers.sh`](../../tools/ci/numbers.sh). After a change that moves a
figure, `just numbers --write`; the `numbers` job fails until the sheet is the
tree's, and fails on any swept document that quotes a different figure.

The Rust file, line and test function totals move with almost every change, and stating
them on every commit made any two branches that touch Rust conflict in the sheet. So it
states them only on a tree the gate record covers, as it does the run's results.
`tag-release.sh` requires that of every tag, so a release's sheet always has them.
`bash tools/ci/numbers.sh --figures` counts them for any tree, and the sweep compares
the documents with that count. A branch cut before a gate record is committed still
carries its sheet's figures after merging it: run `just numbers --write` then.

## The release

[`tools/ci/release.sh`](../../tools/ci/release.sh) is the whole release as one script:

1. **Derive the manifest.** The set of artefacts comes from the workspace's own
   manifests, so one added to the workspace is gated with no edit to any pipeline:
   - every Rust binary (`just release-manifest`). `supply-chain/release-artefacts.txt`
     only annotates that set — component kind and image — and cannot hide a binary or
     invent one;
   - every JavaScript artefact (`bash tools/ci/js-artefacts.sh --rows`): a workspace
     package with a Vite config ships as a `ui-bundle`, one under `sdk/` as an
     `npm-package`. Internal libraries ship inside the bundles that import them.
2. **Gate each artefact** into one fresh directory. The five stages are the same for
   every kind — a reproducible build, an SBOM, the advisory and licence scan, an
   ML-DSA signature, verification — and each artefact keeps its own bundle beside it.
3. **Admit each to the Bifrost registry.** `mg-register` re-verifies the release bundle
   against the pinned release key before signing anything for admission, and records
   the artefact together with its signature, provenance and reproducibility report.
4. **Compare the published set with the gated set.** The registry is asked what it
   holds for this version. An artefact gated and not there, or there and not gated,
   fails the release.

### The five stages, by kind

| Stage | Rust binary | UI bundle, npm package |
|---|---|---|
| reproducible build | `mg-repro`: two normalised builds, compared | `tools/ci/js-artefacts.sh build`: two builds, compared — a deterministic tar of `dist/`, or the packed tarball |
| SBOM | `mg-sbom`, from `Cargo.lock` | `mg-sbom --pnpm-lock`, the importer's production closure from `pnpm-lock.yaml` |
| scan | `mg-scan` against RustSec (`vendor/advisory-db`) | `mg-scan` against the OSV npm snapshot (`vendor/advisory-db-npm`) |
| sign, verify | `mg-sign`, `mg-verify` | the same tools, unchanged |

A component is matched only against its own ecosystem's advisories, read from its
purl, so a crate and an npm package that share a name are never confused. An npm
package the snapshot was not filtered for is a blocking finding; refresh it with
`just advisory-db-npm-refresh` whenever `pnpm-lock.yaml` gains a package.

Midgard's own Linux for a user's computer (`midgard-host-wsl-<arch>`) goes through the
same five. `deploy/host-image/host-image.sh build` makes it twice and compares, from
files the `host-packages` job fetched by SHA-256; its bill of materials lists every
operating-system package; and `mg-scan` matches those against `vendor/advisory-db-host`,
under the licence and advisory policy in `supply-chain/host-image`
([README](../../deploy/host-image/README.md)).

The JavaScript artefacts are built where node is — the Rust toolchain image has none —
by the `js-build` job, which leaves them in `target/js-out` with the source revision
they were built from. The release then gates them inside the toolchain image and
refuses any built from a different revision. `pnpm install --frozen-lockfile` is that
job's online step, as building the toolchain image is for Rust: it installs exactly
what the lockfile pins, by integrity hash, or fails.

The container images get the same reproducibility stage: `deploy/images/build.sh`
builds each one twice, uncached, with a fixed `SOURCE_DATE_EPOCH` and rewritten file
times, and requires the two image digests to be equal.

### Dry run

```bash
just release-dry-run
```

```bash
just release-dry-run mg-sbom,midgard-sdk
```

A dry run does every step above with throwaway keys and a throwaway registry created
outside the checkout and removed afterwards. Nothing it signs is trusted by anything
and nothing is published. It runs automatically on any pull or merge request that
touches the release machinery, and by hand on any branch.

### A real release

Needs a signing runner provisioned as [docs/ops/PKI.md](../ops/PKI.md) describes —
labelled `[self-hosted, kms]` on GitHub, tagged `kms` on GitLab — with these settings
naming files on that runner, all outside the job's workspace:

| Setting | What |
|---|---|
| `MIDGARD_SIGNING_KEYSTORE_PATH` | the release signing keystore (ML-DSA-87) |
| `MIDGARD_BIFROST_KEYSTORE_PATH` | the Bifrost admission keystore (ML-DSA-65) |
| `MIDGARD_BIFROST_REGISTRY_PATH` | the Bifrost registry directory |
| `MIDGARD_ALLOWED_SIGNERS_PATH` | the runner's own copy of `deploy/trust/allowed_signers`, which release tags are verified against |
| `MIDGARD_SIGNING_KEYSTORE_PASSPHRASE_FILE` | the passphrase the release keystore's root is wrapped under, a secret of its own |
| `MIDGARD_BIFROST_KEYSTORE_PASSPHRASE_FILE` | the passphrase the admission keystore's root is wrapped under, a secret of its own |
| `MIDGARD_EXTERNAL_IMAGES_PATH` | a directory: the external images the air-gap bundle carries, as `deploy/images/externals.sh fetch` left them |

On GitHub these are repository secrets; on GitLab, CI/CD variables. None of this needs a
forge: the same release runs on one machine with `bash tools/ci/run.sh release-offline
<tag>` ([PKI.md, "Releasing without a forge"](../ops/PKI.md#releasing-without-a-forge)). The public halves
are committed as `deploy/trust/release-trust.pub` and `deploy/trust/bifrost-trust.pub`,
beside `deploy/trust/model-signing.pub`, the model-signing key's public half. The
preflight (`release-preflight`) refuses a release unless all three are committed, each
with a key of the right algorithm and nothing private, so a release cannot ship without
the anchor mimir-server's load gate trusts. [VLD-ANB-MIDGARD-0028]
The keystores are mounted read-only into the toolchain container; nothing else of the
runner's environment reaches it.

The preflight job checks out the repository twice: the tagged commit, and `main` into
`.ci-trusted`. The tag gate runs from the second, so the code that decides whether the
tagged commit's scripts run is not the tagged commit's (VLD-ANB-MIDGARD-0035):

1. `bash .ci-trusted/tools/ci/run.sh release-tag`, with `VERIFY_TAG_ROOT` naming the
   tagged checkout: the tag is annotated, signed by a key in the runner's
   `allowed_signers`, the committed `deploy/trust/allowed_signers` is byte-for-byte that
   copy, and the tagged commit is an ancestor of `origin/main`, fetched afresh. A tag on
   a commit that is not on `main` — a hotfix branch not yet merged, say — is refused:
   merge first.
2. `bash .ci-trusted/tools/ci/run.sh release-preflight`: the runner is provisioned and
   isolated (docs/ops/PKI.md, "Signing runner").
3. Only then the tagged commit's own `gate-record --release` and `numbers`, and after the
   preflight job the `release` job, which builds exactly the tagged tree.

On GitHub the second checkout is an `actions/checkout` step with `ref: main` and
`path: .ci-trusted`; on GitLab, which has no such step, the job clones `main` with its
read-only job token (`git clone --branch main --depth 50 "$CI_REPOSITORY_URL"
.ci-trusted`). `tools/ci/pipelines.sh` counts a `.ci-trusted/tools/ci/run.sh <job>` call
as a call of that job, and allows that one clone line, so both pipelines still call the
same jobs and carry no other logic. `tools/ci/tests/workflows.test.sh` checks that in
both pipelines the gate runs from `.ci-trusted` before anything else.

A release also waits on the client shell audits, which fail closed until every shell
has a buildable project (see [`clients/shells/AUDIT_SCHEMA.md`](../../clients/shells/AUDIT_SCHEMA.md)).
On GitHub the release job goes by the audit gate's verdict, the `verdict` output of
`shell-audit.yml`, and not by the audit jobs' results: a waived pre-release passes the
gate with audits that failed, or that GitHub cancelled before they started.

Publishing is deliberately limited. On GitHub, `release-publish` creates a **draft**
pre-release. GitLab has no draft state, so there the files are uploaded to the
project's package registry and creating the release entry is left to a person. Either
way the gate record, its raw logs and the numbers sheet go with the binaries.

Publishing never releases again. It runs on the tag, after the tag's own release run
has passed, and takes what that run made: on GitHub, the `release` artifact of the
tag's latest successful push run; on GitLab, the artefacts of the tag's latest
successful `release` job. It checks that every artefact the release manifest names is
there, with its `.sig` and `.att`, and hashes to the recorded digest, and only then
drafts. No preflight, audit or release job starts in a publish run. A second release
of the same version could not pass anyway: every signature is fresh, so the Bifrost
registry refuses the new `.sig` files as conflicting with those it already admitted.

```bash
gh workflow run release.yml --ref v1.2.3 -f mode=release -f publish=v1.2.3
```

On GitLab, run a pipeline on the tag with `MIDGARD_RELEASE_MODE=release` and
`MIDGARD_PUBLISH_TAG` set to it.

### Cutting the tag

A release is built from a signed, annotated tag on the tip of `main`, and from nothing
else. On the commit to be released, with your signing key configured:

```bash
bash tools/ci/tag-release.sh --check     # what is not ready, all at once
bash tools/ci/tag-release.sh             # make the signed tag, verify it, print the push
```

It names the tag from the workspace version and makes it only when the tree is clean
and is `origin/main`, the gate record covers the commit (`gate-record --release`), the
numbers sheet and the claims ledger check, the release notes exist, and
`deploy/trust/allowed_signers` is published. It does not push. On the runner, the
`release-tag` job ([`tools/ci/verify-tag.sh`](../../tools/ci/verify-tag.sh)) verifies
the tag against the runner's copy of `deploy/trust/allowed_signers` before anything is
built or signed, so an unsigned tag, a lightweight tag, one signed by a key not listed
there, one whose commit changed the signers, or one on a commit not on `main` starts no
release. In a pipeline it judges the tag as origin holds it, fetched afresh: the checkout
made for a tag's own run holds a lightweight stand-in for an annotated tag, because
`actions/checkout` fetches the pushed commit over the tag when the tag's object is not
that commit, which an annotated tag's never is. `tag-release.sh` checks that the commit
is the tip of `origin/main` on your side; the runner checks again, since a tag can be
pushed by other means. With no forge to fetch `main` from,
`MIDGARD_MAINLINE_REF=refs/heads/main` names it locally for both scripts, and the tag is
released with `run.sh release-offline` instead of a push.

Because the gate record names the commit it gated, the order is: merge to `main`; run
the gate on that commit and record it (see "The gate record"); write the numbers sheet;
merge that records-only change; tag its result. `gate-record --release` accepts the
tagged commit only when it differs from the gated one in the record and the prose
generated from it.

### Repository rules

The forge enforces what the scripts cannot: that history on the release path is
signed and reviewed, that a published tag stays put, and that only release managers
create a `v*` tag, which is what starts a release on the signing runners
(VLD-ANB-MIDGARD-0035, VLD-ANB-MIDGARD-0069). These are the repository owner's to set.
On GitHub they are three rulesets (Settings → Rules → Rulesets), applied with a
repository administrator's `gh` login by
[`tools/ci/github-rules.sh`](../../tools/ci/github-rules.sh); `--dry-run` prints them
first, and `--export` writes what is live for review:

```bash
bash tools/ci/github-rules.sh --repo veldris-ltd/midgard-app --dry-run
bash tools/ci/github-rules.sh --repo veldris-ltd/midgard-app --export docs/compliance/evidence
```

| Ruleset | On | Rules | Bypass |
|---|---|---|---|
| signed history | `refs/heads/main`, `refs/heads/dev` | `required_signatures`, `non_fast_forward`, `deletion`, `pull_request` | none |
| release tags are immutable | `refs/tags/v*` | `required_signatures`, `deletion`, `non_fast_forward`, `update` | none |
| release tags are created by release managers | `refs/tags/v*` | `creation` | the `release-managers` team (`Team`, `always`) |

The `pull_request` rule takes a change to `main` or `dev` only through a pull request
with one approving review from a code owner (`.github/CODEOWNERS`), given after the
last push and not by whoever pushed it, and merged with a merge commit: GitHub signs
the merges it makes, and a merge commit is the one kind the CodeLab mirror's `commits`
job can accept without asking GitHub. No one bypasses it; an emergency change goes
through the second maintainer. Required status checks set on the repository outside
these rulesets are left as they are.

`docs/compliance/evidence/rulesets-<date>.json` is the evidence a reviewer checks this
section against: what `--export` read from GitHub, each ruleset in full, sorted, with
the fields that change on every read dropped, so two exports diff cleanly. A reviewer
confirms the branch rules are live with
`jq -e '.[] | select(.name == "signed history") | .enforcement == "active"' docs/compliance/evidence/rulesets-*.json`.
Until a maintainer commits an export, nothing in the repository shows that the rulesets
are live.

The forge refuses a push; the `commits` job
([`tools/ci/verify-commits.sh`](../../tools/ci/verify-commits.sh)) checks the same
thing from inside the pipeline, on both forges, so a rule that was never applied, or
was turned off, is noticed. It checks every commit between the change's base and its
head: a commit passes when git verifies its SSH signature against
`deploy/trust/commit_signers` as the base commit has it (so a change cannot add the key
that vouches for it), or when it is a two-parent merge by the forge (`noreply@github.com`,
or the identities in the CI variable `MIDGARD_MERGE_COMMITTERS`) that, on GitHub,
GitHub reports verified, or whose tree is exactly what `git merge-tree --write-tree`
gives for its parents (git 2.38 or later; the job says so on an older one). A combined
diff would hide a merge that keeps one parent's side of what the other changed. A merge
whose parents conflict, and an octopus merge, are not exempt. GitHub's verdict counts
for its own merges only: a commit signed by a key GitHub knows but `commit_signers`
does not list fails. It names every commit that fails. With no key in `commit_signers` it
fails closed on both forges (docs/ops/PKI.md, "Git signing"). `commit_signers` is
separate from `allowed_signers`, the release-tag keys, so a key that signs commits
day to day cannot sign a release.

Tag creation is a ruleset of its own because a bypass actor bypasses every rule in its
ruleset: in the immutability ruleset it would let a release manager move or delete a
published tag. The `release-managers` team must exist in the organisation first; the
script stops, changing nothing, if it does not. The runner cannot see these settings,
so `release-tag` does not rely on them: it checks the signature against the runner's
own signers and the commit against `main` whoever pushed the tag.

`non_fast_forward` on the branches also refuses force pushes, so a classic protection
rule that allows them on `dev` must be turned off as well. On GitLab: protect `v*` under
Settings → Repository → Protected tags with no one allowed to create them but
maintainers, and turn on *Reject unsigned commits* in the push rules (a Premium feature).
[`tools/ci/gitlab-rules.sh`](../../tools/ci/gitlab-rules.sh) applies all of it through
the API with a maintainer's token, and `--dry-run` shows the calls first:

```bash
GITLAB_TOKEN=... bash tools/ci/gitlab-rules.sh --url https://gitlab.example.org --project <group>/midgard-app
```

## What a GitLab instance needs

`[VLD-ANB-MIDGARD-0022]` `[VLD-ANB-MIDGARD-0043]`

- **An unprivileged Docker executor for merge requests.** The Rust jobs (`lint`,
  `test`, `repro`, `scan`, `release-dry-run`: everything that `extends: .toolchain`)
  run directly inside the published toolchain image,
  `$CI_REGISTRY_IMAGE/toolchain@$MIDGARD_TOOLCHAIN_DIGEST`, with no Docker service and
  `MIDGARD_IN_TOOLCHAIN=1`, so `tools/ci/in-toolchain.sh` runs each command in place.
  Their first step, `run.sh toolchain`, fails unless `MIDGARD_TOOLCHAIN_DIGEST` is the
  digest committed in [`tools/ci/toolchain.digest`](../../tools/ci/toolchain.digest).
- **A privileged Docker executor with Docker-in-Docker, for protected refs only.** Tag
  it `protected` and make it available only to protected branches and tags. Two jobs
  use it (`extends: .docker`): `toolchain-publish`, by hand, and `acceptance`, on
  pushes to `main` and `dev`, which starts its own containers under `--network none`.
  No merge-request job runs on it.
- **No CI/CD variable for the toolchain digest.** `MIDGARD_TOOLCHAIN_DIGEST` is declared
  in `.gitlab-ci.yml`'s `variables:`, as the last line of `tools/ci/toolchain.digest`
  (`pipelines.test.sh` checks the two agree). A digest is not a secret, and a protected
  variable never reaches a merge request's pipeline. Delete a project variable of that
  name if one was set: it would override the file.
- **Pipelines for fork merge requests require a maintainer's approval** (Settings →
  CI/CD → General pipelines), so code from a fork runs only once a maintainer has read
  it.
- A `kms`-tagged shell-executor runner with Docker, node 22.12 or later and pnpm, for releases. The
  release jobs (`release`, `release-images`, `release-bundle`) use the Docker on that
  host, not a `dind` service.
- A `macos`-tagged runner for the `apple` shell audit. Without one that job waits, and
  the release with it.
- For the weekly `advisory-refresh`: a pipeline schedule on the default branch and the
  `MIDGARD_MR_TOKEN` variable, scoped to the `advisory-refresh` environment
  ([Dependency updates](#dependency-updates)). The job runs in the toolchain image on
  the unprivileged executor and needs to reach github.com and
  osv-vulnerabilities.storage.googleapis.com.

### Publishing the toolchain image

Merge-request jobs no longer build the toolchain image; they run the one published
from a protected branch. To publish it, the first time and whenever
`deploy/acceptance/Dockerfile` changes:

1. On `main` (or `dev`), *Run pipeline* with `MIDGARD_RELEASE_MODE` empty. The
   `toolchain-publish` job builds the Dockerfile, pushes it as
   `$CI_REGISTRY_IMAGE/toolchain:<dockerfile-sha16>` and prints the digest it was
   given. It fails while that digest is not the one committed.
2. Commit the two lines it prints to `tools/ci/toolchain.digest`, and the
   `MIDGARD_TOOLCHAIN_DIGEST` line it prints to `.gitlab-ci.yml`, in one merge request.
   Until the two agree, `selftest` fails, and so does every `.toolchain` job, closed.
3. Running it again is safe: it finds the committed image published from this
   Dockerfile and pushes nothing. Keep that digest in the registry (exclude
   `toolchain` from cleanup policies), or merge-request jobs cannot start.

Until the first publish, merge-request pipelines on GitLab fail at that first step:
the file holds no digest yet, by design.

### Offline, without a network sandbox

A job inside the published image has no Docker daemon to start a `--network none`
container with, so on GitLab merge requests the offline property rests on Cargo: every
crate resolves from `/vendor` (`.cargo/config.toml`, held to `Cargo.lock` by the
`vendor` job in the hygiene stage), and `CARGO_NET_OFFLINE=true` (set by `.toolchain`
and by `in-toolchain.sh` in place) makes every cargo invocation `--offline`, so a step
that reached for a crate fails rather than fetching it. A script that opened a socket
itself would not be stopped; that is the residual recorded as "CI runner compromise"
in the [residual-risk register](../compliance/RESIDUAL_RISK_REGISTER.md).
`--network none` stays wherever a daemon is: on GitHub, on developers' machines, on
the `kms` release runners and in GitLab's `acceptance` job.

The gate record still requires `--network none` for both its parts. GitLab's `test`
job records `network=offline`, which `gate-record.sh` refuses, so make the record from
a GitHub run or a local `just gate-run`.

### Pinned images

Every image and service in `.gitlab-ci.yml` is pinned by the multi-arch index digest
the registry served for its tag on the date recorded beside it. Refresh a pin
deliberately:

```bash
docker buildx imagetools inspect node:22-bookworm --format '{{json .Manifest.Digest}}'
```

and record the new date. `node:22-bookworm` must stay at Node 22.12 or later.

The images are still pulled from Docker Hub. The owner should mirror them into the
project registry and switch each reference to
`$CI_REGISTRY_IMAGE/mirror/<name>:<tag>@sha256:<digest>`, keeping the same digest.

### Owner actions, and the evidence they leave

These are settings on the GitLab instance, not files in this repository. A CodeLab
administrator:

1. mirrors the pinned base images into the project registry, and switches the
   references in `.gitlab-ci.yml` to the mirror;
2. provides an unprivileged Docker executor for merge-request jobs;
3. assigns the privileged Docker-in-Docker runner to protected branches and tags only,
   and tags it `protected`;
4. runs `toolchain-publish` on `main`, and commits the digest it prints to
   `tools/ci/toolchain.digest` and `.gitlab-ci.yml`;
5. turns on approval for pipelines from fork merge requests;
6. exports the runner and project CI/CD settings to
   `docs/compliance/evidence/gitlab-ci-settings-<YYYY-MM-DD>.md`, recording: each
   runner, its executor, whether it is privileged, its tags and whether it runs only
   on protected refs; the fork merge-request pipeline setting; and that no project
   variable overrides `MIDGARD_TOOLCHAIN_DIGEST`.

## What has and has not been exercised

The scripts are tested and were run locally: the `selftest`, `provenance` and
`js-build` jobs, and a release dry run covering Rust binaries, the SDK package and the
UI bundles. The pipeline files themselves parse as YAML and pass the parity check, but
**they have not run on GitHub or GitLab** — the first run on each forge is their real
test. Three things to expect on that first run:

- The hosted runners' disk. Two release builds of the workspace plus the debug build
  are large; if a job runs out of space, split it or use a larger runner.
- The container images named in `.gitlab-ci.yml` are pinned by digest, but still
  pulled from Docker Hub until they are mirrored, and the toolchain image has not yet
  been published to a project registry.
- `release-images` and `release-bundle` first ran end to end in `v0.1.0-rc.3`'s release,
  on the signing runner with the real keys. `release-publish` has not yet run in a
  pipeline: it is tested against a stub `gh` (`tools/ci/tests/release-publish.test.sh`).
