//! The **durable identity directory**: principals with their authorization
//! attributes *and* credentials (password hash + enrolled MFA factors), persisted
//! through the KMS-sealed append-only [`SealedJournal`] and **replayed on boot**. It
//! survives a restart with every enrollment intact and encrypted at rest; a tampered
//! record fails closed on load. [RC-29] [AC-M-4]
//!
//! ## Record format
//! Every record written now is **tagged and versioned**: `0xFF, version, kind, body`.
//! Version 4, kind 0 is a full enrollment followed by its pending activation, if any
//! (a tag, then the code hash, the expiry and whether the TOTP factor is confirmed),
//! then the last accepted TOTP step, if any (a tag, then the step), then the signature
//! counter of each passkey, in order. Version 3, kind 1 is a TOTP step: a subject and
//! the step it last logged in with, appended on every accepted code so a login does
//! not rewrite the whole enrollment; replay keeps the greater of the entry's step and
//! the record's. Version 4, kind 2 is a passkey counter: a subject, a credential id
//! and the signature counter last accepted for it, appended on every accepted
//! assertion and replayed the same way. A version 3 enrollment is a version 4 one
//! without the counters, a version 2 enrollment is also without the step, and a
//! record that does not start with `0xFF` is the original, untagged version 1; all
//! are read unchanged, so a directory written by an earlier build still opens. Their
//! passkeys have counter 0, their entries have no last accepted step before version
//! 3 (and version 1 no pending activation). Later fields extend the tagged form
//! rather than breaking it again. [VLD-ANB-MIDGARD-0002] [VLD-ANB-MIDGARD-0026]
//! [VLD-ANB-MIDGARD-0084]
//!
//! Version 5, kind 0 is a version 4 enrollment followed by the principal's lifecycle
//! state: whether it is disabled (one byte) and its session generation (eight bytes).
//! Version 5, kind 3 is a removal: a subject and the generation a later enrolment of
//! the same name starts at, so a token issued before the removal is never accepted for
//! a principal enrolled under that name afterwards. Earlier enrollments read as
//! enabled, generation 0. (AMN-CRY-004) [AC-RF-IAM-1c]
//!
//! Version 6 (AMN-SOC-009) wraps the others. Kind 4 is a data key's id followed by
//! an enrollment, TOTP step or passkey counter record of the versions above, sealed
//! under that key ([`audit_writer::DataKeyVault`]); every record of a principal is
//! written this way now, under the principal's current key. Kind 5 is a tombstone: a
//! removed subject's pseudonym (an HMAC of the name under the custody root's origin
//! key) and the generation a later enrolment of the name starts at; it replaces kind
//! 3, which named the subject. Records an earlier build wrote are read as before, and
//! [`DurableDirectory::compact`] rewrites them sealed. [VLD-ANB-MIDGARD-0070]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use audit_writer::{
    vault_domain, vault_path, AuditError, DataKeyVault, JournalHeadMirror, KeyId, Opened,
    SealedJournal, Sealer, KEY_ID_LEN,
};
use policy::{ClassificationLevel, Clearance, Compartment, Purpose, Role};
use pqc_agility::{SigId, VerifyingKey};

use crate::mfa::{TotpSecret, WebAuthnCredential};
use crate::store::UserRecord;

const DOMAIN: &[u8] = b"iam-directory-v1";
/// The first byte of a tagged record. An untagged (version 1) record starts with
/// the little-endian length of its subject instead.
const TAGGED: u8 = 0xFF;
/// The tagged record version written now for enrollments and removals.
/// (AMN-CRY-004)
const RECORD_VERSION_5: u8 = 5;
/// The version that added passkey counters, and at which the passkey counter record is
/// still written.
const RECORD_VERSION: u8 = 4;
/// The version that added the last accepted TOTP step: an enrollment with no passkey
/// counters, and the TOTP step record, which is still written at this version.
const RECORD_VERSION_3: u8 = 3;
/// The first tagged version: an enrollment with no last accepted TOTP step.
const RECORD_VERSION_2: u8 = 2;
/// A tagged record holding a full enrollment.
const KIND_ENROLLMENT: u8 = 0;
/// A tagged record holding a principal's last accepted TOTP step.
const KIND_TOTP_STEP: u8 = 1;
/// A tagged record holding the signature counter last accepted for one passkey.
const KIND_PASSKEY_COUNT: u8 = 2;
/// A tagged record removing a principal. (AMN-CRY-004)
const KIND_REMOVED: u8 = 3;
/// The tagged record version that seals each principal under their own data key.
/// (AMN-SOC-009)
const RECORD_VERSION_6: u8 = 6;
/// A version 6 record: a key id, then an earlier version's record sealed under it.
const KIND_SEALED: u8 = 4;
/// A version 6 tombstone: a removed subject's pseudonym and next generation.
const KIND_ERASED: u8 = 5;
/// The label a subject's pseudonym is computed under. (AMN-SOC-009)
const SUBJECT_LABEL: &[u8] = b"iam-directory-subject/v1";
/// The AAD a record is sealed under its data key with.
const RECORD_AAD: &[u8] = b"iam-directory-record/v1";

/// A principal approved under dual control who has not yet activated their account.
/// The gateway mints the credentials at approval and hands the approver a single-use
/// activation code for the principal; only its hash is stored. Until the principal
/// presents it, sets their password and takes their TOTP secret, the record cannot
/// log in. [VLD-ANB-MIDGARD-0002]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activation {
    /// PHC-encoded hash of the activation code, from the gateway's password hasher.
    pub code_hash: String,
    /// Unix time after which the code no longer activates anything.
    pub expires_at: u64,
    /// Whether the principal has confirmed their TOTP factor with a code.
    pub totp_confirmed: bool,
}

/// A principal's credentials: a password hash and enrolled MFA factors.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Credentials {
    /// PHC-encoded password hash (empty = no password set).
    pub password_hash: String,
    /// Enrolled TOTP secret, if any.
    pub totp: Option<TotpSecret>,
    /// Enrolled passkeys.
    pub passkeys: Vec<WebAuthnCredential>,
    /// A pending activation: present from approval until the principal activates the
    /// account, during which no login succeeds. [VLD-ANB-MIDGARD-0002]
    pub activation: Option<Activation>,
    /// The TOTP time step this principal last logged in with. A code for this step or
    /// an earlier one is refused, so each code is accepted once. [VLD-ANB-MIDGARD-0026]
    pub totp_last_step: Option<u64>,
    /// Disabled by administrators under dual control: no login succeeds and every
    /// token already issued is refused, until the principal is re-activated.
    /// (AMN-CRY-004) [AC-RF-IAM-1c]
    pub disabled: bool,
    /// The session generation: tokens carry the generation they were minted at, and a
    /// verifier holding the directory refuses one below this. A password change, a
    /// revoke-all and a re-activation raise it, ending every earlier session. It never
    /// goes down. (AMN-CRY-004)
    pub generation: u64,
}

impl Credentials {
    /// Whether the principal has enrolled any second factor.
    pub fn has_mfa(&self) -> bool {
        self.totp.is_some() || !self.passkeys.is_empty()
    }

    /// Whether a token minted at `generation` still opens a session for this
    /// principal: they are not disabled, not waiting to (re-)activate, and the token is
    /// not older than their last password change, revoke-all or re-activation.
    /// (AMN-CRY-004) [AC-RF-IAM-1c]
    pub fn admits_session(&self, generation: u64) -> bool {
        !self.disabled && self.activation.is_none() && generation >= self.generation
    }
}

/// A full directory entry: authorization attributes + credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrollment {
    /// Roles / clearance / authorised purposes (what a token carries).
    pub user: UserRecord,
    /// Password + MFA credentials (what authentication checks).
    pub credentials: Credentials,
}

/// A durable, encrypted, restart-surviving directory of enrollments.
///
/// Each principal's records are sealed under the principal's own data key, kept in a
/// [`DataKeyVault`] beside the journal (`<journal>.keys`) and wrapped under the same
/// custody root. A full enrolment record is written under a fresh key and the
/// principal's earlier key is shredded, so a replaced password hash or TOTP secret is
/// unreadable from then on, in this file and in every copy of it; removing a principal
/// shreds their key and leaves a tombstone naming only a keyed pseudonym of them and
/// the session generation a later enrolment of the name starts at.
/// [`Self::compact`] then drops every record nothing needs any more. (AMN-SOC-009)
/// [VLD-ANB-MIDGARD-0070] [NFR-PRV-1]
pub struct DurableDirectory {
    journal: SealedJournal,
    vault: DataKeyVault,
    entries: BTreeMap<String, Enrollment>,
    /// The data key each enrolled principal's records are sealed under now.
    keys: BTreeMap<String, KeyId>,
    /// The generation a later enrolment of each removed subject starts at, by the
    /// subject's pseudonym. (AMN-CRY-004) (AMN-SOC-009)
    removed: BTreeMap<[u8; 32], u64>,
    /// How many records the journal file holds, compaction's measure of what it
    /// would drop.
    records: u64,
}

impl DurableDirectory {
    /// Open (creating if absent) the directory at `path`, sealed by `sealer`,
    /// replaying every persisted enrollment into memory. Its data keys are in
    /// `<path>.keys`, sealed by the same sealer. [RC-29] (AMN-SOC-009)
    pub fn open(path: impl AsRef<Path>, sealer: Box<dyn Sealer>) -> Result<Self, AuditError> {
        Self::open_in_domain(path, sealer, DOMAIN)
    }

    /// [`Self::open`] for a directory of another concern, its records sealed under
    /// `domain` so they can never be replayed into the identity directory or out of
    /// it. The administrators' one-time-code store is one: it keeps a TOTP secret and
    /// the last accepted step per administrator with exactly this record format and
    /// single-use step tracking. [VLD-ANB-MIDGARD-0008] [VLD-ANB-MIDGARD-0026]
    pub fn open_in_domain(
        path: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
        domain: &[u8],
    ) -> Result<Self, AuditError> {
        let sealer: Arc<dyn Sealer> = Arc::from(sealer);
        let vault = open_vault(path.as_ref(), &sealer, domain)?;
        let (journal, records) = SealedJournal::open(path, Box::new(sealer), domain)?;
        Self::replay(journal, vault, records)
    }

    /// [`Self::open`], with the journal's authenticated head also checked against,
    /// and published to, `mirror` off the server, so the directory cannot be put back
    /// to an earlier copy (a disabled account re-enabled, a revoked passkey restored)
    /// together with its head. A mirror that holds no head for it yet is seeded
    /// ([`SealedJournal::open_mirrored`]). (AMN-CRY-010) [RC-29] [MG-SEC-05]
    pub fn open_mirrored(
        path: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
        mirror: Box<dyn JournalHeadMirror>,
    ) -> Result<Self, AuditError> {
        let sealer: Arc<dyn Sealer> = Arc::from(sealer);
        let vault = open_vault(path.as_ref(), &sealer, DOMAIN)?;
        let (journal, records) =
            SealedJournal::open_mirrored(path, Box::new(sealer), DOMAIN, mirror)?;
        Self::replay(journal, vault, records)
    }

    fn replay(
        journal: SealedJournal,
        vault: DataKeyVault,
        records: Vec<Vec<u8>>,
    ) -> Result<Self, AuditError> {
        let mut dir = Self {
            journal,
            vault,
            entries: BTreeMap::new(),
            keys: BTreeMap::new(),
            removed: BTreeMap::new(),
            records: records.len() as u64,
        };
        let mut pseudonyms: BTreeMap<String, [u8; 32]> = BTreeMap::new();
        let bad = |e: String| AuditError::Store(format!("directory decode: {e}"));
        for rec in records {
            let (record, key) = match decode_outer(&rec).map_err(bad)? {
                Outer::Sealed(id, sealed) => {
                    match dir.vault.open_record(&id, RECORD_AAD, sealed)? {
                        // Erased, or replaced by a later record. (AMN-SOC-009)
                        Opened::Shredded => continue,
                        Opened::Plain(inner) => (decode_record(&inner).map_err(bad)?, Some(id)),
                    }
                }
                Outer::Erased(pseudonym, next) => {
                    // The entry an earlier, unsealed record left goes with it.
                    let gone: Vec<String> = pseudonyms
                        .iter()
                        .filter(|(_, p)| **p == pseudonym)
                        .map(|(s, _)| s.clone())
                        .collect();
                    for subject in gone {
                        dir.entries.remove(&subject);
                        dir.keys.remove(&subject);
                        pseudonyms.remove(&subject);
                    }
                    retire(&mut dir.removed, pseudonym, next);
                    continue;
                }
                Outer::Plain(record) => (record, None),
            };
            match record {
                Record::Enrollment(subject, mut enrollment) => {
                    let pseudonym = dir.pseudonym_bytes(&subject)?;
                    resume_at(dir.removed.get(&pseudonym).copied(), &mut enrollment);
                    pseudonyms.insert(subject.clone(), pseudonym);
                    match key {
                        Some(id) => {
                            dir.keys.insert(subject.clone(), id);
                        }
                        None => {
                            dir.keys.remove(&subject);
                        }
                    }
                    dir.entries.insert(subject, enrollment);
                }
                Record::Removed(subject, generation) => {
                    // A removal an earlier build wrote, naming the subject. It ends the
                    // entry; its generation outlives it. (AMN-CRY-004)
                    let pseudonym = dir.pseudonym_bytes(&subject)?;
                    dir.entries.remove(&subject);
                    dir.keys.remove(&subject);
                    retire(&mut dir.removed, pseudonym, generation);
                }
                Record::TotpStep(subject, step) => {
                    // A step for a principal no longer enrolled protects nothing.
                    if let Some(entry) = dir.entries.get_mut(&subject) {
                        advance(&mut entry.credentials, step);
                    }
                }
                Record::PasskeyCount(subject, credential_id, count) => {
                    // Nor does a counter for a passkey no longer enrolled.
                    if let Some(entry) = dir.entries.get_mut(&subject) {
                        advance_count(&mut entry.credentials, &credential_id, count);
                    }
                }
            }
        }
        // Keys no live record is under: a principal's earlier key that a crash between
        // a new record and the old key's shred left, and a key made for a record that
        // was never written. (AMN-SOC-009)
        let current: BTreeSet<KeyId> = dir.keys.values().copied().collect();
        let stale: Vec<KeyId> = dir
            .vault
            .live_ids()
            .into_iter()
            .filter(|id| !current.contains(id))
            .collect();
        if !stale.is_empty() {
            dir.vault.shred(&stale)?;
        }
        Ok(dir)
    }

    /// Enroll (or replace) a principal: append the sealed record and update memory. A
    /// subject removed before starts at the generation its removal left, so no token
    /// from before the removal opens a session for the new principal. (AMN-CRY-004)
    ///
    /// The record is sealed under a fresh data key and the principal's previous key is
    /// then shredded: everything an earlier record held (a replaced password hash, an
    /// old TOTP secret) is unreadable from then on. (AMN-SOC-009)
    pub fn enroll(&mut self, subject: &str, enrollment: Enrollment) -> Result<(), AuditError> {
        let mut enrollment = enrollment;
        let pseudonym = self.pseudonym_bytes(subject)?;
        resume_at(self.removed.get(&pseudonym).copied(), &mut enrollment);
        let key = self.vault.new_key()?;
        let record = self.sealed(&key, &encode_entry(subject, &enrollment))?;
        self.append(&record)?;
        self.entries.insert(subject.to_string(), enrollment);
        if let Some(old) = self.keys.insert(subject.to_string(), key) {
            self.vault.shred(&[old])?;
        }
        Ok(())
    }

    /// Remove a principal: append a tombstone naming only their pseudonym and the
    /// generation a later enrolment of the name starts at, shred their data key, and
    /// compact the journal, so nothing they enrolled with can be read again from this
    /// file, from a copy of it or from a backup. No login succeeds and every token
    /// already issued to them is refused by a verifier that checks the directory.
    /// `Ok(false)` if `subject` is not enrolled. (AMN-CRY-004) (AMN-SOC-009)
    /// [VLD-ANB-MIDGARD-0021] [VLD-ANB-MIDGARD-0070] [AC-RF-IAM-1c]
    pub fn remove(&mut self, subject: &str) -> Result<bool, AuditError> {
        let Some(entry) = self.entries.get(subject) else {
            return Ok(false);
        };
        let next = entry.credentials.generation.saturating_add(1);
        let pseudonym = self.pseudonym_bytes(subject)?;
        self.append(&encode_erased(&pseudonym, next))?;
        self.entries.remove(subject);
        retire(&mut self.removed, pseudonym, next);
        if let Some(key) = self.keys.remove(subject) {
            self.vault.shred(&[key])?;
        }
        self.compact()?;
        Ok(true)
    }

    /// Erase a principal at their request: [`Self::remove`], under its own name for
    /// the callers that record an erasure. Returns the subject's pseudonym, which is
    /// what an audit record of the erasure names, or `None` if `subject` is not
    /// enrolled. (AMN-SOC-009) [VLD-ANB-MIDGARD-0070] [NFR-PRV-1]
    pub fn erase(&mut self, subject: &str) -> Result<Option<String>, AuditError> {
        let pseudonym = self.pseudonym(subject)?;
        Ok(self.remove(subject)?.then_some(pseudonym))
    }

    /// The keyed pseudonym the directory records `subject` under once they are
    /// removed, hex: an HMAC under the custody root's origin key, so only its holder
    /// can tell which name it stands for. (AMN-SOC-009)
    pub fn pseudonym(&self, subject: &str) -> Result<String, AuditError> {
        let p = self.pseudonym_bytes(subject)?;
        use std::fmt::Write as _;
        Ok(p[..16].iter().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        }))
    }

    fn pseudonym_bytes(&self, subject: &str) -> Result<[u8; 32], AuditError> {
        self.vault.pseudonym(SUBJECT_LABEL, subject.as_bytes())
    }

    /// Rewrite the journal with only what it needs: each enrolled principal's full
    /// record under their current data key, and each removed subject's tombstone.
    /// Records under shredded keys, superseded TOTP step and passkey counter records,
    /// and every unsealed record an earlier build wrote are dropped; a principal who
    /// had only unsealed records is sealed under a new key. Returns how many records
    /// were dropped. (AMN-SOC-009) [VLD-ANB-MIDGARD-0070]
    pub fn compact(&mut self) -> Result<u64, AuditError> {
        let mut out: Vec<Vec<u8>> = self
            .removed
            .iter()
            .map(|(pseudonym, next)| encode_erased(pseudonym, *next))
            .collect();
        let subjects: Vec<String> = self.entries.keys().cloned().collect();
        for subject in subjects {
            let key = match self.keys.get(&subject) {
                Some(key) => *key,
                None => {
                    let key = self.vault.new_key()?;
                    self.keys.insert(subject.clone(), key);
                    key
                }
            };
            let entry = &self.entries[&subject];
            out.push(self.sealed(&key, &encode_entry(&subject, entry))?);
        }
        let dropped = self.records.saturating_sub(out.len() as u64);
        self.journal.compact(&out)?;
        self.records = out.len() as u64;
        Ok(dropped)
    }

    /// How many records [`Self::compact`] would drop or reseal now: those nothing
    /// needs any more, and each principal's record an earlier build wrote unsealed.
    pub fn compactable(&self) -> u64 {
        let live = (self.entries.len() + self.removed.len()) as u64;
        let unsealed = self
            .entries
            .keys()
            .filter(|subject| !self.keys.contains_key(*subject))
            .count() as u64;
        self.records.saturating_sub(live) + unsealed
    }

    /// Disable (`true`) or re-enable a principal, keeping everything else. A disabled
    /// principal cannot log in and their tokens are refused. `Ok(false)` if `subject`
    /// is not enrolled. (AMN-CRY-004) [AC-RF-IAM-1c]
    pub fn set_disabled(&mut self, subject: &str, disabled: bool) -> Result<bool, AuditError> {
        let Some(entry) = self.entries.get(subject) else {
            return Ok(false);
        };
        let mut credentials = entry.credentials.clone();
        credentials.disabled = disabled;
        self.update_credentials(subject, credentials)
    }

    /// End every session of `subject`: raise their generation, so each token minted
    /// before is refused. Returns the new generation, or `None` if `subject` is not
    /// enrolled. (AMN-CRY-004) [AC-RF-IAM-1c]
    pub fn revoke_sessions(&mut self, subject: &str) -> Result<Option<u64>, AuditError> {
        let Some(entry) = self.entries.get(subject) else {
            return Ok(None);
        };
        let mut credentials = entry.credentials.clone();
        credentials.generation = credentials.generation.saturating_add(1);
        let generation = credentials.generation;
        self.update_credentials(subject, credentials)
            .map(|done| done.then_some(generation))
    }

    /// Replace the credentials of an enrolled principal, keeping its attributes:
    /// append a full record and update memory. `Ok(false)` if `subject` is not
    /// enrolled. [VLD-ANB-MIDGARD-0002]
    pub fn update_credentials(
        &mut self,
        subject: &str,
        credentials: Credentials,
    ) -> Result<bool, AuditError> {
        let Some(entry) = self.entries.get(subject) else {
            return Ok(false);
        };
        // Replacing the credentials never winds the last accepted TOTP step, or a
        // kept passkey's counter, back.
        let mut credentials = credentials;
        keep_progress(&entry.credentials, &mut credentials);
        let updated = Enrollment {
            user: entry.user.clone(),
            credentials,
        };
        self.enroll(subject, updated).map(|()| true)
    }

    /// Record that `subject` has just logged in with the TOTP code for `step`: append
    /// a small sealed step record and update memory, so that code, and every earlier
    /// one, is refused from now on, across a restart too. A step at or below the one
    /// already recorded writes nothing. `Ok(false)` if `subject` is not enrolled.
    /// Call it under the same lock as the verification, and do not let the login
    /// complete if it fails. [VLD-ANB-MIDGARD-0026]
    pub fn record_totp_step(&mut self, subject: &str, step: u64) -> Result<bool, AuditError> {
        let Some(entry) = self.entries.get(subject) else {
            return Ok(false);
        };
        if entry
            .credentials
            .totp_last_step
            .is_some_and(|last| step <= last)
        {
            return Ok(true);
        }
        let record = self.sealed_for(subject, &encode_totp_step(subject, step))?;
        self.append(&record)?;
        if let Some(entry) = self.entries.get_mut(subject) {
            advance(&mut entry.credentials, step);
        }
        Ok(true)
    }

    /// Record that `subject` has just logged in with the passkey `credential_id`,
    /// presenting signature counter `count`: append a small sealed counter record and
    /// update memory, so an assertion with that counter, or an earlier one, is refused
    /// from now on, across a restart too. A counter at or below the one already
    /// recorded writes nothing. `Ok(false)` if `subject` is not enrolled or has no such
    /// passkey. As for [`Self::record_totp_step`], call it under the same lock as the
    /// verification and do not let the login complete if it fails.
    /// [VLD-ANB-MIDGARD-0084]
    pub fn record_passkey_count(
        &mut self,
        subject: &str,
        credential_id: &[u8],
        count: u32,
    ) -> Result<bool, AuditError> {
        let Some(key) = self.entries.get(subject).and_then(|entry| {
            entry
                .credentials
                .passkeys
                .iter()
                .find(|k| k.credential_id == credential_id)
        }) else {
            return Ok(false);
        };
        if count <= key.sign_count {
            return Ok(true);
        }
        let record = self.sealed_for(
            subject,
            &encode_passkey_count(subject, credential_id, count),
        )?;
        self.append(&record)?;
        if let Some(entry) = self.entries.get_mut(subject) {
            advance_count(&mut entry.credentials, credential_id, count);
        }
        Ok(true)
    }

    /// Look up an enrollment.
    pub fn get(&self, subject: &str) -> Option<&Enrollment> {
        self.entries.get(subject)
    }

    /// The enrolled subjects, in order.
    pub fn subjects(&self) -> impl Iterator<Item = &str> + '_ {
        self.entries.keys().map(String::as_str)
    }

    /// The number of enrolled principals.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the directory is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Append one record to the journal.
    fn append(&mut self, record: &[u8]) -> Result<(), AuditError> {
        self.journal.append(record)?;
        self.records += 1;
        Ok(())
    }

    /// `inner` sealed under the data key `key`, as a version 6 sealed record.
    fn sealed(&self, key: &KeyId, inner: &[u8]) -> Result<Vec<u8>, AuditError> {
        let mut o = vec![TAGGED, RECORD_VERSION_6, KIND_SEALED];
        o.extend_from_slice(&key.0);
        o.extend_from_slice(&self.vault.seal(key, RECORD_AAD, inner)?);
        Ok(o)
    }

    /// `inner` sealed under `subject`'s current data key. A principal an earlier build
    /// enrolled, who has no key yet, is first re-written under one.
    fn sealed_for(&mut self, subject: &str, inner: &[u8]) -> Result<Vec<u8>, AuditError> {
        if !self.keys.contains_key(subject) {
            let entry = self.entries[subject].clone();
            self.enroll(subject, entry)?;
        }
        let key = self.keys[subject];
        self.sealed(&key, inner)
    }
}

/// The data-key vault of the directory journal at `path`. (AMN-SOC-009)
fn open_vault(
    path: &Path,
    sealer: &Arc<dyn Sealer>,
    domain: &[u8],
) -> Result<DataKeyVault, AuditError> {
    DataKeyVault::open(
        vault_path(path),
        Box::new(Arc::clone(sealer)),
        &vault_domain(domain),
    )
}

/// Where the authenticator looks a principal up. A deployment authenticates against
/// the [`DurableDirectory`]; development and tests use the [`InMemoryDirectory`] —
/// and both go through the same password-then-MFA path. [RC-29]
pub trait Directory {
    /// The enrollment for `subject`, if one exists.
    fn enrollment(&self, subject: &str) -> Option<&Enrollment>;

    /// Replace `subject`'s stored password hash with `new_hash` — the rehash-on-sign-in
    /// upgrade — but only while it still equals `current`, so an enrolment replaced in
    /// the meantime is never overwritten. `Ok(true)`: replaced (and, for a durable
    /// directory, persisted); `Ok(false)`: the subject is gone or its hash changed;
    /// `Err`: this directory cannot record it. The default records nothing.
    /// [MG-SEC-11]
    fn replace_password_hash(
        &mut self,
        subject: &str,
        current: &str,
        new_hash: String,
    ) -> Result<bool, String> {
        let _ = (subject, current, new_hash);
        Err("this directory cannot update stored credentials".into())
    }
}

/// Keep the greater of `credentials`' last accepted TOTP step and `step`.
fn advance(credentials: &mut Credentials, step: u64) {
    credentials.totp_last_step = Some(credentials.totp_last_step.map_or(step, |s| s.max(step)));
}

/// Keep the greater of the counter recorded for `credential_id` and `count`.
fn advance_count(credentials: &mut Credentials, credential_id: &[u8], count: u32) {
    if let Some(key) = credentials
        .passkeys
        .iter_mut()
        .find(|k| k.credential_id == credential_id)
    {
        key.sign_count = key.sign_count.max(count);
    }
}

/// Raise `enrollment`'s generation to the one `subject`'s removal left, if any.
fn resume_generation(removed: &BTreeMap<String, u64>, subject: &str, enrollment: &mut Enrollment) {
    resume_at(removed.get(subject).copied(), enrollment);
}

/// Raise `enrollment`'s generation to `next`, the one a removal left, if any.
fn resume_at(next: Option<u64>, enrollment: &mut Enrollment) {
    if let Some(next) = next {
        let generation = &mut enrollment.credentials.generation;
        *generation = (*generation).max(next);
    }
}

/// Keep the greater of the generation recorded for a removed subject and `next`.
fn retire<K: Ord>(removed: &mut BTreeMap<K, u64>, subject: K, next: u64) {
    let at = removed.entry(subject).or_insert(next);
    *at = (*at).max(next);
}

/// Carry `old`'s last accepted TOTP step, passkey counters and session generation into
/// `new`, so replacing credentials never makes a spent code or counter, or a token of
/// an ended session, usable again. (AMN-CRY-004)
fn keep_progress(old: &Credentials, new: &mut Credentials) {
    new.generation = new.generation.max(old.generation);
    if let Some(step) = old.totp_last_step {
        advance(new, step);
    }
    for key in &old.passkeys {
        advance_count(new, &key.credential_id, key.sign_count);
    }
}

/// The updated enrollment, if `subject`'s password hash is still `current`.
fn with_password_hash(
    entry: Option<&Enrollment>,
    current: &str,
    new_hash: String,
) -> Option<Enrollment> {
    let entry = entry.filter(|e| e.credentials.password_hash == current)?;
    let mut updated = entry.clone();
    updated.credentials.password_hash = new_hash;
    Some(updated)
}

impl Directory for DurableDirectory {
    fn enrollment(&self, subject: &str) -> Option<&Enrollment> {
        self.get(subject)
    }

    /// Appends the updated enrollment to the sealed journal, so the upgrade survives
    /// a restart exactly like an enrolment does. [MG-SEC-11] [RC-29]
    fn replace_password_hash(
        &mut self,
        subject: &str,
        current: &str,
        new_hash: String,
    ) -> Result<bool, String> {
        match with_password_hash(self.get(subject), current, new_hash) {
            Some(updated) => self
                .enroll(subject, updated)
                .map(|()| true)
                .map_err(|e| e.to_string()),
            None => Ok(false),
        }
    }
}

/// A non-durable directory: enrollments live in memory and are lost on exit.
#[derive(Default)]
pub struct InMemoryDirectory {
    entries: BTreeMap<String, Enrollment>,
    removed: BTreeMap<String, u64>,
}

impl InMemoryDirectory {
    /// An empty directory.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enroll (or replace) a principal. A subject removed before starts at the
    /// generation its removal left. (AMN-CRY-004)
    pub fn enroll(&mut self, subject: &str, enrollment: Enrollment) {
        let mut enrollment = enrollment;
        resume_generation(&self.removed, subject, &mut enrollment);
        self.entries.insert(subject.to_string(), enrollment);
    }

    /// Remove a principal, returning their enrollment if they were enrolled. A token
    /// already issued to them is then refused by a verifier that checks the directory.
    /// [VLD-ANB-MIDGARD-0021] (AMN-CRY-004)
    pub fn remove(&mut self, subject: &str) -> Option<Enrollment> {
        let entry = self.entries.remove(subject)?;
        retire(
            &mut self.removed,
            subject.to_string(),
            entry.credentials.generation.saturating_add(1),
        );
        Some(entry)
    }

    /// The enrolled subjects, in order. (AMN-CRY-040)
    pub fn subjects(&self) -> impl Iterator<Item = &str> + '_ {
        self.entries.keys().map(String::as_str)
    }

    /// Disable or re-enable a principal; `false` if not enrolled. (AMN-CRY-004)
    pub fn set_disabled(&mut self, subject: &str, disabled: bool) -> bool {
        match self.entries.get_mut(subject) {
            Some(entry) => {
                entry.credentials.disabled = disabled;
                true
            }
            None => false,
        }
    }

    /// End every session of `subject`; the new generation, or `None` if not enrolled.
    /// (AMN-CRY-004)
    pub fn revoke_sessions(&mut self, subject: &str) -> Option<u64> {
        let entry = self.entries.get_mut(subject)?;
        entry.credentials.generation = entry.credentials.generation.saturating_add(1);
        Some(entry.credentials.generation)
    }

    /// Replace the credentials of an enrolled principal, keeping its attributes.
    /// `false` if `subject` is not enrolled. [VLD-ANB-MIDGARD-0002]
    pub fn update_credentials(&mut self, subject: &str, credentials: Credentials) -> bool {
        match self.entries.get_mut(subject) {
            Some(entry) => {
                let old = std::mem::replace(&mut entry.credentials, credentials);
                keep_progress(&old, &mut entry.credentials);
                true
            }
            None => false,
        }
    }

    /// Record that `subject` has just logged in with the TOTP code for `step`, so that
    /// code and every earlier one is refused from now on. `false` if `subject` is not
    /// enrolled. [VLD-ANB-MIDGARD-0026]
    pub fn record_totp_step(&mut self, subject: &str, step: u64) -> bool {
        match self.entries.get_mut(subject) {
            Some(entry) => {
                advance(&mut entry.credentials, step);
                true
            }
            None => false,
        }
    }

    /// Record that `subject` has just logged in with the passkey `credential_id`,
    /// presenting signature counter `count`, so that counter and every earlier one is
    /// refused from now on. `false` if `subject` is not enrolled or has no such
    /// passkey. [VLD-ANB-MIDGARD-0084]
    pub fn record_passkey_count(
        &mut self,
        subject: &str,
        credential_id: &[u8],
        count: u32,
    ) -> bool {
        match self.entries.get_mut(subject) {
            Some(entry)
                if entry
                    .credentials
                    .passkeys
                    .iter()
                    .any(|k| k.credential_id == credential_id) =>
            {
                advance_count(&mut entry.credentials, credential_id, count);
                true
            }
            _ => false,
        }
    }

    /// The number of enrolled principals.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the directory is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Directory for InMemoryDirectory {
    fn enrollment(&self, subject: &str) -> Option<&Enrollment> {
        self.entries.get(subject)
    }

    fn replace_password_hash(
        &mut self,
        subject: &str,
        current: &str,
        new_hash: String,
    ) -> Result<bool, String> {
        match with_password_hash(self.entries.get(subject), current, new_hash) {
            Some(updated) => {
                self.enroll(subject, updated);
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

// ---- record codec ---------------------------------------------------------

fn put_u32(o: &mut Vec<u8>, v: u32) {
    o.extend_from_slice(&v.to_le_bytes());
}
fn put_bytes(o: &mut Vec<u8>, b: &[u8]) {
    put_u32(o, b.len() as u32);
    o.extend_from_slice(b);
}
fn put_str(o: &mut Vec<u8>, s: &str) {
    put_bytes(o, s.as_bytes());
}

/// A tagged version-5 record: the enrollment, its pending activation, its last
/// accepted TOTP step, each passkey's signature counter, then whether it is disabled
/// and its session generation. (AMN-CRY-004)
fn encode_entry(subject: &str, e: &Enrollment) -> Vec<u8> {
    let mut o = vec![TAGGED, RECORD_VERSION_5, KIND_ENROLLMENT];
    o.extend_from_slice(&encode_body(subject, e));
    match &e.credentials.activation {
        None => o.push(0),
        Some(a) => {
            o.push(1);
            put_str(&mut o, &a.code_hash);
            o.extend_from_slice(&a.expires_at.to_le_bytes());
            o.push(u8::from(a.totp_confirmed));
        }
    }
    match e.credentials.totp_last_step {
        None => o.push(0),
        Some(step) => {
            o.push(1);
            o.extend_from_slice(&step.to_le_bytes());
        }
    }
    for k in &e.credentials.passkeys {
        put_u32(&mut o, k.sign_count);
    }
    o.push(u8::from(e.credentials.disabled));
    o.extend_from_slice(&e.credentials.generation.to_le_bytes());
    o
}

/// A tagged version-6 tombstone: a removed subject's pseudonym and the generation a
/// later enrolment of it starts at. It names no one. (AMN-SOC-009)
fn encode_erased(pseudonym: &[u8; 32], next_generation: u64) -> Vec<u8> {
    let mut o = vec![TAGGED, RECORD_VERSION_6, KIND_ERASED];
    o.extend_from_slice(pseudonym);
    o.extend_from_slice(&next_generation.to_le_bytes());
    o
}

/// A journal record, before what a sealed one holds is opened. (AMN-SOC-009)
enum Outer<'a> {
    /// A record sealed under a data key: the key's id and the sealed bytes.
    Sealed(KeyId, &'a [u8]),
    /// A removed subject's tombstone.
    Erased([u8; 32], u64),
    /// A record an earlier build wrote, unsealed.
    Plain(Record),
}

/// Decode the outer layer of a record of any version. A version 6 prefix too short to
/// be one is tried as an earlier record, as [`decode_record`] does for a version 1
/// record that starts with the tag byte.
fn decode_outer(b: &[u8]) -> Result<Outer<'_>, String> {
    match b {
        [TAGGED, RECORD_VERSION_6, KIND_SEALED, rest @ ..] if rest.len() > KEY_ID_LEN => {
            let id = KeyId::from_slice(rest).expect("length checked");
            Ok(Outer::Sealed(id, &rest[KEY_ID_LEN..]))
        }
        [TAGGED, RECORD_VERSION_6, KIND_ERASED, rest @ ..] if rest.len() == 32 + 8 => {
            let mut pseudonym = [0u8; 32];
            pseudonym.copy_from_slice(&rest[..32]);
            let next = u64::from_le_bytes(rest[32..].try_into().expect("eight bytes"));
            Ok(Outer::Erased(pseudonym, next))
        }
        _ => decode_record(b).map(Outer::Plain),
    }
}

/// A tagged version-3 TOTP step record: the subject and its last accepted step.
fn encode_totp_step(subject: &str, step: u64) -> Vec<u8> {
    let mut o = vec![TAGGED, RECORD_VERSION_3, KIND_TOTP_STEP];
    put_str(&mut o, subject);
    o.extend_from_slice(&step.to_le_bytes());
    o
}

/// A tagged version-4 passkey counter record: the subject, the credential id and the
/// signature counter last accepted for it.
fn encode_passkey_count(subject: &str, credential_id: &[u8], count: u32) -> Vec<u8> {
    let mut o = vec![TAGGED, RECORD_VERSION, KIND_PASSKEY_COUNT];
    put_str(&mut o, subject);
    put_bytes(&mut o, credential_id);
    put_u32(&mut o, count);
    o
}

/// The version-1 body, which a tagged record carries unchanged: subject, attributes
/// and credentials, with no activation.
fn encode_body(subject: &str, e: &Enrollment) -> Vec<u8> {
    let mut o = Vec::new();
    put_str(&mut o, subject);
    // UserRecord
    put_u32(&mut o, e.user.roles.len() as u32);
    for r in &e.user.roles {
        put_str(&mut o, &r.0);
    }
    o.push(e.user.clearance.level.0);
    put_u32(&mut o, e.user.clearance.compartments.len() as u32);
    for c in &e.user.clearance.compartments {
        put_str(&mut o, &c.0);
    }
    put_u32(&mut o, e.user.purposes.len() as u32);
    for p in &e.user.purposes {
        put_str(&mut o, &p.0);
    }
    // Credentials
    put_str(&mut o, &e.credentials.password_hash);
    match &e.credentials.totp {
        Some(t) => {
            o.push(1);
            put_bytes(&mut o, t.secret());
        }
        None => o.push(0),
    }
    put_u32(&mut o, e.credentials.passkeys.len() as u32);
    for k in &e.credentials.passkeys {
        put_bytes(&mut o, &k.credential_id);
        o.push(k.public_key.alg().as_u8());
        put_bytes(&mut o, k.public_key.as_bytes());
        put_str(&mut o, &k.rp_id);
    }
    o
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|e| *e <= self.b.len())
            .ok_or("truncated")?;
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<usize, String> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize)
    }
    fn bytes(&mut self) -> Result<Vec<u8>, String> {
        let n = self.u32()?;
        Ok(self.take(n)?.to_vec())
    }
    fn string(&mut self) -> Result<String, String> {
        String::from_utf8(self.bytes()?).map_err(|_| "utf8".into())
    }
    fn u64(&mut self) -> Result<u64, String> {
        let s = self.take(8)?;
        Ok(u64::from_le_bytes(s.try_into().expect("eight bytes")))
    }
}

/// A decoded directory record.
enum Record {
    /// A full enrollment, replacing any earlier one for the subject.
    Enrollment(String, Enrollment),
    /// The subject's last accepted TOTP step.
    TotpStep(String, u64),
    /// The signature counter last accepted for one of the subject's passkeys.
    PasskeyCount(String, Vec<u8>, u32),
    /// The subject removed, and the generation a later enrolment of it starts at.
    Removed(String, u64),
}

/// Decode a record of any version. A tagged record that does not decode is tried as
/// version 1, since an untagged record whose subject length has `0xFF` as its low
/// byte also starts with the tag.
fn decode_record(b: &[u8]) -> Result<Record, String> {
    let v1 = |b| decode_v1(b).map(|(subject, e)| Record::Enrollment(subject, e));
    if b.first() == Some(&TAGGED) {
        return decode_tagged(b).or_else(|tagged| v1(b).map_err(|_| tagged));
    }
    v1(b)
}

fn decode_tagged(b: &[u8]) -> Result<Record, String> {
    let mut r = Reader { b, pos: 1 };
    let version = match (r.u8()?, r.u8()?) {
        (RECORD_VERSION_3, KIND_TOTP_STEP) => {
            let subject = r.string()?;
            let step = r.u64()?;
            if r.pos != b.len() {
                return Err("trailing bytes".into());
            }
            return Ok(Record::TotpStep(subject, step));
        }
        (RECORD_VERSION, KIND_PASSKEY_COUNT) => {
            let subject = r.string()?;
            let credential_id = r.bytes()?;
            let count = r.u32()? as u32;
            if r.pos != b.len() {
                return Err("trailing bytes".into());
            }
            return Ok(Record::PasskeyCount(subject, credential_id, count));
        }
        (RECORD_VERSION_5, KIND_REMOVED) => {
            let subject = r.string()?;
            let next = r.u64()?;
            if r.pos != b.len() {
                return Err("trailing bytes".into());
            }
            return Ok(Record::Removed(subject, next));
        }
        (
            version @ (RECORD_VERSION_5 | RECORD_VERSION | RECORD_VERSION_3 | RECORD_VERSION_2),
            KIND_ENROLLMENT,
        ) => version,
        (version, kind) => return Err(format!("unknown record version {version} kind {kind}")),
    };
    let (subject, mut enrollment) = decode_body(&mut r)?;
    enrollment.credentials.activation = match r.u8()? {
        0 => None,
        1 => Some(Activation {
            code_hash: r.string()?,
            expires_at: r.u64()?,
            totp_confirmed: match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err("bad totp-confirmed flag".into()),
            },
        }),
        _ => return Err("bad activation tag".into()),
    };
    if version >= RECORD_VERSION_3 {
        enrollment.credentials.totp_last_step = match r.u8()? {
            0 => None,
            1 => Some(r.u64()?),
            _ => return Err("bad totp-step tag".into()),
        };
    }
    if version >= RECORD_VERSION {
        for key in &mut enrollment.credentials.passkeys {
            key.sign_count = r.u32()? as u32;
        }
    }
    if version >= RECORD_VERSION_5 {
        enrollment.credentials.disabled = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err("bad disabled flag".into()),
        };
        enrollment.credentials.generation = r.u64()?;
    }
    if r.pos != b.len() {
        return Err("trailing bytes".into());
    }
    Ok(Record::Enrollment(subject, enrollment))
}

fn decode_v1(b: &[u8]) -> Result<(String, Enrollment), String> {
    let mut r = Reader { b, pos: 0 };
    let entry = decode_body(&mut r)?;
    if r.pos != b.len() {
        return Err("trailing bytes".into());
    }
    Ok(entry)
}

/// The version-1 body both versions share, leaving the reader after the passkeys.
fn decode_body(r: &mut Reader<'_>) -> Result<(String, Enrollment), String> {
    let subject = r.string()?;
    let mut roles = std::collections::BTreeSet::new();
    for _ in 0..r.u32()? {
        roles.insert(Role(r.string()?));
    }
    let level = ClassificationLevel(r.u8()?);
    let mut compartments = std::collections::BTreeSet::new();
    for _ in 0..r.u32()? {
        compartments.insert(Compartment(r.string()?));
    }
    let mut purposes = std::collections::BTreeSet::new();
    for _ in 0..r.u32()? {
        purposes.insert(Purpose(r.string()?));
    }
    let password_hash = r.string()?;
    let totp = match r.u8()? {
        0 => None,
        1 => Some(TotpSecret::new(r.bytes()?)),
        _ => return Err("bad totp tag".into()),
    };
    let mut passkeys = Vec::new();
    for _ in 0..r.u32()? {
        let credential_id = r.bytes()?;
        let alg = SigId::from_u8(r.u8()?).ok_or("bad sig alg")?;
        let public_key = VerifyingKey::new(alg, r.bytes()?);
        let rp_id = r.string()?;
        passkeys.push(WebAuthnCredential {
            credential_id,
            public_key,
            rp_id,
            sign_count: 0,
        });
    }
    Ok((
        subject,
        Enrollment {
            user: UserRecord {
                roles,
                clearance: Clearance {
                    level,
                    compartments,
                },
                purposes,
            },
            credentials: Credentials {
                password_hash,
                totp,
                passkeys,
                activation: None,
                totp_last_step: None,
                disabled: false,
                generation: 0,
            },
        },
    ))
}
