# Owner decisions

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting decisions** |
| Approval date | — |
| Next review | At each management review until every decision is made |

The decisions the prior independent assessment (AMUN, VLD-ASR-AMN-MIDGARD-20261204)
and this ISMS need from the owner of Veldris and Midgard. The natural decision maker
is the repository owner, JB Webb-Benjamin (owner), acting as accountable executive,
unless the decision says otherwise. Each lists the options and a recommendation;
**none has been decided**. When one is, fill in "Decision" with the option chosen,
the decider's name and role, and the date, and update the documents it names.

| # | Decision | Options | Recommendation | Affects | Decision |
|---|---|---|---|---|---|
| D-01 | **ISMS scope**, and the exclusion of customer-operated deployments | (a) Adopt the proposed scope: development, build, signing, release and support of Midgard, deployments excluded. (b) Widen it to the whole of Veldris Ltd. (c) Narrow it further | (a): it matches what Veldris operates and what customers rely on; widen later if Veldris hosts Midgard | [ISMS_SCOPE.md](ISMS_SCOPE.md); AMN-ISO-001 | |
| D-02 | **Remote working** in scope | (a) In scope: every place and endpoint used for Midgard work. (b) Restrict Midgard work to named premises | (a): it reflects how the work is done; (b) would be a control nobody follows | Scope; acceptable use policy; Annex A 6.7, 7.9 | |
| D-03 | **Contractors** in scope | (a) Anyone with merge, approval, signing or release rights is in scope, with screening, agreement and training. (b) Only employees | (a), and record each contractor's agreement now; one maintainer commits under another organisation's domain | Scope; [JOINER_MOVER_LEAVER.md](JOINER_MOVER_LEAVER.md); Annex A 8.30 | |
| D-04 | **SOC 2 system boundary**, carve-outs and complementary user entity controls | (a) The secure development, build, signing and release of Midgard, with the forge, registries and other suppliers carved out and the operator controls listed as CUECs. (b) Include a hosted service (none exists) | (a), with the treatments in [SUPPLIER_REGISTER.md](SUPPLIER_REGISTER.md) | Supplier register; AMN-SOC-008 | |
| D-05 | **SOC 2 type, category and criteria version** | Type: (a) Type 1 first, then Type 2; (b) straight to Type 2. Category: Security only, or with Availability or Confidentiality. Criteria: the 2017 Trust Services Criteria with the 2022 points of focus, or the proposed 2027 criteria if issued and adopted early | Type 1, Security only, 2017 criteria with 2022 points of focus; confirm the version with the CPA firm for any period starting in 2027. Start a Type 2 period only when the controls listed for day one in the assessment operate | SOC 2 readiness; [COMPLIANCE_MATRIX.md](../COMPLIANCE_MATRIX.md) | |
| D-06 | **Internal auditor** | (a) Contract an external ISO/IEC 27001 auditor. (b) A Veldris person who did not design or run the controls (none exists today) | (a); independence cannot be shown otherwise with two maintainers | [INTERNAL_AUDIT_PROGRAMME.md](INTERNAL_AUDIT_PROGRAMME.md) | |
| D-07 | **CPA firm** for SOC 2 | Choose a licensed CPA firm with software supply chain experience that has not helped write these controls; a readiness review first | Engage for a readiness review after the ISMS documents are approved and the first records exist | SOC 2 | |
| D-08 | **Certification body** for ISO/IEC 27001 | A body accredited by UKAS (or another IAF MLA signatory) for ISO/IEC 27001:2022; agree scope and audit days first | Approach two bodies after IA-1; the body cannot also consult | Certification | |
| D-09 | **Risk acceptance of the ACCEPTED rows** of the residual-risk register (22 product rows), and of the residuals the treatment plan leaves | For each row: (a) accept as stated, with an expiry; (b) treat; (c) re-score first | Re-score (RTP-02), then accept the Low and Medium rows with a 12-month expiry and decide each High row individually | [Residual-risk register](../RESIDUAL_RISK_REGISTER.md); [RISK_TREATMENT_PLAN.md](RISK_TREATMENT_PLAN.md); AMN-ISO-002 | |
| D-10 | **Data protection decision on the published samples** (AMN-ISO-005), by the data protection lead or DPO | (a) Pseudonymise the remaining records (small craft identifiers) and keep the samples. (b) Remove the files that hold personal data. (c) Keep them as they are, with a recorded lawful basis and a DPIA | (a): the samples keep their purpose, and pseudonymisation is already the practice for part of them | [DATA_PROTECTION_SCREENING.md](../DATA_PROTECTION_SCREENING.md); `samples/` | |
| D-11 | **Second release-tag signer** | (a) Add a second person's FIDO2 key to `deploy/trust/allowed_signers` in a recorded ceremony. (b) Keep one signer and approve the deputy procedure in [CHANGE_APPROVAL.md](../../dev/CHANGE_APPROVAL.md) | (a), with (b) as the interim: one signer is a continuity risk (ORG-03) | AMN-SOC-011 | |
| D-12 | **Retire the shared CodeLab commit key** | (a) Remove it from `deploy/trust/commit_signers` now; each person signs with their own key. (b) Keep it, attributed to one named person who alone holds it | (a): a shared key cannot attribute a commit to one person (ORG-05) | AMN-SOC-011; `deploy/trust/` | |
| D-13 | **FIPS 140-3 route** | Per `docs/security/FIPS_MODULE_ROUTE.md`: bind to an already certified module, AWS-LC 4 (recommended there) or the OpenSSL FIPS provider 3.5.9; and whether SLH-DSA must be an approved service. Or build and certify Midgard's own module | Decide the module and the SLH-DSA question, as that document proposes; record the choice as an ISMS objective and a risk treatment | Cryptography policy; AMN-FMV-*, AMN-CAV-* | |
| D-14 | **Key custody and HSM route** | (a) A hardware security module or TPM for release, admission and model-signing keys, and for the product's trust root. (b) Stay with software custody and accept the risk with compensating controls | Decide (a) for the release keys before general availability; record (b) as an accepted, dated risk until then | Cryptography policy; ORG-06; product row "Compromised signing key" | |
| D-15 | **Role assignment** | Assign each role in [ROLES.md](ROLES.md), with deputies, and record combinations | Assign all before approval of the other documents, since they name roles as owners | All ISMS documents | |
| D-16 | **Forge settings** (AMN-SOC-015) | Enable secret scanning with push protection and private vulnerability reporting, require MFA for the organisation, apply rules to administrators; or remove the private reporting route from `SECURITY.md`. Record the hosted or self-hosted Renovate decision beside `renovate.json` | Enable them all and export the settings as evidence | ORG-04, ORG-08, ORG-10; `SECURITY.md` | |
| D-17 | **Rust toolchain** | (a) Stay on 1.82.0 until a reviewed upgrade, under [TOOLCHAIN_POLICY.md](../../dev/TOOLCHAIN_POLICY.md). (b) Upgrade now | (a), with the reviewed upgrade scheduled (RTP-13) | ORG-14; AMN-SOC-013 | |
| D-18 | **`flake.nix`** | (a) Remove it. (b) Lock it: pin Rust 1.82.0 through the overlay and commit `flake.lock` | See [TOOLCHAIN_POLICY.md](../../dev/TOOLCHAIN_POLICY.md); no recommendation is made between them | AMN-SOC-013 | |
| D-19 | **GitLab pipeline** | (a) Operate it: publish the toolchain image, mirror the images, export its settings. (b) Retire it and say so | Decide; while undecided, documents state that it has not run | AMN-SOC-002, AMN-SOC-013; S-02 | |
| D-20 | **Required status checks** | Extend the required checks to `dev`; make the acceptance suite a required check or record why not | Extend to `dev`; require acceptance on `main` | AMN-SOC-002 | |
| D-21 | **Product recovery objectives** | (a) Accept the restated objectives in `docs/ops/DR_PLAN.md` (snapshot-based). (b) Fund continuous journal shipping to meet a 60-second RPO | (a) now; (b) only with high availability (RF-DEP-2) | AMN-SOC-005 | |
| D-22 | **Customer notification commitments** | The time limits for telling customers and operators of an incident in `docs/ops/INCIDENT_RESPONSE.md`, part A, and any contractual terms | Approve the proposed limits; check each customer contract | AMN-SOC-010 | |
| D-23 | **Continuity targets** | Approve the maximum outages and recovery targets in [BUSINESS_CONTINUITY_PLAN.md](BUSINESS_CONTINUITY_PLAN.md) | Approve, then exercise | AMN-SOC-005 | |
