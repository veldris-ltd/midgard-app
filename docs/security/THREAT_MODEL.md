# Midgard Threat Model

| Document control | |
|---|---|
| Owner (role) | Security officer |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | Each release, and whenever a trust boundary changes (review log at the end) |

Scope: the Midgard enclosure — its crypto, transport, identity, key custody,
governance, data platform, admin plane, and supply chain. Methodology: STRIDE over
the trust boundaries, with each threat mapped to the implemented, tested control.

## Assets

- **Classified data** in the object fabric, datasets, and the common operating
  picture (Heimdall).
- **Long-lived secrets**: the KMS trust root, the IdP/CA signing key, workload keys,
  audit-signing keys, credentials.
- **Integrity of record**: the PQ-signed audit chain and config history.
- **Availability** of the enclosure services.

## Adversaries

1. **Harvest-now, decrypt-later (HNDL)** — records traffic/ciphertext today to break
   with a future quantum computer. *This is the defining adversary; it is why every
   cryptographic primitive is post-quantum.*
2. **Malicious/compromised insider** — an operator or admin abusing access.
3. **On-path network attacker** inside the enclosure network.
4. **Supply-chain attacker** — tampering with builds, dependencies, or releases.
5. **Host/memory attacker** — reading process memory, swap, or snapshots.

## Trust boundaries

- Browser/console ⇄ **HTTP/JSON gateway** (session termination, auth).
- Service ⇄ service over **PQ-mTLS** (mutual auth, hybrid KEM).
- Process ⇄ **KMS trust root** (ideally an HSM/TPM device boundary).
- Enclosure ⇄ **outside world** — *closed by default* (NFR-PRV-1: no egress).
- Heimdall console ⇄ **map tile source** — *none by default* (NFR-PRV-1). The signed
  console is the `none` build: no tile code, no tile host, no outbound connection. A
  `mirror` build fetches tiles from one HTTPS origin inside the enclosure, so the
  boundary is not crossed. A `public` build fetches them from three public hosts: a
  demo build only, outside the enclosure, never deployed in one.
- Build/release runner ⇄ artefacts (supply chain).

## STRIDE

Each control below is in a running service unless it is marked *library only*: a
tested library that no deployed service uses yet, graded `reference` in the claims
ledger ([CLAIMS.md](../compliance/CLAIMS.md)), with the ledger row named. A library-only
control does not mitigate the threat in a deployment today; the residual-risk register
row for it is PARTIAL. [AMN-SOC-006]

### Spoofing (identity)
- *Threat:* impersonating a workload, user, or the CA.
- *Controls:* PQ-mTLS mutual auth with IdP-issued certs (`crypto/pq-mtls`,
  `services/iam`); ML-DSA-signed tokens verified on every request
  (`services/http-gateway`); password and a single-use one-time code for principals,
  and a post-quantum passkey with a one-time code for administrators (RT-29/30).
  *Library only:* WebAuthn assertion verification, and federation that verifies
  upstream assertions before minting local tokens (`webauthn-oidc-federation`). **HNDL:** hybrid X25519+ML-KEM handshake, fail-closed if PQ is unavailable —
  no classical-only downgrade.

### Tampering (integrity)
- *Threat:* altering data at rest, audit records, config, or releases.
- *Controls:* KMS-sealed append-only journals with the sequence bound into the AEAD
  AAD — a reordered/spliced/edited record fails authentication on replay (RT-09..14);
  PQ-signed audit chain (`crypto/audit-writer`, `verify_chain`); *library only:* the
  signed, hash-linked config history (`config-reconciliation`); reproducible builds + PQ-signed artefacts + SBOM
  (`mg-sign`/`mg-verify`/`mg-sbom`), verified fail-closed. A tampered backup is
  rejected on restore (RT-34 drill).
- *Threat:* loading signed software that is old, swapped, or checked against the wrong
  key. *Controls:* signatures are checked over the raw bytes of a model manifest or a
  bundle manifest before either is parsed; Bifrost's artefact registry and
  `mimir-server` keep a persisted release floor (`attest::ReleaseFloor`) and refuse an
  older signed release, or the same version with different content; model weights are
  hashed through the handle that is then read, never re-opened by path, and a sidecar
  engine that can only load by path is given a read-only copy staged from that handle
  into a directory only `mimir-server` writes, never the model directory; and the
  release image verifies against the pinned `/trust/release-trust.pub` only, with no
  environment override. [MG-SEC-14]
- *Threat:* replaying a captured signed Heimdall feed observation, or one certified
  feed submitting another feed's observations, to regress or inflate a track.
  *Controls:* each observation carries its feed's monotonic sequence inside the
  signed bytes (observation format version 2; version 1 is refused at decode). After
  the signature verifies, and only then, the feed gateway's `ReplayGuard` refuses a
  sequence of 0 (`SequenceUnset`), a sequence not above the feed's last admitted one
  (`SequenceNotMonotonic`), an `observed_at` outside the freshness window around the
  server's clock (`Stale`; `heimdall-feed --max-observation-skew`, default 300 s, and
  `--max-observation-age`, default seven days) and an id among the feed's last 4,096
  (`Replayed`). `heimdall-feed` holds one guard across requests and seals each feed's
  last sequence in `feed-sequences.sealed` before fusing, so a restart does not reopen
  replay; the feed named must be the PQ-mTLS peer's own service, or delegated to it in
  the feed registry (`NotFromPeer`). Every refusal is audited with a reason code.
  [VLD-ANB-MIDGARD-0041] [VLD-ANB-MIDGARD-0015]

### Repudiation
- *Threat:* denying an action was taken.
- *Controls:* edge admission, every object-fabric call, human-gated action approvals
  and dual-control principal enrolment are sealed into the PQ-signed audit chain
  (`audit-ledger`, `human-gated-actions`, `dual-control-enrolment`). *Library only:*
  admin commits as one linked, dual-approved transaction (`admin-guarded-actions`,
  RT-31) and break-glass grant, expiry and review (`break-glass`, RT-32). DR actions and
  host-level changes are not in any ledger; the incident record is their trail
  (`docs/ops/INCIDENT_RESPONSE.md`). Post-mortems read the chain and that record, not
  memory.

### Information disclosure (confidentiality)
- *Threat:* leaking classified data or secrets; exfiltration; HNDL capture.
- *Controls:* **no egress** — the enclosure makes no outbound calls; telemetry is
  zero-dependency and pull-only (RT-33). Data at rest is AES-256-GCM under an
  ML-KEM-1024-wrapped key sealed to the trust root (`services/kms`). PQ-mTLS record
  layer protects data in transit. Deny-by-default Bell–LaPadula markings + purpose
  gate filter every read (`crypto/policy`, `services/governance`). Key material is
  wiped on drop with `zeroize`: long-lived keys in `SecretBytes`/`SecretArray`, and
  derived secrets (traffic secrets, resumption secrets, ticket keys, KMS DEKs, ML-KEM
  and X25519 shared secrets) in `SecretArray` or `Zeroizing`. Every mesh service calls
  `mlockall(MCL_CURRENT | MCL_FUTURE)` at start (`service_runtime::harden_process`),
  so the whole process is kept out of swap; until that succeeds each secret is
  `mlock`ed on its own, and no secret is ever unlocked on drop, because Linux locks
  are page-granular and an unlock would also release a neighbouring key's page
  (VLD-ANB-MIDGARD-0036). *Residual:* the process lock is best-effort: it needs
  `RLIMIT_MEMLOCK` set to unlimited (or `CAP_IPC_LOCK` with an unlimited limit), and a
  service that cannot take it logs one line and runs with per-secret locks only;
  copies the compiler leaves in registers or on the stack, and the internal state of
  the RustCrypto hash and HMAC types, are not wiped; the software KMS root exposes the
  root in memory unless a hardware root is used, and none is in use yet
  (`hardware-key-custody`: reference; `services/kms/RESIDUAL_RISK.md`).
- *Threat (map tiles):* the Heimdall console's map tiles egressing from the enclosure.
  *Controls:* the tile source is fixed at build time and fails closed: `none` by
  default (the signed build), `mirror` (one HTTPS origin inside the enclosure), or an
  explicitly named `public` demo build; any other setting, or a mirror that names a
  public tile host, stops the build; `test:bundle` checks each build's `dist/` holds
  only its own hosts. [NFR-PRV-1]
- *Threat (map tiles, `public` demo build only):* tile requests name the area in view,
  so a view framed on the tracks would reveal where they are; each request also reveals
  the console's origin, the client's IP address, the time and a DNS lookup, and leaves
  the tiles in the browser's HTTP cache. *Controls:* camera moves the tracks decide
  pause tile loading until the user's next move (a pause defers the request; a move
  near a track then loads that area); allow-listed URLs only, no cookies, credentials,
  referrer or redirects; a mirror keeps all of it inside the enclosure. Residual risk
  register: "Map tile requests reveal the area being viewed". [NFR-PRV-1]

### Denial of service
- *Threat:* exhausting the gateway or a service.
- *Controls:* per-identity token-bucket rate limiting + per-connection quotas
  (RT-25); readiness gating and SLO breach observability (RT-33); restore from verified
  snapshots (RT-34; the objectives the design supports are in `docs/ops/DR_PLAN.md`). *Residual:* full multi-node clustering DoS resilience is a
  deployment-tier concern (RT-40).
- *Threat:* a hostile or broken tile source exhausting the Heimdall console by
  decoding (an oversize body, an image of huge dimensions, a vector-tile decompression
  bomb, a body that never ends, or many tiles adding up). *Controls:* streamed bodies
  capped at 2 MB (1 MB terrain), oversize `Content-Length` refused before reading;
  raster tiles exactly 256 × 256 (512 × 512 terrain) by header before decoding and
  again after; vector geometry validated and its points counted, exactly as it will be
  built, before any is built, with features and points capped; at most 500 labels a
  tile, each cut to 200 characters; the map's decoded tiles held to 64 MB off screen
  and 128 MB on screen, the globe's to 64 MB (a 512-px terrain tile weighs 1 MB); decoding in a same-origin module worker
  with about 2 s per tile; 15 s per request. Fuzz-style tests cover each. [FR-H-1]

### Elevation of privilege
- *Threat:* gaining capabilities beyond one's role.
- *Controls:* no all-powerful role; strictly read-only Auditor; scoped, expiring
  role bindings; step-up + fresh re-auth for admin scopes; **dual control** with no
  self-approval on principal enrolment (`dual-control-enrolment`). *Library only:*
  dual control for other high-risk actions via the guarded-action orchestrator, gated
  on a single-use time-boxed token (`admin-guarded-actions`, RT-31), and **break-glass**,
  time-boxed, alerted, capability-scoped and auto-expiring with mandatory review
  (`break-glass`, RT-32); until they are served, the interim procedures in
  `docs/ops/RUNBOOKS.md` (RB-5, RB-6) apply. Deny-by-default PDP; read-up blocked by
  clearance dominance.

## Cross-cutting posture

- **Fail closed**: every verification, authorisation, durability replay, and
  revocation check denies on error rather than proceeding.
- **Post-quantum throughout**: FIPS 203/204/205 for KEM/signatures; hybrid KEM in
  transit; no classical-only fallback.
- **Sovereign / air-gapped**: builds are vendored and run with `--network none`; the
  runtime makes no outbound connection.

## Known residual risks (accepted / tracked)

| Risk | Status | Reference |
|------|--------|-----------|
| Software KMS root secret in process memory | Documented; no hardware root is in use (`hardware-key-custody`: reference); the hardware custody route is an owner decision | `services/kms/RESIDUAL_RISK.md` (RT-28) |
| Dual control for admin changes other than enrolment, break-glass, and configuration reconciliation are library only | Tracked; interim manual procedures in `docs/ops/RUNBOOKS.md` RB-5 and RB-6 | RF-AD-1, RF-AD-3, RF-CA-11 |
| Best-effort secret zeroization; process-wide mlockall needs an unlimited `RLIMIT_MEMLOCK` (no guard pages) | Tracked | RT-39, VLD-ANB-MIDGARD-0036 |
| No deployment-tier (real cluster/HSM/GPU) acceptance yet | Tracked | RT-40 |
| Product-console HTTP transports (non-Midgard) not built | Tracked | RT-37/45 |
| Demo clients: collection names, and the number and levels of withheld rows, are visible to every persona (a withheld row carries no id, body or compartment) | Accepted (demo, as the web consoles) | `clients/core/src/source.rs` |
| Demo clients: Mimir feedback rows carry `prov = "verified"` from the mocks; it is a provenance label, not a signature, and nothing checks it. Shells render it with a demo qualifier, never as a check mark | Accepted (demo); shells must qualify it | `clients/core/src/consoles/mimir.rs`, `clients/core/src/demo/audit.rs` |
| Clients: the sealed cache and offline queue persist on the device per persona (AES-256-GCM under the device's ML-KEM root; the whole file sealed, so ids and markings are not readable at rest). On Apple the root cannot live in the Secure Enclave: it is Enclave-wrapped at rest and in process memory (mlocked where the OS allows) while unlocked, so it is reported `NonExtractable`, not `HardwareBacked` | Accepted (demo; owner decision, 16 Nov 2026) | `clients/keystore/src/sealed_root.rs`, `clients/core/src/session.rs` |
| Apple client: the 32-byte data key that unwraps the root crosses the binding at enrolment and at each unlock; Rust zeroises its own copy, but UniFFI's intermediate buffers are freed without being wiped | Tracked (a later UniFFI with custom buffers, or an audited wipe) | `clients/ffi/src/key_root.rs` |
| Clients: audit rows carry no action id, so a source could swap the audit ids of two identical actions and the device could not tell; the device signs each statement with its own key (sealed to the root) and shows a row as device-signed only after a check | Accepted while the demo enclosure writes both rows; the gateway's rows must carry the action id | `clients/core/src/session.rs` (`row_is_for`), `clients/core/src/device_audit.rs` |
| Clients: a build that could open an unpinned demo dataset would trust any dataset key | Prevented: the release build graph never enables `demo-unpinned` (`tools/ci/no-test-backend.sh`) | `clients/core/src/demo/` |

Review this document each release and whenever a trust boundary changes, and record
each review here.

| Date | Reviewer (role) | Trigger | Outcome |
|------|-----------------|---------|---------|
| 2026-12-10 | Drafted for the security officer; not a review by the owner | AMUN finding AMN-SOC-006 | Library-only controls marked against the claims ledger |
