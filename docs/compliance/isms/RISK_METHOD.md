# Risk assessment and treatment method

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval |

ISO/IEC 27001:2022 clauses 6.1.2, 6.1.3 and 8.2, and SOC 2 CC3.1 to CC3.4. One
method for two registers kept in one file,
[`RESIDUAL_RISK_REGISTER.md`](../RESIDUAL_RISK_REGISTER.md):

- **Product risks**: the rows under the SAD headings, the design's own residual risks,
  graded against the implementation (MITIGATED, PARTIAL, ACCEPTED, OPEN).
- **Organisational risks**: the section "Organisational risks (ISMS)", risks to
  Veldris's development, build, signing and release (ORG-nn).

## 1. Identify

Risks are identified from: the threat model (`docs/security/THREAT_MODEL.md`), the
product design documents, assessments (internal audit, independent assessments),
incidents and near misses, supplier changes, the Annex A controls in the
[Statement of Applicability](STATEMENT_OF_APPLICABILITY.md), and changes to the
business. Each risk names the asset, the threat and the weakness.

## 2. Analyse

**Likelihood** that the risk is realised within 12 months, with current controls:

| Score | Level | Meaning |
|---|---|---|
| 1 | Rare | Not expected; would need several independent failures |
| 2 | Unlikely | Could happen; no known instance in comparable projects |
| 3 | Possible | Has happened in comparable projects |
| 4 | Likely | Expected at least once a year |
| 5 | Almost certain | Expected several times a year, or already happening |

**Impact** if it is realised, taking the worst of the four columns:

| Score | Level | Customers and releases | Legal and regulatory | Reputation | Recovery |
|---|---|---|---|---|---|
| 1 | Negligible | No effect on a release or a customer | None | None outside Veldris | Hours |
| 2 | Minor | A release delayed; no integrity effect | A note in a record | A private complaint | Days |
| 3 | Moderate | A release withdrawn, or a fix late against `SECURITY.md` | A reportable personal-data breach with low risk to people | Public criticism | Weeks |
| 4 | Major | A compromised or mis-signed release reaches customers; a key must be revoked | A breach with risk to people; a contractual breach | Loss of a customer or accreditor's trust | Months |
| 5 | Severe | Customers' enclosures are compromised through Midgard | Enforcement action; litigation | Loss of the market | Not recoverable |

**Risk score** = likelihood × impact.

| Score | Rating |
|---|---|
| 15–25 | **High** |
| 8–14 | **Medium** |
| 1–7 | **Low** |

The product register's existing `Sev` column (High, Med, Low) is the design's
severity, which is close to impact. Until a product row is re-scored, its rating is
read as its `Sev`; re-scoring every row with likelihood and impact is action RTP-02 in
the [treatment plan](RISK_TREATMENT_PLAN.md).

## 3. Evaluate: risk acceptance criteria

| Rating | Treatment required | Who may accept the residual |
|---|---|---|
| High | Treat. Acceptance only for a stated period, at most 12 months, with a compensating control | Accountable executive, recorded with name and date |
| Medium | Treat, or accept with a compensating control | Risk owner, with the ISMS manager's agreement |
| Low | Accept, or treat where cheap | Risk owner |

Nobody accepts a risk to a control they operate alone: where the risk owner and the
person who runs the control are the same person, the accountable executive accepts.
An acceptance has an expiry; on expiry the risk is re-assessed.

## 4. Treat

Options: **modify** (add or improve a control), **avoid** (stop the activity),
**share** (transfer to a supplier or insurer, the risk staying owned) or **retain**
(accept, within the criteria above). The chosen controls are compared with
Annex A; any control needed that is not in Annex A is added to the Statement of
Applicability. Each treatment is an entry in the
[risk treatment plan](RISK_TREATMENT_PLAN.md) with an owner and a date.

## 5. Record

Each risk records: id or name, owner (role), likelihood, impact, rating, treatment
decision, decision date, who accepted and until when. For product rows, which other
work also edits, these fields are kept in the table "Ownership and decisions, product
rows" at the end of the register, keyed by section and risk name, so the rows' own
text is not rewritten.

A decision date is filled only when the decision is actually made by the person
entitled to make it. An empty decision date means **no decision yet**.

## 6. Review

The registers are reviewed at least every six months, before each release candidate
or release, after any Sev-1 incident, and whenever a trust boundary, a supplier or
the scope changes. Each review is recorded in the register's review log.
