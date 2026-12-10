//! AMN-SOC-009 — a sealed journal can drop records it no longer needs, and a
//! crypto-shredded record cannot be read back. [VLD-ANB-MIDGARD-0070] [NFR-PRV-1]
//!
//! - Compaction rewrites the journal with only the records given; they reopen in
//!   order, later appends follow them, and the head only moves forward, so a mirror
//!   accepts it.
//! - A copy of the journal from before a compaction is refused as rolled back, and so
//!   is a forged compaction header; a crash between the rewrite and its head is rolled
//!   forward.
//! - (Production backend) A record sealed under a data key reads back until the key is
//!   shredded, and from then on reads as erased: from the store, from a copy of the
//!   journal taken before the shred, and after compaction. The vault file no longer
//!   holds the key, and a vault holding a key it has shredded heals itself on open.
#![cfg(any(feature = "test-backend", feature = "backend-fips"))]

use std::path::{Path, PathBuf};

use audit_writer::{
    head_path, AuditError, FileCheckpointMirror, JournalHeadMirror, SealedJournal, Sealer,
};
use pqc_agility::hmac_sha256;

const DOMAIN: &[u8] = b"midgard-compaction-test-v1";

/// Binds the AAD, and authenticates under a fixed origin key: what the journal's head
/// needs, without a KEM backend. Origin authentication itself is proved against the
/// real sealer in the kms and iam tests.
struct AadSealer;
impl Sealer for AadSealer {
    fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, AuditError> {
        let mut o = (aad.len() as u32).to_le_bytes().to_vec();
        o.extend_from_slice(aad);
        o.extend_from_slice(plaintext);
        Ok(o)
    }
    fn unseal(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, AuditError> {
        let n = sealed
            .get(..4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
            .ok_or_else(|| AuditError::Store("short".into()))?;
        if sealed.get(4..4 + n) != Some(aad) {
            return Err(AuditError::Store("aad mismatch".into()));
        }
        Ok(sealed[4 + n..].to_vec())
    }
    fn authenticate(&self, label: &[u8], msg: &[u8]) -> Result<[u8; 32], AuditError> {
        let mut m = label.to_vec();
        m.extend_from_slice(msg);
        Ok(hmac_sha256(b"compaction-test-origin-key", &m))
    }
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    let d = std::env::temp_dir().join(format!("audit-compact-{tag}-{}-{uniq}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    Scratch(d)
}

fn open(path: &Path) -> Result<(SealedJournal, Vec<Vec<u8>>), AuditError> {
    SealedJournal::open(path, Box::new(AadSealer), DOMAIN)
}

fn texts(records: &[Vec<u8>]) -> Vec<String> {
    records
        .iter()
        .map(|r| String::from_utf8(r.clone()).unwrap())
        .collect()
}

fn copy(from: &Path, to: &Path) {
    std::fs::copy(from, to).unwrap();
    std::fs::copy(head_path(from), head_path(to)).unwrap();
}

/// [VLD-ANB-MIDGARD-0070] Compaction keeps only the records given, in order; appends
/// follow them across a restart; the count never goes down. (AMN-SOC-009)
#[test]
fn compaction_keeps_only_the_records_given() {
    let dir = scratch("keep");
    let path = dir.0.join("store.journal");
    {
        let (mut j, _) = open(&path).unwrap();
        for r in ["a1", "secret-b", "a2", "secret-c"] {
            j.append(r.as_bytes()).unwrap();
        }
        assert_eq!(j.len(), 4);
        j.compact(&[b"a1".to_vec(), b"a2".to_vec()]).unwrap();
        assert_eq!(
            j.len(),
            7,
            "the count continues past the base and the compaction's own position"
        );
        j.append(b"a3").unwrap();
    }
    let on_disk = std::fs::read(&path).unwrap();
    assert!(
        !on_disk.windows(6).any(|w| w == b"secret"),
        "the dropped records are gone from the file"
    );
    let (mut j, records) = open(&path).unwrap();
    assert_eq!(texts(&records), ["a1", "a2", "a3"]);
    assert_eq!(j.len(), 8);

    // Compacting again, to nothing, still moves the head forward, so the copy from
    // before is behind it.
    let before = dir.0.join("before.journal");
    copy(&path, &before);
    j.compact(&[]).unwrap();
    drop(j);
    let (j, records) = open(&path).unwrap();
    assert!(records.is_empty());
    assert_eq!(j.len(), 9);
    drop(j);
    std::fs::copy(&before, &path).unwrap();
    assert!(matches!(open(&path), Err(AuditError::JournalRolledBack(_))));
}

/// [VLD-ANB-MIDGARD-0070] [MG-SEC-05] A copy of the journal from before compaction,
/// with or without its head, is refused; a mirror follows the compaction forward and
/// refuses the old copy too. (AMN-SOC-009)
#[test]
fn a_copy_from_before_compaction_is_refused() {
    let dir = scratch("rollback");
    let mirror_dir = dir.0.join("mirror");
    std::fs::create_dir_all(&mirror_dir).unwrap();
    let mirror = || -> Box<dyn JournalHeadMirror> {
        Box::new(FileCheckpointMirror::new(&mirror_dir).unwrap())
    };
    let path = dir.0.join("store.journal");
    let old = dir.0.join("old.journal");
    {
        let (mut j, _) =
            SealedJournal::open_mirrored(&path, Box::new(AadSealer), DOMAIN, mirror()).unwrap();
        j.append(b"keep").unwrap();
        j.append(b"secret").unwrap();
    }
    copy(&path, &old);
    {
        let (mut j, _) =
            SealedJournal::open_mirrored(&path, Box::new(AadSealer), DOMAIN, mirror()).unwrap();
        j.compact(&[b"keep".to_vec()]).unwrap();
    }

    // The old file under the new head.
    let journal_only = dir.0.join("journal-only.journal");
    copy(&path, &journal_only);
    std::fs::copy(&old, &journal_only).unwrap();
    assert!(matches!(
        open(&journal_only),
        Err(AuditError::JournalRolledBack(_))
    ));
    // The old file and its old head, put back together: the mirror refuses it.
    std::fs::copy(&old, &path).unwrap();
    std::fs::copy(head_path(&old), head_path(&path)).unwrap();
    assert!(matches!(
        SealedJournal::open_mirrored(&path, Box::new(AadSealer), DOMAIN, mirror()),
        Err(AuditError::JournalRolledBack(_))
    ));
}

/// [VLD-ANB-MIDGARD-0070] A compaction header is not trusted: one whose base does not
/// chain to the head is refused, while a crash between the rewrite and its head (the
/// head still at the base) is rolled forward. (AMN-SOC-009)
#[test]
fn a_forged_header_is_refused_and_a_crash_rolls_forward() {
    let dir = scratch("header");
    let path = dir.0.join("store.journal");
    {
        let (mut j, _) = open(&path).unwrap();
        j.append(b"one").unwrap();
        j.append(b"two").unwrap();
    }
    let head_before = std::fs::read(head_path(&path)).unwrap();
    {
        let (mut j, _) = open(&path).unwrap();
        j.compact(&[b"two".to_vec(), b"three".to_vec()]).unwrap();
    }
    let compacted = std::fs::read(&path).unwrap();

    // The crash: the compacted file, the head from before it.
    std::fs::write(head_path(&path), &head_before).unwrap();
    let (j, records) = open(&path).expect("rolled forward");
    assert_eq!(texts(&records), ["two", "three"]);
    assert_eq!(j.len(), 5);
    drop(j);

    // A base hash that does not chain to the head.
    let mut forged = compacted.clone();
    forged[4 + 1 + 8] ^= 0x01;
    std::fs::write(&path, &forged).unwrap();
    assert!(matches!(open(&path), Err(AuditError::JournalRolledBack(_))));
    // A base count that does not either.
    let mut forged = compacted;
    forged[4 + 1] ^= 0x01;
    std::fs::write(&path, &forged).unwrap();
    assert!(open(&path).is_err());
}

#[cfg(feature = "backend-fips")]
mod shredding {
    use super::*;
    use audit_writer::{vault_path, DataKeyVault, KeyId, Opened};

    fn vault(path: &Path) -> DataKeyVault {
        DataKeyVault::open(
            vault_path(path),
            Box::new(AadSealer),
            b"vault-test/data-keys",
        )
        .unwrap()
    }

    /// A store record: the key id, then the record sealed under it.
    fn record(v: &DataKeyVault, key: &KeyId, text: &str) -> Vec<u8> {
        let mut r = key.0.to_vec();
        r.extend_from_slice(&v.seal(key, b"aad", text.as_bytes()).unwrap());
        r
    }

    fn read(v: &DataKeyVault, r: &[u8]) -> Opened {
        let key = KeyId::from_slice(r).unwrap();
        v.open_record(&key, b"aad", &r[16..]).unwrap()
    }

    /// [VLD-ANB-MIDGARD-0070] [NFR-PRV-1] A shredded record cannot be read back from
    /// the store, from a copy of the journal taken before the shred, or after
    /// compaction; the vault file no longer holds the key. (AMN-SOC-009)
    #[test]
    fn a_shredded_record_cannot_be_read_back_from_any_copy() {
        let dir = scratch("shred");
        let path = dir.0.join("store.journal");
        let before = dir.0.join("before.journal");
        let (mut v, alice, bob) = {
            let mut v = vault(&path);
            let alice = v.new_key().unwrap();
            let bob = v.new_key().unwrap();
            let (mut j, _) = open(&path).unwrap();
            j.append(&record(&v, &alice, "alice: 07700 900123"))
                .unwrap();
            j.append(&record(&v, &bob, "bob: 07700 900456")).unwrap();
            (v, alice, bob)
        };
        copy(&path, &before);
        let alice_key = {
            // What the vault file holds for alice before the shred.
            let (_, grants) = SealedJournal::open(
                vault_path(&path),
                Box::new(AadSealer),
                b"vault-test/data-keys",
            )
            .unwrap();
            grants
                .into_iter()
                .find(|g| g.get(1..17) == Some(&alice.0[..]))
                .expect("alice's key is in the vault")[17..]
                .to_vec()
        };

        assert_eq!(v.shred(&[alice]).unwrap(), 1);
        assert!(v.is_shredded(&alice) && v.holds(&bob));
        drop(v);
        let vault_bytes = std::fs::read(vault_path(&path)).unwrap();
        assert!(
            !vault_bytes.windows(32).any(|w| w == &alice_key[..]),
            "the vault file no longer holds the shredded key"
        );

        let v = vault(&path);
        // From the store as it stands.
        let (_, records) = open(&path).unwrap();
        assert_eq!(read(&v, &records[0]), Opened::Shredded);
        assert_eq!(
            read(&v, &records[1]),
            Opened::Plain(b"bob: 07700 900456".to_vec())
        );
        // From the copy taken before the shred.
        let (_, old) = open(&before).unwrap();
        assert_eq!(read(&v, &old[0]), Opened::Shredded);

        // After compaction, only bob's record is left.
        let (mut j, records) = open(&path).unwrap();
        j.compact(&records[1..]).unwrap();
        drop(j);
        let (_, records) = open(&path).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(
            read(&v, &records[0]),
            Opened::Plain(b"bob: 07700 900456".to_vec())
        );
        // A key the vault never held fails closed rather than reading as erased.
        let stranger = KeyId([7u8; 16]);
        assert!(v.open_record(&stranger, b"aad", &[0u8; 40]).is_err());
    }

    /// [VLD-ANB-MIDGARD-0070] A vault a crash left holding a key after its tombstone
    /// drops the key when it next opens. (AMN-SOC-009)
    #[test]
    fn a_key_left_behind_its_tombstone_is_dropped_on_open() {
        let dir = scratch("heal");
        let path = dir.0.join("store.journal");
        let id = {
            let mut v = vault(&path);
            v.new_key().unwrap()
        };
        {
            // The tombstone appended, the compaction never run.
            let (mut raw, _) = SealedJournal::open(
                vault_path(&path),
                Box::new(AadSealer),
                b"vault-test/data-keys",
            )
            .unwrap();
            let mut tombstone = vec![2u8];
            tombstone.extend_from_slice(&id.0);
            raw.append(&tombstone).unwrap();
        }
        let v = vault(&path);
        assert!(v.is_shredded(&id) && !v.holds(&id));
        drop(v);
        let (_, records) = SealedJournal::open(
            vault_path(&path),
            Box::new(AadSealer),
            b"vault-test/data-keys",
        )
        .unwrap();
        assert!(
            records.iter().all(|r| r[0] != 1),
            "no grant is left: {records:?}"
        );
    }
}
