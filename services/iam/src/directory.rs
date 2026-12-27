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
//! ## Removal and reset
//! Version 4, kind 3 removes a principal: a subject and when. Kind 4 holds one while a
//! reset of their credentials waits for approval: a subject, the reset's id and when.
//! Kind 5 ends that hold. A held principal is still enrolled ([`DurableDirectory::get`])
//! but cannot authenticate: [`Directory::enrollment`] does not return them. Both a
//! removal and a hold end every session issued up to that moment, for good: the name
//! keeps that time through a restart, a released hold and a new enrolment, so a token
//! from before is never accepted again ([`DurableDirectory::accepts_session`]). A build
//! without these kinds refuses to open a directory that holds one, rather than bring a
//! removed principal back. [FR-AD-5] [VLD-ANB-MIDGARD-0021]

use std::collections::BTreeMap;
use std::path::Path;

use audit_writer::{AuditError, SealedJournal, Sealer};
use policy::{ClassificationLevel, Clearance, Compartment, Purpose, Role};
use pqc_agility::{SigId, VerifyingKey};

use crate::mfa::{TotpSecret, WebAuthnCredential};
use crate::store::UserRecord;

const DOMAIN: &[u8] = b"iam-directory-v1";
/// The first byte of a tagged record. An untagged (version 1) record starts with
/// the little-endian length of its subject instead.
const TAGGED: u8 = 0xFF;
/// The tagged record version written now for enrollments and passkey counters.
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
/// A tagged record removing a principal.
const KIND_REMOVED: u8 = 3;
/// A tagged record holding a principal while a reset of their credentials waits.
const KIND_HELD: u8 = 4;
/// A tagged record ending a principal's hold.
const KIND_RELEASED: u8 = 5;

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
}

impl Credentials {
    /// Whether the principal has enrolled any second factor.
    pub fn has_mfa(&self) -> bool {
        self.totp.is_some() || !self.passkeys.is_empty()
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

/// Why an enrolled principal cannot sign in for now: a reset of their credentials was
/// asked for and waits for a second administrator. [FR-AD-5]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hold {
    /// The reset's id.
    pub id: String,
    /// When it was asked for (Unix seconds).
    pub since: u64,
}

/// A durable, encrypted, restart-surviving directory of enrollments.
pub struct DurableDirectory {
    journal: SealedJournal,
    entries: BTreeMap<String, Enrollment>,
    /// Principals held while a reset waits.
    holds: BTreeMap<String, Hold>,
    /// Per name, the last moment at which a session issued to it was ended. It
    /// outlives the principal, so a name enrolled again never revives one.
    ended: BTreeMap<String, u64>,
}

impl DurableDirectory {
    /// Open (creating if absent) the directory at `path`, sealed by `sealer`,
    /// replaying every persisted enrollment into memory. [RC-29]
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
        let (journal, records) = SealedJournal::open(path, sealer, domain)?;
        let mut entries = BTreeMap::new();
        let mut holds = BTreeMap::new();
        let mut ended = BTreeMap::new();
        for rec in records {
            match decode_record(&rec)
                .map_err(|e| AuditError::Store(format!("directory decode: {e}")))?
            {
                Record::Enrollment(subject, enrollment) => {
                    entries.insert(subject, enrollment);
                }
                Record::TotpStep(subject, step) => {
                    // A step for a principal no longer enrolled protects nothing.
                    if let Some(entry) = entries.get_mut(&subject) {
                        advance(&mut entry.credentials, step);
                    }
                }
                Record::PasskeyCount(subject, credential_id, count) => {
                    // Nor does a counter for a passkey no longer enrolled.
                    if let Some(entry) = entries.get_mut(&subject) {
                        advance_count(&mut entry.credentials, &credential_id, count);
                    }
                }
                Record::Removed(subject, at) => {
                    entries.remove(&subject);
                    holds.remove(&subject);
                    end_sessions(&mut ended, &subject, at);
                }
                Record::Held(subject, hold) => {
                    end_sessions(&mut ended, &subject, hold.since);
                    holds.insert(subject, hold);
                }
                Record::Released(subject) => {
                    holds.remove(&subject);
                }
            }
        }
        Ok(Self {
            journal,
            entries,
            holds,
            ended,
        })
    }

    /// Remove `subject`: append a sealed record and update memory. They can no longer
    /// authenticate, any hold on them ends, and every session issued up to `now` is
    /// ended for good, even if the name is enrolled again. `Ok(false)` if `subject` is
    /// not enrolled. [FR-AD-5] [VLD-ANB-MIDGARD-0021]
    pub fn remove(&mut self, subject: &str, now: u64) -> Result<bool, AuditError> {
        if !self.entries.contains_key(subject) {
            return Ok(false);
        }
        self.journal
            .append(&encode_timed(KIND_REMOVED, subject, now))?;
        self.entries.remove(subject);
        self.holds.remove(subject);
        end_sessions(&mut self.ended, subject, now);
        Ok(true)
    }

    /// Hold `subject` while reset `id` waits: until [`Self::release`] they cannot
    /// authenticate, and every session issued up to `now` is ended for good. `Ok(false)`
    /// if `subject` is not enrolled. [FR-AD-5]
    pub fn hold(&mut self, subject: &str, id: &str, now: u64) -> Result<bool, AuditError> {
        if !self.entries.contains_key(subject) {
            return Ok(false);
        }
        let mut record = encode_timed(KIND_HELD, subject, now);
        put_str(&mut record, id);
        self.journal.append(&record)?;
        end_sessions(&mut self.ended, subject, now);
        self.holds.insert(
            subject.to_string(),
            Hold {
                id: id.to_string(),
                since: now,
            },
        );
        Ok(true)
    }

    /// End the hold on `subject`, who can authenticate again with the credentials the
    /// directory holds for them now. `Ok(false)` if they were not held. [FR-AD-5]
    pub fn release(&mut self, subject: &str) -> Result<bool, AuditError> {
        if !self.holds.contains_key(subject) {
            return Ok(false);
        }
        let mut record = vec![TAGGED, RECORD_VERSION, KIND_RELEASED];
        put_str(&mut record, subject);
        self.journal.append(&record)?;
        self.holds.remove(subject);
        Ok(true)
    }

    /// The principals held while a reset waits, by subject.
    pub fn holds(&self) -> &BTreeMap<String, Hold> {
        &self.holds
    }

    /// Whether a session issued to `subject` at `issued_at` still counts: they are
    /// enrolled, not held, and it was issued after any removal or hold of that name. A
    /// session from the same second is refused. [VLD-ANB-MIDGARD-0021]
    pub fn accepts_session(&self, subject: &str, issued_at: u64) -> bool {
        self.enrollment(subject).is_some()
            && self.ended.get(subject).map_or(true, |at| issued_at > *at)
    }

    /// Enroll (or replace) a principal: append the sealed record and update memory.
    pub fn enroll(&mut self, subject: &str, enrollment: Enrollment) -> Result<(), AuditError> {
        let record = encode_entry(subject, &enrollment);
        self.journal.append(&record)?;
        self.entries.insert(subject.to_string(), enrollment);
        Ok(())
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
        let Some(entry) = self.entries.get_mut(subject) else {
            return Ok(false);
        };
        if entry
            .credentials
            .totp_last_step
            .is_some_and(|last| step <= last)
        {
            return Ok(true);
        }
        self.journal.append(&encode_totp_step(subject, step))?;
        advance(&mut entry.credentials, step);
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
        let Some(key) = self.entries.get_mut(subject).and_then(|entry| {
            entry
                .credentials
                .passkeys
                .iter_mut()
                .find(|k| k.credential_id == credential_id)
        }) else {
            return Ok(false);
        };
        if count <= key.sign_count {
            return Ok(true);
        }
        self.journal
            .append(&encode_passkey_count(subject, credential_id, count))?;
        key.sign_count = count;
        Ok(true)
    }

    /// Look up an enrollment, held or not. What authenticates goes through
    /// [`Directory::enrollment`] instead, which does not return a held principal.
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
}

/// Where the authenticator looks a principal up. A deployment authenticates against
/// the [`DurableDirectory`]; development and tests use the [`InMemoryDirectory`] —
/// and both go through the same password-then-MFA path. [RC-29]
pub trait Directory {
    /// The enrollment `subject` may authenticate against, if there is one: none for a
    /// principal held while a reset of their credentials waits.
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

/// End `subject`'s sessions issued up to `at`, never winding an earlier end back.
fn end_sessions(ended: &mut BTreeMap<String, u64>, subject: &str, at: u64) {
    let end = ended.entry(subject.to_string()).or_insert(at);
    *end = (*end).max(at);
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

/// Carry `old`'s last accepted TOTP step and passkey counters into `new`, so replacing
/// credentials never makes a spent code or counter usable again.
fn keep_progress(old: &Credentials, new: &mut Credentials) {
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
        if self.holds.contains_key(subject) {
            return None;
        }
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
}

impl InMemoryDirectory {
    /// An empty directory.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enroll (or replace) a principal.
    pub fn enroll(&mut self, subject: &str, enrollment: Enrollment) {
        self.entries.insert(subject.to_string(), enrollment);
    }

    /// Remove a principal, returning their enrollment if they were enrolled. A token
    /// already issued to them is then refused by a verifier that checks the directory.
    /// [VLD-ANB-MIDGARD-0021]
    pub fn remove(&mut self, subject: &str) -> Option<Enrollment> {
        self.entries.remove(subject)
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

/// A tagged version-4 record: the enrollment, its pending activation, its last
/// accepted TOTP step, then each passkey's signature counter.
fn encode_entry(subject: &str, e: &Enrollment) -> Vec<u8> {
    let mut o = vec![TAGGED, RECORD_VERSION, KIND_ENROLLMENT];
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
    o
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

/// A tagged version-4 record of `kind` starting with a subject and a time.
fn encode_timed(kind: u8, subject: &str, at: u64) -> Vec<u8> {
    let mut o = vec![TAGGED, RECORD_VERSION, kind];
    put_str(&mut o, subject);
    o.extend_from_slice(&at.to_le_bytes());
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
    /// The subject was removed, and when.
    Removed(String, u64),
    /// The subject is held while a reset waits.
    Held(String, Hold),
    /// The subject's hold ended.
    Released(String),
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
        (RECORD_VERSION, kind @ (KIND_REMOVED | KIND_HELD | KIND_RELEASED)) => {
            let subject = r.string()?;
            let record = match kind {
                KIND_REMOVED => Record::Removed(subject, r.u64()?),
                KIND_HELD => {
                    let since = r.u64()?;
                    let id = r.string()?;
                    Record::Held(subject, Hold { id, since })
                }
                _ => Record::Released(subject),
            };
            if r.pos != b.len() {
                return Err("trailing bytes".into());
            }
            return Ok(record);
        }
        (version @ (RECORD_VERSION | RECORD_VERSION_3 | RECORD_VERSION_2), KIND_ENROLLMENT) => {
            version
        }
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
            },
        },
    ))
}
