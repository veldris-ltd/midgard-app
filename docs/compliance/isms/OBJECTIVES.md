# Information security objectives

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | At each management review |

ISO/IEC 27001:2022 clause 6.2. Each objective is measurable, has an owner role and a
target date counted from approval of this document ("A" below), and is reported at
each management review. No objective has been measured yet: the "Last measured"
column is empty until the first measurement is recorded.

| # | Objective | Measure | Target | Owner (role) | By | Last measured |
|---|---|---|---|---|---|---|
| O-1 | Every change to the release path is independently reviewed | Share of merged pull requests into `main` and `dev` whose approver differs from the author, from the quarterly export ([CHANGE_APPROVAL.md](../../dev/CHANGE_APPROVAL.md)) | 100 % each quarter | Engineering lead | A + 3 months, then quarterly | |
| O-2 | Every commit on the release path is signed by a listed person | Commits reaching `main`/`dev` that fail `tools/ci/verify-commits.sh` | 0 | Engineering lead | Continuous | |
| O-3 | Known vulnerabilities are not shipped | Releases whose gate scan found a critical or high advisory without a dated exception | 0 per release | Engineering lead | Each release | |
| O-4 | Advisory data is fresh | Days since the RustSec and npm snapshots were taken, at each weekly check | ≤ 14 days; never past the 30-day warning | Engineering lead | Weekly | |
| O-5 | Vulnerability reports are answered on time | Reports acknowledged within 1 working day and assessed within 5, as `SECURITY.md` promises | 100 % | Incident manager | Each report | |
| O-6 | Access stays current | Quarterly access reviews completed and recorded; leavers' access removed within 1 working day | 4 reviews a year; 100 % | Security officer | A + 3 months | |
| O-7 | People know the rules | Staff and contractors in scope who have acknowledged the policies and completed training in the last 12 months | 100 % | ISMS manager | A + 2 months | |
| O-8 | Incident readiness is tested | Tabletop exercises held and recorded | ≥ 2 a year | Security officer | First by A + 3 months | |
| O-9 | Recovery works | Key backup unlock test and repository restore test recorded | ≥ 1 a year each | Security officer | A + 6 months | |
| O-10 | Suppliers are assessed | Register entries with an assurance review dated within 12 months | 100 % | ISMS manager | A + 6 months | |
| O-11 | Corrective actions close | Corrective actions past their due date | 0 at each management review | ISMS manager | Each review | |
| O-12 | Claims stay honest | Public documents failing `tools/ci/claims.sh --check --strict` or `tools/ci/validation-claims.sh` on `main` | 0 | Engineering lead | Continuous | |
| O-13 | Product risk is owned | Rows of the residual-risk register with an owner and a dated decision | 100 % | ISMS manager | A + 3 months | |

## Plans

How each objective is reached is in the [risk treatment plan](RISK_TREATMENT_PLAN.md).
Results are reported to the management review using the inputs list in
[MANAGEMENT_REVIEW.md](MANAGEMENT_REVIEW.md).
