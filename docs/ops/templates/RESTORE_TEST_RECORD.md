# Restore test record — TEMPLATE

> **Template. No restore of a deployed stack has been recorded.** The automated drill
> (`admin/config/tests/dr_drill.rs`) runs in CI on every change; this record is for
> what it does not cover: a timed restore of a deployed stack, and the yearly tests
> of Veldris's own key and repository backups ([backup policy](../../compliance/isms/policies/BACKUP.md)).
> Keep each completed record with the deployment's or Veldris's records; a record of
> a Veldris test may be committed under `docs/ops/` once it holds no personal data and
> no secret.

| Document control | |
|---|---|
| Owner (role) | Security officer |
| Version | 0.1 (template) |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | With `docs/ops/DR_PLAN.md` |

## 1. Test

| | |
|---|---|
| Test id and date | |
| Kind | Deployed-stack restore (DR game-day) / key backup unlock / repository restore |
| Stack | compose (`mg-install`) / Helm / other: |
| Midgard version or commit | |
| Performed by (name, role) | |
| Witness (name, role) | |
| Plan followed | `docs/ops/DR_PLAN.md` "Restore runbook" at commit: |

## 2. Backup used

| Store or item | Snapshot id and time | Taken by | Verified when taken? |
|---|---|---|---|
| | | | |

## 3. Timings (the RTO clock)

| Step (DR_PLAN.md restore runbook) | Started | Finished | Notes |
|---|---|---|---|
| 1 Declare | | | |
| 3 Provision replacement | | | |
| 4 Recover trust root (`mg-admin keystore verify`) | | | |
| 5 Retrieve backups | | | |
| 6 Boot the stores (replay and re-verify) | | | |
| 7 Verify recovery (`/api/v1/ready`) | | | |
| 9 Resume traffic | | | |
| **Total (RTO achieved)** | | | Objective: |

## 4. Data loss (RPO achieved)

| | |
|---|---|
| Time of the simulated failure | |
| Time of the last snapshot restored | |
| **RPO achieved** (difference) | Objective: |
| Records written after the snapshot and lost, as expected | |

## 5. Result

| Check | Pass / fail | Evidence |
|---|---|---|
| Every store opened and re-verified its chain | | |
| Each store's head matched its snapshot checkpoint | | |
| A deliberately tampered copy was refused (optional) | | |
| Objectives met | | |

Deviations from the runbook, and corrective actions (with ids in the
[corrective action log](../../compliance/isms/CORRECTIVE_ACTIONS.md)):

## 6. Sign-off

| Role | Name | Date |
|---|---|---|
| Performed by | | |
| Witness | | |
