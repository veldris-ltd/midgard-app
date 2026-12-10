# Internal audit programme

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval, and after each audit |

ISO/IEC 27001:2022 clause 9.2 and Annex A 5.35, and SOC 2 CC4.1. **No internal audit
has been held.** The first is planned below.

## Independence

An auditor never audits their own work. Veldris has two maintainers who between them
design and run most controls, so neither can audit the ISMS. The internal audit is
therefore carried out by **an auditor from outside the maintainers**: a contracted
auditor competent in ISO/IEC 27001 (for example a lead auditor qualification), who
has not designed, written or operated the controls being audited. The certification
body for a later certification audit, and the CPA firm for a SOC 2 examination, are
not used for this: a body that audits for certification cannot also act as internal
auditor or consultant.

The auditor reports to the accountable executive, not to the ISMS manager.

## Prior independent assessments

Two assessments by Veldris's assurance function are the prior independent assessment
of this ISMS and its product, and are evidence for clause 9.2 planning and for
Annex A 5.35:

- **ANUBIS** (finding ids VLD-ANB-MIDGARD-0001 to 0100), a secure code assessment;
  its findings and their correction are summarised in
  [CORRECTIVE_ACTIONS.md](CORRECTIVE_ACTIONS.md).
- **AMUN** (VLD-ASR-AMN-MIDGARD-20261204), a cryptographic, FIPS 140-3, CAVP, SOC 2
  readiness and ISO/IEC 27001 gap assessment of commit `29202d54`.

Both report sets are held internally by Veldris and are made available to an auditor
or examiner on request; they are not published in this repository. The status of
each AMUN finding is in [AMUN_REMEDIATION.md](../AMUN_REMEDIATION.md). Neither
assessment replaces an internal audit: they assessed the repository, not the
operation of a management system.

## Programme

Each audit covers a set of clauses and Annex A controls; over a three-year cycle every
clause 4 to 10 requirement and every applicable control is audited at least once.
Areas with High risks or recent nonconformities are audited every year.

| Audit | Scope | Criteria | Planned | Auditor | Status |
|---|---|---|---|---|---|
| IA-1 | Clauses 4 to 10 in full; Annex A 5.1–5.4, 5.15–5.18, 5.19–5.23, 5.24–5.28, 8.24, 8.25–8.32 | ISO/IEC 27001:2022; this ISMS's approved documents | Approval + 4 months (before stage 1) | External, to be contracted (D-06) | Not held |
| IA-2 | Annex A people and physical controls (6.x, 7.x); 5.29–5.30, 8.13–8.17; follow-up of IA-1 | As IA-1 | IA-1 + 6 months | As IA-1 | Not held |
| IA-3 | Full clause 4 to 10 cycle restarts; the remaining Annex A controls | As IA-1 | IA-1 + 12 months | As IA-1 | Not held |

## Method

1. The ISMS manager agrees the scope, criteria and dates with the auditor and tells
   the people audited.
2. The auditor samples records over the period (access reviews, pull request review
   exports, ruleset exports, advisory refreshes, incident and exercise records,
   supplier reviews, training records, risk decisions) and interviews role holders.
3. Audit testing does not disrupt in-scope systems: read-only access only, nothing run
   against the signing runner or keystores, and any test of a live forge setting
   agreed in advance (Annex A 8.34).
4. Findings are graded: major nonconformity, minor nonconformity, observation,
   opportunity for improvement.
5. The report uses the [audit report template](templates/AUDIT_REPORT_TEMPLATE.md),
   goes to the accountable executive, and is an input to the next management review.
6. Each nonconformity becomes an entry in the
   [corrective action log](CORRECTIVE_ACTIONS.md) with cause, action, owner and date.

## Records

Audit plans and reports are Internal records (they hold names and may describe open
weaknesses). They are kept by the ISMS manager outside the public repository; this
file records only that each audit was held, when and by whom (role).

| Audit | Held on | Auditor (role) | Report reference | Nonconformities |
|---|---|---|---|---|
| | | | | |
