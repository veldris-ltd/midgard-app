//! AMN-CRY-001 and AMN-CRY-010: state sealed at rest has an origin, and a sealed
//! journal cannot be cut short or put back to an earlier copy.
//!
//! - A record sealed with nothing but the custody root's **public** key (all a
//!   keystore header gives away) is refused, by the sealer, by a journal and by a
//!   ledger; so is a record carrying a tag under any other key. [AC-M-4] [NFR-PQ-2]
//! - A record written before records carried an origin tag is refused with the
//!   upgrade command named; the operator's upgrading sealer reseals it once, and from
//!   then on it opens strictly.
//! - A journal truncated at a frame boundary, an older full copy of a journal whose
//!   head is newer, a deleted head, a forged head, and (with a mirror) a journal and
//!   head put back together all fail closed. A crash between a record and its head
//!   is rolled forward. [AC-M-4] [MG-SEC-05]
//!
//! These run on the production backend: the origin key is derived by a real
//! ML-KEM-1024 decapsulation.

use std::path::{Path, PathBuf};

use audit_writer::{
    head_path, AuditError, FileCheckpointMirror, FileLedger, JournalHead, LedgerId, SealedJournal,
    Sealer,
};
use kms::{seal_to_root, Kms, KmsError, KmsSealer, SoftwareTrustRoot, TrustRoot};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{Ciphertext, Kem, KemPublicKey, OsRng, Rng, SharedSecret};

const DOMAIN: &[u8] = b"midgard-test-journal-v1";

struct SeedRng(u64);
impl Rng for SeedRng {
    fn fill(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            chunk.copy_from_slice(&z.to_le_bytes()[..chunk.len()]);
        }
    }
}

fn scratch(tag: &str) -> PathBuf {
    let ptr = Box::into_raw(Box::new(0u8)) as usize;
    let dir = std::env::temp_dir().join(format!("kms-origin-{tag}-{}-{ptr}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn root(seed: u64) -> SoftwareTrustRoot {
    SoftwareTrustRoot::generate(&fips_provider(), "data-root", &mut SeedRng(seed)).unwrap()
}

fn sealer() -> Box<dyn Sealer> {
    Box::new(KmsSealer::new(Kms::new(fips_provider(), root(7))))
}

fn upgrading() -> Box<dyn Sealer> {
    Box::new(KmsSealer::upgrading(Kms::new(fips_provider(), root(7))))
}

/// What a storage-level attacker holds: the root's id and public key, as the
/// keystore header stores them in the clear, and no secret.
struct PublicOnly {
    key_id: String,
    public_key: KemPublicKey,
}
impl TrustRoot for PublicOnly {
    fn key_id(&self) -> &str {
        &self.key_id
    }
    fn public_key(&self) -> &KemPublicKey {
        &self.public_key
    }
    fn unwrap(&self, _: &dyn Kem, _: &Ciphertext) -> Result<SharedSecret, KmsError> {
        Err(KmsError::Kem("no secret".into()))
    }
}

fn attacker() -> PublicOnly {
    let r = root(7);
    PublicOnly {
        key_id: r.key_id().to_string(),
        public_key: r.public_key().clone(),
    }
}

/// A version 1 record: the bare envelope, which the public key alone can make.
fn envelope(aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    seal_to_root(&fips_provider(), &attacker(), aad, plaintext, &mut OsRng)
        .unwrap()
        .encode()
}

/// A version 2 record with a tag under a key the attacker chose.
fn guessed_tag(aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let mut o = kms::SEALED_RECORD_MAGIC.to_vec();
    o.extend_from_slice(&pqc_agility::hmac_sha256(&[0u8; 32], aad));
    o.extend_from_slice(&envelope(aad, plaintext));
    o
}

fn journal_aad(seq: u64) -> Vec<u8> {
    let mut a = DOMAIN.to_vec();
    a.extend_from_slice(&seq.to_le_bytes());
    a
}

fn frame(sealed: &[u8]) -> Vec<u8> {
    let mut f = (sealed.len() as u32).to_le_bytes().to_vec();
    f.extend_from_slice(sealed);
    f
}

fn append_raw(path: &Path, bytes: &[u8]) {
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

fn write_journal(path: &Path, records: &[&[u8]]) {
    let (mut j, _) = SealedJournal::open(path, sealer(), DOMAIN).unwrap();
    for r in records {
        j.append(r).unwrap();
    }
}

fn is_unauthenticated<T>(r: Result<T, AuditError>) -> bool {
    matches!(r, Err(AuditError::Unauthenticated(_)))
}

fn is_rolled_back<T>(r: Result<T, AuditError>) -> bool {
    matches!(r, Err(AuditError::JournalRolledBack(_)))
}

// AMN-CRY-001 acceptance: a record produced using only the keystore header's public
// material is rejected, with or without a guessed tag. [AC-M-4] [NFR-PQ-2]
#[test]
fn a_record_sealed_from_the_public_root_alone_is_refused() {
    let s = sealer();
    let genuine = s.seal(b"aad", b"payload").unwrap();
    assert_eq!(s.unseal(b"aad", &genuine).unwrap(), b"payload");

    // The bare envelope opens under the root (that was the finding)...
    let forged = envelope(b"aad", b"enrol mallory as admin");
    let blob = kms::SealedBlob::decode(&forged).unwrap();
    assert!(Kms::new(fips_provider(), root(7))
        .unseal(b"aad", &blob)
        .is_ok());
    // ...but no sealer accepts it as a record.
    assert!(is_unauthenticated(s.unseal(b"aad", &forged)));
    assert!(is_unauthenticated(
        s.unseal(b"aad", &guessed_tag(b"aad", b"x"))
    ));

    // A tag moved onto another record does not verify either.
    let mut spliced = genuine.clone();
    let other = s.seal(b"aad", b"other").unwrap();
    spliced[4..36].copy_from_slice(&other[4..36]);
    assert!(is_unauthenticated(s.unseal(b"aad", &spliced)));
    // Nor under other associated data.
    assert!(s.unseal(b"other-aad", &genuine).is_err());
}

// The origin key belongs to the root: another root's sealer cannot authenticate,
// and the same root reloaded derives the same key. [AC-M-4]
#[test]
fn the_origin_key_is_the_roots_alone() {
    let a = sealer();
    let b: Box<dyn Sealer> = Box::new(KmsSealer::new(Kms::new(fips_provider(), root(8))));
    assert_eq!(
        a.authenticate(b"l", b"m").unwrap(),
        sealer().authenticate(b"l", b"m").unwrap()
    );
    assert_ne!(
        a.authenticate(b"l", b"m").unwrap(),
        b.authenticate(b"l", b"m").unwrap()
    );
    assert_ne!(
        a.authenticate(b"l", b"m").unwrap(),
        a.authenticate(b"l2", b"m").unwrap()
    );
    // The attacker's sealer has no secret to derive it with.
    let forger: Box<dyn Sealer> = Box::new(KmsSealer::new(Kms::new(fips_provider(), attacker())));
    assert!(forger.authenticate(b"l", b"m").is_err());
    assert!(forger.seal(b"aad", b"x").is_err());
}

// AMN-CRY-001 acceptance, at the journal: a forged frame appended to a genuine
// journal is refused on open. [AC-M-4]
#[test]
fn a_journal_refuses_a_forged_record() {
    let dir = scratch("forged-journal");
    let path = dir.join("j.sealed");
    write_journal(&path, &[b"one"]);
    let good = std::fs::read(&path).unwrap();

    for forged in [
        envelope(&journal_aad(1), b"two"),
        guessed_tag(&journal_aad(1), b"two"),
    ] {
        std::fs::write(&path, &good).unwrap();
        append_raw(&path, &frame(&forged));
        assert!(is_unauthenticated(SealedJournal::open(
            &path,
            sealer(),
            DOMAIN
        )));
    }
    // A whole journal forged from public material, with no head, is refused too.
    std::fs::remove_file(head_path(&path)).unwrap();
    std::fs::write(&path, frame(&envelope(&journal_aad(0), b"one"))).unwrap();
    assert!(is_unauthenticated(SealedJournal::open(
        &path,
        sealer(),
        DOMAIN
    )));
}

// AMN-CRY-001 acceptance, at a ledger: a forged frame is refused before any
// signature is even looked at. [AC-M-4]
#[test]
fn a_ledger_refuses_a_forged_frame() {
    let dir = scratch("forged-ledger");
    let path = dir.join("l.ledger");
    std::fs::write(&path, frame(&envelope(b"anything", b"entry"))).unwrap();
    assert!(is_unauthenticated(FileLedger::open_uncheckpointed(
        &path,
        sealer(),
        LedgerId("gov".into())
    )));
}

// A journal written by an earlier build (untagged records, no head) is refused with
// the upgrade command named; the upgrading sealer reseals it once, after which it
// opens strictly and keeps its records. [AC-M-4]
#[test]
fn a_legacy_journal_is_refused_until_the_operator_upgrades_it() {
    let dir = scratch("legacy");
    let path = dir.join("j.sealed");
    let mut legacy = Vec::new();
    for (i, r) in [&b"one"[..], b"two"].iter().enumerate() {
        legacy.extend_from_slice(&frame(&envelope(&journal_aad(i as u64), r)));
    }
    std::fs::write(&path, &legacy).unwrap();

    let refused = SealedJournal::open(&path, sealer(), DOMAIN).err().unwrap();
    assert!(
        refused.to_string().contains("mg-admin state upgrade"),
        "{refused}"
    );

    let (_, records) = SealedJournal::open(&path, upgrading(), DOMAIN).unwrap();
    assert_eq!(records, vec![b"one".to_vec(), b"two".to_vec()]);

    let (mut j, records) = SealedJournal::open(&path, sealer(), DOMAIN).unwrap();
    assert_eq!(records, vec![b"one".to_vec(), b"two".to_vec()]);
    j.append(b"three").unwrap();
    drop(j);
    // An upgraded journal stays strict even under the upgrading sealer: a legacy
    // record slipped in afterwards does not match the head.
    append_raw(&path, &frame(&envelope(&journal_aad(3), b"forged")));
    assert!(SealedJournal::open(&path, upgrading(), DOMAIN).is_err());
}

// AMN-CRY-010 acceptance: a journal truncated at a frame boundary fails. [AC-M-4]
#[test]
fn a_journal_cut_at_a_frame_boundary_fails() {
    let dir = scratch("truncated");
    let path = dir.join("j.sealed");
    write_journal(&path, &[b"one", b"two", b"three"]);
    let bytes = std::fs::read(&path).unwrap();
    let first = 4 + u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
    std::fs::write(&path, &bytes[..first]).unwrap();
    assert!(is_rolled_back(SealedJournal::open(&path, sealer(), DOMAIN)));
    // Emptied, or deleted, it fails too.
    std::fs::write(&path, b"").unwrap();
    assert!(is_rolled_back(SealedJournal::open(&path, sealer(), DOMAIN)));
    std::fs::remove_file(&path).unwrap();
    assert!(is_rolled_back(SealedJournal::open(&path, sealer(), DOMAIN)));
}

// AMN-CRY-010 acceptance: an older full copy of the journal fails when the committed
// head is newer; so does a journal whose head was deleted or forged. [AC-M-4]
#[test]
fn an_older_copy_of_a_journal_fails_against_a_newer_head() {
    let dir = scratch("older");
    let path = dir.join("j.sealed");
    write_journal(&path, &[b"one", b"two"]);
    let older = std::fs::read(&path).unwrap();
    let older_head = std::fs::read(head_path(&path)).unwrap();
    {
        let (mut j, _) = SealedJournal::open(&path, sealer(), DOMAIN).unwrap();
        j.append(b"revoke token 9").unwrap();
        j.append(b"disable bob").unwrap();
    }
    let newer = std::fs::read(&path).unwrap();
    std::fs::write(&path, &older).unwrap();
    assert!(is_rolled_back(SealedJournal::open(&path, sealer(), DOMAIN)));

    // The newer journal under the older head: the head was put back.
    std::fs::write(&path, &newer).unwrap();
    std::fs::write(head_path(&path), &older_head).unwrap();
    assert!(is_rolled_back(SealedJournal::open(&path, sealer(), DOMAIN)));

    // A deleted head is not a fresh start.
    std::fs::remove_file(head_path(&path)).unwrap();
    assert!(is_unauthenticated(SealedJournal::open(
        &path,
        sealer(),
        DOMAIN
    )));

    // A head re-made without the origin key does not verify.
    let mut forged = JournalHead::decode(&older_head).unwrap();
    forged.count = 1;
    std::fs::write(head_path(&path), forged.encode()).unwrap();
    assert!(is_unauthenticated(SealedJournal::open(
        &path,
        sealer(),
        DOMAIN
    )));
}

// A crash after a record's fsync and before its head's write leaves the journal one
// record ahead: that record is kept and the head rolled forward. [AC-M-4]
#[test]
fn a_record_ahead_of_its_head_is_rolled_forward() {
    let dir = scratch("ahead");
    let path = dir.join("j.sealed");
    write_journal(&path, &[b"one"]);
    let head_after_one = std::fs::read(head_path(&path)).unwrap();
    write_journal(&path, &[b"two"]);
    std::fs::write(head_path(&path), &head_after_one).unwrap();

    let (_, records) = SealedJournal::open(&path, sealer(), DOMAIN).unwrap();
    assert_eq!(records.len(), 2);
    let head = JournalHead::decode(&std::fs::read(head_path(&path)).unwrap()).unwrap();
    assert_eq!(head.count, 2);
}

// With a head mirror off the server, putting the journal and its head back together,
// or deleting both, fails closed; a fresh mirror for an existing journal must be
// seeded by the operator. (AMN-CRY-010) [MG-SEC-05]
#[test]
fn a_mirrored_journal_cannot_be_put_back_with_its_head() {
    let dir = scratch("mirrored");
    let mirror_dir = scratch("mirrored-off-host");
    let path = dir.join("revocations.sealed");
    let mirror = || -> Box<FileCheckpointMirror> {
        Box::new(FileCheckpointMirror::new(&mirror_dir).unwrap())
    };
    {
        let (mut j, _) = SealedJournal::open_mirrored(&path, sealer(), DOMAIN, mirror()).unwrap();
        j.append(b"one").unwrap();
    }
    let older = (
        std::fs::read(&path).unwrap(),
        std::fs::read(head_path(&path)).unwrap(),
    );
    {
        let (mut j, _) = SealedJournal::open_mirrored(&path, sealer(), DOMAIN, mirror()).unwrap();
        j.append(b"revoke token 9").unwrap();
    }
    std::fs::write(&path, &older.0).unwrap();
    std::fs::write(head_path(&path), &older.1).unwrap();
    // Locally consistent, so a journal without its mirror would open...
    assert!(SealedJournal::open(&path, sealer(), DOMAIN).is_ok());
    // ...but not against the mirror.
    assert!(is_rolled_back(SealedJournal::open_mirrored(
        &path,
        sealer(),
        DOMAIN,
        mirror()
    )));

    // Both deleted: the mirror still vouches that the journal existed.
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(head_path(&path)).unwrap();
    assert!(is_rolled_back(SealedJournal::open_mirrored(
        &path,
        sealer(),
        DOMAIN,
        mirror()
    )));

    // An existing journal and an empty mirror: the strict open refuses it until it is
    // seeded; the ordinary one seeds it.
    let other = dir.join("directory.sealed");
    write_journal(&other, &[b"alice"]);
    let fresh = scratch("mirrored-fresh");
    let fresh_mirror = || Box::new(FileCheckpointMirror::new(&fresh).unwrap());
    assert!(matches!(
        SealedJournal::open_strictly_mirrored(&other, sealer(), DOMAIN, fresh_mirror()),
        Err(AuditError::MirrorMissing(_))
    ));
    SealedJournal::seed_mirror(&other, sealer(), DOMAIN, fresh_mirror()).unwrap();
    assert!(SealedJournal::open_mirrored(&other, sealer(), DOMAIN, fresh_mirror()).is_ok());
}
