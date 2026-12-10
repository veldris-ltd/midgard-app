//! One way to open a durable ledger for appending: under a pinned key, verified
//! before the first append, and never quietly re-created. (AMN-CRY-009) [MG-SEC-05]
//!
//! [`open_pinned`] is the path every ledger but the gateway's governance ledger (which
//! adds its checkpoint mirror, in `http-gateway`'s boot) opens through:
//!
//! - the signing key must be the **pinned** one, a key the caller read from outside
//!   the data volume ([`PinnedKey::check`]);
//! - the ledger, its chain and its signed checkpoint are verified under the pin
//!   ([`verify_ledger`]) before anything is appended, so a ledger cut short with a
//!   re-made, unsigned checkpoint is refused;
//! - a ledger whose file and checkpoint are both missing is created only when the
//!   caller says this is a **first start** (it holds a first-start marker the
//!   installer wrote somewhere the data volume's writer cannot reach). Otherwise it is
//!   [`AuditError::LedgerMissing`]: deleting a ledger is tampering, not a first start.
//!
//! It also carries the one-off upgrade of sealed state written before records had an
//! origin tag (AMN-CRY-001). A ledger whose frames are untagged is read through the
//! caller's upgrading sealer (its entries are signed and verified under the pin, so
//! their origin is proven by signature) and resealed. Whether the rest of the
//! component's state still needs that upgrade is recorded in the ledger itself: the
//! entry [`SEALED_STATE_AUTHENTICATED`] says it no longer does. A ledger created by
//! this build carries it from its first entry; one that does not tells the caller to
//! open its other stores through an upgrading sealer once and then record it
//! ([`record_sealed_state_upgrade`]). Because the ledger is signed, checkpointed and
//! verified under the pin, the marker cannot be removed to re-open the upgrade.

use std::path::Path;

use pqc_agility::{CryptoProvider, SignatureScheme, SigningKey, VerifyingKey};

use crate::error::AuditError;
use crate::file::{checkpoint_path, FileLedger, Sealer};
use crate::ledger::{AuditWriter, LedgerStore};
use crate::pin::PinnedKey;
use crate::record::{
    Action, Actor, AuditContext, AuditRecord, LedgerId, RecordId, Resource, Timestamp,
};
use crate::verify::verify_ledger;

/// The audit action that records that a component's sealed state is authenticated:
/// written as a new ledger's first entry, or once the one-off upgrade of state from an
/// earlier build has resealed everything. (AMN-CRY-001)
pub const SEALED_STATE_AUTHENTICATED: &str = "STATE sealed records authenticated";

/// The signing side of a ledger: scheme, key, and its verifying key.
pub struct LedgerKeys {
    /// The signature scheme.
    pub scheme: Box<dyn SignatureScheme>,
    /// The signing key; it must be the pinned key's.
    pub signing_key: SigningKey,
    /// Its verifying key.
    pub verifying_key: VerifyingKey,
}

/// A ledger opened by [`open_pinned`].
pub struct PinnedLedger {
    /// The writer, verified under the pin and ready to append.
    pub writer: AuditWriter<FileLedger>,
    /// The ledger did not exist and was created (a first start).
    pub created: bool,
    /// The component's other sealed state may still be from an earlier build: open
    /// it through an upgrading sealer, then call [`record_sealed_state_upgrade`].
    pub needs_upgrade: bool,
}

/// Whether `writer`'s ledger records that its component's sealed state is
/// authenticated.
pub fn sealed_state_authenticated(writer: &AuditWriter<FileLedger>) -> bool {
    writer
        .entries()
        .iter()
        .any(|e| e.record.action.0 == SEALED_STATE_AUTHENTICATED)
}

/// Record in the ledger that the component's sealed state is authenticated: after a
/// new ledger is created, or after the one-off upgrade resealed the component's
/// state. Writes nothing if it is already recorded. (AMN-CRY-001)
pub fn record_sealed_state_upgrade(
    writer: &mut AuditWriter<FileLedger>,
    ts: &str,
) -> Result<(), AuditError> {
    if sealed_state_authenticated(writer) {
        return Ok(());
    }
    let resource = format!("ledger:{}", writer.ledger_id().0);
    writer.append(AuditRecord {
        id: RecordId(format!("{SEALED_STATE_AUTHENTICATED}:{resource}:{ts}")),
        actor: Actor("system".into()),
        action: Action(SEALED_STATE_AUTHENTICATED.into()),
        resource: Resource(resource),
        ts: Timestamp(ts.into()),
        context: AuditContext::default(),
    })?;
    Ok(())
}

/// Open the ledger at `path` for appending, verified under `pin` (see the module
/// documentation). `sealer(false)` is the component's sealer; `sealer(true)` the same
/// root's upgrading sealer, used only for a ledger whose frames predate origin tags.
/// `first_start` allows a missing ledger (and its checkpoint) to be created; it must
/// come from a marker the data volume's writer cannot forge. `ts` timestamps the
/// entries a new ledger starts with. (AMN-CRY-009) [MG-SEC-05]
#[allow(clippy::too_many_arguments)]
pub fn open_pinned(
    path: &Path,
    ledger_id: LedgerId,
    sealer: &dyn Fn(bool) -> Box<dyn Sealer>,
    keys: LedgerKeys,
    pin: &PinnedKey,
    provider: &CryptoProvider,
    first_start: bool,
    ts: &str,
) -> Result<PinnedLedger, AuditError> {
    pin.check(&keys.verifying_key)?;
    let has_checkpoint = checkpoint_path(path).exists();
    let LedgerKeys {
        scheme,
        signing_key,
        verifying_key,
    } = keys;

    if !has_checkpoint && first_start {
        // Absent, or made by a first start that stopped before its first checkpoint
        // (an empty, unsealed file); anything else fails as `open` does.
        let ledger = FileLedger::open_or_create(path, sealer(false), ledger_id.clone())?;
        if ledger.entries().is_empty() {
            let mut writer =
                AuditWriter::new(ledger, scheme, signing_key, verifying_key, ledger_id);
            record_sealed_state_upgrade(&mut writer, ts)?;
            return Ok(PinnedLedger {
                writer,
                created: true,
                needs_upgrade: false,
            });
        }
        return Err(AuditError::CheckpointMissing);
    }
    if !path.exists() && !has_checkpoint {
        return Err(AuditError::LedgerMissing(format!(
            "{} (and its checkpoint); the component was started before, so this is not a \
             first start",
            path.display()
        )));
    }

    let (ledger, legacy) = match FileLedger::open(path, sealer(false), ledger_id.clone()) {
        Ok(ledger) => (ledger, false),
        Err(AuditError::Unauthenticated(_)) => (
            FileLedger::open(path, sealer(true), ledger_id.clone())?,
            true,
        ),
        Err(e) => return Err(e),
    };
    verify_ledger(
        ledger.entries(),
        ledger.checkpoint(),
        provider,
        &ledger_id,
        pin,
    )?;
    let writer = AuditWriter::new(ledger, scheme, signing_key, verifying_key, ledger_id);
    let authenticated = sealed_state_authenticated(&writer);
    if legacy && authenticated {
        return Err(AuditError::Unauthenticated(format!(
            "{} holds frames without an origin tag after its state was upgraded",
            path.display()
        )));
    }
    Ok(PinnedLedger {
        writer,
        created: false,
        needs_upgrade: !authenticated,
    })
}
