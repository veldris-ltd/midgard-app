# Statement of Applicability

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | With the risk register, at least every six months |

ISO/IEC 27001:2022 clause 6.1.3 d), against the 93 controls of Annex A (2022). Built
from the draft Statement of Applicability in the prior independent assessment and
from this ISMS's own drafts, then adapted to the [scope](ISMS_SCOPE.md), the
[risk method](RISK_METHOD.md) and the [treatment plan](RISK_TREATMENT_PLAN.md).

It is a draft for the same reason the rest of the ISMS is: the risk assessment it
should follow from has a method and an organisational register, but the product
rows have not yet been re-scored (RTP-02) and nothing is approved. The accountable
executive approves this statement together with the treatment plan.

## How to read it

- **Applicable.** All 93 controls are applicable; none is excluded. Physical and
  people controls apply to any organisation with staff and equipment, and the scope
  includes remote working and contractors.
- **Status** is the implementation status as of 2026-12-10:
  - **Implemented**: in place and evidenced by a record over time. No control is
    marked implemented: a repository shows the design of a control, not its operation
    over a period, and the governing policies are not yet approved.
  - **Partly implemented**: some of the control is in place and inspectable; the gap
    column says what is missing.
  - **Not implemented**: nothing in place beyond a draft.
  - **Not evidenced**: the control may operate, but no document or record of it was
    available; until one is, it is treated as not in place.
- **Gap and treatment** names the treatment (RTP-nn), owner decision (D-nn) or
  assessment finding (AMN-…, tracked in [AMUN_REMEDIATION.md](../AMUN_REMEDIATION.md))
  that closes it.

## Totals

| Status | Controls |
|---|---|
| Implemented | 0 |
| Partly implemented | 56 |
| Not implemented | 5 |
| Not evidenced | 32 |
| **Total** | **93** |

The five not implemented are A.5.1 (policies drafted, not approved), A.8.10, A.8.14,
A.8.16 and A.8.17.

## Controls

### Organizational controls

| Control | Title | Applicable | Justification | Status | Implementation | Gap and treatment |
|---|---|---|---|---|---|---|
| A.5.1 | Policies for information security | Yes | Needed by any organisation with staff, systems and information in scope. | Not implemented | [Information security policy](INFORMATION_SECURITY_POLICY.md) and nine topic policies drafted. | Approval and communication (RTP-01, RTP-03). |
| A.5.2 | Information security roles and responsibilities | Yes | Needed by any organisation with staff, systems and information in scope. | Partly implemented | Roles defined in [ROLES.md](ROLES.md); code owners in `.github/CODEOWNERS`. | Role holders to be assigned and recorded (RTP-01). |
| A.5.3 | Segregation of duties | Yes | Conflicting duties in change and release must be split. | Partly implemented | Rulesets require approval by a code owner who did not push; commit and tag signer lists are separate. | Two maintainers and one tag signer; shared key (ORG-02, ORG-03, ORG-05; RTP-07, RTP-10). |
| A.5.4 | Management responsibilities | Yes | Needed by any organisation with staff, systems and information in scope. | Not evidenced | Management commitments in the information security policy. | Approval and the first management review (RTP-01, RTP-04). |
| A.5.5 | Contact with authorities | Yes | UK GDPR and incident reporting require known routes to the ICO and NCSC. | Not evidenced | Contacts and time limits in `docs/ops/INCIDENT_RESPONSE.md`, part A (draft). | Approval; contact list kept current at each review. |
| A.5.6 | Contact with special interest groups | Yes | Security advisories and the cryptographic community inform the product. | Not evidenced | Advisory sources pinned (RustSec, OSV); membership of groups not recorded. | Record memberships and subscriptions (ISMS manager). |
| A.5.7 | Threat intelligence | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Pinned advisory snapshots refreshed weekly; threat model names adversaries. | Wider threat intelligence process; snapshot freshness objective O-4. |
| A.5.8 | Information security in project management | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Requirement tags on changed sources (`tools/ci/provenance-lint.sh`); completion plan tracks security work. | Security requirements step in project planning (secure development policy). |
| A.5.9 | Inventory of information and other associated assets | Yes | Needed by any organisation with staff, systems and information in scope. | Partly implemented | Release artefact list, SBOM, external image lock, store table, ceremony key table. | Organisational asset register with owners (RTP-05). |
| A.5.10 | Acceptable use of information and other associated assets | Yes | Needed by any organisation with staff, systems and information in scope. | Not evidenced | [Acceptable use policy](policies/ACCEPTABLE_USE.md) drafted. | Approval and acknowledgement (RTP-03). |
| A.5.11 | Return of assets | Yes | Applies to everyone in scope, employees and contractors (scope includes contractors with merge or release rights). | Not evidenced | Return of assets in [JOINER_MOVER_LEAVER.md](JOINER_MOVER_LEAVER.md). | Asset register to check against (RTP-05). |
| A.5.12 | Classification of information | Yes | Needed by any organisation with staff, systems and information in scope. | Partly implemented | Classes in the [information transfer policy](policies/INFORMATION_TRANSFER.md); the product has its own marking scheme. | Approval. |
| A.5.13 | Labelling of information | Yes | Needed by any organisation with staff, systems and information in scope. | Partly implemented | As A.5.12; the repository is public, so labelling applies to internal records. | Label internal records when the scheme is approved. |
| A.5.14 | Information transfer | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Releases and anchors move signed; vulnerability reports by PGP. | Transfer policy approval; product edge transport (AMN-CRY-002, AMN-CRY-003). |
| A.5.15 | Access control | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | [Access control policy](policies/ACCESS_CONTROL.md) drafted; rulesets, CODEOWNERS, signer lists enforced. | Access reviews (O-6); installer backup layout (AMN-SOC-004). |
| A.5.16 | Identity management | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Named forge accounts; signer keys listed per person. | Shared key (RTP-07); joiner and leaver records. |
| A.5.17 | Authentication information | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Keystore passphrases held apart; FIDO2 tag keys. | Ceremony open items (AMN-CRY-016); backup co-location (AMN-SOC-004). |
| A.5.18 | Access rights | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Access changes through reviewed commits (trust files) and forge roles. | Access register and quarterly review (O-6). |
| A.5.19 | Information security in supplier relationships | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | [Supplier security policy](policies/SUPPLIER_SECURITY.md); [supplier register](SUPPLIER_REGISTER.md) drafted. | Assurance reviews (RTP-09). |
| A.5.20 | Addressing information security within supplier agreements | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Suppliers used on their standard terms. | Record terms adequacy per supplier (RTP-09). |
| A.5.21 | Managing information security in the ICT supply chain | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Vendored, checksum-verified dependencies; digest-pinned images and actions; pinned tools and models. | GitLab images not yet mirrored (AMN-SOC-013). |
| A.5.22 | Monitoring, review and change management of supplier services | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Weekly update proposals (Renovate) with a 14-day release age; pins changed only by review. | Yearly supplier review (RTP-09). |
| A.5.23 | Information security for use of cloud services | Yes | Source hosting and pipelines are cloud services. | Not evidenced | Forge settings partly as code (rulesets). | Forge settings evidence and exit plan (RTP-06; supplier policy). |
| A.5.24 | Information security incident management planning and preparation | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | `docs/ops/INCIDENT_RESPONSE.md`, part A (draft), with roles and notification. | Named rota; approval (RTP-12). |
| A.5.25 | Assessment and decision on information security events | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Severity scale and decision step in the procedure. | Event sources for the build chain (RTP-11). |
| A.5.26 | Response to information security incidents | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Response steps and containment in the procedure. | Exercise (RTP-12). |
| A.5.27 | Learning from information security incidents | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Post-incident review into the corrective action log. | No incident or exercise recorded yet. |
| A.5.28 | Collection of evidence | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Evidence preservation rule in the incident policy; product audit ledger is signed. | Evidence handling detail; product log integrity (AMN-CRY-009). |
| A.5.29 | Information security during disruption | Yes | Needed by any organisation with staff, systems and information in scope. | Partly implemented | [Business continuity plan](BUSINESS_CONTINUITY_PLAN.md) (draft). | Approval and test. |
| A.5.30 | ICT readiness for business continuity | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Second forge, no-forge release path, key backups; product DR plan restated to what it supports. | Restore tests (RTP-15); product redundancy (AMN-SOC-005). |
| A.5.31 | Legal, statutory, regulatory and contractual requirements | Yes | Needed by any organisation with staff, systems and information in scope. | Partly implemented | Interested parties and requirements in the scope statement. | Register of legal and contractual requirements (ISMS manager). |
| A.5.32 | Intellectual property rights | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Licence allow-list over the SBOM in CI; sample data licences catalogued. | Organisational procedure beyond the repository gates. |
| A.5.33 | Protection of records | Yes | Needed by any organisation with staff, systems and information in scope. | Partly implemented | Records kept under version control; retention schedule for the product. | Retention of ISMS records outside the repository; product deletion path (AMN-SOC-009). |
| A.5.34 | Privacy and protection of PII | Yes | Veldris publishes sample data containing personal data and must decide its basis. | Partly implemented | Data protection screening of the samples. | Data protection decision (RTP-16, AMN-ISO-005); product erasure (AMN-SOC-009). |
| A.5.35 | Independent review of information security | Yes | Needed by any organisation with staff, systems and information in scope. | Partly implemented | Prior independent assessments (ANUBIS, AMUN), held internally; [internal audit programme](INTERNAL_AUDIT_PROGRAMME.md). | Review schedule and first audit (RTP-04). |
| A.5.36 | Compliance with policies, rules and standards for information security | Yes | Needed by any organisation with staff, systems and information in scope. | Partly implemented | CI checks enforce technical rules on every change. | Compliance checks against the approved policies (internal audit). |
| A.5.37 | Documented operating procedures | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Operations procedures in `docs/ops`, now with document control and library-only steps marked. | Approval; product monitoring (AMN-SOC-007). |

### People controls

| Control | Title | Applicable | Justification | Status | Implementation | Gap and treatment |
|---|---|---|---|---|---|---|
| A.6.1 | Screening | Yes | Applies to everyone in scope, employees and contractors (scope includes contractors with merge or release rights). | Not evidenced | [SCREENING_AND_DISCIPLINARY.md](SCREENING_AND_DISCIPLINARY.md) (draft). | Apply and record (RTP-17). |
| A.6.2 | Terms and conditions of employment | Yes | Applies to everyone in scope, employees and contractors (scope includes contractors with merge or release rights). | Not evidenced | Terms to reference the policies (screening and disciplinary procedure). | Contracts to be checked (RTP-17). |
| A.6.3 | Information security awareness, education and training | Yes | Applies to everyone in scope, employees and contractors (scope includes contractors with merge or release rights). | Not evidenced | [Training and acknowledgement record](templates/TRAINING_AND_ACKNOWLEDGEMENT_RECORD.md) (template). | Training held and recorded (RTP-03). |
| A.6.4 | Disciplinary process | Yes | Applies to everyone in scope, employees and contractors (scope includes contractors with merge or release rights). | Not evidenced | Disciplinary process drafted. | Approval. |
| A.6.5 | Responsibilities after termination or change of employment | Yes | Applies to everyone in scope, employees and contractors (scope includes contractors with merge or release rights). | Not evidenced | Leaver steps in [JOINER_MOVER_LEAVER.md](JOINER_MOVER_LEAVER.md). | Apply and record. |
| A.6.6 | Confidentiality or non-disclosure agreements | Yes | Applies to everyone in scope, employees and contractors (scope includes contractors with merge or release rights). | Not evidenced | Confidentiality agreement required before Internal or Restricted information is shared. | Agreements to be checked (RTP-17). |
| A.6.7 | Remote working | Yes | Scope includes remote working. | Not evidenced | Rules in the acceptable use policy. | Approval; endpoint evidence (RTP-05). |
| A.6.8 | Information security event reporting | Yes | Applies to everyone in scope, employees and contractors (scope includes contractors with merge or release rights). | Not evidenced | Duty to report in the incident policy; external route in `SECURITY.md`. | Forge reporting route (RTP-06, AMN-SOC-015). |

### Physical controls

| Control | Title | Applicable | Justification | Status | Implementation | Gap and treatment |
|---|---|---|---|---|---|---|
| A.7.1 | Physical security perimeters | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Not documented. | Record where ceremony media, tokens and the signing runner are kept, and their protection. |
| A.7.2 | Physical entry | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Not documented. | As A.7.1. |
| A.7.3 | Securing offices, rooms and facilities | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Not documented. | As A.7.1. |
| A.7.4 | Physical security monitoring | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Not documented. | Decide monitoring for the signing runner location. |
| A.7.5 | Protecting against physical and environmental threats | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Not documented. | Covered for continuity by the business continuity plan. |
| A.7.6 | Working in secure areas | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Key ceremonies held on an isolated machine with a witness. | Rules for the ceremony room in the ceremony procedure. |
| A.7.7 | Clear desk and clear screen | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Clear desk and screen in the acceptable use policy. | Approval and acknowledgement. |
| A.7.8 | Equipment siting and protection | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Not documented. | Siting of the signing runner (RTP-08). |
| A.7.9 | Security of assets off-premises | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Rules in the acceptable use policy. | Asset register (RTP-05). |
| A.7.10 | Storage media | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Encrypted ceremony backup media; rule in the acceptable use and backup policies. | Media register (RTP-05). |
| A.7.11 | Supporting utilities | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Not documented. | Signing runner power and network (RTP-08). |
| A.7.12 | Cabling security | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Not documented. | As A.7.11. |
| A.7.13 | Equipment maintenance | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | Not documented. | Maintenance of the signing runner host (RTP-08). |
| A.7.14 | Secure disposal or re-use of equipment | Yes | Applies wherever endpoints, signing tokens, the signing runner and backup media are kept, including home working. | Not evidenced | One key destruction recorded in the 2026-11-06 ceremony. | Disposal procedure for endpoints and media (RTP-05). |

### Technological controls

| Control | Title | Applicable | Justification | Status | Implementation | Gap and treatment |
|---|---|---|---|---|---|---|
| A.8.1 | User endpoint devices | Yes | Endpoints are in scope. | Not evidenced | Endpoint rules in the acceptable use policy. | Endpoint inventory and evidence (RTP-05). |
| A.8.2 | Privileged access rights | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Forge rulesets without bypass actors; release-managers team; product dual-control enrolment. | Product guarded actions and break-glass are library-only (AMN-SOC-006); forge admin list (RTP-06). |
| A.8.3 | Information access restriction | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Product deny-by-default policy; repository write limited by rulesets. | Product mesh resources open unless marked (AMN-CRY-022). |
| A.8.4 | Access to source code | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Public read; write only through reviewed pull requests; trust paths owned by both maintainers. | Forge membership and MFA evidence (RTP-06). |
| A.8.5 | Secure authentication | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | FIDO2 tag keys; product password, one-time code and passkeys. | Forge MFA enforcement evidence (RTP-06); product findings AMN-CRY-004, -005. |
| A.8.6 | Capacity management | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Hosted runner sizing; product resource limits. | No capacity monitoring of build infrastructure. |
| A.8.7 | Protection against malware | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Verify-before-run images; signed releases. | Endpoint malware protection evidence (RTP-05); base image package scan (AMN-CRY-014). |
| A.8.8 | Management of technical vulnerabilities | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Offline advisory scan on every run; weekly refresh; Renovate. | Toolchain age (RTP-13, [toolchain policy](../../dev/TOOLCHAIN_POLICY.md)); forge alerts (RTP-06). |
| A.8.9 | Configuration management | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Rulesets as code with exports; pinned toolchain and images. | Scheduled ruleset export (RTP-14); live rule drift (AMN-SOC-002). |
| A.8.10 | Information deletion | Yes | Veldris holds personal data in samples; the product stores personal data. | Not implemented | None in the product (append-only stores). | Product deletion path (AMN-SOC-009); sample decision (RTP-16). |
| A.8.11 | Data masking | Yes | Published samples hold personal data. | Partly implemented | Part of the samples pseudonymised. | Remaining records (RTP-16). |
| A.8.12 | Data leakage prevention | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | No-egress product posture; secret scanning. | Egress broker policy (AMN-SOC-012); push protection (RTP-06). |
| A.8.13 | Information backup | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | [Backup policy](policies/BACKUP.md) (draft); key backups from the ceremony. | Restore tests (RTP-15); installer backups (AMN-SOC-004). |
| A.8.14 | Redundancy of information processing facilities | Yes | Releases and recovery depend on Veldris infrastructure; the product states recovery objectives. | Not implemented | Second forge; no-forge release path. | Product runs one replica per service (AMN-SOC-005); deputy tag signer (RTP-10). |
| A.8.15 | Logging | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | [Logging and monitoring policy](policies/LOGGING_AND_MONITORING.md) (draft); product signed audit ledger. | Forge and runner log review (RTP-11); product log timestamps (AMN-SOC-007). |
| A.8.16 | Monitoring activities | Yes | Needed to protect the development, build, signing and release of Midgard. | Not implemented | Policy drafted. | No monitoring of build and signing infrastructure (RTP-11); product alerting (AMN-SOC-007). |
| A.8.17 | Clock synchronization | Yes | Needed to protect the development, build, signing and release of Midgard. | Not implemented | Clock rule in the logging and monitoring policy. | Product time source requirement (AMN-SOC-007). |
| A.8.18 | Use of privileged utility programs | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Not documented. | Rules for host-level tools on the signing runner (RTP-08). |
| A.8.19 | Installation of software on operational systems | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Release images verify their binary before running. | Installer path builds unsigned images (AMN-SOC-014). |
| A.8.20 | Networks security | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Product PQ-mTLS mesh; default-deny network policy. | Plaintext edge relies on an operator terminator (AMN-CRY-003). |
| A.8.21 | Security of network services | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | As A.8.20. | Connector transport (AMN-CRY-002). |
| A.8.22 | Segregation of networks | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Signing runner separated from hosted runners; product network policies. | Egress broker destinations (AMN-SOC-012). |
| A.8.23 | Web filtering | Yes | Developer endpoints browse the web. | Not evidenced | Not documented. | Decide whether web filtering is needed for the release and ceremony machines (RTP-05). |
| A.8.24 | Use of cryptography | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | [Cryptography and key management policy](policies/CRYPTOGRAPHY_AND_KEY_MANAGEMENT.md) (draft); key ceremony; claims checks. | Software custody (D-14); FIPS route (D-13); cryptographic audit findings. |
| A.8.25 | Secure development life cycle | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | [Secure development policy](policies/SECURE_DEVELOPMENT.md) (draft) describing the enforced life cycle. | Approval. |
| A.8.26 | Application security requirements | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Acceptance specification and requirement tags. | Procedure for setting security requirements; ASVS mapping is a self-assessment. |
| A.8.27 | Secure system architecture and engineering principles | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Threat model and design documents. | Independent review of the mesh protocol (AMN-CRY-008). |
| A.8.28 | Secure coding | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Lint, tests, fail-closed decoders. | Static analysis and fuzzing (AMN-CRY-047). |
| A.8.29 | Security testing in development and acceptance | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Acceptance gate recorded per commit. | Acceptance not a required check (AMN-SOC-002); penetration test not held. |
| A.8.30 | Outsourced development | Yes | Applies if any contributor with merge or release rights is external. | Not evidenced | Contributed code goes through the same review. | Contractor agreements (RTP-17). |
| A.8.31 | Separation of development, test and production environments | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Test backend cannot build into a release; release keys only on the signing runner. | No Veldris-operated production environment exists. |
| A.8.32 | Change management | Yes | Needed to protect the development, build, signing and release of Midgard. | Partly implemented | Signed commits, reviewed pull requests, signed tags, gated releases; [change approval](../../dev/CHANGE_APPROVAL.md). | Quarterly review export (RTP-14); approval depth (RTP-10). |
| A.8.33 | Test information | Yes | Samples are recorded from live public sources. | Partly implemented | Screening record for the samples. | Data protection decision (RTP-16). |
| A.8.34 | Protection of information systems during audit testing | Yes | An internal audit or external test of in-scope systems must not disrupt them. | Not evidenced | Not documented. | Rule in the internal audit programme. |

## Approval

| Role | Name | Decision | Date |
|---|---|---|---|
| Accountable executive | | | |
