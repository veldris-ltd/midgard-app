# Information security management system (ISMS)

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | With the documents it lists |

The organisational half of Veldris's management system for Midgard, drawn up against
ISO/IEC 27001:2022 and the SOC 2 Trust Services Criteria (Security) in response to the
AMUN assessment's ISO/IEC 27001 and SOC 2 findings (AMN-ISO-001 to 004 and 006,
AMN-SOC-001, 005, 008, 010, 011 and 013; status in
[AMUN_REMEDIATION.md](../AMUN_REMEDIATION.md)).

**Everything here is a draft.** No document is approved, no role is assigned, no
internal audit or management review has been held, no training, exercise or supplier
review has taken place, and no risk decision has been made. Templates say so on their
first line. The owner decisions that must come first are in
[OWNER_DECISIONS.md](OWNER_DECISIONS.md).

## Documents

| Document | Purpose | ISO/IEC 27001:2022 | SOC 2 |
|---|---|---|---|
| [ISMS_SCOPE.md](ISMS_SCOPE.md) | Scope, context, interested parties | 4.1–4.3 | System description |
| [INFORMATION_SECURITY_POLICY.md](INFORMATION_SECURITY_POLICY.md) | Top-level policy | 5.1, 5.2, A.5.1 | CC1.1, CC2.2, CC5.3 |
| [policies/](policies/) | Nine topic policies: [access control](policies/ACCESS_CONTROL.md), [cryptography and key management](policies/CRYPTOGRAPHY_AND_KEY_MANAGEMENT.md), [acceptable use](policies/ACCEPTABLE_USE.md), [supplier security](policies/SUPPLIER_SECURITY.md), [secure development](policies/SECURE_DEVELOPMENT.md), [incident management](policies/INCIDENT_MANAGEMENT.md), [backup](policies/BACKUP.md), [information transfer](policies/INFORMATION_TRANSFER.md), [logging and monitoring](policies/LOGGING_AND_MONITORING.md) | A.5.1 and the controls each names | CC5.3 |
| [OBJECTIVES.md](OBJECTIVES.md) | Measurable objectives, owners | 6.2 | CC3.1 |
| [ROLES.md](ROLES.md) | Organisation, roles, assignment register | 5.3, A.5.2–A.5.4 | CC1.3–CC1.5 |
| [STAFF_CODE_OF_CONDUCT.md](STAFF_CODE_OF_CONDUCT.md) | Conduct and conflicts of interest | A.6.2 | CC1.1 |
| [JOINER_MOVER_LEAVER.md](JOINER_MOVER_LEAVER.md) | Access on joining, moving and leaving | A.5.11, A.5.16, A.5.18, A.6.5 | CC6.2, CC6.3 |
| [SCREENING_AND_DISCIPLINARY.md](SCREENING_AND_DISCIPLINARY.md) | Screening, terms, disciplinary process | A.6.1, A.6.2, A.6.4 | CC1.4, CC1.5 |
| [RISK_METHOD.md](RISK_METHOD.md) | Risk assessment and treatment method, acceptance criteria | 6.1.2, 8.2 | CC3.1–CC3.4 |
| [Residual-risk register](../RESIDUAL_RISK_REGISTER.md) | Product and organisational risks, owners, decisions | 6.1.2, 8.2 | CC3.2 |
| [RISK_TREATMENT_PLAN.md](RISK_TREATMENT_PLAN.md) | Treatments, owners, dates | 6.1.3, 8.3 | CC3.2, CC5.1 |
| [STATEMENT_OF_APPLICABILITY.md](STATEMENT_OF_APPLICABILITY.md) | All 93 Annex A controls | 6.1.3 d) | — |
| [SUPPLIER_REGISTER.md](SUPPLIER_REGISTER.md) | Suppliers, assurance, carve-out or inclusive, CUECs | A.5.19–A.5.23 | CC9.2 |
| [BUSINESS_CONTINUITY_PLAN.md](BUSINESS_CONTINUITY_PLAN.md) | Continuity of fixing, signing and releasing | A.5.29, A.5.30 | CC9.1 |
| [INTERNAL_AUDIT_PROGRAMME.md](INTERNAL_AUDIT_PROGRAMME.md) | Audit programme, independence, prior assessments | 9.2, A.5.35 | CC4.1 |
| [MANAGEMENT_REVIEW.md](MANAGEMENT_REVIEW.md) | Management review procedure and inputs | 9.3 | CC1.2, CC4.2 |
| [CORRECTIVE_ACTIONS.md](CORRECTIVE_ACTIONS.md) | Corrective action log | 10.2 | CC4.2 |
| [OWNER_DECISIONS.md](OWNER_DECISIONS.md) | Decisions required of the owner | — | — |
| [templates/](templates/) | [Audit report](templates/AUDIT_REPORT_TEMPLATE.md), [management review minutes](templates/MANAGEMENT_REVIEW_MINUTES_TEMPLATE.md), [training and acknowledgement record](templates/TRAINING_AND_ACKNOWLEDGEMENT_RECORD.md) | 7.2, 7.3, 9.2, 9.3 | CC1.4, CC2.2 |

Related documents elsewhere:

| Document | Purpose |
|---|---|
| [`docs/ops/INCIDENT_RESPONSE.md`](../../ops/INCIDENT_RESPONSE.md) | Incident procedure (part A: Veldris; part B: in an enclosure), notification, exercises |
| [`docs/ops/DR_PLAN.md`](../../ops/DR_PLAN.md) | Product disaster recovery, restated objectives |
| [`docs/ops/templates/`](../../ops/templates/) | Tabletop exercise and restore test record templates |
| [`docs/dev/CHANGE_APPROVAL.md`](../../dev/CHANGE_APPROVAL.md) | Release-tag deputy and quarterly review export procedures |
| [`docs/dev/TOOLCHAIN_POLICY.md`](../../dev/TOOLCHAIN_POLICY.md) | Rust toolchain update policy |
| [`COMPLIANCE_MATRIX.md`](../COMPLIANCE_MATRIX.md) | Product controls mapped to Annex A (2022) and the Trust Services Criteria |

## Document control

Every document under `docs/ops` and `docs/compliance` that is not generated opens with
a document control table: owner (role), approver (role), version, status, approval
date and next review. The generated or coordinator-maintained files are exempt and
say so themselves: `NUMBERS.md`, `CLAIMS.md`, `GA_READINESS.md`, `AMUN_REMEDIATION.md`,
`gate-runs/` and `evidence/`.

- **Version** starts at 0.1 for a draft; approval makes it 1.0; each approved change
  raises it.
- **Status** is one of *Draft — awaiting approval*, *Approved*, *Superseded*, or for a
  record of an event, *Record*.
- **Approval date** is filled only by, or on the instruction of, the approver.
- Git history is the change history; a change of substance to an approved document
  goes through a pull request reviewed by its owner.

Records that hold personal data or describe open weaknesses (audit reports, minutes,
training records, supplier reviews with contract detail) are Internal: they are kept
outside this public repository, and the documents here record only that they exist.
