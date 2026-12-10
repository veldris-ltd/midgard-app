# Compliance & Standards Matrix

| Document control | |
|---|---|
| Owner (role) | ISMS manager |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval, and with the Statement of Applicability |

Every standards claim Midgard makes traces to a concrete, implemented control. This
matrix is the authoritative map; the inline `[STD:...]` tags in the source point back
here. It is a self-attestation of design conformance, **not** a certification —
formal FIPS 140-3 / Common Criteria / ISO 27001 certification is a deployment-and-lab
activity on top of these controls.

## Cryptographic standards (NIST FIPS)

| Standard | Requirement | Control (where implemented) |
|----------|-------------|------------------------------|
| **FIPS 203** (ML-KEM) | PQ key encapsulation | `crypto/pqc-agility` KEM; ML-KEM-1024 envelope in `services/kms`; hybrid X25519+ML-KEM-768 in `crypto/pq-mtls` |
| **FIPS 204** (ML-DSA) | PQ digital signatures | `crypto/pqc-agility` sign; IdP tokens + mesh certs (`services/iam`); audit chain (`crypto/audit-writer`); release signing (`tools/mg-sign`) |
| **FIPS 205** (SLH-DSA) | Stateless hash-based signatures | `crypto/pqc-agility` (alternative signature scheme, agility-selected) |
| **FIPS 197** (AES) | Symmetric AEAD | AES-256-GCM in `crypto/pqc-agility` (aead); KMS envelope + PQ-mTLS record layer |
| **FIPS 180-4 / RFC 2104 / RFC 5869** | Hash, MAC, key derivation | SHA-256, HMAC-SHA256, HKDF-SHA256, PBKDF2-HMAC-SHA256 and constant-time compare in `crypto/pqc-agility` (hash) — wrappers over the vendored RustCrypto `sha2`, `hmac`, `hkdf`, `pbkdf2` and `subtle` crates, pinned by NIST, RFC 4231 and RFC 5869 known-answer tests (`tests/hash_kat.rs`); the hybrid combiner's SHA3-256 is pinned by `tests/hybrid_kat.rs`. The primitives, their vectors and the questions for the independent cryptographic review are listed in [`docs/security/CRYPTO_REVIEW_HANDOFF.md`](../security/CRYPTO_REVIEW_HANDOFF.md) (VLD-ANB-MIDGARD-0024, VLD-ANB-MIDGARD-0059). Used by the PQ-mTLS handshake and resumption, KMS, TOTP and the connectors [MG-SEC-10] |
| **FIPS 140-3** | Cryptographic module / key custody | Hardware TrustRoot (HSM/PKCS#11 / TPM 2.0) seam in `services/kms` (RT-28); software root documented residual risk. *Module certification is a lab activity.* |
| **NIST SP 800-132 / RFC 9106** | Password storage | Argon2id (PHC string, vendored RustCrypto `argon2`) for every new password in `services/iam` (password); legacy PBKDF2-HMAC-SHA256 entries still verify and are re-hashed with Argon2id on sign-in (`UpgradingAuthenticator`). Enforced cost floors (Argon2id m ≥ 19 MiB, t ≥ 2, p ≥ 1; legacy PBKDF2 ≥ 210 000 iterations, the cost it was written at) and ceilings (PBKDF2 ≤ 10 000 000 iterations; Argon2id m ≤ 256 MiB, t ≤ 16, p ≤ 16), so a tampered entry can neither be weakened nor stall a sign-in; a new enrolment must be Argon2id. Development mode (`--dev`, loopback only) deliberately writes cheap PBKDF2 for its demo logins [MG-SEC-11] [VLD-ANB-MIDGARD-0025] |
| **NIST SP 800-90A** | Deterministic RNG / entropy | `OsRng` (OS CSPRNG) for all production randomness |

## Access control & security controls (NIST SP 800-53)

| Control | Requirement | Where |
|---------|-------------|-------|
| **AC-3** (Access Enforcement) | Deny-by-default enforcement | `crypto/policy` PDP; `services/governance` |
| **AC-16** (Security Attributes) | Mandatory markings/classification | `crypto/policy` markings + Bell–LaPadula lattice; projection propagates markings |
| **AU-9 / AU-10** (Audit protection / non-repudiation) | Tamper-evident, signed audit | PQ-signed append-only audit chain (`crypto/audit-writer`) |
| **SC-8 / SC-12 / SC-13** (Transmission / key mgmt / crypto) | Encrypted transit, PQ crypto | PQ-mTLS; KMS envelope; PQ primitives |
| **SC-28** (Protection at rest) | Encrypted at rest | KMS-sealed journals (RT-09..14, RT-42) |
| **SA-12** (Supply chain protection) | Trusted build/release | Reproducible builds, SBOM, PQ signature + attestation, air-gap bundle (`tools/*`, `deploy/`) |
| **IA-2 / IA-5** (Identification & authenticators) | MFA, credential mgmt | Password + TOTP + WebAuthn (`services/iam`, `admin/identity`) |
| **CP-9 / CP-10** (Backup / recovery) | Backup + tested restore | `docs/ops/{BACKUP_RESTORE,DR_PLAN}.md`; tested DR drill (RT-34) |

## Application security (OWASP ASVS)

| ASVS | Area | Where |
|------|------|-------|
| **V2** (Authentication) | MFA, phishing-resistant step-up | `services/iam`, `admin/identity` (WebAuthn, TOTP, Argon2id) |
| **V5** (Validation/encoding) | Fail-closed decoding | Hand-rolled codecs fail closed on malformed input (fabric, pq-mtls, audit) |
| **V14.2 / V14.3** (Build / secrets) | No secrets in source; secure build | CI secret scan; keys never in repo (KMS/OIDC identity); provenance gate |

## Management systems (ISO/IEC 27001:2022)

Midgard supplies technical controls an information security management system relies
on, mapped below to the Annex A numbering of ISO/IEC 27001:2022 (the 2013 numbering,
A.9 to A.15, is withdrawn). These rows describe the **product's** controls, which help
an operator meet a control in their own deployment. Veldris's own management system,
with its Statement of Applicability of all 93 controls, is in
[`isms/`](isms/README.md). Certification is organisational: it needs an approved
management system that has operated, an internal audit and a management review, then
an accredited certification body's audit.

| Annex A (2022) | Control | Product control (where implemented) |
|---|---|---|
| **5.15, 8.3** | Access control; information access restriction | Deny-by-default policy decision point with role, marking and purpose (`crypto/policy`, `services/governance`) |
| **5.16, 5.17, 8.5** | Identity; authentication information; secure authentication | Password with Argon2id, single-use one-time codes, post-quantum administrator passkeys (`services/iam`, `admin/identity`); WebAuthn and federation are libraries only |
| **5.18, 8.2** | Access rights; privileged access | Dual-control enrolment, least-privilege service identities; guarded admin actions and break-glass are libraries only (`admin/orchestrator`, `admin/breakglass`) |
| **5.3** | Segregation of duties | No self-approval on enrolment and human-gated actions |
| **8.24** | Use of cryptography | ML-KEM, ML-DSA, SLH-DSA, AES-256-GCM, SHA-2/3 and KDFs behind one agility layer; KMS envelope; PQ-mTLS (see the FIPS table above) |
| **8.15** | Logging | PQ-signed, append-only audit ledger re-verified at start (`crypto/audit-writer`); structured service logs |
| **8.16** | Monitoring activities | Liveness, readiness, Prometheus metrics and SLO breach gauges (`services/telemetry`); no alert rules or routing yet |
| **8.13** | Information backup | Uniform snapshot and verified restore of sealed journals (`docs/ops/BACKUP_RESTORE.md`, `admin/config/tests/dr_drill.rs`) |
| **5.30, 8.14** | ICT readiness for continuity; redundancy | Restore from snapshots (`docs/ops/DR_PLAN.md`); one replica per service, high availability specified only |
| **8.20, 8.21, 8.22** | Network security; network services; segregation | PQ-mTLS mesh, default-deny network policy, no egress (`crypto/pq-mtls`, `deploy/helm`) |
| **5.14** | Information transfer | Signed air-gap bundle verified against operator anchors (`tools/mg-bundle`) |
| **8.10, 5.34** | Information deletion; privacy and PII | Not implemented: stores are append-only ([RETENTION.md](RETENTION.md)) |
| **8.25, 8.28, 8.29** | Secure development life cycle; secure coding; security testing | Offline vendored builds, reproducibility check, SBOM and advisory gate, acceptance gate (`tools/ci`, `docs/dev/CI.md`) |
| **8.32** | Change management | Signed commits, reviewed pull requests, signed release tags (`tools/ci/verify-commits.sh`, `tools/ci/verify-tag.sh`) |
| **5.19–5.22** | Supplier and ICT supply chain | Vendored, checksum-verified dependencies; digest-pinned images and actions; licence allow-list (`tools/ci/vendor-check.sh`, `supply-chain/`) |
| **8.19** | Installation of software on operational systems | Verify-before-run release images (`deploy/images/service.Dockerfile`) |

## SOC 2 Trust Services Criteria (Security)

The 2017 Trust Services Criteria with the 2022 points of focus, common criteria only
(Security). The system proposed for an examination is Veldris's development, build,
signing and release of Midgard ([`isms/ISMS_SCOPE.md`](isms/ISMS_SCOPE.md)); the
product controls below are what that system delivers to customers. Entity-level
criteria are met, if at all, by Veldris's management system, not by product code.
No examination has been carried out.

| Criteria | Subject | Where |
|---|---|---|
| **CC1.1–CC1.5** | Control environment | [Staff code of conduct](isms/STAFF_CODE_OF_CONDUCT.md), [roles](isms/ROLES.md), [screening and disciplinary](isms/SCREENING_AND_DISCIPLINARY.md), [training record](isms/templates/TRAINING_AND_ACKNOWLEDGEMENT_RECORD.md) (drafts) |
| **CC2.1–CC2.3** | Information and communication | Claims ledger checked in CI ([CLAIMS.md](CLAIMS.md)); `SECURITY.md`; [information security policy](isms/INFORMATION_SECURITY_POLICY.md); incident notification (`docs/ops/INCIDENT_RESPONSE.md`) |
| **CC3.1–CC3.4** | Risk assessment | [Risk method](isms/RISK_METHOD.md), [residual-risk register](RESIDUAL_RISK_REGISTER.md), threat model (`docs/security/THREAT_MODEL.md`) |
| **CC4.1–CC4.2** | Monitoring of controls | Gate records (`gate-runs/`), [internal audit programme](isms/INTERNAL_AUDIT_PROGRAMME.md), [corrective actions](isms/CORRECTIVE_ACTIONS.md) |
| **CC5.1–CC5.3** | Control activities | This matrix; the [Statement of Applicability](isms/STATEMENT_OF_APPLICABILITY.md); the topic policies |
| **CC6.1** | Logical access, encryption and key management | Rulesets and signer lists; product policy decision point, KMS envelope, key ceremony |
| **CC6.2–CC6.3** | Registration, removal, least privilege | [Joiner, mover and leaver](isms/JOINER_MOVER_LEAVER.md); dual-control enrolment; release keys only on the signing runner |
| **CC6.4** | Physical access | Not assessable from the repository; see the Statement of Applicability, Annex A 7 |
| **CC6.5** | Disposal | Not implemented in the product ([RETENTION.md](RETENTION.md)) |
| **CC6.6–CC6.7** | Boundary protection; transmission | Default-deny network policy, loopback-bound edge, PQ-mTLS mesh, signed air-gap bundle; TLS at the edge is the operator's |
| **CC6.8** | Malicious software | Reproducible, signed, verify-before-run release; secret scanning |
| **CC7.1** | Vulnerabilities and configuration | Offline advisory scan on every run, weekly refresh, Renovate, [toolchain policy](../dev/TOOLCHAIN_POLICY.md) |
| **CC7.2** | Anomaly monitoring | Not met: product exposes metrics and logs but no alerting; Veldris's own monitoring is in the [logging and monitoring policy](isms/policies/LOGGING_AND_MONITORING.md) (draft) |
| **CC7.3–CC7.5** | Incidents and recovery | `docs/ops/INCIDENT_RESPONSE.md`, `docs/ops/DR_PLAN.md`, DR drill |
| **CC8.1** | Change management | Signed, reviewed changes; gated, signed releases; [quarterly review export](../dev/CHANGE_APPROVAL.md) |
| **CC9.1** | Business disruption | [Business continuity plan](isms/BUSINESS_CONTINUITY_PLAN.md) (draft); `docs/ops/DR_PLAN.md` |
| **CC9.2** | Vendors and partners | [Supplier register](isms/SUPPLIER_REGISTER.md) (draft); pinning and vendoring |

## Identity standards

| Standard | Where |
|----------|-------|
| **FIDO2 / WebAuthn** | Assertion verification for principals and admins (`services/iam/mfa`, `admin/identity/webauthn`) |
| **OIDC (JWKS + token)** | JWKS publishes the IdP ML-DSA key; token endpoint = the authenticator flow (`services/iam/oidc`); `/authorize` explicitly SAD-rescoped |
| **RFC 6238 (TOTP)** | HMAC-SHA256 TOTP (`services/iam/mfa`) |

## Notes on honesty

- Claims marked as **lab/deployment activities** (FIPS 140-3 module cert, ISO/CC
  certification, real HSM/GPU/cluster) are *controls implemented in code* here; the
  formal certification runs on a deployed system (see RT-40 for the deployment-tier
  acceptance plan).
- Where a standard is approximated offline (the WebAuthn assertion core, which
  checks the client-data type, challenge and origin, the RP id, user presence, user
  verification by policy and the signature counter, without COSE/CBOR registration
  parsing), the seam is designed for the certified implementation to drop in —
  documented at the call site.
