# Retention schedule: durable stores and personal data

| Document control | |
|---|---|
| Owner (role) | Data protection lead |
| Approver (role) | Accountable executive |
| Version | 0.2 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval, and when another store gains a software disposal path |

What each durable store keeps, what personal data it may hold, how long, and how that
data will be removed. [VLD-ANB-MIDGARD-0070] [NFR-PRV-1]

**Read this first.** Every durable store is a sealed journal
(`audit_writer::SealedJournal`, see [BACKUP_RESTORE.md](../ops/BACKUP_RESTORE.md)).
Since AMUN finding AMN-SOC-009, the two stores that hold most personal data, the
**identity directory** and the **object fabric store**, erase by **crypto-shredding**:

- Each principal's directory records, and each object and each link in the object
  store, are sealed with AES-256-GCM under a data key of their own. The data keys live
  in a small vault beside the store (`identity.directory.keys`, `objects.store.keys`),
  itself a sealed journal under the same custody root, so every data key is wrapped
  under the root and its records carry the root's origin tag (AMN-CRY-001).
- **Erasure destroys the data key**: the vault records an authenticated tombstone and
  is rewritten without the key. From then on the erased records cannot be read from
  any copy of the store, the live file, an earlier copy or a backup, by anyone,
  including the holder of the custody root. What can still read them is a copy of the
  **vault** taken before the erasure together with the custody root and its passphrase;
  see "Backups" below for how long that window lasts.
- The store then **compacts**: its journal is rewritten without the erased records
  and with a tombstone that names no one (the directory's names a keyed pseudonym,
  the object store's only the destroyed key ids). Compaction never moves the
  journal's authenticated head back, so a copy from before it is refused as rolled
  back (AMN-CRY-010).
- **Replacing** a principal's credentials (a password change, a rehash on sign-in, a
  re-activation) writes the new record under a fresh key and destroys the old one, so
  an earlier password hash or TOTP secret is unreadable at once ("not at all once
  replaced" below is enforced). Updating an object keeps its key; the superseded
  version is dropped at the next compaction.
- A store written by an earlier build keeps reading; the object store reseals itself
  under per-record keys the first time this build opens it, and the directory's
  earlier records are resealed by the first compaction (every gateway boot compacts).

Subject **export** is not implemented. The Forge dataset store, the Heimdall store,
the Bifrost stores and the admin stores still have no software deletion path: their
disposal is the operator procedure in the schedule below.

## The schedule

The stores are those of [BACKUP_RESTORE.md](../ops/BACKUP_RESTORE.md), "The stores".

| Store | Personal data it may hold | Retention target | Disposal path, and its state |
|-------|---------------------------|------------------|------------------------------|
| Audit ledger (`FileLedger`, `governance.ledger` and each service's ledger) | Principal identifiers, the action and resource of every decision, timestamps | The operator's audit retention period for accountability records; never shorter than the investigation and legal-hold periods that apply | **None, by design** (the ledger is signed, chained evidence). Compensating approach below: entries carry identifiers, never content, and an erasure's own entries carry only a pseudonym. The operator records the exemption |
| Object fabric (`objects.store`) | Whatever the ontology models: people, contacts, locations, free text | Per object type, set in `retention.json` (days since the object was last written) | **Implemented.** Per-object and per-link data keys; `mg-admin erase object` (gateway stopped, recorded in the ledger under the operator's request reference, never the object id) erases an object and every link touching it; the retention sweep at every gateway boot, or `mg-admin retention sweep`, disposes of objects past their type's period and records each disposal (type, count, period) in the ledger first; compaction drops the erased records |
| IAM directory (`identity.directory`) | Principal identifiers, password hashes, MFA enrolments, clearances | Life of the account; earlier password hashes and TOTP secrets not at all once replaced | **Implemented.** Per-principal data key, rotated on every credential change (the old key destroyed); `remove` and `erase` (`mg-admin principal remove|erase`, under dual control through the gateway) destroy the key, leave a tombstone with a keyed pseudonym and the session-generation floor, and compact. An erasure's dual-control id, its parked request once settled, and its ledger entries name only the pseudonym |
| Forge dataset store (`<worker state>/datasets`) | Source rows synced from external systems, with lineage | Per dataset, the source system's retention; superseded versions after the operator's version-retention period | **Documented operator procedure** (below, "Forge dataset store"); the per-version data-key design is specified there and not yet built |
| Bifrost registry / fleet | Installation identifiers and operator names on admissions | Life of the installation plus the operator's audit retention | **Documented operator procedure**: these are operational records of named installations, kept for the audit retention; an operator name is an identifier, not content. Decommissioned installations are not compacted out yet |
| Heimdall store | Observed entities and tracks, which can be people or their vehicles | The operational picture's retention period, set by the operator | **Documented operator procedure**: rotate the picture store (stop the service, remove its journal files together with their `.head` files, start empty) at the end of the period; per-entity keys as for the object store are the planned path |
| Admin stores (`admin/config`, `admin/identity`, `admin/privilege`, `admin/breakglass`, `admin/totp.journal`) | Administrator identities, public passkeys, role bindings, approvals, break-glass grants | Life of the administrator's account plus the audit retention for approvals and grants | **Documented**: administrators are few, named, accountable staff; their records are accountability records and follow the ledger. The one-time-code store uses the directory's format, so each administrator's TOTP secret is under its own data key and a reset destroys the old one |
| Parked enrolments and lifecycle requests (`admin/pending.journal`) | The requested principal's identity, roles and clearance until approved or rejected | Until approved or rejected | **Partly implemented**: no credential material is kept (VLD-ANB-MIDGARD-0066); a settled erasure request is compacted out of the journal; other settled requests stay until the journal is next compacted. Nothing expires a request that is never settled; reject it |

### Forge dataset store

The dataset store is not a journal: each committed version is one immutable blob,
`datasets/objects/<content id>`, sealed with a fresh KMS envelope under the worker's
custody root, and each branch is a ref file. Until it is built (it touches the
versioned-store sealing that AMUN work package G changes), the disposal path is this
operator procedure, which the controller records:

1. Stop the Forge worker.
2. To dispose of a dataset, or of versions past the version-retention period, delete
   the store directory (`datasets/`) and re-sync from the source system, which holds
   the authoritative rows and their retention. A partial deletion of blobs is refused
   at the next start (a ref to a missing blob fails closed), by design.
3. Backups taken before step 2 keep the deleted versions readable to whoever holds the
   worker's custody root and passphrase until those backups expire.

The specified software path, for the follow-on: a `DataKeyVault`
(`audit_writer::shred`) beside the store, `datasets/data-keys`; each version's dataset
bytes sealed under a per-version data key from it (the envelope under the custody root
kept for the blob's header and lineage); disposing of a version destroys its key and
deletes its blob, and the lineage keeps the content id and a tombstone, not the data.

### The audit ledger: the compensating approach

The ledger cannot be erased from without destroying its value as evidence, so subject
erasure does not reach it, and the controller records that exemption (UK GDPR / GDPR
Art. 17(3)(b) and (e): legal obligation, and the establishment or defence of legal
claims, where they apply). What limits the personal data in it:

- **Identifiers, never content.** An entry names an actor, an action and a resource:
  a principal's name, an object's id or type, a token id. No object properties,
  passwords or credential material are ever written to it.
- **Unknown names are hashed.** A username that is not enrolled is recorded as
  `unknown:<HMAC>`, under the gateway's actor-hash key, so a password typed into the
  username box never lands in it (VLD-ANB-MIDGARD-0065).
- **An erasure names only a pseudonym.** The request and approval of
  `principal erase` are recorded against `principal:erased:<pseudonym>`, an HMAC of
  the name under the directory's custody root, and the request's id in the
  dual-control ledger does not contain the name. An object erasure records the
  operator's request reference; a retention disposal records the type, count and
  period. The holder of the custody root can still answer "was X erased?" by
  computing X's pseudonym.
- What it does not cover: entries written **before** an erasure (logins, the
  principal's own actions, their enrolment) name the principal and stay. That is the
  exemption above; keep `--justification` free of names, since the dual-control
  ledger keeps it.

Outside the journals:

| Material | Personal data | Retention |
|----------|---------------|-----------|
| Keystores and keystore passphrases | None (keys) | Life of the key; destroyed on rotation per [PKI.md](../ops/PKI.md) |
| Backups and snapshots | A copy of every store above | The snapshot policy of [BACKUP_RESTORE.md](../ops/BACKUP_RESTORE.md). For the directory and the object store, a record erased after a backup was taken is unreadable in that backup **once every backup of the store's key vault (`*.keys`) taken before the erasure has expired**; until then, that vault copy plus the custody root and passphrase read it. Keep vault backups on the shortest rotation the recovery objectives allow (see BACKUP_RESTORE.md, "Erasure and backups"). For every other store, an erased record survives in every backup taken before the erasure until that backup expires |
| Kubernetes seeds (`<service>-seed`) | None: keys, trust anchors, configuration and the empty governance ledger only (deploy/kind/bootstrap-secrets.sh) | Until the first start; delete the Secret after the pods have started |
| Logs and metrics | Principal identifiers in structured logs | 90 days for service logs and 30 days for metrics by default ([MONITORING.md](../ops/MONITORING.md)); an operator who needs another period records it |

## The operator's obligations as controller

Midgard is the processor-side tooling; the operator deploying it is the controller and
must:

- Set the object types' retention periods in `retention.json`, approve the file with
  `mg-admin policy approve`, and either let every gateway boot enforce them or run
  `mg-admin retention sweep` from a timer. Record the periods in the records of
  processing.
- Answer an erasure request for a principal with `mg-admin principal erase` (two
  administrators), and for an object with `mg-admin erase object` (gateway stopped),
  naming the request in `--reference`; for the stores without a software path, follow
  their procedure above.
- Keep backups of the key vaults (`*.keys`) on a short rotation, and record that
  period as the time within which an erasure reaches the backups.
- Record the audit ledger's exemption from erasure, and keep names out of
  justifications.
- Minimise what is written: model personal data in the ontology only where the purpose
  needs it.
- Keep backups encrypted (they are, under the keystores) and their passphrases apart,
  and expire backups on the stated policy.
- On Kubernetes, keep keystores, passphrases and seeds out of etcd or encrypt etcd at
  rest ([deploy/helm/midgard/README.md](../../deploy/helm/midgard/README.md)).
- Carry out the DPIA for the deployment with these limits stated.

## What remains

- Subject export (a principal's records, an object set) through `mg-admin`.
- Software disposal for the Forge dataset store (specified above), the Heimdall store
  (per-entity keys and time-based compaction of closed tracks) and the Bifrost and
  admin stores.
- Expiry of parked requests that are never settled.
- The guarantee for backups rests on the vault's backups expiring: nothing in the
  software can reach a copy of a vault that has left the enclosure.
