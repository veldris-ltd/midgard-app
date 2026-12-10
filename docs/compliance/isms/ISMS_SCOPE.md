# ISMS scope statement

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval, or when the business, the product or a supplier changes in a way that moves the boundary |

ISO/IEC 27001:2022 clause 4.3 requires Veldris Ltd to decide the scope of its
information security management system (ISMS) itself. This draft starts from the
scope proposed in the prior independent assessment (AMN-ISO-001) and from what the
repository shows. It takes effect only when the accountable executive approves it and
the decisions marked **Owner decision** below are made
([OWNER_DECISIONS.md](OWNER_DECISIONS.md), D-01 to D-03).

## Scope

> The information security management system of Veldris Ltd covers the design,
> development, build, signing, release and support of the Midgard platform, including
> the people, endpoints, source repositories, pipelines, signing infrastructure and
> key material used for that work.

The same boundary is proposed for a SOC 2 examination: the secure development, build,
signing and release of Midgard (Owner decision D-04).

## What is inside

| Area | In scope |
|---|---|
| Organisation | Veldris Ltd, its directors, staff and anyone who commits to, reviews or releases Midgard on its behalf |
| Activities | Design, development, code review, build, test, release signing, publication of releases and sample data, vulnerability handling, support of operators |
| Information | Source code and documents; signing keys and trust anchors (`deploy/trust/`); release artefacts and build evidence; the claims ledger, risk register and gate records; vulnerability reports; published sample data |
| Technology | The source repositories and their pipelines (GitHub, and the GitLab mirror while it is used), the self-hosted signing runner, the key ceremony workstation, FIDO2 tokens, encrypted backup media, developer endpoints |
| Locations | Wherever the above are kept or used: Veldris premises, if any, and the places people work from (see remote working below) |
| Interfaces | The suppliers in [SUPPLIER_REGISTER.md](SUPPLIER_REGISTER.md); operators and customers who receive releases; security researchers who use the route in `SECURITY.md` |

## What is outside, and why

| Exclusion | Reason | Owner decision |
|---|---|---|
| Deployed instances of Midgard operated by customers or operators | Veldris does not operate them and the product is designed so that Veldris holds no customer data ([DATA_RESIDENCY.md](../DATA_RESIDENCY.md)). The operator's duties are listed as complementary user entity controls in [SUPPLIER_REGISTER.md](SUPPLIER_REGISTER.md#complementary-user-entity-controls). | D-01: confirm |
| A service hosted by Veldris for customers | None exists. If one is started, it is a second system and the scope is reviewed before it goes live. | D-01 |

No Annex A control is excluded. The Statement of Applicability
([STATEMENT_OF_APPLICABILITY.md](STATEMENT_OF_APPLICABILITY.md)) treats all 93 as
applicable.

## Remote working and contractors

The repository shows work on workstations whose location is not recorded, and a
maintainer who commits under another organisation's email domain. The draft scope
therefore **includes**:

- **Remote working.** Every place a person in scope works from, and every endpoint
  they use for Midgard work, is in scope. Annex A 6.7 and 7.9 apply. (Owner decision
  D-02: confirm that remote working is in scope rather than restricting Midgard work
  to named premises.)
- **Contractors and contributors with merge or release rights.** Anyone who is not an
  employee but can approve, merge, sign or release is in scope for screening,
  agreement, training and leaver controls, and Annex A 8.30 applies. Outside
  contributors who can only open a pull request are not in scope as people; their
  changes are controlled by review. (Owner decision D-03: confirm, and record each
  contractor's agreement.)

## Context

Recorded in brief here; the full register of issues and interested parties is a
record the ISMS manager keeps and reviews at each management review
([MANAGEMENT_REVIEW.md](MANAGEMENT_REVIEW.md)).

**External issues.** Midgard is positioned for defence and sovereign customers, who
expect FIPS 140-3 module certification, post-quantum cryptography, accreditation
evidence and a trustworthy supply chain. The repository is public. Climate change is
considered as clause 4.1 now requires (ISO/IEC 27001:2022 Amendment 1:2024): for an
organisation of this size and kind it is not judged a relevant issue for information
security beyond the continuity of suppliers and power at the places people work,
which the [business continuity plan](BUSINESS_CONTINUITY_PLAN.md) covers. The
accountable executive confirms or changes that judgement at approval.

**Internal issues.** Two maintainers visible in the repository; one release-tag
signer; software key custody; a pre-release product with no general-availability
approval.

**Interested parties and what they need.**

| Party | Requirement relevant to information security |
|---|---|
| Customers and their accreditors | Signed, verifiable releases; honest statements of what is implemented ([CLAIMS.md](../CLAIMS.md)); timely security fixes and advisories |
| Operators of deployments | Working operations documents; notification of vulnerabilities that affect them |
| Security researchers | A working, safe-harbour reporting route (`SECURITY.md`) |
| The Information Commissioner's Office | UK GDPR compliance for any personal data Veldris processes, including the published samples |
| Suppliers | Their terms of service and acceptable use |
| Veldris's directors and staff | A management system proportionate to a small organisation |

## Approval

| Role | Name | Decision | Date |
|---|---|---|---|
| Accountable executive | | | |

An empty row means the scope is not approved.
