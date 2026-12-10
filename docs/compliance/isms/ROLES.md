# Organisation and role assignment

| Document control | |
|---|---|
| Owner (role) | Accountable executive |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval, and whenever a role holder changes |

ISO/IEC 27001:2022 clause 5.3 and Annex A 5.2 to 5.4; SOC 2 CC1.3 to CC1.5. This
document defines roles, not people. Who holds each role is recorded in the
**assignment register** at the end, filled in when the accountable executive assigns
it; until then each role is unassigned.

## Organisation

Veldris Ltd develops Midgard. Its directors are top management for the ISMS. The
repository shows two maintainers, named as code owners in `.github/CODEOWNERS`; the
repository owner is JB Webb-Benjamin. Everything else about the organisation (other
staff, contractors, reporting lines) is to be recorded by the accountable executive.

```
Directors of Veldris Ltd
  └─ Accountable executive ── chairs management review; approves policy and High risk acceptance
       ├─ ISMS manager ── runs the ISMS; reports ISMS performance to the accountable executive
       ├─ Security officer ── keys, ceremonies, access, incident security
       │    └─ Incident manager (may be the security officer)
       ├─ Engineering lead ── secure development, CI, toolchain
       │    ├─ Maintainers (code owners)
       │    └─ Release manager (+ deputy)
       └─ Data protection lead ── personal data decisions, ICO
  Internal auditor ── independent; reports to the accountable executive
```

## Roles

| Role | Responsibilities | Authority |
|---|---|---|
| **Accountable executive** | Top management for the ISMS: sets direction, provides resources, approves the scope, policy, objectives and treatment plan; chairs management review; signs GA readiness | Approves ISMS documents; accepts High risks; appoints role holders |
| **ISMS manager** | Document control; risk register and method; Statement of Applicability; audit programme; corrective action log; supplier register; objectives reporting | Owns ISMS documents; agrees Medium risk acceptances |
| **Security officer** | Access control and access reviews; cryptographic keys, ceremonies and custody; signing runner; incident security lead; monitoring of the forge audit log | Grants and removes access; stops a release on a key or integrity concern |
| **Incident manager** | Runs an incident from report to closure; decides severity; makes or arranges notifications | Declares incidents; convenes responders |
| **Engineering lead** | Secure development life cycle; CI and pipelines; toolchain policy; review export; advisory scanning | Approves exceptions to development rules (as a risk decision) |
| **Maintainer (code owner)** | Reviews and approves changes; signs commits with their own key | Approves a pull request they did not author |
| **Release manager** | Cuts and signs release tags; runs the release; keeps release evidence | Creates `v*` tags (member of the `release-managers` team; key in `deploy/trust/allowed_signers`) |
| **Release manager deputy** | Releases when the release manager cannot, under [CHANGE_APPROVAL.md](../../dev/CHANGE_APPROVAL.md) | As the release manager, once added to the signer list |
| **Data protection lead** | Data protection decisions (including the published samples), records of processing, breach assessment and ICO notification | Decides on personal data processing; notifies the ICO |
| **Supplier owner** | Keeps one supplier's register entry and yearly review | Recommends carve-out or inclusive treatment |
| **Internal auditor** | Audits the ISMS under [INTERNAL_AUDIT_PROGRAMME.md](INTERNAL_AUDIT_PROGRAMME.md) | Access to records needed for the audit; reports to the accountable executive |
| **Everyone in scope** | Follows the policies; acknowledges them yearly; reports security events | — |

## Combining roles, and keeping independence

With two maintainers, one person holds several roles. Combinations are allowed except
these, which keep the controls meaningful:

1. Nobody approves their own pull request (enforced by the forge).
2. Nobody audits work they did: the internal auditor is never a maintainer.
3. Nobody accepts a risk to a control only they operate: the accountable executive
   accepts it, and if that is the same person, the acceptance is recorded at
   management review with the other director or the second maintainer present.
4. The witness at a key ceremony is not the person generating the keys.
5. The person who reviews the access lists is not the only person whose access is on
   them: each maintainer's access review is signed by the other.

Where a combination concentrates power (for example the accountable executive also
being security officer and release manager), the assignment register says so and the
risk is recorded (ORG-02, ORG-12 in the
[register](../RESIDUAL_RISK_REGISTER.md#organisational-risks-isms)).

## Assignment register

| Role | Holder | Deputy | Assigned on | Assigned by |
|---|---|---|---|---|
| Accountable executive | | | | |
| ISMS manager | | | | |
| Security officer | | | | |
| Incident manager | | | | |
| Engineering lead | | | | |
| Release manager | | | | |
| Release manager deputy | | | | |
| Data protection lead | | | | |
| Internal auditor | | | | |

The key ceremony record of 2026-11-06 names who acted as Security Officer and Witness
for that ceremony; that is a record of the event, not an assignment of the standing
roles above.
