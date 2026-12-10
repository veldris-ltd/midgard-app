//! Replacing a state directory's audit signing key, with every earlier ledger entry
//! still verifying. (AMN-CRY-013) [NFR-PQ-3] [MG-SEC-05] [AC-M-4]
//!
//! `mg-admin audit roll-key` calls [`roll_audit_key`] with the gateway stopped. The
//! audit keystore's custody root does not change, so everything it seals (ledgers,
//! object store) stays readable; only the signing key does:
//!
//! 1. A keystore with a new signing key under the same root is written beside the old
//!    one as `keys/audit.keystore.next`.
//! 2. In the governance ledger and the dual-control ledger, the old key signs a
//!    key-roll record naming the new key, and the new key signs a checkpoint covering
//!    it (`audit_writer::AuditWriter::roll_key`). Each ledger is verified under the old
//!    pin first and under the new pin set after.
//! 3. The new pin set (the old key marked `until-roll`, then the new key) replaces
//!    `trust/audit.pub`; the old keystore is kept as `keys/audit.keystore.rolled` and
//!    the new one takes its name.
//!
//! Interrupted, it can be run again with the same pin: a ledger already rolled to the
//! staged key is left alone, and one whose roll record the new key has not yet
//! checkpointed is finished.

use std::path::{Path, PathBuf};

use attest::RootWrap;
use audit_writer::{
    roll_resource, verify_ledger, AuditError, AuditWriter, FileLedger, LedgerId, LedgerStore,
    PinnedKey,
};
use pqc_agility::backend::fips::{provider as fips_provider, FipsSig};
use pqc_agility::OsRng;

use crate::boot::{mirror_in, read_keystore, sealer_mode, unseal};
use crate::state_dir::{StateDir, AUDIT_KEY_ID, LEDGER_ID, PRIVILEGE_LEDGER_ID};

/// What a roll did.
pub struct RolledAuditKey {
    /// The pin set the ledgers now verify under: give it to `--audit-pin`.
    pub pin: PinnedKey,
    /// For each ledger, by name: the sequence number of its roll record, or `None`
    /// if it had already been rolled (or did not exist).
    pub ledgers: Vec<(&'static str, Option<u64>)>,
    /// Where the old keystore was kept.
    pub old_keystore: PathBuf,
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Roll the audit key of `state` (see the module documentation). `audit_pin` is the
/// pin the ledgers verify under now; its current key must be the audit keystore's.
/// With `checkpoint_mirror`, the governance ledger's checkpoints keep going to it.
/// (AMN-CRY-013)
pub fn roll_audit_key(
    state: &StateDir,
    audit_pin: &PinnedKey,
    checkpoint_mirror: Option<&Path>,
    wrap: &RootWrap,
    ts: &str,
) -> Result<RolledAuditKey, String> {
    let path = state.audit_keystore();
    let old = read_keystore(&path, "audit", wrap)?;
    audit_pin.check(&old.verifying_key).map_err(|_| {
        format!(
            "the audit keystore {} does not hold the pinned audit key; roll from the pin the \
             ledgers verify under now",
            path.display()
        )
    })?;

    // 1. The new key, staged; a staged key from an interrupted run is reused, so a
    //    ledger it already rolled to is recognised.
    let next_path = with_suffix(&path, ".next");
    if !next_path.exists() {
        old.with_new_signing_key(&mut OsRng)
            .and_then(|k| k.write(&next_path, wrap, &mut OsRng))
            .map_err(|e| format!("cannot stage the new audit key: {e}"))?;
    }
    let next = read_keystore(&next_path, "staged audit", wrap)?;
    if next.key_id != AUDIT_KEY_ID || next.root_key_id() != old.root_key_id() {
        return Err(format!(
            "{} is not a new audit key under the audit keystore's root; remove it and run \
             again",
            next_path.display()
        ));
    }
    let pin = audit_pin
        .rolled_to(AUDIT_KEY_ID, next.verifying_key.clone())
        .map_err(|e| e.to_string())?;

    // 2. Each ledger the audit key signs.
    let ledgers = [
        ("governance ledger", state.ledger(), LEDGER_ID, true),
        (
            "dual-control ledger",
            state.admin_privilege().join(admin_privilege::LEDGER_FILE),
            PRIVILEGE_LEDGER_ID,
            false,
        ),
    ];
    let mut done = Vec::new();
    for (name, ledger_path, ledger_id, mirrored) in ledgers {
        if !ledger_path.exists() {
            done.push((name, None));
            continue;
        }
        let id = LedgerId(ledger_id.into());
        let sealer = sealer_mode(&old, false);
        let ledger = match (mirrored, checkpoint_mirror) {
            (true, Some(dir)) => {
                FileLedger::open_mirrored(&ledger_path, sealer, id.clone(), mirror_in(state, dir)?)
            }
            _ => FileLedger::open(&ledger_path, sealer, id.clone()),
        }
        .map_err(|e| format!("the {name} does not open: {e}"))?;
        let provider = fips_provider();
        let verify = |l: &FileLedger, p: &PinnedKey| {
            verify_ledger(l.entries(), l.checkpoint(), &provider, &id, p)
        };
        let (old_vk, old_sk) = unseal(&old, "audit")?;
        let (new_vk, new_sk) = unseal(&next, "staged audit")?;
        let rolled = match verify(&ledger, audit_pin) {
            Ok(()) => {
                let mut writer = AuditWriter::new(
                    ledger,
                    Box::new(FipsSig::new(old.alg)),
                    old_sk,
                    old_vk,
                    id.clone(),
                );
                let seq = writer
                    .roll_key(new_sk, new_vk, ts)
                    .map_err(|e| format!("cannot roll the {name}: {e}"))?;
                done.push((name, Some(seq)));
                writer
            }
            Err(_) if verify(&ledger, &pin).is_ok() => {
                done.push((name, None));
                continue;
            }
            // Interrupted between the roll record and the new key's checkpoint.
            Err(AuditError::KeyRoll(_))
                if ledger.entries().last().is_some_and(|e| {
                    audit_writer::roll::is_roll(e) && e.record.resource.0 == roll_resource(&new_vk)
                }) =>
            {
                let mut writer = AuditWriter::new(
                    ledger,
                    Box::new(FipsSig::new(next.alg)),
                    new_sk,
                    new_vk,
                    id.clone(),
                );
                writer
                    .seal_checkpoint()
                    .map_err(|e| format!("cannot finish rolling the {name}: {e}"))?;
                done.push((name, Some(writer.entries().len() as u64 - 1)));
                writer
            }
            Err(e) => {
                return Err(format!(
                    "the {name} does not verify under the pinned key; nothing rolled: {e}"
                ))
            }
        };
        verify_ledger(
            rolled.entries(),
            rolled.checkpoint(),
            &fips_provider(),
            &LedgerId(ledger_id.into()),
            &pin,
        )
        .map_err(|e| format!("the rolled {name} does not verify under the new pin: {e}"))?;
    }

    // 3. The new pin, then the new keystore in place of the old.
    let anchor = state.audit_trust_anchor();
    let tmp = with_suffix(&anchor, ".tmp");
    std::fs::write(&tmp, pin.to_text())
        .and_then(|()| std::fs::rename(&tmp, &anchor))
        .map_err(|e| format!("cannot write {}: {e}", anchor.display()))?;
    let old_keystore = with_suffix(&path, ".rolled");
    if old_keystore.exists() {
        return Err(format!(
            "{} exists from an earlier roll; destroy it, then run again to finish",
            old_keystore.display()
        ));
    }
    std::fs::rename(&path, &old_keystore)
        .and_then(|()| std::fs::rename(&next_path, &path))
        .map_err(|e| format!("cannot put the new audit keystore in place: {e}"))?;
    Ok(RolledAuditKey {
        pin,
        ledgers: done,
        old_keystore,
    })
}
