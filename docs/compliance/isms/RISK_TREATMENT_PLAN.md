# Risk treatment plan

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | At each management review, and when the register changes |

ISO/IEC 27001:2022 clauses 6.1.3 and 8.3. The treatments chosen for the risks in the
[residual-risk register](../RESIDUAL_RISK_REGISTER.md), by the
[risk method](RISK_METHOD.md). Target dates count from the approval of this plan
("A"); none has started unless the Status column says so. Risk owners approve the
plan for their risks, and the accountable executive approves the residual risks it
leaves (clause 6.1.3 f).

## Organisational treatments

| # | Treatment | Risks | Annex A | Owner (role) | Target | Status |
|---|---|---|---|---|---|---|
| RTP-01 | Approve the ISMS documents in [README.md](README.md), the owner decisions D-01 to D-05, and publish the approved versions | ORG-01 | 5.1, 5.2, 5.4 | Accountable executive | A | Drafted 2026-12-10 |
| RTP-02 | Re-score every product row by likelihood and impact; record owner, treatment and acceptance for each (the ownership table in the register), and decide the ACCEPTED rows (D-09) | All product rows | 5.7, 8.8 | ISMS manager | A + 3 months | Ownership table drafted; no row scored |
| RTP-03 | Policies acknowledged and security training completed by everyone in scope; yearly thereafter | ORG-01, ORG-16 | 6.3, 5.10 | ISMS manager | A + 2 months | Template only |
| RTP-04 | First internal audit by an independent auditor, then the first management review | ORG-01 | 5.35, 5.36 | ISMS manager | Audit A + 4 months; review A + 5 months | Programme drafted; nothing held |
| RTP-05 | Asset register of endpoints, tokens and media with owner and encryption status; endpoint standard checked on each | ORG-04, ORG-11 | 5.9, 7.9, 7.10, 8.1 | Security officer | A + 2 months | Not started |
| RTP-06 | Forge settings: MFA required for the organisation, secret scanning with push protection, private vulnerability reporting, rules applying to administrators; settings exported as evidence (D-16) | ORG-04, ORG-08, ORG-10, ORG-12 | 5.23, 8.4, 8.5 | Security officer | A + 1 month | Not started |
| RTP-07 | Retire the shared commit signing key; one key per person (D-12) | ORG-05 | 5.16, 5.17 | Security officer | A + 1 month | Not started |
| RTP-08 | Signing runner: hardening baseline, access list, log review; decide the hardware custody route (D-14) | ORG-06 | 8.9, 8.24, 8.15 | Security officer | A + 3 months | Not started |
| RTP-09 | Supplier assurance reviews for every register entry | ORG-07 | 5.19–5.23 | ISMS manager | A + 6 months | Register drafted 2026-12-10; no review held |
| RTP-10 | Second release-tag signer added in a ceremony, or the deputy procedure approved (D-11); a third reviewer or emergency route for code review | ORG-02, ORG-03 | 5.3, 5.30 | Release manager | A + 3 months | Deputy procedure drafted |
| RTP-11 | Weekly review of the forge audit log and signing runner logs, recorded | ORG-12, ORG-13 | 8.15, 8.16 | Security officer | A + 1 month | Not started |
| RTP-12 | Name the incident rota; first tabletop exercise | ORG-13 | 5.24, 5.26 | Security officer | A + 3 months | Template and schedule drafted; no exercise held |
| RTP-13 | Reviewed upgrade of the Rust toolchain, under the toolchain policy | ORG-14 | 8.8, 8.9 | Engineering lead | A + 3 months | Policy drafted; decision to stay on 1.82.0 proposed |
| RTP-14 | Quarterly export of pull request reviews and of the rulesets, committed as evidence | ORG-02, ORG-12 | 8.32, 5.3 | Engineering lead | First quarter after A | Script `tools/ci/pr-reviews.sh` written; not yet run against the forge |
| RTP-15 | Yearly restore tests: key backups and repository; a deployment-level restore test of the product (AMN-SOC-005) | ORG-06 | 8.13, 5.30 | Security officer | A + 6 months | Record template drafted; none held |
| RTP-16 | Data protection decision on the published samples, and the files made to match (D-10) | ORG-09 | 5.34, 8.33 | Data protection lead | A + 1 month | Not started |
| RTP-17 | People controls: screening, terms, confidentiality agreements and leaver checks applied to everyone in scope and recorded | ORG-01 | 6.1–6.6 | Accountable executive | A + 3 months | Procedures drafted |

## Product treatments

The product rows are treated by the `RF-*` item each row names in the
[completion plan](../../dev/markdown/SAD_09_Completion_Plan.md), and the findings of
the prior independent assessment by the work tracked in
[AMUN_REMEDIATION.md](../AMUN_REMEDIATION.md). The owner and proposed treatment of
each row are in the register's ownership table.

## Residual risk after treatment

The plan leaves the residuals stated in each row. The accountable executive's
approval of those residuals is recorded here:

| Role | Name | Decision | Date |
|---|---|---|---|
| Accountable executive | | | |
