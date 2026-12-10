# Incident Response & On-Call

| Document control | |
|---|---|
| Owner (role) | Security officer |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval, and after every Sev-1 incident or exercise |

Two procedures in one document:

- **Part A** is Veldris's own incident response for the development, build, signing
  and release of Midgard, inside the [ISMS scope](../compliance/isms/ISMS_SCOPE.md),
  under the [incident management policy](../compliance/isms/policies/INCIDENT_MANAGEMENT.md).
- **Part B** is guidance for the operator of a Midgard enclosure, who runs incident
  response for their own deployment. Veldris does not operate deployments.

**No incident has been handled under this procedure and no exercise has been held.**
The role holders and rota below are unassigned until the accountable executive
assigns them ([ROLES.md](../compliance/isms/ROLES.md), owner decision D-15).

---

# Part A — Veldris incident response

## What counts

Any event that threatens the confidentiality, integrity or availability of what is in
scope, including:

- a suspected compromise of a signing key, the signing runner, a FIDO2 token or a
  maintainer's forge account or endpoint;
- an unexpected tag, release, commit, ruleset change or signer-list change;
- a secret committed or leaked;
- a vulnerability in a released Midgard, reported through `SECURITY.md` or found
  internally;
- a personal-data breach (published samples, vulnerability reporters' details, staff
  records);
- loss of a supplier service that stops releases (see also the
  [business continuity plan](../compliance/isms/BUSINESS_CONTINUITY_PLAN.md)).

## Roles and rota

| Role | Does | Holder | Deputy |
|---|---|---|---|
| **Incident manager** | Owns the incident from report to closure; decides severity; keeps the incident record; makes the notifications below or has them made | *to assign* | *to assign* |
| **Security officer** | Containment of anything touching keys, signing, access or the release chain; evidence preservation; revokes and rotates | *to assign* | *to assign* |
| **Engineering lead** | Fixes, reviews and releases the code change; checks the pipelines | *to assign* | *to assign* |
| **Data protection lead** | Decides whether a personal-data breach is reportable; notifies the ICO and the people affected | *to assign* | *to assign* |
| **Accountable executive** | Approves customer and public statements; decides on Sev-1 business matters; invokes the continuity plan | *to assign* | *to assign* |

With two maintainers one person will hold several roles. The rota is: the incident
manager is reachable on working days; outside them, best effort, with the deputy as
backup. **There is no 24×7 cover**; customers are told so in the support terms.

| Week starting | Incident manager | Deputy |
|---|---|---|
| *to be filled weekly once roles are assigned* | | |

**Contact route.** Reports from outside: `security@veldris.io` (PGP key published as
`SECURITY.md` says). Inside Veldris: the incident manager directly, by the channel the
rota names; the report is copied into the incident record.

## Severity and response times

| Sev | Definition | Examples | Acknowledge | Contain or decide |
|-----|------------|----------|-------------|-------------------|
| **Sev-1** | Integrity of the release chain or a key in doubt; a released version is being exploited; a reportable personal-data breach | Signing key or runner compromise; a tag or release not made by a release manager; malicious change merged; exploited vulnerability | 1 hour in working hours; next working morning otherwise | Releases stopped at once; containment within 4 hours of acknowledgement |
| **Sev-2** | A serious weakness with no sign of exploitation; a secret exposed; a supplier outage that stops releases | High or critical vulnerability reported; a token committed and pushed; forge unavailable | 1 working day (as `SECURITY.md`) | Assessment within 5 working days (as `SECURITY.md`) |
| **Sev-3** | Minor weakness or near miss | Low-severity report; a lost but encrypted device with no keys | 1 working day | Next planned release |

## Workflow

1. **Report and record.** Open an incident record (who reported, when Veldris became
   aware, what is known). The awareness time starts the notification clocks below.
2. **Triage.** The incident manager sets severity and decides whether it is an
   incident (A.5.25), records why, and pages the security officer for Sev-1 and for
   anything touching keys, signing or access.
3. **Contain.** For the release chain: stop releases (do not push tags; disable the
   signing runner); revoke tokens, sessions and keys suspected exposed; remove a
   compromised key from `deploy/trust/` by a signed, reviewed commit. For a secret:
   revoke it first, then remove it from history if needed.
4. **Preserve evidence** before changing anything that holds it: export the forge
   audit log, the affected workflow runs and the signing runner's logs; copy affected
   files with their hashes; note who handled each item and when (A.5.28).
5. **Notify** as the table below requires. Each notification, and each decision not
   to notify, is recorded with its time and reason.
6. **Eradicate and recover.** Fix, review, release; replace keys in a recorded
   ceremony; publish an advisory under `SECURITY.md`'s coordinated disclosure.
7. **Close and learn.** Post-incident review for every Sev-1 and Sev-2 within 3
   working days of closure (template below); actions into the
   [corrective action log](../compliance/isms/CORRECTIVE_ACTIONS.md).

## Notification criteria and time limits

The clocks run from when Veldris becomes aware of the incident (step 1). Where two
duties apply, the shorter limit wins.

| To | When | Time limit | Who decides and sends | Notes |
|---|---|---|---|---|
| **Information Commissioner's Office (ICO)** | A personal-data breach for which Veldris is controller, unless it is unlikely to result in a risk to people's rights and freedoms (UK GDPR Article 33) | Without undue delay and **within 72 hours** of becoming aware; if not all facts are known, report what is known and add to it | Data protection lead | Every breach, reportable or not, is recorded with its facts, effects and remedial action (Article 33(5)) |
| **People whose personal data is affected** | The breach is likely to result in a **high** risk to them (Article 34) | Without undue delay | Data protection lead | In clear language: what happened, likely consequences, what is done, a contact |
| **Customers and operators** (proposed, owner decision D-22) | A compromise of a release signing key, the signing runner or a published release; a vulnerability in a released version being exploited | **Within 24 hours** of confirmation | Incident manager; statement approved by the accountable executive | Tell them what to check, which anchors or versions are affected and what to do now |
| **Customers and operators** (proposed, D-22) | A high or critical vulnerability in a released version, not known to be exploited | Advance notice before public disclosure, in the coordinated disclosure period of `SECURITY.md` | Incident manager | With the fixed version or mitigation |
| **Contractual parties** | Whatever a customer or supplier contract requires (for example a defence customer's security conditions) | The contract's limit | Incident manager, after checking the contract at triage | Contracts are to be listed for this check; none is recorded yet |
| **NCSC** | A significant incident (for example a compromise of the release chain that could reach customers' systems) | Voluntary; as soon as practicable | Accountable executive | Through the NCSC's incident reporting service |
| **Supplier** | The supplier's service is the source or is affected | As soon as practicable | Security officer | Under the supplier's terms |
| **The reporter** of a vulnerability | Any report | As `SECURITY.md`: acknowledge in 1 working day, assess in 5 | Incident manager | |
| **Law enforcement** | Criminal activity suspected | When advised by the accountable executive | Accountable executive | |

## Exercises

The plan is exercised by **tabletop at least every six months**, with a scenario that
tests a notification clock. Each exercise is recorded with the
[tabletop exercise record](templates/TABLETOP_EXERCISE_RECORD.md).

| Exercise | Scenario | Planned | Held | Record |
|---|---|---|---|---|
| TT-1 | Signing key suspected exposed on the signing runner; a customer asks if the last release is genuine | Approval + 3 months | Not held | |
| TT-2 | A vulnerability reporter's email reveals that a published sample file still holds personal data of identifiable people | TT-1 + 6 months | Not held | |
| TT-3 | Forge account of a maintainer taken over; an unexpected ruleset change | TT-2 + 6 months | Not held | |

---

# Part B — In an enclosure (for the operator)

In-enclosure, sovereign incident handling: everything below runs inside the customer
enclosure, and the operator runs it. Signals come from the local telemetry stack
(RT-33) — `/metrics`, `/api/v1/ready`, structured logs — never from an external APM.
The operator is the controller of the personal data in their deployment and makes
their own regulatory notifications; Veldris's support for an operator's incident is
covered by part A when the cause may be in Midgard itself.

## Severity levels

| Sev | Definition | Examples | Page |
|-----|------------|----------|------|
| **Sev-1** | Platform down or integrity/security compromise | enclosure unreachable, audit-chain verification fails, suspected key compromise, misuse of host or administrator access | immediate, 24×7 |
| **Sev-2** | Major degradation or SLO breach | availability SLO breaching (`slo_breaching{...} 1`), a subsystem `/ready` = 503, first-token SLO breach | immediate, business hours + on-call |
| **Sev-3** | Minor / single-tenant / no SLO impact | elevated latency within budget, non-critical component flapping | next business day |

## On-call roster & escalation

The operator names the people behind each role; Veldris cannot.

- **Primary on-call SRE** — owns triage and the runbooks. First responder for all Sevs.
- **Secondary SRE** — backup; paged if primary does not ack within **10 min**.
- **Duty Security Officer (SO)** — paged for **any** Sev-1, and for anything touching
  key custody, audit integrity, emergency access, or DR (trust-root recovery is SO-gated).
- **Engineering lead** — escalation for a Sev-1 unresolved after **60 min**, or any
  incident needing a code change.

Escalation ladder: Primary → (10 min no-ack) Secondary → (60 min unresolved, Sev-1) Eng
lead. The **SO is a parallel page, not a ladder rung**: they are always in the loop for
Sev-1 and security-relevant events. Paging is the operator's own tooling: Midgard
ships no alert rules or alert routing yet (AMN-SOC-007).

## Response workflow

1. **Acknowledge** the page (within the SLA above) and open an incident channel.
2. **Assess & classify** severity from telemetry: `/api/v1/ready` per service,
   `/metrics` (`slo_breaching`, error counters), recent structured logs (filter by
   `trace_id` to follow one request end-to-end).
3. **Stabilise** using the matching runbook ([RUNBOOKS.md](RUNBOOKS.md)); for data/node
   loss follow the [DR_PLAN.md](DR_PLAN.md) restore runbook.
4. **Communicate** status on the incident channel at a cadence matched to severity
   (Sev-1: every 30 min).
5. **Resolve**: confirm `/ready` healthy and the breaching SLO recovered in `/metrics`;
   downgrade/close.
6. **Post-mortem** (blameless), required for every Sev-1/2 within 3 business days.

## Guardrails during an incident

- **Two people for high-risk changes.** *Not yet available in a deployment:* the
  guarded-action orchestrator (RT-31), which would make a high-risk configuration
  change a simulated, dual-approved, single-use-token transaction, is a tested library
  that no running service uses (claims ledger `admin-guarded-actions`: reference). In a
  deployment today dual control is enforced by the software only for principal
  enrolment (`dual-control-enrolment`: operable). **Interim procedure:** a change to
  deployment configuration (compose files and `.env`, Helm values, files in a state
  directory, trust files) during an incident is made by one operator while a second
  watches and agrees, and both record in the incident record what was changed, when,
  and the file's hash before and after.
- **Emergency access.** *Not yet available in a deployment:* break-glass (RT-32), a
  scoped, time-boxed, alerted and reviewed elevation, is a tested library; the admin
  console that would drive it runs on fixture data (claims ledger `break-glass`:
  reference). **Interim procedure:** emergency access is host or cluster administrator
  access, held by named operators; it is used only with a second person present,
  recorded in the incident record with start and end times and what was done, and
  any credential used is rotated afterwards. The security officer reviews every use
  within one working day.
- **No egress.** Do not exfiltrate logs/metrics/traces for "external analysis" — that
  violates NFR-PRV-1. All investigation is in-enclosure.
- **Audit everything.** The services seal edge admission, object-fabric calls and
  administrator enrolment into their signed ledgers; host-level actions, configuration
  edits and emergency access are not in any ledger, so the incident record is their
  audit trail. The post-mortem reads the ledgers and the incident record, not memory.

## Post-mortem template (minimum)

Used for part A and part B.

- Timeline (from the ledgers, the forge audit log and the incident record, not
  recollection).
- Severity, detection source, time-to-ack, time-to-resolve.
- Notifications made or decided against, with times (part A).
- RPO/RTO achieved (for DR incidents) vs the stated objectives.
- Root cause, contributing factors.
- Action items with owners + due dates; at least one must be a **test or runbook
  improvement** that would have caught or shortened this incident.
