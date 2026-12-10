# Secure development policy

| Document control | |
|---|---|
| Owner (role) | Engineering lead |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval |

Serves ISO/IEC 27001:2022 Annex A 5.8, 8.4, 8.8, 8.9, 8.25 to 8.33 and SOC 2 CC7.1
and CC8.1. It states as policy the secure development life cycle the repository
already enforces, and names what it does not yet enforce.

## Life cycle

| Stage | Rule | Where it is enforced or described |
|---|---|---|
| Requirements | Every change to product source carries the requirement or design id it serves | `tools/ci/provenance-lint.sh`; `CONTRIBUTING.md` |
| Design | Security-relevant designs are threat-modelled; the threat model is reviewed each release and when a trust boundary moves | `docs/security/THREAT_MODEL.md` |
| Build | Offline from vendored, checksum-verified sources; pinned toolchain; reproducible | `.cargo/config.toml`, `tools/ci/vendor-check.sh`, [toolchain policy](../../../dev/TOOLCHAIN_POLICY.md) |
| Review | Signed commits; pull request with a code owner's approval given after the last push, never by its author | `tools/ci/github-rules.sh`, `tools/ci/verify-commits.sh`, [change approval](../../../dev/CHANGE_APPROVAL.md) |
| Test | Unit, integration and acceptance tests; the acceptance gate is recorded per commit | `docs/dev/CI.md`, `docs/compliance/gate-runs/` |
| Vulnerabilities | Every run scans the SBOM offline against pinned advisory snapshots, failing on critical, high or unscored advisories and stale databases; weekly dependency and advisory refresh | `tools/mg-scan`, `renovate.json`, `.github/workflows/advisory-refresh.yml` |
| Secrets | Secret scanning in CI and before commit | `tools/ci/run.sh secrets`, `.pre-commit-config.yaml` |
| Release | Signed annotated tag on `main`, verified on an isolated signing runner, gated, signed, verifiable | `tools/ci/tag-release.sh`, `tools/ci/verify-tag.sh`, `.github/workflows/release.yml` |
| Claims | No capability is stated above its graded status | `docs/compliance/claims.toml`, `tools/ci/claims.sh` |

## Rules

1. Environments are separate: development builds never use release keys; the test
   cryptographic backend cannot be compiled into a release (`just check-backends`).
2. Test data is public or synthetic. Published sample data with personal data follows
   the data protection decision (owner decision D-10, AMN-ISO-005).
3. Outsourced or contributed code goes through the same review and checks as any
   other (A.8.30).
4. Security fixes for a reported vulnerability are developed privately and disclosed
   under `SECURITY.md`.
5. A check that blocks a merge is not switched off to land a change. An exception is
   a risk decision.

## Known gaps

Recorded in the [risk treatment plan](../RISK_TREATMENT_PLAN.md): no static
analysis beyond lint; fuzzing and penetration testing not yet done; the acceptance
suite is not a required status check; the GitLab pipeline has not run.
