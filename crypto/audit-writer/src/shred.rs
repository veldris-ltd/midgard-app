//! Crypto-shredding: per-record data keys, wrapped under the custody root, that a store
//! destroys to erase a record from every copy of its journal. (AMN-SOC-009)
//! [VLD-ANB-MIDGARD-0070] [NFR-PRV-1]
//!
//! A store that holds personal data seals each record (or each subject's records)
//! under its own random 256-bit **data key** with AES-256-GCM, and keeps the key in a
//! [`DataKeyVault`] beside its journal. The vault is itself a [`SealedJournal`], so
//! every key in it is sealed under the custody root with the root's origin tag: a key
//! is readable only through the root, and a vault record made from the root's public
//! key alone is refused (AMN-CRY-001). The vault's authenticated head keeps it from
//! being cut short or swapped for an earlier copy on the same disk (AMN-CRY-010).
//!
//! **Shredding** a key appends an authenticated tombstone to the vault and then
//! compacts the vault ([`SealedJournal::compact`]), so the file that held the key no
//! longer holds it. From then on every record sealed under it is unreadable wherever it
//! was copied: in the store's journal, in a copy of that journal taken before the
//! shred, and in any backup of the store, even to the holder of the custody root. What
//! still reads it is a copy of the **vault** from before the shred together with the
//! custody root and its passphrase; how long such copies live is the backup policy's
//! to bound (docs/ops/BACKUP_RESTORE.md). The vault keeps the ids of shredded keys, so
//! a record under a shredded key reads as erased, while a record under a key the vault
//! has never held fails closed.
//!
//! Vault record format: `0x01, id (16), key (32)` grants a key; `0x02, id (16)` shreds
//! it. A grant after its tombstone is refused.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use pqc_agility::{Aes256GcmAead, OsRng, Zeroizing, GCM_NONCE_LEN};

use crate::error::AuditError;
use crate::file::Sealer;
use crate::journal::SealedJournal;

const GRANT: u8 = 1;
const SHRED: u8 = 2;
/// Bytes of a key id.
pub const KEY_ID_LEN: usize = 16;
const KEY_LEN: usize = 32;
/// Domain separation of the AAD each record is sealed under its data key with.
const RECORD_DS: &[u8] = b"midgard-shred-record/v1";

/// The id of one data key: 16 random bytes, carried in the clear beside each record it
/// seals. It says nothing about the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyId(pub [u8; KEY_ID_LEN]);

impl KeyId {
    /// Read a key id from the first [`KEY_ID_LEN`] bytes of `b`.
    pub fn from_slice(b: &[u8]) -> Option<Self> {
        b.get(..KEY_ID_LEN)
            .map(|s| Self(s.try_into().expect("sixteen bytes")))
    }

    /// Lower-case hex, for messages.
    pub fn hex(&self) -> String {
        use std::fmt::Write as _;
        self.0.iter().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
    }
}

/// What opening a record under its data key found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    /// The record's plaintext.
    Plain(Vec<u8>),
    /// The record's key was shredded: the record is erased.
    Shredded,
}

/// The data keys of one store, sealed under the custody root, and the ids of those it
/// has shredded. See the module documentation. (AMN-SOC-009)
pub struct DataKeyVault {
    journal: SealedJournal,
    domain: Vec<u8>,
    keys: BTreeMap<KeyId, Zeroizing<[u8; KEY_LEN]>>,
    shredded: BTreeSet<KeyId>,
}

/// Where the vault of the store journal at `journal` lives: `<journal>.keys`.
pub fn vault_path(journal: &Path) -> PathBuf {
    let mut name = journal.as_os_str().to_os_string();
    name.push(".keys");
    PathBuf::from(name)
}

/// The vault's sealing domain for a store sealed under `store_domain`.
pub fn vault_domain(store_domain: &[u8]) -> Vec<u8> {
    let mut d = store_domain.to_vec();
    d.extend_from_slice(b"/data-keys");
    d
}

impl DataKeyVault {
    /// Open (creating if absent) the vault at `path`, sealed by `sealer` under
    /// `domain`. A vault that a crash left holding a key it had already shredded is
    /// compacted at once, so the key does not outlive its tombstone.
    pub fn open(
        path: impl AsRef<Path>,
        sealer: Box<dyn Sealer>,
        domain: &[u8],
    ) -> Result<Self, AuditError> {
        let (journal, records) = SealedJournal::open(path, sealer, domain)?;
        let mut keys = BTreeMap::new();
        let mut shredded = BTreeSet::new();
        let mut stale = false;
        for r in &records {
            match r.split_first() {
                Some((&GRANT, rest)) if rest.len() == KEY_ID_LEN + KEY_LEN => {
                    let id = KeyId::from_slice(rest).expect("length checked");
                    if shredded.contains(&id) {
                        return Err(AuditError::Store(format!(
                            "data key {} is granted after it was shredded",
                            id.hex()
                        )));
                    }
                    let mut key = Zeroizing::new([0u8; KEY_LEN]);
                    key.copy_from_slice(&rest[KEY_ID_LEN..]);
                    keys.insert(id, key);
                }
                Some((&SHRED, rest)) if rest.len() == KEY_ID_LEN => {
                    let id = KeyId::from_slice(rest).expect("length checked");
                    stale |= keys.remove(&id).is_some();
                    shredded.insert(id);
                }
                _ => return Err(AuditError::Store("malformed data-key record".into())),
            }
        }
        let mut vault = Self {
            journal,
            domain: domain.to_vec(),
            keys,
            shredded,
        };
        if stale {
            vault.compact()?;
        }
        Ok(vault)
    }

    /// A new data key, recorded in the vault before it is returned.
    pub fn new_key(&mut self) -> Result<KeyId, AuditError> {
        let mut rng = OsRng::try_new().map_err(AuditError::Crypto)?;
        let mut id = [0u8; KEY_ID_LEN];
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        rng.try_fill(&mut id).map_err(AuditError::Crypto)?;
        rng.try_fill(&mut key[..]).map_err(AuditError::Crypto)?;
        let id = KeyId(id);
        if self.keys.contains_key(&id) || self.shredded.contains(&id) {
            return Err(AuditError::Store("data key id collision".into()));
        }
        self.journal.append(&grant(&id, &key))?;
        self.keys.insert(id, key);
        Ok(id)
    }

    /// Seal `plaintext` under the data key `id`, binding `aad`: a fresh random nonce,
    /// then the ciphertext and tag.
    pub fn seal(&self, id: &KeyId, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, AuditError> {
        let key = self.keys.get(id).ok_or_else(|| self.missing(id))?;
        let mut nonce = [0u8; GCM_NONCE_LEN];
        OsRng::try_new()
            .and_then(|mut rng| rng.try_fill(&mut nonce))
            .map_err(AuditError::Crypto)?;
        let ct = Aes256GcmAead::new(key)
            .seal(&nonce, &self.aad(id, aad), plaintext)
            .map_err(AuditError::Crypto)?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Open a record [`seal`](Self::seal)ed under `id` with `aad`. A record under a
    /// shredded key is [`Opened::Shredded`]; one under a key the vault never held, or
    /// one that does not authenticate, is an error.
    pub fn open_record(&self, id: &KeyId, aad: &[u8], sealed: &[u8]) -> Result<Opened, AuditError> {
        if self.shredded.contains(id) {
            return Ok(Opened::Shredded);
        }
        let key = self.keys.get(id).ok_or_else(|| self.missing(id))?;
        if sealed.len() < GCM_NONCE_LEN {
            return Err(AuditError::Store("truncated shreddable record".into()));
        }
        let (nonce, ct) = sealed.split_at(GCM_NONCE_LEN);
        let nonce: [u8; GCM_NONCE_LEN] = nonce.try_into().expect("nonce length");
        Aes256GcmAead::new(key)
            .open(&nonce, &self.aad(id, aad), ct)
            .map(Opened::Plain)
            .map_err(|_| {
                AuditError::Store(format!(
                    "a record under data key {} does not authenticate",
                    id.hex()
                ))
            })
    }

    /// Shred the keys `ids`: append a tombstone for each, then compact the vault so its
    /// file no longer holds them. Ids already shredded, or never granted, are skipped.
    /// Returns how many keys were destroyed.
    pub fn shred(&mut self, ids: &[KeyId]) -> Result<usize, AuditError> {
        let mut destroyed = 0;
        for id in ids {
            if self.keys.contains_key(id) {
                self.journal.append(&tombstone(id))?;
                self.keys.remove(id);
                self.shredded.insert(*id);
                destroyed += 1;
            }
        }
        if destroyed > 0 {
            self.compact()?;
        }
        Ok(destroyed)
    }

    /// Rewrite the vault with the live keys and the tombstones only.
    fn compact(&mut self) -> Result<(), AuditError> {
        let mut records: Vec<Vec<u8>> = self.shredded.iter().map(tombstone).collect();
        records.extend(self.keys.iter().map(|(id, key)| grant(id, key)));
        self.journal.compact(&records)
    }

    /// Whether `id` was shredded.
    pub fn is_shredded(&self, id: &KeyId) -> bool {
        self.shredded.contains(id)
    }

    /// Whether `id` is a live key.
    pub fn holds(&self, id: &KeyId) -> bool {
        self.keys.contains_key(id)
    }

    /// The number of live keys.
    pub fn live_keys(&self) -> usize {
        self.keys.len()
    }

    /// The ids of the live keys, in order.
    pub fn live_ids(&self) -> Vec<KeyId> {
        self.keys.keys().copied().collect()
    }

    /// A keyed pseudonym of `value` under `label`, by the vault's sealer's origin key:
    /// what a store keeps in place of an identifier it erased. Only the custody root's
    /// holder can compute it, so it cannot be reversed by guessing names without the
    /// root. (AMN-SOC-009)
    pub fn pseudonym(&self, label: &[u8], value: &[u8]) -> Result<[u8; 32], AuditError> {
        self.journal.authenticate(label, value)
    }

    /// The vault file's path.
    pub fn path(&self) -> &Path {
        self.journal.path()
    }

    fn aad(&self, id: &KeyId, aad: &[u8]) -> Vec<u8> {
        let mut a = Vec::with_capacity(RECORD_DS.len() + 8 + self.domain.len() + 16 + aad.len());
        a.extend_from_slice(RECORD_DS);
        a.extend_from_slice(&(self.domain.len() as u32).to_le_bytes());
        a.extend_from_slice(&self.domain);
        a.extend_from_slice(&id.0);
        a.extend_from_slice(&(aad.len() as u32).to_le_bytes());
        a.extend_from_slice(aad);
        a
    }

    fn missing(&self, id: &KeyId) -> AuditError {
        AuditError::Store(format!(
            "{} holds no data key {}: the vault is missing or from another store",
            self.journal.path().display(),
            id.hex()
        ))
    }
}

fn grant(id: &KeyId, key: &[u8; KEY_LEN]) -> Vec<u8> {
    let mut r = Vec::with_capacity(1 + KEY_ID_LEN + KEY_LEN);
    r.push(GRANT);
    r.extend_from_slice(&id.0);
    r.extend_from_slice(key);
    r
}

fn tombstone(id: &KeyId) -> Vec<u8> {
    let mut r = Vec::with_capacity(1 + KEY_ID_LEN);
    r.push(SHRED);
    r.extend_from_slice(&id.0);
    r
}
