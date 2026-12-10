//! AMN-CRY-013 — the audit signing key can be replaced with earlier entries still
//! verifying. The old key signs a key-roll record naming the new one, the new key
//! signs everything after it, and the pin becomes a pin set. A roll to an unpinned key,
//! a ledger left under a retired key, and a ledger forged with the retired key alone
//! all fail closed. [NFR-PQ-3] [MG-SEC-05] [AC-M-4]
#![cfg(any(feature = "test-backend", feature = "backend-fips"))]

mod common;

use audit_writer::{
    roll_resource, verify_ledger, AuditError, AuditWriter, InMemoryLedger, LedgerId, LedgerStore,
    PinnedKey, AUDIT_KEY_ROLL,
};
use common::provider;
use pqc_agility::SigId;

const ALG: SigId = SigId::MlDsa65;

fn id() -> LedgerId {
    LedgerId("gov".into())
}

fn writer(seed: u64) -> AuditWriter<InMemoryLedger> {
    let (scheme, sk, vk) = common::signer(ALG, seed);
    AuditWriter::new(InMemoryLedger::new(), scheme, sk, vk, id())
}

fn append(w: &mut AuditWriter<impl LedgerStore>, from: usize, n: usize) {
    for i in from..from + n {
        w.append(common::record(&format!("r{i}"), "alice", "read", "obj:1"))
            .unwrap();
    }
}

fn verify(w: &AuditWriter<InMemoryLedger>, pin: &PinnedKey) -> Result<(), AuditError> {
    verify_ledger(w.entries(), w.checkpoint(), &provider(), &id(), pin)
}

fn pin_set(seeds: &[u64]) -> PinnedKey {
    let mut pin = PinnedKey::new(common::signer(ALG, seeds[0]).2);
    for &s in &seeds[1..] {
        pin = pin.rolled_to("audit", common::signer(ALG, s).2).unwrap();
    }
    pin
}

fn roll(w: &mut AuditWriter<InMemoryLedger>, to: u64) -> u64 {
    let (_, sk, vk) = common::signer(ALG, to);
    w.roll_key(sk, vk, "2026-12-10T00:00:00Z").unwrap()
}

#[test]
fn earlier_entries_verify_after_the_key_is_replaced() {
    let mut w = writer(1);
    append(&mut w, 0, 3);
    let seq = roll(&mut w, 2);
    assert_eq!(seq, 3);
    let roll_entry = &w.entries()[3];
    assert_eq!(roll_entry.record.action.0, AUDIT_KEY_ROLL);
    assert_eq!(
        roll_entry.record.resource.0,
        roll_resource(&common::signer(ALG, 2).2)
    );
    append(&mut w, 3, 2);

    // Under the pin set: the old key's entries, the roll, the new key's entries.
    verify(&w, &pin_set(&[1, 2])).expect("the rolled ledger verifies under the pin set");
    // Rolled twice: three generations.
    roll(&mut w, 3);
    append(&mut w, 5, 1);
    verify(&w, &pin_set(&[1, 2, 3])).expect("every generation's entries verify");
}

#[test]
fn the_old_pin_alone_refuses_a_rolled_ledger() {
    let mut w = writer(1);
    append(&mut w, 0, 2);
    roll(&mut w, 2);
    assert!(matches!(
        verify(&w, &pin_set(&[1])),
        Err(AuditError::KeyRoll(_))
    ));
    // Nor does the new key alone vouch for the old key's entries.
    assert!(verify(&w, &pin_set(&[2])).is_err());
}

#[test]
fn a_roll_to_a_key_that_is_not_the_next_pinned_one_is_refused() {
    let mut w = writer(1);
    append(&mut w, 0, 2);
    roll(&mut w, 9);
    assert!(matches!(
        verify(&w, &pin_set(&[1, 2])),
        Err(AuditError::KeyRoll(_))
    ));
}

#[test]
fn a_ledger_left_under_a_retired_key_is_refused() {
    // The pin set says key 1 was rolled away from; a ledger that never rolled still
    // ends under it, so its holder could keep appending.
    let mut w = writer(1);
    append(&mut w, 0, 3);
    assert!(matches!(
        verify(&w, &pin_set(&[1, 2])),
        Err(AuditError::KeyRoll(_))
    ));
}

#[test]
fn the_retired_key_alone_cannot_forge_a_rolled_ledger() {
    // Whoever holds only the retired key 1 writes entries and a roll record naming
    // the pinned key 2, but cannot sign the checkpoint that must cover the roll.
    let mut w = writer(1);
    append(&mut w, 0, 2);
    w.append(audit_writer::roll_record(
        &id(),
        &common::signer(ALG, 2).2,
        "2026-12-10T00:00:00Z",
    ))
    .unwrap();
    // Its checkpoint is under key 1, covering the roll: refused.
    assert!(verify(&w, &pin_set(&[1, 2])).is_err());

    // And a checkpoint one entry behind, so the roll is uncovered: refused too.
    let mut w = writer(1);
    append(&mut w, 0, 2);
    let behind = w.checkpoint().cloned();
    w.append(audit_writer::roll_record(
        &id(),
        &common::signer(ALG, 2).2,
        "2026-12-10T00:00:00Z",
    ))
    .unwrap();
    let r = verify_ledger(
        w.entries(),
        behind.as_ref(),
        &provider(),
        &id(),
        &pin_set(&[1, 2]),
    );
    assert!(matches!(r, Err(AuditError::KeyRoll(_))), "{r:?}");
}

#[test]
fn a_ledger_created_after_the_roll_starts_under_the_new_key() {
    let mut w = writer(2);
    append(&mut w, 0, 2);
    verify(&w, &pin_set(&[1, 2])).expect("a new ledger under the current key verifies");
    assert!(pin_set(&[1, 2]).check(&common::signer(ALG, 1).2).is_err());
}
