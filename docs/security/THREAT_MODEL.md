# Midgard Threat Model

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

### Spoofing (identity)
- *Threat:* impersonating a workload, user, or the CA.
- *Controls:* PQ-mTLS mutual auth with IdP-issued certs (`crypto/pq-mtls`,
  `services/iam`); ML-DSA-signed tokens verified on every request
  (`services/http-gateway`); real WebAuthn assertion + password + TOTP for principals
  and admins (RT-29/30); federation verifies upstream assertions before minting local
  tokens. **HNDL:** hybrid X25519+ML-KEM handshake, fail-closed if PQ is unavailable —
  no classical-only downgrade.

### Tampering (integrity)
- *Threat:* altering data at rest, audit records, config, or releases.
- *Controls:* KMS-sealed append-only journals with the sequence bound into the AEAD
  AAD — a reordered/spliced/edited record fails authentication on replay (RT-09..14);
  PQ-signed audit chain (`crypto/audit-writer`, `verify_chain`); signed, hash-linked
  config history; reproducible builds + PQ-signed artefacts + SBOM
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
- *Controls:* every consequential action (query/apply, admin commit, dual-control
  approval, break-glass grant/expiry/review, DR action) is sealed into the PQ-signed
  audit chain as one linked transaction (RT-31/32). Post-mortems read the chain, not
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
  root in memory unless a hardware root is used (`services/kms/RESIDUAL_RISK.md`).
- *Threat (fused picture):* an analyst permitted to read the Heimdall picture reading
  tracks built from feeds they are not cleared for, or a replica lowering a track's
  marking. *Controls:* `heimdall-feed --feed-markings` declares each feed's marking
  (never below `--resource-marking`); each entity carries the join of its feeds'
  markings, in its sealed and replicated bytes, and a merge keeps the join of both
  copies' markings; `ReadPicture` returns and counts only the entities the reader's
  certified clearance dominates. *Residual:* markings are per feed, not per
  observation; layer names are shown to every permitted reader. [NFR-SEC-2]
- *Threat (options):* a cleared analyst's options, or the prompt behind them, carrying
  tracks a lower-cleared analyst may not read; or a model citing evidence it was not
  given. *Controls:* `RequestOptions` builds the prompt only from the entities the
  caller's clearance dominates and declares their joined marking to Mimir, which
  refuses a marking its model is not accredited for; one option citing what that
  picture does not hold refuses the whole answer; an option set is proposed only by a
  caller cleared for what it cites, and a proposal is listed, decided and executed only
  by callers cleared for its marking. [RF-CA-10] [NFR-SEC-2]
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
  (RT-25); readiness gating and SLO breach observability (RT-33); DR restore within
  RTO/RPO (RT-34). *Residual:* full multi-node clustering DoS resilience is a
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
  role bindings; step-up + fresh re-auth for admin scopes; **dual-control** for
  high-risk actions via the guarded-action orchestrator, gated on a single-use
  time-boxed token (RT-31); **break-glass**, opened by a second person, is time-boxed,
  alerted, and auto-expiring with mandatory review, and unlocks principal enrolment
  only, never role grants (RT-32, RF-AD-2). Deny-by-default PDP; read-up
  blocked by clearance dominance.
- *Threat (administration):* one administrator, or whoever holds the state directory,
  changing who may do what alone. *Controls:* every change to who may do what that the
  gateway serves (principal enrolment, role grants) runs through the guarded-action orchestrator: simulated
  against the served policy, approved by a second administrator, written only under a
  single-use commit token, and sealed in one chain; a test fails if a route or a call
  goes around it. Once the enclosure holds its two administrators, `mg-admin` refuses
  offline every change to who may do what. One administrator may not hold the
  auditor's role with one that changes something, or the break-glass approver's with
  one that requests it (`docs/security/ROLE_CONFLICTS.md`). Inside a break-glass window
  the officer who opened it is the second person for its holder's enrolments, so one
  administrator and one officer suffice; neither does alone. *Residual:* someone
  holding the host, the state directory and its passphrase can still change the files
  without `mg-admin`. [RF-AD-1] [RF-IAM-5]
- *Threat (relay):* a peer speaking to `heimdall-feed` for a user it did not
  authenticate, or for more than the user may read. *Controls:* only a peer whose
  roles policy permits `Relay` may name a user (the gateway's `fabric-gateway` in the
  shipped policy); the user reads at the meet of their clearance and the clearance
  the channel certified for the relaying peer; each request is authorised and audited
  as `user:<subject>` by the user's roles, with the relay recorded; a relayed decision
  must carry the step-up the gateway checked, and whoever proposed an action cannot
  decide it. *Residual:* `heimdall-feed` trusts the relaying peer's word for who the
  user is and which roles they hold, bounded by that peer's certified clearance, so a
  compromised gateway can act for any user up to it. [RF-H-4] [NFR-AI-1]
- *Threat (agent):* the model, steered by injected content or simply wrong, changing
  the fabric. *Controls:* the gateway's governed loop runs a turn with the tools policy
  gives the signed-in user, grounds it under their clearance and purpose, reads the
  model's answer only as the output contract (anything else is a refusal), guards and
  evaluates it, and suspends every proposed action in the ledger: a human-gated one
  runs only after its approval is decided with a fresh one-time code, any other only
  when the user confirms it; execution takes the same redeeming path as any gated
  action, and an action that only replaced objects can be undone unless they changed
  since. *Residual:* a person can approve what they do not read; proposals are held
  in memory. [RF-MI-4] [NFR-AI-1]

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
| Software KMS root secret in process memory | Documented; use hardware root in prod | `services/kms/RESIDUAL_RISK.md` (RT-28) |
| Best-effort secret zeroization; process-wide mlockall needs an unlimited `RLIMIT_MEMLOCK` (no guard pages) | Tracked | RT-39, VLD-ANB-MIDGARD-0036 |
| No deployment-tier (real cluster/HSM/GPU) acceptance yet | Tracked | RT-40 |
| Product-console HTTP transports (non-Midgard) not built | Tracked | RT-37/45 |
| Demo clients: collection names, and the number and levels of withheld rows, are visible to every persona (a withheld row carries no id, body or compartment) | Accepted (demo, as the web consoles) | `clients/core/src/source.rs` |
| Demo clients: Mimir feedback rows carry `prov = "verified"` from the mocks; it is a provenance label, not a signature, and nothing checks it. Shells render it with a demo qualifier, never as a check mark | Accepted (demo); shells must qualify it | `clients/core/src/consoles/mimir.rs`, `clients/core/src/demo/audit.rs` |
| Clients: the sealed cache and offline queue persist on the device per persona (AES-256-GCM under the device's ML-KEM root; the whole file sealed, so ids and markings are not readable at rest). On Apple the root cannot live in the Secure Enclave: it is Enclave-wrapped at rest and in process memory (mlocked where the OS allows) while unlocked, so it is reported `NonExtractable`, not `HardwareBacked` | Accepted (demo; owner decision, 16 Nov 2026) | `clients/keystore/src/sealed_root.rs`, `clients/core/src/session.rs` |
| Apple client: the 32-byte data key that unwraps the root crosses the binding at enrolment and at each unlock; Rust zeroises its own copy, but UniFFI's intermediate buffers are freed without being wiped | Tracked (a later UniFFI with custom buffers, or an audited wipe) | `clients/ffi/src/key_root.rs` |
| Clients: audit rows carry no action id, so a source could swap the audit ids of two identical actions and the device could not tell; the device signs each statement with its own key (sealed to the root) and shows a row as device-signed only after a check | Accepted while the demo enclosure writes both rows; the gateway's rows must carry the action id | `clients/core/src/session.rs` (`row_is_for`), `clients/core/src/device_audit.rs` |
| Clients: a build that could open an unpinned demo dataset would trust any dataset key | Prevented: the release build graph never enables `demo-unpinned` (`tools/ci/no-test-backend.sh`) | `clients/core/src/demo/` |

Review this document each release and whenever a trust boundary changes.
