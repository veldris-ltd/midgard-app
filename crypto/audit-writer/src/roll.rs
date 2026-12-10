//! Replacing the audit signing key with earlier entries still verifying.
//! (AMN-CRY-013) [NFR-PQ-3] [MG-SEC-05]
//!
//! A ledger used to verify under exactly one pinned key, so the key could never be
//! replaced: entries signed by the old key would stop verifying. Now the key is
//! **rolled** inside the ledger:
//!
//! 1. The outgoing key signs a key-roll record, an ordinary entry whose action is
//!    [`AUDIT_KEY_ROLL`] and whose resource names the incoming key by algorithm and
//!    SHA-256 fingerprint ([`roll_resource`]).
//! 2. The incoming key signs everything after it, starting with a checkpoint that
//!    covers the roll record ([`crate::AuditWriter::roll_key`]).
//! 3. The operator's pin becomes a pin set ([`crate::PinnedKey`]): the old key marked
//!    `until-roll`, then the new one.
//!
//! [`verify_pinned_chain`] walks a ledger under a pin set: each entry must verify under
//! the generation in effect at its position, a roll record moves to the next
//! generation only if it names exactly the next pinned key, and the ledger must end
//! under the current one. A retired key therefore cannot sign past its roll record,
//! and cannot forge a ledger on its own: whatever it signs must be followed by a
//! checkpoint under the current key.

use pqc_agility::{sha256, CryptoProvider, VerifyingKey};

use crate::chain::{entry_hash, genesis_hash, signing_preimage};
use crate::error::AuditError;
use crate::pin::PinnedKey;
use crate::record::{
    Action, Actor, AuditContext, AuditRecord, LedgerId, RecordId, Resource, SealedEntry, Timestamp,
};

/// The action of a key-roll record. (AMN-CRY-013)
pub const AUDIT_KEY_ROLL: &str = "KEY ROLL audit signing key";

/// The resource a key-roll record names its incoming key by:
/// `audit-key:<alg>:<sha256 of the key, hex>`.
pub fn roll_resource(next: &VerifyingKey) -> String {
    format!(
        "audit-key:{}:{}",
        next.alg().as_str(),
        crate::pin::hex(&sha256(next.as_bytes()))
    )
}

/// The key-roll record for `ledger_id` naming `next`, timestamped `ts`.
pub fn roll_record(ledger_id: &LedgerId, next: &VerifyingKey, ts: &str) -> AuditRecord {
    let resource = roll_resource(next);
    AuditRecord {
        id: RecordId(format!("{AUDIT_KEY_ROLL}:{}:{resource}:{ts}", ledger_id.0)),
        actor: Actor("system".into()),
        action: Action(AUDIT_KEY_ROLL.into()),
        resource: Resource(resource),
        ts: Timestamp(ts.into()),
        context: AuditContext::default(),
    }
}

/// Whether `entry` is a key-roll record.
pub fn is_roll(entry: &SealedEntry) -> bool {
    entry.record.action.0 == AUDIT_KEY_ROLL
}

/// Verify `entries` under the pin set and return, for every prefix length `0..=len`,
/// the generation (index into [`PinnedKey::generations`]) in effect after it: entry
/// `i` is signed under generation `gens[i]`, and `gens[len]` is the one the ledger
/// ends under. Links (sequence, previous hash, entry hash) are checked as
/// [`crate::verify::verify_chain`] does. An empty ledger is under the current key.
pub fn verify_pinned_chain(
    entries: &[SealedEntry],
    provider: &CryptoProvider,
    ledger_id: &LedgerId,
    pin: &PinnedKey,
) -> Result<Vec<usize>, AuditError> {
    let keys = pin.generations();
    let current = keys.len() - 1;
    let mut gens = Vec::with_capacity(entries.len() + 1);
    let mut expected_prev = genesis_hash(ledger_id);
    let mut gen = current;
    for (i, e) in entries.iter().enumerate() {
        let expected_seq = i as u64;
        if e.seq != expected_seq {
            return Err(AuditError::SequenceGap {
                expected: expected_seq,
                got: e.seq,
            });
        }
        if e.prev_hash != expected_prev {
            return Err(AuditError::ChainBroken {
                seq: e.seq,
                expected: expected_prev,
                got: e.prev_hash,
            });
        }
        if entry_hash(e.seq, &e.prev_hash, &e.record) != e.entry_hash {
            return Err(AuditError::HashMismatch { seq: e.seq });
        }
        let scheme = provider
            .sig_for(e.sig_alg)
            .map_err(|_| AuditError::UnknownSigAlgorithm { seq: e.seq })?;
        let verifies = |g: usize| {
            keys[g].alg() == e.sig_alg
                && scheme
                    .verify(keys[g], &signing_preimage(&e.entry_hash), &e.pq_signature)
                    .is_ok()
        };
        if i == 0 {
            // A ledger begins under whichever pinned key made it: one created after a
            // roll begins under the key current then.
            gen = (0..keys.len())
                .find(|&g| verifies(g))
                .ok_or(AuditError::SignatureInvalid { seq: e.seq })?;
        } else if !verifies(gen) {
            return Err(AuditError::SignatureInvalid { seq: e.seq });
        }
        gens.push(gen);
        if is_roll(e) {
            let next = keys.get(gen + 1).ok_or_else(|| {
                AuditError::KeyRoll(format!(
                    "entry {} rolls the audit key to one the pin set does not hold; add the \
                     new key to the pin",
                    e.seq
                ))
            })?;
            if e.record.resource.0 != roll_resource(next) {
                return Err(AuditError::KeyRoll(format!(
                    "entry {} rolls the audit key to {}, not the next pinned key",
                    e.seq, e.record.resource.0
                )));
            }
            gen += 1;
        }
        expected_prev = e.entry_hash;
    }
    gens.push(gen);
    Ok(gens)
}
