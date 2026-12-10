# Operations

| Document control | |
|---|---|
| Owner (role) | Engineering lead |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval |

In-enclosure operational documentation for running Midgard. Everything here assumes
the sovereign posture: no cloud dependency, no telemetry or data egress (NFR-PRV-1).

| Doc | Purpose |
|-----|---------|
| [RUNBOOKS.md](RUNBOOKS.md) | Step-by-step procedures for recurring ops tasks (RB-1..RB-7). |
| [DR_PLAN.md](DR_PLAN.md) | Disaster recovery: the objectives the snapshot design supports, the restore runbook, drill cadence. |
| [BACKUP_RESTORE.md](BACKUP_RESTORE.md) | Backup/snapshot + restore for every durable store (RT-09..14). |
| [INCIDENT_RESPONSE.md](INCIDENT_RESPONSE.md) | Part A: Veldris's incident response and notification duties. Part B: severity levels, on-call, escalation and post-mortems in an enclosure. |
| [KEY_CEREMONY.md](KEY_CEREMONY.md) | The release key ceremony: held with the Dvalin app (veldris-ltd/dvalin-app); what it leaves in this repository. |
| [PKI.md](PKI.md) | CA/PKI bootstrap, cert issuance/renewal/revocation, HSM key ceremony, rotation, signing runner. |
| [templates/](templates/) | Record templates: [tabletop exercise](templates/TABLETOP_EXERCISE_RECORD.md), [restore test](templates/RESTORE_TEST_RECORD.md). |
| [UPGRADING.md](UPGRADING.md) | Moving an enclosure from an earlier build to the security release: identities, ledgers, the gateway's command line, models. |

## Tested, not just written

The DR restore procedure is exercised on every CI run by the automated drill
`admin/config/tests/dr_drill.rs`: it simulates total node/disk loss and follows the
restore steps against one real KMS-sealed durable store, in one process with a seeded
software trust root, asserting that every commit up to the snapshot is recovered and
that a tampered backup fails closed. Every durable store shares the same `SealedJournal`
primitive, so the store-level result carries across them. It is not a restore of a
deployed stack and measures no deployment's RTO: no such restore has been recorded yet
([DR_PLAN.md](DR_PLAN.md), "Drill cadence").

Some runbook steps rely on controls that exist only as libraries; each is marked *Not
yet available in a deployment* with an interim procedure ([RUNBOOKS.md](RUNBOOKS.md)).

## Observability inputs

All runbooks read from the in-enclosure telemetry stack (`services/telemetry`, RT-33):
`GET /api/v1/health` (liveness), `GET /api/v1/ready` (readiness), `GET /metrics`
(Prometheus text incl. `slo_breaching`), structured JSON logs correlated by `trace_id`,
and buffered traces. Nothing is pushed out; a scraper/collector inside the enclosure
pulls it.
