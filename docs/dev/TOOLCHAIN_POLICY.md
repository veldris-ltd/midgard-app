# Toolchain update policy

| Document control | |
|---|---|
| Owner (role) | Engineering lead |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | Quarterly (see the cadence below); last review 2026-12-10 |

How Midgard's build toolchain is kept current without giving up reproducible, offline
builds. Serves ISO/IEC 27001:2022 Annex A 8.8 and 8.9 and SOC 2 CC7.1; answers
AMN-SOC-013's first criterion. Owner decision D-17
([OWNER_DECISIONS.md](../compliance/isms/OWNER_DECISIONS.md)).

## What is pinned

| Pin | Where | Today |
|---|---|---|
| Rust compiler and standard library | `rust-toolchain.toml` | 1.82.0 |
| Toolchain image | `deploy/acceptance/Dockerfile` (`rust:1.82`, by digest) | Pinned by digest |
| Published toolchain image for GitLab merge requests | `tools/ci/toolchain.digest`, `MIDGARD_TOOLCHAIN_DIGEST` in `.gitlab-ci.yml` | Not yet published (`unpublished`) |
| CI job images | `.gitlab-ci.yml`, `deploy/images/externals.lock` | Pinned by digest, pulled from public registries until mirrored |
| Node for the consoles | `.github/workflows/*.yml`, `package.json` `engines` | Node 22.12 or later |

The pin is deliberate: bit-for-bit reproducible builds and the offline vendored build
depend on one exact compiler. The cost is that compiler and standard library fixes
are not taken until someone takes them. This policy makes that a recorded decision
rather than an accident.

## Cadence

1. **Quarterly review.** In the first two weeks of each quarter the engineering lead
   lists every stable Rust release published since the pinned one, reads each
   release's notes and the Rust project's security advisories, and records a decision
   for each release in the log below: **adopt** (plan the upgrade) or **skip**
   (with the reason).
2. **Security trigger.** Within 5 working days of a Rust security advisory that
   affects the compiler, the standard library, Cargo or rustup as Midgard uses them,
   the same review is held out of cycle. An advisory that affects the shipped binaries
   makes the upgrade a Sev-2 incident ([INCIDENT_RESPONSE.md](../ops/INCIDENT_RESPONSE.md)).
3. **Maximum lag.** The pin is not more than 12 months behind the newest stable
   release. Staying further behind is a risk the accountable executive accepts in
   writing, with an expiry ([risk method](../compliance/isms/RISK_METHOD.md)); the
   residual-risk register records it as ORG-14.

## A reviewed upgrade

1. On a branch, change `rust-toolchain.toml` and the `FROM` line of
   `deploy/acceptance/Dockerfile` (new tag and digest), and the GitLab job images
   that carry Rust.
2. Rebuild the toolchain image; check that every vendored crate's MSRV is met and that
   `/vendor` still builds offline.
3. `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
   `just test`, and the acceptance gate (`just gate-run`); record the gate run.
4. Prove reproducibility again: two release builds compared bit for bit.
5. Note in `CHANGELOG.md` that the toolchain moved, and why.
6. Review by the maintainer who did not make the change; publish the new toolchain
   image for GitLab (`docs/dev/CI.md`, "Publishing the toolchain image").

## Decision log

| Review date | Releases considered | Decision | Reason | Decided by (role) | Approved |
|---|---|---|---|---|---|
| 2026-12-10 | Every stable release after 1.82.0 up to the newest stable on this date | **Stay on 1.82.0 pending a reviewed upgrade** (proposed) | The pin is the reproducibility anchor; an upgrade needs the steps above, which have not been done. The release-by-release reading of notes and security advisories has **not** been carried out at this review; it is the first step of the reviewed upgrade (RTP-13), and each release then gets its own row here | Drafted for the engineering lead | No: awaiting the owner's decision D-17 |

From the next review, each release gets its own row.

## The Nix flake

`flake.nix` declares itself experimental and blocked: it has no committed `flake.lock`,
so its inputs (`nixpkgs`, `flake-utils`, `rust-overlay`) would resolve from the
network at whatever revision is current, and the comment in `rust-toolchain.toml`
that "the Nix flake also pins rustc" is true only once it is locked. No build, test or
release uses it. Two ways to close this, for the owner to choose (decision D-18); no
choice is made here:

| Option | What it takes | Effect |
|---|---|---|
| **Remove** `flake.nix` | Delete the file and the `rust-toolchain.toml` comment that mentions it; say in `docs/dev/BUILD_ENV.md` that Nix is not supported | One build path to reason about; contributors who prefer Nix lose a starting point |
| **Lock** it | Pin Rust 1.82.0 through the overlay, commit `flake.lock` (`nix flake lock`, the one networked step), add the lock to Renovate's review, and decide whether a CI job checks it builds | A second reproducible path, kept in step with the toolchain pin at every upgrade |
