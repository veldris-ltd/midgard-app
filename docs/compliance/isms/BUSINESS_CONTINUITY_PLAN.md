# Business continuity plan

| Document control | |
|---|---|
| Owner (role) | Accountable executive |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval, and after every activation or exercise |

ISO/IEC 27001:2022 Annex A 5.29 and 5.30; SOC 2 CC9.1. This plan keeps Veldris able
to do what customers depend on it for: **fix, sign and release Midgard, and answer
vulnerability reports**, when people, systems or suppliers are lost. Recovery of a
customer's deployment is the operator's, under [`docs/ops/DR_PLAN.md`](../../ops/DR_PLAN.md).
**This plan has not been exercised.**

## Critical activities and targets

| Activity | Why it is critical | Maximum tolerable outage | Recovery target |
|---|---|---|---|
| Receive and acknowledge vulnerability reports | `SECURITY.md` promises acknowledgement in 1 working day | 2 working days | 1 working day |
| Produce and sign a security release | Customers depend on fixes; the release chain is the product's trust | 10 working days | 5 working days |
| Review and merge changes | Every fix needs a second person | 5 working days | 2 working days |
| Publish advisories and release notes | Customers must learn of fixes | 5 working days | 2 working days |
| Day-to-day development | Not time-critical | 1 month | 2 weeks |

These targets are proposals for the accountable executive to approve. They have not
been tested.

## Scenarios

| Scenario | Effect | Response | Restore |
|---|---|---|---|
| **The forge (GitHub) is unavailable or the account is lost** | No pull requests, no hosted CI, no release publication | Work from maintainers' clones; review by signed patches between maintainers; run CI locally (`just ci <job>`); release without a forge (`tools/ci/run.sh release-offline`, `docs/ops/PKI.md`, "Releasing without a forge"); publish through the GitLab mirror or the Veldris website | Recover the account with the provider; re-apply the rulesets with `tools/ci/github-rules.sh`; verify history against `commit_signers` |
| **A maintainer is unavailable** | No independent review; possibly no release signer | [CHANGE_APPROVAL.md](../../dev/CHANGE_APPROVAL.md): emergency reviewer and release deputy procedures | Return, or a new maintainer onboarded under the joiner procedure |
| **The release-tag signer or their FIDO2 key is unavailable** | No new tag can be verified | Release deputy procedure; a second signer added in a recorded ceremony (owner decision D-11) | The key holder returns, or the key is replaced in a ceremony |
| **The signing runner is lost or compromised** | No release signing; if compromised, keys may be exposed | Stop releases; the security officer assesses exposure; if compromised, revoke and replace keys in a ceremony and tell customers (incident procedure). If only lost, rebuild the runner (`docs/ops/PKI.md`, "Signing runner") and restore keystores from the ceremony backup | A rebuilt runner passes `release-preflight.sh`; a test release verifies |
| **A signing key's backup or passphrase is lost** | Key cannot be recovered | Generate new keys in a ceremony; publish new anchors; customers update their anchors | New anchors published and confirmed over a second channel |
| **A supplier of inputs fails** (registry, advisory source, model host) | Builds cannot fetch, scans go stale | Builds are offline from `vendor/`; images can be served from the project registry once mirrored; the advisory scan warns at 30 days and fails at 45, so there is time to find another source | Supplier returns or is replaced (supplier policy) |
| **A workplace or endpoint is lost** (theft, fire, flood, power) | One person cannot work; possible exposure | Report as an incident; revoke the person's sessions and, if a token is lost, its key; work from another endpoint | Replacement endpoint set up to the acceptable use standard |
| **The incident and release roles are the same person, and they are unavailable** | Nobody can act | The accountable executive's deputy (named in [ROLES.md](ROLES.md)) acts under this plan | Role holder returns |

## Invocation and communication

The accountable executive, or the security officer if they cannot be reached,
invokes this plan and tells: maintainers; the release manager deputy; customers and
operators if a release or a vulnerability response will be late; reporters of open
vulnerabilities.

## Exercise

Exercised at least yearly, alternating a tabletop of one scenario with a practical
test (a no-forge release dry run; a key backup unlock check). Exercises are recorded
with the [tabletop exercise record](../../ops/templates/TABLETOP_EXERCISE_RECORD.md) or
the [restore test record](../../ops/templates/RESTORE_TEST_RECORD.md).

| Exercise | Scenario | Planned | Held | Record |
|---|---|---|---|---|
| BC-1 | Forge unavailable: release without a forge, dry run | Approval + 6 months | Not held | |
| BC-2 | Release-tag signer unavailable (tabletop) | Approval + 6 months | Not held | |
