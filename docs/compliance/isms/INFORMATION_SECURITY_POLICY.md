# Information security policy

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval |

This is the top-level policy that ISO/IEC 27001:2022 clause 5.2 and Annex A 5.1
require. It applies to everything inside the [ISMS scope](ISMS_SCOPE.md). It is a
draft: until the accountable executive approves it, it states intent and binds no one.

## Purpose

Veldris builds and releases Midgard, a platform its customers trust with sensitive
information. Customers can trust the product only if they can trust how it is made.
This policy commits Veldris to protect the confidentiality, integrity and availability
of the information it uses to design, build, sign and release Midgard, and to say
honestly what the product does and does not do.

## Commitments

Veldris's top management commits to:

1. **Meet requirements.** Satisfy the information security requirements of customers,
   law and regulation (including UK GDPR) and contracts, and the requirements of this
   ISMS.
2. **Manage risk.** Assess information security risk by the
   [risk method](RISK_METHOD.md), treat it, and accept residual risk only at the level
   of authority that method sets.
3. **Set and measure objectives.** Keep the [objectives](OBJECTIVES.md), measure them
   and review them at each management review.
4. **Protect the release chain.** Every change to Midgard is signed and reviewed by
   someone other than its author; every release is built reproducibly, signed with
   keys held apart from development, and verifiable by its recipient.
5. **Say what is true.** No public statement claims a capability, certification or
   validation that Veldris does not hold. The claims ledger
   ([CLAIMS.md](../CLAIMS.md)) is the source for product capability statements.
6. **Provide resources.** Give the ISMS the people, time and tools it needs, and
   assign the roles in [ROLES.md](ROLES.md).
7. **Improve continually.** Act on internal audit results, incidents, assessments and
   management review, and record corrective actions
   ([CORRECTIVE_ACTIONS.md](CORRECTIVE_ACTIONS.md)).

## Topic policies

The topic policies below sit under this policy. Each has its own owner and review
date.

| Policy | Annex A controls chiefly served |
|---|---|
| [Access control](policies/ACCESS_CONTROL.md) | 5.15–5.18, 8.2–8.5 |
| [Cryptography and key management](policies/CRYPTOGRAPHY_AND_KEY_MANAGEMENT.md) | 8.24, 5.17 |
| [Acceptable use](policies/ACCEPTABLE_USE.md) | 5.10, 5.11, 6.7, 7.7, 7.9, 8.1 |
| [Supplier security](policies/SUPPLIER_SECURITY.md) | 5.19–5.23 |
| [Secure development](policies/SECURE_DEVELOPMENT.md) | 5.8, 8.4, 8.25–8.33 |
| [Incident management](policies/INCIDENT_MANAGEMENT.md) | 5.24–5.28, 6.8 |
| [Backup](policies/BACKUP.md) | 8.13, 5.29, 5.30 |
| [Information transfer](policies/INFORMATION_TRANSFER.md) | 5.12–5.14, 5.34, 8.33 |
| [Logging and monitoring](policies/LOGGING_AND_MONITORING.md) | 8.15–8.17 |

## Responsibilities

- The **accountable executive** owns this policy, approves the ISMS documents listed
  in the [index](README.md) and chairs management review.
- The **ISMS manager** runs the ISMS day to day: document control, the risk register,
  the audit programme and the corrective action log.
- **Everyone in scope** reads this policy and the acceptable use policy, acknowledges
  them ([training and acknowledgement record](templates/TRAINING_AND_ACKNOWLEDGEMENT_RECORD.md)),
  and reports security events as the incident management policy says.

Roles are described in [ROLES.md](ROLES.md); in an organisation of this size one
person holds several, and that document says how independence is kept.

## Compliance and exceptions

Breaches of this policy are handled under the
[screening and disciplinary process](SCREENING_AND_DISCIPLINARY.md). An exception to
any ISMS policy is a risk decision: it is recorded in the
[residual-risk register](../RESIDUAL_RISK_REGISTER.md#organisational-risks-isms) with
an owner and an expiry, and accepted at the level the risk method requires.

## Communication

This policy is published in the repository, which is public, so customers and
interested parties can read it. New joiners receive it at induction
([JOINER_MOVER_LEAVER.md](JOINER_MOVER_LEAVER.md)).

## Approval

| Role | Name | Decision | Date |
|---|---|---|---|
| Accountable executive | | | |
