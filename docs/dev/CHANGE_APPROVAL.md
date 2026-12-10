# Change approval: the release deputy and the quarterly review export

| Document control | |
|---|---|
| Owner (role) | Engineering lead |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval, and when a maintainer or signer joins or leaves |

Two procedures that keep change approval working with two maintainers and one
release-tag signer, and show over time that it worked. Serves ISO/IEC 27001:2022
Annex A 5.3 and 8.32 and SOC 2 CC8.1 and CC6.3; answers AMN-SOC-011's second and
third criteria in the repository. **Neither procedure has been used yet.** How a
release is normally cut is in [CI.md](CI.md), "Cutting the tag".

## 1. Release-tag deputy

`deploy/trust/allowed_signers` lists one key, so only one person can sign a release
tag that `tools/ci/verify-tag.sh` accepts. A deputy cannot sign in their place with
their own key: the signing runner would refuse the tag, as it should. The deputy
procedure therefore has two parts, and owner decision D-11
([OWNER_DECISIONS.md](../compliance/isms/OWNER_DECISIONS.md)) chooses whether to
prepare the first in advance (recommended).

### 1a. Prepared in advance (needs a key ceremony)

1. The accountable executive names the **release manager deputy** in
   [ROLES.md](../compliance/isms/ROLES.md). The deputy is not the release manager.
2. The deputy's FIDO2 key is added to `deploy/trust/allowed_signers` in a recorded key
   ceremony (`docs/ops/KEY_CEREMONY.md`), witnessed, by a signed commit the release
   manager reviews; the runner's own copy of `allowed_signers` is updated at the same
   time (`docs/ops/PKI.md`, "Signing runner").
3. The deputy is added to the `release-managers` team.

Once prepared, the deputy cuts a release exactly as the release manager does, and
only when the release manager is unavailable or asks them to. Each release the deputy
signs is noted in the release notes.

### 1b. When the signer is unavailable and no deputy key exists

A release cannot be made without the listed key, and the procedure does not weaken
that. Instead:

1. The incident manager decides whether the release is urgent (a security fix under
   `SECURITY.md`) and records the decision. If not urgent, wait.
2. If urgent, the accountable executive invokes the
   [business continuity plan](../compliance/isms/BUSINESS_CONTINUITY_PLAN.md):
   - publish the fix as a reviewed, merged commit on `main`, with an advisory telling
     operators how to build it from source and that it is not a signed release;
   - and hold a key ceremony to add a second signer (1a), after which the release is
     signed and published normally.
3. Every step is recorded in the incident record. Changing the signer list is a
   change to the trust set: it needs the second maintainer's review, and the runner's
   copy is changed only by the security officer.

## 2. Quarterly export of pull request reviews

The forge enforces a code owner's approval after the last push on `main` and `dev`.
The export shows, for a period, that it happened: every pull request merged, who
wrote it and who approved it.

**When:** in the first two weeks of each quarter, for the quarter before; and before
a SOC 2 examination period ends. **Who:** the engineering lead, or another maintainer
if the engineering lead authored most of the changes in the period.

```bash
bash tools/ci/pr-reviews.sh --repo veldris-ltd/midgard-app --since 2026-10-01 --until 2026-12-31
```

`tools/ci/pr-reviews.sh` reads, with the maintainer's `gh` login and read access only,
every pull request merged into `main` and `dev` in the period and its reviews, and
writes `docs/compliance/evidence/pr-reviews-<date>.json`: each pull request's number,
title, base, author, merge time and commits, every approving review (reviewer, time,
and whether it approved the head commit), and a summary. It exits 1 if any merged
pull request was not approved by someone other than its author, naming them; the file
is still written, since the exception is part of the evidence. It is tested against a
stub `gh` by `tools/ci/tests/pr-reviews.test.sh`.

Then:

1. Read the summary. For each pull request not independently approved, or approved
   only on an earlier commit, record why (for example a merge made before the rule
   existed) in the [corrective action log](../compliance/isms/CORRECTIVE_ACTIONS.md),
   or raise an incident if it should not have been possible.
2. Commit the export, with the ruleset export of the same day
   (`tools/ci/github-rules.sh --export docs/compliance/evidence`), in one pull request
   that the other maintainer reviews.
3. Report the figure to the next management review (objective O-1 in
   [OBJECTIVES.md](../compliance/isms/OBJECTIVES.md)).

The export holds forge logins, which the repository already shows in its history and
`CODEOWNERS`, and pull request titles. It holds no review bodies.

| Quarter | Exported on | File | Merged | Independently approved |
|---|---|---|---|---|
| | | | | |

No export has been made yet.
