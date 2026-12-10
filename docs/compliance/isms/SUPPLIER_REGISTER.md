# Supplier register

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | Each entry yearly; the register at each management review |

ISO/IEC 27001:2022 Annex A 5.19 to 5.23 and SOC 2 CC9.2, under the
[supplier security policy](policies/SUPPLIER_SECURITY.md). Drawn up on 2026-12-10 from
the services the repository's workflows, pipelines, scripts and documents depend on.

**No supplier has been assessed yet.** "Assurance held" says **to obtain** wherever
Veldris does not hold a current report; nothing here asserts that a supplier holds or
lacks a certification. The review date of every entry is blank until its first
review (RTP-09, objective O-10).

"Treatment" is the proposed treatment in a SOC 2 system description: **carve-out**
(the supplier's controls are excluded and Veldris relies on its report and on the
complementary controls Veldris operates), **inclusive** (the supplier's controls are
described and tested as part of the system), or **not a sub-service organisation**
(Veldris's own controls make the supplier's assurance unnecessary for the system's
commitments). Owner decision D-04 confirms the treatments.

## Register

| # | Supplier | Service used | Information shared | Veldris's own controls over it | Assurance held | Proposed treatment | Owner (role) | Last review |
|---|---|---|---|---|---|---|---|---|
| S-01 | GitHub | Source hosting for `veldris-ltd/midgard-app`; rulesets; pull request review; hosted Actions runners; release publication; registration of the self-hosted signing runner; the `release-managers` team; private vulnerability reporting | Source and history (public); pull request reviews; workflow secrets other than release keys; organisation membership | Signed commits checked against `deploy/trust/commit_signers` inside the pipeline; rulesets as code and exported; release keys never leave the signing runner; tags verified against a signer list outside the checkout | To obtain (SOC 2 Type 2 or equivalent, for the plan Veldris uses) | Carve-out | Engineering lead | |
| S-02 | GitLab (the CodeLab instance: mirror and second pipeline) | Mirror of the repository; `.gitlab-ci.yml` pipeline; project registry for the toolchain image | Source and history; CI variables | As S-01; the `commits` job runs on both forges; images pinned by digest | To obtain: who hosts and operates the instance is to be recorded. If Veldris operates it, it is Veldris infrastructure and inside the system | Carve-out if hosted by a third party; inclusive if Veldris operates it; exclude while no pipeline runs | Engineering lead | |
| S-03 | Docker Hub (Docker Inc.) | Base and job images: `rust`, `node`, `alpine`, `docker`, `eclipse-temurin`, `haproxy`, `kindest/node` | None (pull only) | Every reference pinned by digest (`tools/ci/pipelines.sh --check`, `deploy/images/externals.lock`); Renovate proposes digest changes for review; mirroring into the project registry planned (`docs/dev/CI.md`) | To obtain | Carve-out; the digest pin is Veldris's control | Engineering lead | |
| S-04 | Google (gcr.io) | Distroless base images for the release service images and the seed image | None (pull only) | Pinned by digest | To obtain | Carve-out | Engineering lead | |
| S-05 | GitHub Container Registry (ghcr.io) | The `llama.cpp` server image used for model serving | None (pull only) | Pinned by digest (`deploy/images/externals.lock`) | As S-01 | Carve-out | Engineering lead | |
| S-06 | crates.io and the npm registry | Origin of the vendored Rust crates and of the JavaScript packages in the lockfiles | None (download only) | Vendored and checksum-verified (`tools/ci/vendor-check.sh`); lockfiles; builds offline; licence allow-list and advisory scan over the SBOM | Not needed for the system's commitments | Not a sub-service organisation | Engineering lead | |
| S-07 | RustSec advisory database | Rust advisory data for the offline scan | None (download only) | Snapshot pinned in `vendor/advisory-db/snapshot.toml`, refreshed weekly by a reviewed change; stale snapshots fail the scan | Not applicable (open-source project); record what was checked | Not a sub-service organisation; supplier of an input | Engineering lead | |
| S-08 | OSV (Open Source Vulnerabilities, Google) | npm advisory export for the offline scan | None (download only) | As S-07 (`vendor/advisory-db-npm/snapshot.toml`) | Not applicable (open-source project); record what was checked | As S-07 | Engineering lead | |
| S-09 | Renovate (Mend hosted app, or self-hosted: to be decided, `docs/dev/CI.md`) | Weekly dependency update proposals | Read and pull request access to the repository (hosted app) | No automerge; 14-day minimum release age; every update reviewed like any change (`renovate.json`, `tools/ci/tests/renovate.test.sh`) | To obtain if the hosted app is used | Carve-out if hosted; inclusive if self-hosted by Veldris | Engineering lead | |
| S-10 | gitleaks (open-source project, released on GitHub) | Secret scanning in CI and before commit | None | Pinned by release and by the checksums that release publishes (`tools/ci/run.sh`) | Not applicable (open-source tool) | Not a sub-service organisation | Engineering lead | |
| S-11 | Rust project (static.rust-lang.org, rustup) | The Rust toolchain baked into the digest-pinned toolchain image | None | Toolchain pinned (`rust-toolchain.toml`); image pinned by digest; [toolchain policy](../../dev/TOOLCHAIN_POLICY.md) | Not applicable (open-source project) | Not a sub-service organisation | Engineering lead | |
| S-12 | Node.js distribution (through `actions/setup-node`) | Node 22 for the console builds in CI | None | The action pinned by commit; builds proven bit-identical (`just js-build`) | Not applicable | Not a sub-service organisation | Engineering lead | |
| S-13 | Hugging Face | Host of the model the single-server installer downloads (`deploy/installer/mg-install`) | None from Veldris; the operator's server downloads the model | Pinned by repository revision and SHA-256, signed into a manifest and re-verified before serving | To obtain if relied on; the download happens on the operator's server | Not a sub-service organisation for the development system; listed because Veldris chooses the source | Security officer | |
| S-14 | Model publishers (IBM for Granite; others named in the model design) | Model weights Midgard serves | None | As S-13; model licences catalogued | Not applicable | Not a sub-service organisation | Security officer | |
| S-15 | Apple (Developer Program, App Store Connect, Xcode) | Signing and distribution of the Apple client apps | App binaries; developer account and signing certificates; store listing | Builds from signed source; signing certificates held by named people | To obtain | Carve-out, if the Apple clients enter the system description | Release manager | |
| S-16 | Yubico, or the maker of the FIDO2 tokens in use | Hardware security keys for tag and commit signing | None | Keys generated on the token; public halves pinned in `deploy/trust/` | Not applicable (hardware supplier); record the model and firmware | Not a sub-service organisation | Security officer | |
| S-17 | Email and domain provider for `veldris.io` | `security@veldris.io` (the vulnerability reporting route) and `security.txt` | Vulnerability reports (Restricted) | Reports may be PGP-encrypted (`SECURITY.md`) | To obtain; provider to be recorded | Carve-out | Incident manager | |
| S-18 | Veldris project notes service (`project.veldris.dev`) | Second channel for key ceremony fingerprints (ceremony record of 2026-11-06) | Public key fingerprints and digests | Fingerprints also confirmed by a witness | Host to be recorded; inclusive if Veldris operates it | Inclusive if Veldris-operated | Security officer | |
| S-19 | AI coding assistant provider(s) used by maintainers | Assistance writing code and documents | Code and documents (public); no secrets or personal data by policy ([acceptable use](policies/ACCEPTABLE_USE.md)) | Every change is signed by a listed person and reviewed | Provider and terms to be recorded; to obtain | Not a sub-service organisation, provided no Restricted information is shared | Engineering lead | |
| S-20 | The external findings tracker referred to in the assessments | Tracking of assessment findings | Internal finding details | — | Host to be recorded | Inclusive if Veldris-operated | ISMS manager | |

## Downloaded by operators, not by Veldris

The single-server installer, run by an operator on their own server, also reaches
Docker's package repositories (`download.docker.com`), Docker Hub, `static.rust-lang.org`,
the npm registry and Hugging Face, and the installer guide describes one hosting
provider's server as an example. These are the operator's suppliers for their
deployment, not Veldris's. They are listed in `deploy/installer/README.md` so the
operator can assess them.

## Complementary user entity controls

Deployments are operated by customers and are outside the scope. A system description
lists these as the controls customers must operate for Veldris's commitments to hold
(from `docs/compliance/DATA_RESIDENCY.md`, `docs/compliance/RETENTION.md` and the
deployment guides):

1. Verify release signatures and bundles against anchors they hold before install.
2. Terminate TLS in front of the gateway edge; never expose the plaintext edge.
3. Encrypt the cluster's secret store at rest, or keep keystores, passphrases and
   seeds out of it.
4. Hold keystore passphrases apart from keystores and backups; custody of backups.
5. Collect, protect and retain logs, and provide a trusted time source to every node.
6. Set and apply retention; answer data subject requests while erasure is not
   implemented; carry out their own DPIA.
7. Restrict who can reach the edge, the metrics ports and the hosts.
8. Apply Midgard security releases in good time.
