# Access control policy

| Document control | |
|---|---|
| Owner (role) | Security officer |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval |

Serves ISO/IEC 27001:2022 Annex A 5.15 to 5.18 and 8.2 to 8.5, and SOC 2 CC6.1 to
CC6.3. Applies to every system in the [ISMS scope](../ISMS_SCOPE.md). It governs
Veldris's own access; access inside a deployed Midgard is the operator's and is
described in the product documentation.

## Rules

1. **Need to have.** Access is granted for a role, at the least privilege the role
   needs, and removed when the role ends ([JOINER_MOVER_LEAVER.md](../JOINER_MOVER_LEAVER.md)).
2. **Named accounts only.** Every account on the forge, the signing runner and any
   supplier service is held by one named person. Shared accounts and shared keys are
   not allowed; where one exists today it is recorded as a risk with a retirement date
   (ORG-05 in the [register](../../RESIDUAL_RISK_REGISTER.md#organisational-risks-isms)).
3. **Strong authentication.** Forge accounts with write access use multi-factor
   authentication, with a hardware security key where the forge supports it. Commit and
   tag signing keys are held on hardware tokens wherever possible.
4. **Two people for trusted changes.** A change to `main` or `dev` is merged only
   through a pull request approved by a code owner who did not push it. No one, an
   administrator included, bypasses this. A change to the trust set (`deploy/trust/`),
   the pipelines, `supply-chain/` or `docs/compliance/` is always reviewed by the
   maintainer who did not make it.
5. **Release rights are separate.** Only the release-managers team creates a `v*` tag,
   and only keys listed in `deploy/trust/allowed_signers` sign one. Release signing keys
   stay on the signing runner behind a protected environment and are never present on
   a developer endpoint.
6. **Privileged access is recorded.** Administrator rights on the forge organisation,
   the signing runner host and supplier consoles are listed in the access register
   with the reason for each.
7. **Review.** The security officer reviews every access list (forge organisation and
   repository roles, teams, deploy keys and tokens, `deploy/trust/` signer files,
   signing runner accounts, supplier consoles) **quarterly** and on every leaver, and
   records the review.
8. **Authentication information** (passphrases, recovery codes, tokens) is never
   committed, never sent in clear and never stored beside what it unlocks.

## How the repository already enforces part of this

- Rulesets as code: `tools/ci/github-rules.sh`; live state exported to
  `docs/compliance/evidence/rulesets-<date>.json`.
- Code owners: `.github/CODEOWNERS`.
- Signers: `deploy/trust/commit_signers` and `deploy/trust/allowed_signers`, checked by
  `tools/ci/verify-commits.sh` and `tools/ci/verify-tag.sh`.

## Records

| Record | Kept by | Interval |
|---|---|---|
| Access register (who holds which access, why, since when) | Security officer | Updated on every change |
| Access review record | Security officer | Quarterly |
| Ruleset export | Engineering lead | Quarterly, and after any change |

None of these records exists yet except the ruleset export of 2026-11-03; the first
quarterly review is scheduled in the [risk treatment plan](../RISK_TREATMENT_PLAN.md).
