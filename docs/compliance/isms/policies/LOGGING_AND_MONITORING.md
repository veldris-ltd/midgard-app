# Logging and monitoring policy

| Document control | |
|---|---|
| Owner (role) | Engineering lead |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval |

Serves ISO/IEC 27001:2022 Annex A 8.15 to 8.17 and SOC 2 CC7.2. It covers Veldris's
own systems. What the product logs and how an operator collects it is product
design (AMN-SOC-007, tracked in [AMUN_REMEDIATION.md](../../AMUN_REMEDIATION.md)).

## What Veldris monitors

| Source | Events that matter | Reviewed by | Interval | Retention |
|---|---|---|---|---|
| Forge organisation and repository audit log | Ruleset or branch protection change; member, team or role change; new deploy key or token; secret scanning alert; a `v*` tag created | Security officer | Weekly, and on alert | Export kept 12 months |
| CI and release runs | A release run started; a failed `commits`, `release-tag` or `secrets` job on `main` or `dev` | Engineering lead | Each run | The forge's own retention |
| Signing runner host | Logins; service start and stop; changes to keystore files | Security officer | Weekly | 12 months |
| Advisory scan results | A new critical or high advisory; a stale snapshot | Engineering lead | Weekly (the refresh) | In the repository |
| Vulnerability reports (`SECURITY.md` routes) | Any report | Incident manager | Daily on working days | Case record, 6 years |

## Rules

1. Logs are kept where the person whose actions they record cannot change them.
2. Clocks: every system that writes a log Veldris relies on takes time from a public
   NTP source (or the platform's own), and records UTC.
3. An event above is assessed under the [incident management policy](INCIDENT_MANAGEMENT.md).
4. Reviews are recorded (date, reviewer, what was seen).

No review has been recorded yet; the first is scheduled in the
[risk treatment plan](../RISK_TREATMENT_PLAN.md).
