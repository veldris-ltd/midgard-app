//! AMN-SOC-009: erasure from the identity directory by crypto-shredding.
//! [VLD-ANB-MIDGARD-0070] [NFR-PRV-1] [AC-RF-IAM-1c]
//!
//! - An erased principal cannot be read back: not from the directory, not from a copy
//!   of its journal taken before the erasure, and not after compaction, which leaves a
//!   tombstone naming only a pseudonym. The removal's session generation still holds
//!   for a later enrolment of the name.
//! - A replaced password hash is shredded with the key it was sealed under.
//! - A tombstone forged from the custody root's public key alone, in the directory or
//!   in its key vault, is refused.
#![cfg(feature = "backend-fips")]

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use audit_writer::{
    head_path, vault_domain, vault_path, DataKeyVault, JournalHead, KeyId, Opened, SealedJournal,
};
use iam::{Credentials, DurableDirectory, Enrollment, TotpSecret, UserRecord};
use kms::{seal_to_root, Kms, KmsError, KmsSealer, SoftwareTrustRoot, TrustRoot};
use policy::{ClassificationLevel, Clearance, Purpose, Role};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{Ciphertext, Kem, KemPublicKey, OsRng, Rng, SharedSecret};

const DOMAIN: &[u8] = b"iam-directory-v1";
const TOTP_SECRET: &[u8] = b"alice-totp-secret-32-bytes-xxxxx";

struct SeedRng(u64);
impl Rng for SeedRng {
    fn fill(&mut self, buf: &mut [u8]) {
        for b in buf {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            *b = (self.0 >> 33) as u8;
        }
    }
}

fn root() -> SoftwareTrustRoot {
    SoftwareTrustRoot::generate(&fips_provider(), "erasure-root", &mut SeedRng(29)).unwrap()
}

fn sealer() -> Box<KmsSealer<SoftwareTrustRoot>> {
    Box::new(KmsSealer::new(Kms::new(fips_provider(), root())))
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let d = std::env::temp_dir().join(format!("iam-erasure-{tag}-{}-{uniq}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    Scratch(d)
}

fn enrollment(password_hash: &str, totp: Option<&[u8]>) -> Enrollment {
    Enrollment {
        user: UserRecord {
            roles: [Role("analyst".into())].into_iter().collect(),
            clearance: Clearance {
                level: ClassificationLevel::SECRET,
                compartments: BTreeSet::new(),
            },
            purposes: [Purpose("investigation".into())].into_iter().collect(),
        },
        credentials: Credentials {
            password_hash: password_hash.into(),
            totp: totp.map(|t| TotpSecret::new(t.to_vec())),
            ..Credentials::default()
        },
    }
}

/// Copy a journal and its head.
fn copy_journal(from: &Path, to: &Path) {
    std::fs::copy(from, to).unwrap();
    std::fs::copy(head_path(from), head_path(to)).unwrap();
}

/// The directory's records with the journal's own sealing opened, as anyone holding
/// the custody root reads them.
fn raw_records(path: &Path) -> Vec<Vec<u8>> {
    SealedJournal::open(path, sealer(), DOMAIN).unwrap().1
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// What opening a version 6 sealed record (`0xFF, 6, 4, key id, sealed`) under the
/// vault at `vault` finds.
fn open_sealed(vault: &DataKeyVault, record: &[u8]) -> Opened {
    assert_eq!(&record[..3], &[0xFF, 6, 4], "a sealed record");
    let key = KeyId::from_slice(&record[3..]).unwrap();
    vault
        .open_record(&key, b"iam-directory-record/v1", &record[3 + 16..])
        .unwrap()
}

fn live_vault(path: &Path) -> DataKeyVault {
    DataKeyVault::open(vault_path(path), sealer(), &vault_domain(DOMAIN)).unwrap()
}

/// [VLD-ANB-MIDGARD-0070] [NFR-PRV-1] An erased principal cannot be read back from the
/// directory, from a copy of the journal taken before the erasure, or after
/// compaction; only a pseudonym is left, and a later enrolment of the name still
/// starts past the removed principal's sessions. (AMN-SOC-009) [AC-RF-IAM-1c]
#[test]
fn an_erased_principal_cannot_be_read_back_from_any_copy() {
    let dir = scratch("erase");
    let path = dir.0.join("identity.directory");
    let before = dir.0.join("before.directory");
    let generation = {
        let mut d = DurableDirectory::open(&path, sealer()).unwrap();
        d.enroll(
            "alice",
            enrollment("alice-password-hash", Some(TOTP_SECRET)),
        )
        .unwrap();
        d.enroll("bob", enrollment("bob-password-hash", None))
            .unwrap();
        assert!(d.record_totp_step("alice", 55_000_000).unwrap());
        d.revoke_sessions("alice").unwrap().unwrap()
    };
    copy_journal(&path, &before);
    assert!(
        raw_records(&path)
            .iter()
            .all(|r| !contains(r, b"alice") && !contains(r, TOTP_SECRET)),
        "even unsealed by the custody root, no record shows alice in the clear"
    );

    let pseudonym = {
        let mut d = DurableDirectory::open(&path, sealer()).unwrap();
        let pseudonym = d.pseudonym("alice").unwrap();
        assert_eq!(d.erase("alice").unwrap(), Some(pseudonym.clone()));
        assert_eq!(d.erase("alice").unwrap(), None, "erased once");
        assert_eq!(d.compactable(), 0, "erasure compacts");
        pseudonym
    };

    // From the directory as it stands, after a restart.
    let d = DurableDirectory::open(&path, sealer()).unwrap();
    assert!(d.get("alice").is_none());
    assert_eq!(
        d.get("bob").unwrap().credentials.password_hash,
        "bob-password-hash"
    );
    drop(d);

    // After compaction: bob's record and alice's tombstone, which names her only by
    // the pseudonym, are all that is left.
    let records = raw_records(&path);
    assert_eq!(records.len(), 2, "{records:?}");
    let tombstone = records
        .iter()
        .find(|r| r[..3] == [0xFF, 6, 5])
        .expect("a tombstone");
    assert!(!contains(tombstone, b"alice"));
    let full = hex_to_bytes(&pseudonym);
    assert!(
        contains(tombstone, &full),
        "the tombstone carries the pseudonym"
    );
    let vault = live_vault(&path);
    for r in records.iter().filter(|r| r[..3] == [0xFF, 6, 4]) {
        match open_sealed(&vault, r) {
            Opened::Plain(inner) => assert!(!contains(&inner, b"alice")),
            Opened::Shredded => panic!("compaction keeps no shredded record"),
        }
    }

    // From the copy of the journal taken before the erasure: alice's records are
    // still there, sealed under a key that no longer exists.
    let old = raw_records(&before);
    let alice_records: Vec<&Vec<u8>> = old
        .iter()
        .filter(|r| matches!(open_sealed(&vault, r), Opened::Shredded))
        .collect();
    assert_eq!(
        alice_records.len(),
        old.len() - 1,
        "every record but bob's is alice's, and none reads"
    );
    // The same copy opened as a directory, beside the live vault, has no alice.
    std::fs::copy(vault_path(&path), vault_path(&before)).unwrap();
    std::fs::copy(
        head_path(&vault_path(&path)),
        head_path(&vault_path(&before)),
    )
    .unwrap();
    drop(vault);
    let restored = DurableDirectory::open(&before, sealer()).unwrap();
    assert!(restored.get("alice").is_none());
    assert!(restored.get("bob").is_some());
    drop(restored);

    // The removal's floor outlives the name: a new alice starts past every session the
    // erased one had.
    let mut d = DurableDirectory::open(&path, sealer()).unwrap();
    d.enroll("alice", enrollment("new-alice", None)).unwrap();
    assert!(d.get("alice").unwrap().credentials.generation > generation);
}

fn hex_to_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

/// [VLD-ANB-MIDGARD-0070] [MG-SEC-11] A replaced password hash is shredded: the record
/// that held it no longer reads, from this file or from any copy. (AMN-SOC-009)
#[test]
fn a_replaced_password_hash_is_shredded() {
    let dir = scratch("rotate");
    let path = dir.0.join("identity.directory");
    {
        let mut d = DurableDirectory::open(&path, sealer()).unwrap();
        d.enroll("carol", enrollment("carol-old-hash", None))
            .unwrap();
        let mut credentials = d.get("carol").unwrap().credentials.clone();
        credentials.password_hash = "carol-new-hash".into();
        assert!(d.update_credentials("carol", credentials).unwrap());
    }
    let vault = live_vault(&path);
    let records = raw_records(&path);
    assert_eq!(records.len(), 2);
    assert_eq!(open_sealed(&vault, &records[0]), Opened::Shredded);
    match open_sealed(&vault, &records[1]) {
        Opened::Plain(inner) => {
            assert!(contains(&inner, b"carol-new-hash"));
            assert!(!contains(&inner, b"carol-old-hash"));
        }
        Opened::Shredded => panic!("the current record reads"),
    }
    assert_eq!(vault.live_keys(), 1, "one key per principal");
}

/// What a storage-level attacker holds: the root's id and public key, as a keystore
/// header stores them in the clear.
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

/// Append `record` to the journal at `path` as the attacker can: sealed to the public
/// root at the next position, with no origin tag.
fn forge(path: &Path, domain: &[u8], record: &[u8]) {
    let head = JournalHead::decode(&std::fs::read(head_path(path)).unwrap()).unwrap();
    let mut aad = domain.to_vec();
    aad.extend_from_slice(&head.count.to_le_bytes());
    let r = root();
    let attacker = PublicOnly {
        key_id: r.key_id().to_string(),
        public_key: r.public_key().clone(),
    };
    let sealed = seal_to_root(&fips_provider(), &attacker, &aad, record, &mut OsRng)
        .unwrap()
        .encode();
    let mut frame = (sealed.len() as u32).to_le_bytes().to_vec();
    frame.extend_from_slice(&sealed);
    std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(&frame)
        .unwrap();
}

/// [VLD-ANB-MIDGARD-0070] [AC-M-4] A tombstone forged from public material, in the
/// directory or in its key vault, is refused; the directory opens again, the principal
/// intact, once the forged record is gone. (AMN-SOC-009) (AMN-CRY-001)
#[test]
fn a_tombstone_forged_from_public_material_is_refused() {
    let dir = scratch("forged");
    let path = dir.0.join("identity.directory");
    {
        let mut d = DurableDirectory::open(&path, sealer()).unwrap();
        d.enroll("dave", enrollment("dave-hash", None)).unwrap();
    }
    let directory_bytes = std::fs::read(&path).unwrap();
    let vault_bytes = std::fs::read(vault_path(&path)).unwrap();

    // A directory tombstone: version 6, kind 5, a pseudonym and a generation.
    let mut tombstone = vec![0xFF, 6, 5];
    tombstone.extend_from_slice(&[0x5A; 32]);
    tombstone.extend_from_slice(&1u64.to_le_bytes());
    forge(&path, DOMAIN, &tombstone);
    assert!(
        DurableDirectory::open(&path, sealer()).is_err(),
        "a forged directory tombstone is refused"
    );
    std::fs::write(&path, &directory_bytes).unwrap();

    // A vault tombstone for whatever key it holds.
    let key = live_vault(&path).live_ids()[0];
    let mut shred = vec![2u8];
    shred.extend_from_slice(&key.0);
    forge(&vault_path(&path), &vault_domain(DOMAIN), &shred);
    assert!(
        DurableDirectory::open(&path, sealer()).is_err(),
        "a forged vault tombstone is refused"
    );
    std::fs::write(vault_path(&path), &vault_bytes).unwrap();

    let d = DurableDirectory::open(&path, sealer()).expect("opens once the forgery is gone");
    assert_eq!(
        d.get("dave").unwrap().credentials.password_hash,
        "dave-hash"
    );
}
