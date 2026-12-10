//! # audit-writer — PQ-signed, append-only, tamper-evident audit ledger
//!
//! Every entry is chained to the previous by hash and signed with a post-quantum
//! signature (`[NFR-PQ-3]`), so any mutation, reorder, gap, or cross-ledger
//! splice is detected by [`verify::verify_chain`]. This is the concrete backing
//! for envelope invariant INV-6 (Audited) and acceptance criterion AC-M-4.
//!
//! The chain hash reuses `pqc-agility`'s KAT-tested SHA-256 (no second hash
//! implementation), and signing goes through the same agility shim as the rest of
//! the platform, so audit signatures rotate algorithms with no data migration.
//!
//! A chain alone cannot show that nothing was cut off its end, so every append also
//! refreshes a signed [`LedgerCheckpoint`] of the ledger's length and head; a durable
//! ledger must exist to be opened; and [`verify::verify_ledger`] checks chain and
//! checkpoint under a [`PinnedKey`] supplied from outside the signing keystore.
//! Optionally every checkpoint is also published to a [`CheckpointMirror`] off the
//! server, so the ledger and its checkpoint cannot be rolled back together.
//! [MG-SEC-05]
//!
//! Sealing at rest is confidentiality plus an **origin** tag: a [`Sealer`] tags each
//! record under a key only the custody root holder can derive, so a record made from
//! the root's public key alone is refused (AMN-CRY-001), and a [`SealedJournal`]
//! commits its length and running hash in a tagged head, optionally mirrored off the
//! server, so it cannot be cut short or put back to an earlier copy (AMN-CRY-010).
//!
//! The audit key can be replaced with earlier entries still verifying: the old key
//! signs a key-roll record naming the new one, and the pin becomes a pin set
//! ([`roll`], [`PinnedKey`]). (AMN-CRY-013)
//! A store holding personal data seals its records under per-record data keys kept
//! in a [`shred::DataKeyVault`]; destroying a key erases its records from every copy
//! of the journal, and [`SealedJournal::compact`] then drops them (AMN-SOC-009).

pub mod adopt;
pub mod canonical;
pub mod chain;
pub mod checkpoint;
pub mod codec;
pub mod error;
pub mod file;
pub mod journal;
pub mod ledger;
pub mod mirror;
pub mod pin;
pub mod pinned;
pub mod record;
pub mod roll;
#[cfg(feature = "backend-fips")]
pub mod shred;
pub mod verify;

pub use adopt::{adopt_ledger, Adoption, AdoptionKeys};
pub use canonical::canonical_record;
pub use chain::{checkpoint_preimage, entry_hash, genesis_hash, signing_preimage};
pub use checkpoint::LedgerCheckpoint;
pub use codec::{decode_sealed_entry, encode_sealed_entry};
pub use error::AuditError;
pub use file::{checkpoint_path, FileLedger, Recovered, Sealer, LEDGER_REPAIRED_TORN_TAIL};
pub use journal::{head_path, JournalHead, JournalHeadMirror, SealedCell, SealedJournal};
pub use ledger::{AuditWriter, InMemoryLedger, LedgerStore};
pub use mirror::{CheckpointMirror, FileCheckpointMirror};
pub use pin::PinnedKey;
pub use pinned::{
    open_pinned, record_sealed_state_upgrade, sealed_state_authenticated, LedgerKeys, PinnedLedger,
    SEALED_STATE_AUTHENTICATED,
};
pub use record::{
    Action, Actor, AuditContext, AuditRecord, LedgerId, Outcome, RecordId, Resource, SealedEntry,
    Timestamp,
};
pub use roll::{roll_record, roll_resource, verify_pinned_chain, AUDIT_KEY_ROLL};
#[cfg(feature = "backend-fips")]
pub use shred::{vault_domain, vault_path, DataKeyVault, KeyId, Opened, KEY_ID_LEN};
pub use verify::{verify_chain, verify_ledger};
