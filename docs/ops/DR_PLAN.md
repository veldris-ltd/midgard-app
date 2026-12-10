# Disaster Recovery Plan

| Document control | |
|---|---|
| Owner (role) | Engineering lead |
| Approver (role) | Accountable executive |
| Version | 0.1 |
| Status | **Draft — awaiting approval** |
| Approval date | — |
| Next review | 12 months after approval, after the first timed restore of a deployed stack, and when high availability is implemented |

**Scope:** recovery of a Midgard enclosure after node loss, disk loss, site loss, or
data corruption. **Audience:** the operator's on-call SRE and duty security officer.
Veldris's own continuity (fixing, signing and releasing Midgard) is in the
[business continuity plan](../compliance/isms/BUSINESS_CONTINUITY_PLAN.md).

Midgard is sovereign and in-enclosure: DR runs **entirely inside the customer
enclosure** with no cloud dependency and no data egress ([NFR-PRV-1]). Every durable
store is a **KMS-sealed, append-only journal** (RT-09..14) — encrypted at rest,
`fsync`ed per record, and **re-verified on boot** — which makes backup a consistent
file snapshot and restore a copy-and-replay.

## Recovery objectives

Each service runs as **one replica** with its own state directory (claims ledger
`high-availability`: specified, not implemented), so recovery is from snapshots.
There is no journal shipping and no warm replica.

| Objective | What the design supports | Stated objective |
|-----------|--------------------------|------------------|
| **RPO** (max data loss) | Everything up to the last *verified* snapshot is recovered intact; anything written after it is lost. Midgard ships no snapshot scheduler: the operator runs the snapshot procedure in [BACKUP_RESTORE.md](BACKUP_RESTORE.md) on a timer, and the interval of that timer is the RPO | **The operator's snapshot interval.** Recommended: no more than 1 hour; the operator records the interval chosen |
| **RTO** (time to service) | A restore is provision, unlock keystores, copy snapshots, replay and re-verify each store, rejoin the mesh. The automated drill restores one store in-process well inside 30 minutes; **no restore of a deployed stack has been timed** | **4 hours** for a single-node enclosure, as a target to confirm by the first timed restore (owner decision D-21) |

A 60-second RPO through continuous journal shipping to a warm replica was stated
here before. It is **not implemented** and is not an objective until it is, which
depends on the replica-model decision and RF-DEP-2.

The automated restore drill (`admin/config/tests/dr_drill.rs`) asserts that a real
restore of one representative store recovers every commit up to the snapshot, loses
only what was written after it, and rejects a tampered backup. It does not measure a
deployment's RTO.

## Prerequisites (must exist before an incident)

1. **Backups** taken per [BACKUP_RESTORE.md](BACKUP_RESTORE.md) on the stated
   interval — verified, not just written.
2. **Trust-root recovery material.** Custody today is in software: each keystore's
   custody root is wrapped under its passphrase, and **the passphrases are the
   recovery secret**. They must be available at the recovery site, held apart from the
   data backup and from the keystores; without them the sealed journals cannot be
   unsealed. Treat this as the #1 DR dependency and test it on the same cadence as the
   data restore. No HSM or TPM is in use (claims ledger `hardware-key-custody`:
   reference); when one is, its escrow or quorum-recovery material becomes this
   prerequisite instead.
3. **IdP issuer keystore + mesh CA** (RT-29) available so the restored node can
   re-issue tokens and workload certificates and re-establish PQ-mTLS mesh trust.

## Restore runbook (simulated node loss → service)

The tested drill follows steps 5 to 7 for one store. Time the whole sequence; it is
the RTO clock, and record it with the [restore test record](templates/RESTORE_TEST_RECORD.md).

1. **Declare** the incident (Sev-1/2 per [INCIDENT_RESPONSE.md](INCIDENT_RESPONSE.md),
   part B), page the duty security officer (DR touches key custody).
2. **Isolate** the lost node — revoke its workload certificates
   (`mg-admin mesh revoke`) so a partially-dead node cannot serve stale state.
3. **Provision** a replacement node from the release: the signed air-gap bundle
   (RT-19) or the signed images, verifying signatures before boot. (The single-server
   installer builds unsigned images from source: see `deploy/installer/README.md`.)
4. **Recover the trust root**: retrieve each keystore's passphrase from the secret
   store (held apart from the data backup) and confirm each restored keystore unlocks
   (`mg-admin keystore verify --keystore FILE`). Do this before touching data. A lost
   passphrase is a lost enclosure. (Once a hardware root is in use: bring up the device
   and confirm its attestation instead.) [VLD-ANB-MIDGARD-0007]
5. **Retrieve backups**: copy each store's latest verified sealed-journal snapshot from
   the backup vault to the replacement node's data directory (see BACKUP_RESTORE.md for
   the store→path map).
6. **Boot the stores**: each store's `open()` **replays** its journal and **re-verifies**
   its signed chain. A tampered/corrupt backup **fails closed here** — do not override;
   fall back to the previous snapshot.
7. **Verify recovery**: confirm each store's head/version matches the backup checkpoint,
   and that `/api/v1/ready` (RT-33) reports every dependency healthy.
8. **Rejoin the mesh**: issue the node's workload certificates (`mg-admin mesh issue`),
   and let the gateway/Heimdall re-establish PQ-mTLS sessions (resumption tickets are
   invalidated by the new keys — full handshakes re-form).
9. **Resume traffic**: flip readiness to ready; watch the availability SLO recover in
   `/metrics`. **Stop the RTO clock.**
10. **Post-incident**: file the RPO actually achieved (last snapshot vs incident time),
    the RTO actually achieved, and any deviation from this runbook. Feed gaps back into
    the next drill.

## Data-loss accounting (RPO)

Everything committed **up to the last verified snapshot is recovered intact** — the
drill proves this byte-for-byte for one store. Writes after that point and before node
loss are the acknowledged loss window; it is at most the snapshot interval. The drill
deliberately commits one record *after* the snapshot and asserts it is the (bounded)
loss.

## Drill cadence

- **Automated** (every CI run): `admin/config/tests/dr_drill.rs` — node-loss → verified
  restore + tampered-backup rejection, on the real SealedJournal store, with a seeded
  software trust root, in one process.
- **Game-day** (quarterly, by the operator; by Veldris on a reference enclosure before
  general availability): a full timed walk of the runbook above on a staging
  enclosure, including recovery of the keystore passphrases, recorded with the
  [restore test record](templates/RESTORE_TEST_RECORD.md). **None has been recorded
  yet.**

## Failure modes the drill guards

- **Silent corruption** — a tampered backup is rejected on `open()` (AEAD tag), never
  trusted. Fall back to the prior snapshot.
- **Wrong/absent trust root** — sealed journals will not open; the runbook front-loads
  trust-root recovery (step 4) precisely so this is caught before the RTO clock burns.
