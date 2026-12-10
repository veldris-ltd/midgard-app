# Data Residency & Sovereignty

| Document control | |
|---|---|
| Owner (role) | Data protection lead |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval |

Midgard is **sovereign by construction**: it runs entirely inside the customer's
enclosure and makes **no outbound network connection** (NFR-PRV-1). Data residency is
therefore not a policy overlay bolted on afterwards — it is a structural property of
the platform, enforced and testable in code.

## The guarantee

| Data class | Where it lives | Leaves the enclosure? |
|------------|----------------|-----------------------|
| Object fabric / datasets / operating picture | In-enclosure KMS-sealed stores | **No** |
| Long-lived secrets (KMS root, CA/IdP keys, workload keys) | In-enclosure keystore files: the ML-DSA keys sealed under an ML-KEM-1024 root, the root wrapped under an operator passphrase (PBKDF2-HMAC-SHA256, 600,000 iterations, AES-256-GCM). An HSM/TPM root (`RootWrap::External`) is supported by the format but not yet wired to a device. | **No** |
| Audit chain, config history | In-enclosure append-only sealed journals | **No** |
| Credentials / MFA enrolments | In-enclosure durable directory (encrypted) | **No** |
| Telemetry (logs, metrics, traces) | In-enclosure; **pull-only** collector | **No** |
| Model weights / inference | In-enclosure model server / GPU | **No** |
| Heimdall console map tiles | None by default (the signed console has no tile code); a `mirror` build fetches them from one origin inside the enclosure | **No.** Only a `public` build, a demo outside the enclosure, requests tiles from public hosts, which learn the area viewed |

## How residency is enforced (not just promised)

- **No egress client.** The OSS core has no outbound network dependency; the telemetry
  crate is *zero-dependency* pure-std and literally cannot dial out (RT-33). The
  release/build path runs `--network none` over vendored dependencies.
- **Pull, don't push.** Observability is scraped by an in-enclosure collector
  (`/metrics`, `/health`, `/ready`); nothing is exported.
- **Encrypted at rest, in place.** Every durable store is sealed under a KMS-wrapped
  key that never leaves the enclosure. In the software tier its custody root is held in
  a keystore file only wrapped under an operator passphrase kept apart from the data;
  with a hardware root, the root would never leave the device. [VLD-ANB-MIDGARD-0007]
- **Encrypted in transit, internally.** Service-to-service is PQ-mTLS; there is no
  external transit to reside anywhere else.
- **No tile egress in the console.** The Heimdall console's map tile source is fixed at
  build time and fails closed: `none` (the default, and the build the release signs,
  pinned in `tools/ci/js-artefacts.sh`) holds no tile code or host; `mirror` holds only
  the enclosure's own mirror; `public` is a demo build only, refused unless the console runs on its mock. CI's `js-build` job runs
  `pnpm --filter @midgard/console-heimdall test:bundle`, which checks each build's
  `dist/` and that any other setting stops the build. [NFR-PRV-1]
- **Sandboxed ingress.** Connectors that would reach out enforce `SandboxPolicy`
  egress checks and are **air-gapped by default** — an egress-violating connector is
  blocked (RT-27).

## Jurisdiction mapping

Because all processing and storage are physically located wherever the enclosure is
deployed, data residency follows the deployment site 1:1:

| If deployed in… | Data resides in… | Relevant regime (customer-assessed) |
|-----------------|------------------|--------------------------------------|
| EU/EEA site | that site | GDPR — Midgard is the processor; controller obligations stay with the operator |
| UK site | that site | UK GDPR / DPA 2018 |
| National / air-gapped enclave | that enclave | national sovereignty / classified-handling rules |

Midgard does not replicate data across sites unless the operator explicitly configures
cross-node replication (Heimdall picture-sync / DR), which itself runs **only over
PQ-mTLS between the operator's own nodes** — the operator controls where those nodes
are, so cross-border transfer never happens without their action.

## Operator responsibilities

- Choose deployment sites to satisfy residency obligations.
- Configure any cross-node replication/DR only between sites in acceptable
  jurisdictions.
- Act as data controller for personal data. The processor-side technical controls
  Midgard provides are access control (deny-by-default policy, clearance and
  compartments), encryption at rest and in transit, an immutable, signed audit trail,
  and erasure by crypto-shredding for the identity directory and the object fabric
  store: a principal (`mg-admin principal erase`, under dual control) or an object
  (`mg-admin erase object`) is sealed under its own data key, and destroying the key
  makes it unreadable in every copy of the store, backups included once the key
  vault's own backups from before the erasure have expired. Retention periods per
  object type in `retention.json` are enforced at every gateway boot and by
  `mg-admin retention sweep`, each disposal recorded in the ledger; a password change
  destroys the earlier hash. The Forge dataset, Heimdall, Bifrost and admin stores
  have documented operator procedures instead, the audit ledger is exempt by design
  (its erasure entries name only a pseudonym), and subject export is not available.
  [RETENTION.md](RETENTION.md) sets out each store's path and the controller's
  obligations. (AMN-SOC-009) [VLD-ANB-MIDGARD-0070] [VLD-ANB-MIDGARD-0087]
- Treat the published sample data as evaluation data: its personal-data screening is
  [DATA_PROTECTION_SCREENING.md](DATA_PROTECTION_SCREENING.md), and data loaded or fed
  into a deployment is the operator's to assess. [VLD-ANB-MIDGARD-0074]
- On Kubernetes, keep the enclosure's keystores, passphrases and seeds out of etcd
  (the chart's `csi` or `externalSecrets` provider), or encrypt etcd at rest with a KMS
  v2 provider before using Kubernetes Secrets; an etcd backup is a copy of every Secret
  in it ([deploy/helm/midgard/README.md](../../deploy/helm/midgard/README.md)).
  [VLD-ANB-MIDGARD-0018]

See [COMPLIANCE_MATRIX.md](COMPLIANCE_MATRIX.md) for the control-level standards
mapping and `docs/security/THREAT_MODEL.md` for the disclosure/exfiltration threats
these residency controls address.
