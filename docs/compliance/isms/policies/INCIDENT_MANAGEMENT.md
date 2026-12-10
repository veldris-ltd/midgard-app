# Incident management policy

| Document control | |
|---|---|
| Owner (role) | Security officer |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval, and after every Sev-1 incident or exercise |

Serves ISO/IEC 27001:2022 Annex A 5.24 to 5.28 and 6.8, and SOC 2 CC7.3 to CC7.5 and
CC2.3. The procedure is [`docs/ops/INCIDENT_RESPONSE.md`](../../../ops/INCIDENT_RESPONSE.md),
part A.

## Rules

1. **Everyone reports.** Anyone in scope who sees or suspects a security event (a
   lost token, an unexpected commit or tag, a leaked secret, a suspicious change to a
   ruleset, a vulnerability report) reports it to the incident manager at once. No one
   is blamed for a report made in good faith.
2. **Assess and decide.** The incident manager decides within the time the procedure
   sets whether an event is an incident and how severe it is, and records the
   decision.
3. **Notify on time.** Notifications to the ICO, customers, operators, NCSC and
   contractual parties follow the criteria and time limits in the procedure. A
   personal-data breach that must be reported is reported to the ICO within 72 hours
   of Veldris becoming aware of it.
4. **Preserve evidence.** Logs, forge audit logs, ledger copies and affected media are
   preserved before they are changed, with who handled them and when (A.5.28).
5. **Learn.** Every Sev-1 and Sev-2 incident, and every exercise, has a post-incident
   review; its actions go into the [corrective action log](../CORRECTIVE_ACTIONS.md).
6. **Exercise.** The plan is exercised by tabletop at least every six months, and
   after any material change to roles or the release chain.
7. **Vulnerabilities in Midgard** reported from outside are handled under
   `SECURITY.md`, which sets the acknowledgement and disclosure times.
